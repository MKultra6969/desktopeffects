//! Linux Tier 3 opt-in live screen backdrop capture controller with strict anti-feedback-loop
//! enforcement and optional XDG Desktop Portal `org.freedesktop.portal.ScreenCast` integration
//! behind the `pipewire-capture` Cargo feature.

use std::path::PathBuf;
use std::sync::Arc;
#[cfg(feature = "pipewire-capture")]
use std::sync::mpsc;

use de_core::types::BackdropStatus;
use directories::BaseDirs;
use tokio::runtime::Runtime;

pub use crate::windows::backdrop::{LiveCapturePolicyDecision, evaluate_live_capture_policy};
use crate::OverlayEvent;

/// Platform capture-exclusion capability for Linux backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxCaptureCapability {
    /// KDE Wayland: requires KWin `excludeFromCapture` confirmation AND `pipewire-capture` feature.
    KdeWayland,
    /// GNOME Wayland: Mutter does not guarantee per-window capture exclusion for overlays.
    GnomeWayland,
    /// X11: X11 compositors cannot guarantee per-window capture exclusion for overlays.
    X11,
}

#[cfg(feature = "pipewire-capture")]
enum PortalCaptureMsg {
    Status(BackdropStatus),
}

/// Controller for Tier 3 live screen backdrop capture on Linux overlay backends.
///
/// Enforces the anti-feedback-loop policy before any portal session is created and emits
/// deduplicated `OverlayEvent::BackdropStatusChanged` updates.
pub struct LinuxBackdropCapture {
    capability: LinuxCaptureCapability,
    requested: bool,
    fps: u32,
    show_in_screenshots: bool,
    kwin_exclusion_confirmed: bool,
    has_wallpaper: bool,
    wallpaper_initialized: bool,
    last_status: Option<BackdropStatus>,
    pending_events: Vec<OverlayEvent>,
    #[cfg(feature = "pipewire-capture")]
    runtime: Option<Arc<Runtime>>,
    #[cfg(feature = "pipewire-capture")]
    portal_tx: mpsc::Sender<PortalCaptureMsg>,
    #[cfg(feature = "pipewire-capture")]
    portal_rx: mpsc::Receiver<PortalCaptureMsg>,
    #[cfg(feature = "pipewire-capture")]
    active_task: Option<tokio::task::JoinHandle<()>>,
    #[cfg(not(feature = "pipewire-capture"))]
    _runtime: Option<Arc<Runtime>>,
}

impl LinuxBackdropCapture {
    pub fn new(capability: LinuxCaptureCapability, runtime: Option<Arc<Runtime>>) -> Self {
        #[cfg(feature = "pipewire-capture")]
        let (portal_tx, portal_rx) = mpsc::channel();
        Self {
            capability,
            requested: false,
            fps: 20,
            show_in_screenshots: false,
            kwin_exclusion_confirmed: false,
            has_wallpaper: false,
            wallpaper_initialized: false,
            last_status: None,
            pending_events: Vec::new(),
            #[cfg(feature = "pipewire-capture")]
            runtime,
            #[cfg(feature = "pipewire-capture")]
            portal_tx,
            #[cfg(feature = "pipewire-capture")]
            portal_rx,
            #[cfg(feature = "pipewire-capture")]
            active_task: None,
            #[cfg(not(feature = "pipewire-capture"))]
            _runtime: runtime,
        }
    }

    /// Updates opt-in live capture settings from the daemon/config.
    pub fn set_live_capture(&mut self, enabled: bool, fps: u32, show_in_screenshots: bool) {
        self.requested = enabled;
        self.fps = fps.clamp(5, 60);
        self.show_in_screenshots = show_in_screenshots;
        self.reconcile();
    }

    /// Updates screenshot visibility independently (e.g. from `set_show_in_screenshots`).
    pub fn set_show_in_screenshots(&mut self, show: bool) {
        if self.show_in_screenshots != show {
            self.show_in_screenshots = show;
            self.reconcile();
        }
    }

    /// Updates whether KWin has confirmed `excludeFromCapture` on our overlay windows.
    pub fn set_kwin_exclusion_confirmed(&mut self, confirmed: bool) {
        if self.kwin_exclusion_confirmed != confirmed {
            self.kwin_exclusion_confirmed = confirmed;
            self.reconcile();
        }
    }

