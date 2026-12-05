//! Linux Tier 3 opt-in live screen backdrop capture controller with strict anti-feedback-loop
//! enforcement and XDG Desktop Portal `org.freedesktop.portal.ScreenCast` + runtime-loaded
//! PipeWire (`libpipewire-0.3.so.0`) integration behind the `pipewire-capture` Cargo feature
//! (enabled by default).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(feature = "pipewire-capture")]
use std::sync::mpsc;

use de_core::types::{BackdropImage, BackdropStatus, MonitorInfo};
use directories::BaseDirs;
use tokio::runtime::Runtime;

pub use crate::windows::backdrop::{LiveCapturePolicyDecision, evaluate_live_capture_policy};
use crate::OverlayEvent;

#[cfg(feature = "pipewire-capture")]
use super::pipewire_capture::{PipeWireReceiver, PipeWireStreamTarget, is_pipewire_available};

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

/// Metadata for a single monitor stream returned by `org.freedesktop.portal.ScreenCast.Start`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortalStreamDescriptor {
    pub node_id: u32,
    pub position: Option<(i32, i32)>,
    pub size: Option<(i32, i32)>,
}

/// Maps XDG ScreenCast portal streams to `MonitorInfo.id` values by position, size, or order.
pub fn map_streams_to_monitors(
    streams: &[PortalStreamDescriptor],
    monitors: &[MonitorInfo],
) -> Vec<(u32, u64)> {
    if streams.is_empty() || monitors.is_empty() {
        return Vec::new();
    }

    let mut assigned = vec![false; monitors.len()];
    let mut out = Vec::with_capacity(streams.len());

    for stream in streams {
        let mut chosen: Option<usize> = None;

        // 1. Exact position match (logical or physical coordinates).
        if let Some((px, py)) = stream.position {
            chosen = monitors.iter().enumerate().find_map(|(idx, m)| {
                if assigned[idx] {
                    return None;
                }
                let scale = f64::from(m.scale_factor.max(0.5));
                let lx = (f64::from(m.x) / scale).round() as i32;
                let ly = (f64::from(m.y) / scale).round() as i32;
                if (m.x == px && m.y == py) || (lx == px && ly == py) {
                    Some(idx)
                } else {
                    None
                }
            });
        }

        // 2. Dimensions match (logical or physical size).
        if chosen.is_none()
            && let Some((sw, sh)) = stream.size
            && sw > 0
            && sh > 0
        {
            chosen = monitors.iter().enumerate().find_map(|(idx, m)| {
                if assigned[idx] {
                    return None;
                }
                let scale = f64::from(m.scale_factor.max(0.5));
                let lw = (f64::from(m.width) / scale).round() as i32;
                let lh = (f64::from(m.height) / scale).round() as i32;
                if (m.width as i32 == sw && m.height as i32 == sh) || (lw == sw && lh == sh) {
                    Some(idx)
                } else {
                    None
                }
            });
        }

        // 3. Fallback: first unassigned monitor (or monitor 0 if all assigned).
        if chosen.is_none() {
            chosen = assigned.iter().position(|&used| !used).or(Some(0));
        }

        if let Some(idx) = chosen {
            assigned[idx] = true;
            out.push((stream.node_id, monitors[idx].id));
        }
    }

    out
}