    /// Updates whether a Tier 2 wallpaper image is currently decoded and available.
    pub fn set_wallpaper_state(&mut self, initialized: bool, has_wallpaper: bool) {
        if self.wallpaper_initialized != initialized || self.has_wallpaper != has_wallpaper {
            self.wallpaper_initialized = initialized;
            self.has_wallpaper = has_wallpaper;
            self.reconcile();
        }
    }

    /// Evaluates the current anti-feedback-loop policy decision without mutating capture state.
    pub fn evaluate_policy(&self) -> LiveCapturePolicyDecision {
        let (backend_supports_exclusion, reason) = match self.capability {
            LinuxCaptureCapability::X11 => (
                false,
                "X11 does not support excluding overlay windows from live capture",
            ),
            LinuxCaptureCapability::GnomeWayland => (
                false,
                "GNOME Wayland cannot guarantee overlay exclusion from live capture",
            ),
            LinuxCaptureCapability::KdeWayland => {
                if !cfg!(feature = "pipewire-capture") {
                    (
                        false,
                        "Live capture requires building with pipewire-capture feature",
                    )
                } else if !self.kwin_exclusion_confirmed {
                    (
                        false,
                        "KWin has not confirmed excludeFromCapture support for overlay windows",
                    )
                } else {
                    (true, "")
                }
            }
        };

        evaluate_live_capture_policy(
            self.requested,
            self.show_in_screenshots,
            backend_supports_exclusion,
            self.has_wallpaper,
            reason,
        )
    }

    /// Drains any pending `BackdropStatusChanged` or `LiveBackdropUpdated` events.
    pub fn drain_events(&mut self, events: &mut Vec<OverlayEvent>) {
        events.append(&mut self.pending_events);
        #[cfg(feature = "pipewire-capture")]
        while let Ok(msg) = self.portal_rx.try_recv() {
            match msg {
                PortalCaptureMsg::Status(status) => {
                    self.last_status = Some(status.clone());
                    events.push(OverlayEvent::BackdropStatusChanged(status));
                }
            }
        }
    }

    fn reconcile(&mut self) {
        let decision = self.evaluate_policy();

        #[cfg(feature = "pipewire-capture")]
        {
            if decision.can_run_live_capture {
                self.ensure_portal_capture_started();
            } else {
                self.stop_portal_capture();
            }
        }

        if (self.wallpaper_initialized || self.requested)
            && self.last_status.as_ref() != Some(&decision.status)
        {
            self.last_status = Some(decision.status.clone());
            self.pending_events
                .push(OverlayEvent::BackdropStatusChanged(decision.status));
        }
    }

    #[cfg(feature = "pipewire-capture")]
    fn ensure_portal_capture_started(&mut self) {
        if self.active_task.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        let Some(runtime) = self.runtime.as_ref().map(Arc::clone) else {
            return;
        };
        let tx = self.portal_tx.clone();
        let has_wallpaper = self.has_wallpaper;
        let fps = self.fps;

        let handle = runtime.spawn(async move {
            match portal_screencast::open_screencast_session(fps).await {
                Ok(session) => {
                    tracing::info!(
                        streams = session.stream_node_ids.len(),
                        restored = session.restore_token_saved,
                        "XDG ScreenCast portal session established"
                    );
                    // Keep the portal handle alive until cancelled; frames require native PipeWire
                    // stream consumption on systems with libpipewire attached.
                    let _keep_alive = session;
                    std::future::pending::<()>().await;
                }
                Err(err) => {
                    tracing::warn!(%err, "XDG ScreenCast portal capture unavailable");
                    let reason = format!("ScreenCast portal unavailable: {err}");
                    let fallback = if has_wallpaper {
                        BackdropStatus::FallbackToWallpaper(reason)
                    } else {
                        BackdropStatus::FallbackToProcedural(reason)
                    };
                    let _ = tx.send(PortalCaptureMsg::Status(fallback));
                }
            }
        });
        self.active_task = Some(handle);
    }

    #[cfg(feature = "pipewire-capture")]
    fn stop_portal_capture(&mut self) {
        if let Some(handle) = self.active_task.take() {
            handle.abort();
        }
    }
}

impl Drop for LinuxBackdropCapture {
    fn drop(&mut self) {
        #[cfg(feature = "pipewire-capture")]
        self.stop_portal_capture();
    }
}

/// Path in the user's XDG cache directory where the XDG ScreenCast `restore_token` is persisted.
pub fn screencast_restore_token_path() -> Option<PathBuf> {
    BaseDirs::new().map(|d| d.cache_dir().join("desktopeffects/screencast_restore_token"))
}

/// Loads a previously persisted XDG ScreenCast `restore_token`, if present and non-empty.
pub fn load_restore_token() -> Option<String> {
    let path = screencast_restore_token_path()?;
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Persists an XDG ScreenCast `restore_token` in the user's cache directory.
pub fn save_restore_token(token: &str) -> std::io::Result<()> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let Some(path) = screencast_restore_token_path() else {
        return Ok(());
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, trimmed)
}

#[cfg(feature = "pipewire-capture")]
mod portal_screencast {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};

    use futures_util::StreamExt;
    use zbus::{Connection, OwnedFd, OwnedObjectPath, OwnedVariant, Variant};

    use super::{load_restore_token, save_restore_token};

    const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
    const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
    const SCREENCAST_IFACE: &str = "org.freedesktop.portal.ScreenCast";
    const REQUEST_IFACE: &str = "org.freedesktop.portal.Request";

    static TOKEN_COUNTER: AtomicU64 = AtomicU64::new(1);

    pub struct PortalScreencastSession {
        pub _conn: Connection,
        pub _pipewire_fd: OwnedFd,
        pub stream_node_ids: Vec<u32>,
        pub restore_token_saved: bool,
    }

    fn next_token(prefix: &str) -> String {
        let seq = TOKEN_COUNTER.fetch_add(1, Ordering::Relaxed);
        format!("desktopeffects_{prefix}_{}_{seq}", std::process::id())
    }

    fn request_object_path(unique_name: &str, handle_token: &str) -> String {
        let sender = unique_name.trim_start_matches(':').replace('.', "_");
        format!("/org/freedesktop/portal/desktop/request/{sender}/{handle_token}")
    }

    async fn wait_for_portal_response(
        conn: &Connection,
        request_path: &str,
    ) -> anyhow::Result<HashMap<String, OwnedVariant>> {
        let req_proxy = zbus::Proxy::new(conn, PORTAL_DEST, request_path, REQUEST_IFACE).await?;
        let mut stream = req_proxy.receive_signal("Response").await?;
        let msg = stream
            .next()
            .await
            .ok_or_else(|| anyhow::anyhow!("portal request stream ended without response"))?;
        let (code, results): (u32, HashMap<String, OwnedVariant>) = msg.body().deserialize()?;
        if code != 0 {
            anyhow::bail!("portal request cancelled or rejected (code {code})");
        }
        Ok(results)
    }

    pub async fn open_screencast_session(_fps: u32) -> anyhow::Result<PortalScreencastSession> {
        let conn = Connection::session().await?;
        let unique_name = conn
            .unique_name()
            .ok_or_else(|| anyhow::anyhow!("missing D-Bus unique name"))?
            .to_string();

        let screencast =
            zbus::Proxy::new(&conn, PORTAL_DEST, PORTAL_PATH, SCREENCAST_IFACE).await?;

        // 1. CreateSession
        let create_token = next_token("create");
        let session_token = next_token("session");
        let create_req_path = request_object_path(&unique_name, &create_token);
        let create_fut = wait_for_portal_response(&conn, &create_req_path);
        let mut create_opts: HashMap<&str, Variant<'_>> = HashMap::new();
        create_opts.insert("handle_token", Variant::from(create_token.as_str()));
        create_opts.insert("session_handle_token", Variant::from(session_token.as_str()));
        let _req_handle: OwnedObjectPath =
            screencast.call("CreateSession", &(create_opts,)).await?;
        let create_res = create_fut.await?;
        let session_handle_str: String = create_res
            .get("session_handle")
            .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
            .ok_or_else(|| anyhow::anyhow!("portal CreateSession missing session_handle"))?;
        let session_path = OwnedObjectPath::try_from(session_handle_str)?;

        // 2. SelectSources (Monitor = 1, CursorMode Hidden = 1, PersistMode = 2)
        let select_token = next_token("select");
        let select_req_path = request_object_path(&unique_name, &select_token);
        let select_fut = wait_for_portal_response(&conn, &select_req_path);
        let saved_restore = load_restore_token();
        let mut select_opts: HashMap<&str, Variant<'_>> = HashMap::new();
        select_opts.insert("handle_token", Variant::from(select_token.as_str()));
        select_opts.insert("types", Variant::from(1u32));
        select_opts.insert("multiple", Variant::from(true));
        select_opts.insert("cursor_mode", Variant::from(1u32));
        select_opts.insert("persist_mode", Variant::from(2u32));
        if let Some(ref tok) = saved_restore {
            select_opts.insert("restore_token", Variant::from(tok.as_str()));
        }
        let _req_handle: OwnedObjectPath = screencast
            .call("SelectSources", &(&session_path, select_opts))
            .await?;
        let _ = select_fut.await?;

        // 3. Start
        let start_token = next_token("start");
        let start_req_path = request_object_path(&unique_name, &start_token);
        let start_fut = wait_for_portal_response(&conn, &start_req_path);
        let mut start_opts: HashMap<&str, Variant<'_>> = HashMap::new();
        start_opts.insert("handle_token", Variant::from(start_token.as_str()));
        let _req_handle: OwnedObjectPath = screencast
            .call("Start", &(&session_path, "", start_opts))
            .await?;
        let start_res = start_fut.await?;

        let mut restore_token_saved = false;
        if let Some(new_token) = start_res
            .get("restore_token")
            .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
            && save_restore_token(&new_token).is_ok()
        {
            restore_token_saved = true;
        }

        let stream_node_ids: Vec<u32> = start_res
            .get("streams")
            .and_then(|v| {
                Vec::<(u32, HashMap<String, OwnedVariant>)>::try_from(v.try_clone().ok()?).ok()
            })
            .map(|streams| streams.into_iter().map(|(node_id, _)| node_id).collect())
            .unwrap_or_default();

        // 4. OpenPipeWireRemote
        let empty_opts: HashMap<&str, Variant<'_>> = HashMap::new();
        let pipewire_fd: OwnedFd = screencast
            .call("OpenPipeWireRemote", &(&session_path, empty_opts))
            .await?;

        Ok(PortalScreencastSession {
            _conn: conn,
            _pipewire_fd: pipewire_fd,
            stream_node_ids,
            restore_token_saved,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x11_and_gnome_never_enable_live_capture_and_emit_honest_fallback() {
        for cap in [
            LinuxCaptureCapability::X11,
            LinuxCaptureCapability::GnomeWayland,
        ] {
            let mut ctrl = LinuxBackdropCapture::new(cap, None);
            ctrl.set_wallpaper_state(true, true);
            ctrl.set_live_capture(true, 20, false);

            let decision = ctrl.evaluate_policy();
            assert!(!decision.can_run_live_capture);
            assert!(matches!(
                decision.status,
                BackdropStatus::FallbackToWallpaper(_)
            ));

            let mut events = Vec::new();
            ctrl.drain_events(&mut events);
            assert!(events.iter().any(|e| matches!(
                e,
                OverlayEvent::BackdropStatusChanged(BackdropStatus::FallbackToWallpaper(_))
            )));
        }
    }

    #[test]
    fn kde_forbids_live_capture_when_show_in_screenshots_is_true() {
        let mut ctrl = LinuxBackdropCapture::new(LinuxCaptureCapability::KdeWayland, None);
        ctrl.set_kwin_exclusion_confirmed(true);
        ctrl.set_wallpaper_state(true, true);
        ctrl.set_live_capture(true, 20, true);

        let decision = ctrl.evaluate_policy();
        assert!(!decision.can_run_live_capture);
        assert!(matches!(
            decision.status,
            BackdropStatus::FallbackToWallpaper(ref s) if s.contains("screenshots")
        ));

        // Without wallpaper, falls back to procedural with the same anti-feedback-loop reason.
        ctrl.set_wallpaper_state(true, false);
        let decision_no_wp = ctrl.evaluate_policy();
        assert!(!decision_no_wp.can_run_live_capture);
        assert!(matches!(
            decision_no_wp.status,
            BackdropStatus::FallbackToProcedural(ref s) if s.contains("screenshots")
        ));
    }

    #[test]
    fn kde_without_pipewire_feature_emits_clear_fallback() {
        let mut ctrl = LinuxBackdropCapture::new(LinuxCaptureCapability::KdeWayland, None);
        ctrl.set_kwin_exclusion_confirmed(true);
        ctrl.set_wallpaper_state(true, true);
        ctrl.set_live_capture(true, 20, false);

        let decision = ctrl.evaluate_policy();
        if cfg!(feature = "pipewire-capture") {
            assert!(decision.can_run_live_capture);
            assert_eq!(decision.status, BackdropStatus::LiveCaptureActive);
        } else {
            assert!(!decision.can_run_live_capture);
            assert!(matches!(
                decision.status,
                BackdropStatus::FallbackToWallpaper(ref s) if s.contains("pipewire-capture")
            ));
        }
    }
}