/// Controller for Tier 3 live screen backdrop capture on Linux overlay backends.
///
/// Enforces the anti-feedback-loop policy before any portal session is created and emits
/// deduplicated `OverlayEvent::BackdropStatusChanged` and `OverlayEvent::LiveBackdropUpdated`
/// updates.
pub struct LinuxBackdropCapture {
    capability: LinuxCaptureCapability,
    requested: bool,
    fps_atomic: Arc<AtomicU32>,
    paused_flag: Arc<AtomicBool>,
    includes_overlay: Arc<AtomicBool>,
    show_in_screenshots: bool,
    kwin_exclusion_confirmed: bool,
    has_wallpaper: bool,
    wallpaper_initialized: bool,
    monitors: Arc<Mutex<Vec<MonitorInfo>>>,
    latest_frames: Arc<Mutex<HashMap<u64, BackdropImage>>>,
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
            fps_atomic: Arc::new(AtomicU32::new(20)),
            paused_flag: Arc::new(AtomicBool::new(false)),
            includes_overlay: Arc::new(AtomicBool::new(true)),
            show_in_screenshots: false,
            kwin_exclusion_confirmed: false,
            has_wallpaper: false,
            wallpaper_initialized: false,
            monitors: Arc::new(Mutex::new(Vec::new())),
            latest_frames: Arc::new(Mutex::new(HashMap::new())),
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

    /// Updates whether effects are currently paused (fullscreen app, lock screen, or user pause)
    /// so PipeWire skips frame downscaling work while paused.
    pub fn set_paused(&self, paused: bool) {
        self.paused_flag.store(paused, Ordering::Relaxed);
    }

    /// Updates the known monitor layout so portal streams map to exact `MonitorInfo.id` values.
    pub fn set_monitors(&mut self, monitors: Vec<MonitorInfo>) {
        if let Ok(mut guard) = self.monitors.lock() {
            *guard = monitors;
        }
    }

    /// Updates opt-in live capture settings from the daemon/config.
    pub fn set_live_capture(&mut self, enabled: bool, fps: u32, show_in_screenshots: bool) {
        self.requested = enabled;
        self.fps_atomic
            .store(fps.clamp(5, 60), Ordering::Relaxed);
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

    /// Returns `true` when live capture frames may include our own overlay (e.g. KDE Plasma
    /// < 6.6 without `excludeFromCapture`, GNOME Wayland, or when the user enables screenshots)
    /// and therefore require the GPU anti-feedback clean-backdrop filter pass.
    pub fn stream_includes_overlay(&self) -> bool {
        match self.capability {
            LinuxCaptureCapability::KdeWayland => {
                !self.kwin_exclusion_confirmed || self.show_in_screenshots
            }
            LinuxCaptureCapability::GnomeWayland | LinuxCaptureCapability::X11 => true,
        }
    }

    /// Evaluates the current live-capture policy decision without mutating capture state.
    pub fn evaluate_policy(&self) -> LiveCapturePolicyDecision {
        let (backend_supports_live, reason) = match self.capability {
            LinuxCaptureCapability::X11 => (
                false,
                "X11 does not provide an XDG ScreenCast PipeWire live backdrop stream",
            ),
            LinuxCaptureCapability::KdeWayland | LinuxCaptureCapability::GnomeWayland => {
                #[cfg(not(feature = "pipewire-capture"))]
                {
                    (
                        false,
                        "Live capture requires building with pipewire-capture feature",
                    )
                }
                #[cfg(feature = "pipewire-capture")]
                {
                    if !is_pipewire_available() {
                        (
                            false,
                            "PipeWire runtime library (libpipewire-0.3.so.0) not found",
                        )
                    } else {
                        (true, "")
                    }
                }
            }
        };

        evaluate_live_capture_policy(
            self.requested,
            self.show_in_screenshots,
            backend_supports_live,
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
        if let Ok(mut guard) = self.latest_frames.lock()
            && !guard.is_empty()
        {
            for (monitor_id, image) in guard.drain() {
                events.push(OverlayEvent::LiveBackdropUpdated { monitor_id, image });
            }
        }
    }

    fn reconcile(&mut self) {
        self.includes_overlay
            .store(self.stream_includes_overlay(), Ordering::Relaxed);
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
        let fps_atomic = Arc::clone(&self.fps_atomic);
        let paused_flag = Arc::clone(&self.paused_flag);
        let includes_overlay = Arc::clone(&self.includes_overlay);
        let monitors = Arc::clone(&self.monitors);
        let latest_frames = Arc::clone(&self.latest_frames);

        let handle = runtime.spawn(async move {
            let emit_fallback = |reason: String| {
                let fallback = if has_wallpaper {
                    BackdropStatus::FallbackToWallpaper(reason)
                } else {
                    BackdropStatus::FallbackToProcedural(reason)
                };
                let _ = tx.send(PortalCaptureMsg::Status(fallback));
            };

            let session = match portal_screencast::open_screencast_session().await {
                Ok(s) => s,
                Err(err) => {
                    tracing::warn!(%err, "XDG ScreenCast portal capture unavailable");
                    emit_fallback(format!("ScreenCast portal unavailable: {err}"));
                    return;
                }
            };

            let mon_snapshot = monitors.lock().map(|g| g.clone()).unwrap_or_default();
            let mapped = map_streams_to_monitors(&session.streams, &mon_snapshot);
            let targets: Vec<PipeWireStreamTarget> = mapped
                .into_iter()
                .map(|(node_id, monitor_id)| PipeWireStreamTarget {
                    node_id,
                    monitor_id,
                })
                .collect();

            tracing::info!(
                streams = session.streams.len(),
                mapped_targets = targets.len(),
                restored = session.restore_token_saved,
                "XDG ScreenCast portal session established; connecting PipeWire receiver"
            );

            let pw_fd: std::os::fd::OwnedFd = session.pipewire_fd.into();
            let receiver = match PipeWireReceiver::start(
                pw_fd,
                &targets,
                fps_atomic,
                paused_flag,
                includes_overlay,
                latest_frames,
            ) {
                Ok(r) => r,
                Err(err) => {
                    tracing::warn!(%err, "PipeWire live backdrop stream failed to start");
                    emit_fallback(format!("PipeWire live capture error: {err}"));
                    return;
                }
            };

            let _ = tx.send(PortalCaptureMsg::Status(BackdropStatus::LiveCaptureActive));

            // Keep both the portal D-Bus connection and the PipeWire thread loop alive until
            // this task is aborted on disable/shutdown.
            let _keep_alive = (session.conn, receiver);
            std::future::pending::<()>().await;
        });
        self.active_task = Some(handle);
    }

    #[cfg(feature = "pipewire-capture")]
    fn stop_portal_capture(&mut self) {
        if let Some(handle) = self.active_task.take() {
            handle.abort();
        }
        if let Ok(mut guard) = self.latest_frames.lock() {
            guard.clear();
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
    use zbus::proxy::SignalStream;
    use zbus::{Connection, OwnedFd, OwnedObjectPath, OwnedVariant, Variant};

    use super::{PortalStreamDescriptor, load_restore_token, save_restore_token};

    const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
    const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
    const SCREENCAST_IFACE: &str = "org.freedesktop.portal.ScreenCast";
    const REQUEST_IFACE: &str = "org.freedesktop.portal.Request";

    static TOKEN_COUNTER: AtomicU64 = AtomicU64::new(1);

    pub struct PortalScreencastSession {
        pub conn: Connection,
        pub pipewire_fd: OwnedFd,
        pub streams: Vec<PortalStreamDescriptor>,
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

    /// Subscribes to the portal `Response` signal BEFORE the D-Bus method call is dispatched,
    /// eliminating the race where fast responses (`CreateSession` / `SelectSources`) arrive
    /// before the match rule is registered.
    async fn subscribe_portal_response(
        conn: &Connection,
        request_path: &str,
    ) -> anyhow::Result<SignalStream<'static>> {
        let req_proxy =
            zbus::Proxy::new(conn, PORTAL_DEST, request_path.to_string(), REQUEST_IFACE).await?;
        let stream = req_proxy.receive_signal("Response").await?;
        Ok(stream)
    }

    async fn read_portal_response(
        stream: &mut SignalStream<'static>,
    ) -> anyhow::Result<HashMap<String, OwnedVariant>> {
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

    fn extract_i32_pair(map: &HashMap<String, OwnedVariant>, key: &str) -> Option<(i32, i32)> {
        let val = map.get(key)?.try_clone().ok()?;
        <(i32, i32)>::try_from(val).ok()
    }

    pub async fn open_screencast_session() -> anyhow::Result<PortalScreencastSession> {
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
        let mut create_stream = subscribe_portal_response(&conn, &create_req_path).await?;
        let mut create_opts: HashMap<&str, Variant<'_>> = HashMap::new();
        create_opts.insert("handle_token", Variant::from(create_token.as_str()));
        create_opts.insert("session_handle_token", Variant::from(session_token.as_str()));
        let _req_handle: OwnedObjectPath =
            screencast.call("CreateSession", &(create_opts,)).await?;
        let create_res = read_portal_response(&mut create_stream).await?;
        let session_handle_str: String = create_res
            .get("session_handle")
            .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
            .ok_or_else(|| anyhow::anyhow!("portal CreateSession missing session_handle"))?;
        let session_path = OwnedObjectPath::try_from(session_handle_str)?;

        // 2. SelectSources (Monitor = 1, CursorMode Hidden = 1, PersistMode = 2)
        let select_token = next_token("select");
        let select_req_path = request_object_path(&unique_name, &select_token);
        let mut select_stream = subscribe_portal_response(&conn, &select_req_path).await?;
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
        let _ = read_portal_response(&mut select_stream).await?;

        // 3. Start
        let start_token = next_token("start");
        let start_req_path = request_object_path(&unique_name, &start_token);
        let mut start_stream = subscribe_portal_response(&conn, &start_req_path).await?;
        let mut start_opts: HashMap<&str, Variant<'_>> = HashMap::new();
        start_opts.insert("handle_token", Variant::from(start_token.as_str()));
        let _req_handle: OwnedObjectPath = screencast
            .call("Start", &(&session_path, "", start_opts))
            .await?;
        let start_res = read_portal_response(&mut start_stream).await?;

        let mut restore_token_saved = false;
        if let Some(new_token) = start_res
            .get("restore_token")
            .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
            && save_restore_token(&new_token).is_ok()
        {
            restore_token_saved = true;
        }

        let streams: Vec<PortalStreamDescriptor> = start_res
            .get("streams")
            .and_then(|v| {
                Vec::<(u32, HashMap<String, OwnedVariant>)>::try_from(v.try_clone().ok()?).ok()
            })
            .map(|raw_streams| {
                raw_streams
                    .into_iter()
                    .map(|(node_id, props)| PortalStreamDescriptor {
                        node_id,
                        position: extract_i32_pair(&props, "position"),
                        size: extract_i32_pair(&props, "size"),
                    })
                    .collect()
            })
            .unwrap_or_default();

        if streams.is_empty() {
            anyhow::bail!("portal Start returned no streams");
        }

        // 4. OpenPipeWireRemote
        let empty_opts: HashMap<&str, Variant<'_>> = HashMap::new();
        let pipewire_fd: OwnedFd = screencast
            .call("OpenPipeWireRemote", &(&session_path, empty_opts))
            .await?;

        Ok(PortalScreencastSession {
            conn,
            pipewire_fd,
            streams,
            restore_token_saved,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_monitor(id: u64, x: i32, y: i32, width: u32, height: u32) -> MonitorInfo {
        MonitorInfo {
            id,
            name: format!("MON-{id}"),
            x,
            y,
            width,
            height,
            scale_factor: 1.0,
            refresh_hz: 60.0,
        }
    }

    #[test]
    fn x11_emits_honest_fallback_while_wayland_uses_pipewire_with_anti_feedback_flag() {
        let mut x11 = LinuxBackdropCapture::new(LinuxCaptureCapability::X11, None);
        x11.set_wallpaper_state(true, true);
        x11.set_live_capture(true, 20, false);
        let decision = x11.evaluate_policy();
        assert!(!decision.can_run_live_capture);
        assert!(matches!(
            decision.status,
            BackdropStatus::FallbackToWallpaper(_)
        ));
        let mut events = Vec::new();
        x11.drain_events(&mut events);
        assert!(events.iter().any(|e| matches!(
            e,
            OverlayEvent::BackdropStatusChanged(BackdropStatus::FallbackToWallpaper(_))
        )));

        // GNOME Wayland allows PipeWire live capture and flags includes_overlay = true for GPU filtering.
        let mut gnome = LinuxBackdropCapture::new(LinuxCaptureCapability::GnomeWayland, None);
        gnome.set_wallpaper_state(true, true);
        gnome.set_live_capture(true, 20, false);
        assert!(gnome.stream_includes_overlay());
        #[cfg(feature = "pipewire-capture")]
        if is_pipewire_available() {
            assert!(gnome.evaluate_policy().can_run_live_capture);
        }
    }

    #[test]
    fn kde_allows_live_capture_with_or_without_kwin_exclusion_and_tracks_includes_overlay() {
        let mut ctrl = LinuxBackdropCapture::new(LinuxCaptureCapability::KdeWayland, None);
        ctrl.set_wallpaper_state(true, true);
        ctrl.set_live_capture(true, 20, false);

        // Plasma < 6.6 (no excludeFromCapture): still allows live capture with GPU anti-feedback filter.
        assert!(ctrl.stream_includes_overlay());
        #[cfg(feature = "pipewire-capture")]
        if is_pipewire_available() {
            assert!(ctrl.evaluate_policy().can_run_live_capture);
        }

        // Plasma 6.6+ (excludeFromCapture confirmed, hidden from screenshots): clean direct capture!
        ctrl.set_kwin_exclusion_confirmed(true);
        assert!(!ctrl.stream_includes_overlay());

        // User enables "Show in screenshots" on Plasma 6.6+: live capture stays active using GPU filter!
        ctrl.set_show_in_screenshots(true);
        assert!(ctrl.stream_includes_overlay());
        #[cfg(feature = "pipewire-capture")]
        if is_pipewire_available() {
            assert!(ctrl.evaluate_policy().can_run_live_capture);
        }
    }

    #[test]
    fn kde_policy_reflects_pipewire_availability() {
        let mut ctrl = LinuxBackdropCapture::new(LinuxCaptureCapability::KdeWayland, None);
        ctrl.set_kwin_exclusion_confirmed(true);
        ctrl.set_wallpaper_state(true, true);
        ctrl.set_live_capture(true, 20, false);

        let decision = ctrl.evaluate_policy();
        #[cfg(feature = "pipewire-capture")]
        {
            if is_pipewire_available() {
                assert!(decision.can_run_live_capture);
                assert_eq!(decision.status, BackdropStatus::LiveCaptureActive);
            } else {
                assert!(!decision.can_run_live_capture);
                assert!(matches!(
                    decision.status,
                    BackdropStatus::FallbackToWallpaper(_)
                ));
            }
        }
        #[cfg(not(feature = "pipewire-capture"))]
        {
            assert!(!decision.can_run_live_capture);
            assert!(matches!(
                decision.status,
                BackdropStatus::FallbackToWallpaper(ref s) if s.contains("pipewire-capture")
            ));
        }
    }

    #[test]
    fn map_streams_matches_by_position_then_size_then_order() {
        let monitors = vec![
            test_monitor(10, 0, 0, 1920, 1080),
            test_monitor(20, 1920, 0, 2560, 1440),
        ];
        let streams = vec![
            PortalStreamDescriptor {
                node_id: 102,
                position: Some((1920, 0)),
                size: Some((2560, 1440)),
            },
            PortalStreamDescriptor {
                node_id: 101,
                position: Some((0, 0)),
                size: Some((1920, 1080)),
            },
        ];
        let mapped = map_streams_to_monitors(&streams, &monitors);
        assert_eq!(mapped, vec![(102, 20), (101, 10)]);
    }
}
