//! Linux GNOME Wayland overlay backend (`xdg_toplevel` + empty `wl_region` + bundled ESM extension).
//!
//! Because GNOME Mutter does not implement `zwlr_layer_shell_v1`, this backend:
//! 1. Ensures the embedded GNOME Shell extension (`desktopeffects@desktopeffects.org`) is
//!    installed and enabled, notifying the user once if a re-login is needed.
//! 2. Creates one `xdg_toplevel` window per `wl_output` with `app_id = "org.desktopeffects.overlay"`,
//!    `title = "desktopeffects-overlay-<monitor>"`, and an empty `wl_region` input mask.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc;

use de_core::config::SceneConfig;
use de_core::presets::PresetKind;
use de_core::types::{GnomeExtensionStatus, Language, MonitorInfo, SessionBackend};
use directories::BaseDirs;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::xdg::XdgShell;
use smithay_client_toolkit::shell::xdg::window::{
    Window, WindowConfigure, WindowDecorations, WindowHandler,
};
use smithay_client_toolkit::{delegate_dispatch2, delegate_registry, registry_handlers};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;

use super::backdrop_capture::{LinuxBackdropCapture, LinuxCaptureCapability};
use super::gnome_bridge::{GnomeBridgeHandle, GnomeBridgeUpdate};
use super::services::LinuxServices;
use super::wayland_common::{
    attach_empty_input_region, monitor_info_from_output, pump_wayland_queue,
    wayland_surface_handles,
};
use crate::{OverlayBackend, OverlayEvent, OverlayTarget, PlatformError};

const EXTENSION_UUID: &str = "desktopeffects@desktopeffects.org";
const OVERLAY_APP_ID: &str = "org.desktopeffects.overlay";
const EXTENSION_METADATA: &str = include_str!("gnome_extension/metadata.json");
const EXTENSION_JS: &str = include_str!("gnome_extension/extension.js");

struct GnomeMonitorWindow {
    monitor: MonitorInfo,
    output: wl_output::WlOutput,
    window: Window,
    viewport: Option<WpViewport>,
    fractional_scale: Option<WpFractionalScaleV1>,
    logical_width: u32,
    logical_height: u32,
    scale_120: Option<u32>,
    configured: bool,
}

struct GnomeWaylandState {
    conn: Connection,
    qh: QueueHandle<Self>,
    registry_state: RegistryState,
    output_state: OutputState,
    compositor_state: CompositorState,
    xdg_shell: XdgShell,
    fractional_scale_manager: Option<WpFractionalScaleManagerV1>,
    viewporter: Option<WpViewporter>,
    windows: HashMap<u64, GnomeMonitorWindow>,
    pending_destroy: HashMap<u64, GnomeMonitorWindow>,
    events: Vec<OverlayEvent>,
}

impl GnomeWaylandState {
    fn create_window_for_output(&mut self, output: &wl_output::WlOutput) {
        let Some(info) = self.output_state.info(output) else {
            return;
        };
        let monitor_id = u64::from(info.id);
        if self.windows.contains_key(&monitor_id) {
            return;
        }

        let monitor = monitor_info_from_output(&info, self.windows.len());
        let wl_surface = self.compositor_state.create_surface(&self.qh);

        let viewport = self
            .viewporter
            .as_ref()
            .map(|vp| vp.get_viewport(&wl_surface, &self.qh, ()));
        let fractional_scale = self
            .fractional_scale_manager
            .as_ref()
            .map(|fs| fs.get_fractional_scale(&wl_surface, &self.qh, monitor_id));

        let window = self
            .xdg_shell
            .create_window(wl_surface, WindowDecorations::None, &self.qh);
        window.set_app_id(OVERLAY_APP_ID);
        window.set_title(format!("desktopeffects-overlay-{}", monitor.name));

        if let Err(err) = attach_empty_input_region(&self.compositor_state, window.wl_surface()) {
            tracing::warn!(?err, "Failed to attach empty wl_region on GNOME overlay");
        }
        window.commit();

        let (lw, lh) = info.logical_size.unwrap_or((
            (monitor.width as f32 / monitor.scale_factor).round() as i32,
            (monitor.height as f32 / monitor.scale_factor).round() as i32,
        ));

        self.windows.insert(
            monitor_id,
            GnomeMonitorWindow {
                monitor,
                output: output.clone(),
                window,
                viewport,
                fractional_scale,
                logical_width: lw.max(1) as u32,
                logical_height: lh.max(1) as u32,
                scale_120: None,
                configured: false,
            },
        );
    }

    fn apply_scale_and_size(&mut self, monitor_id: u64) {
        let Some(entry) = self.windows.get_mut(&monitor_id) else {
            return;
        };
        let scale = entry
            .scale_120
            .map(|s| s as f32 / 120.0)
            .unwrap_or(entry.monitor.scale_factor)
            .max(0.25);

        let phys_w = ((entry.logical_width as f32) * scale).round().max(1.0) as u32;
        let phys_h = ((entry.logical_height as f32) * scale).round().max(1.0) as u32;

        if let Some(viewport) = &entry.viewport {
            viewport.set_destination(entry.logical_width as i32, entry.logical_height as i32);
        } else {
            let int_scale = scale.round().max(1.0) as u32;
            let _ = entry.window.set_buffer_scale(int_scale);
        }

        let size_changed = entry.monitor.width != phys_w
            || entry.monitor.height != phys_h
            || (entry.monitor.scale_factor - scale).abs() > 0.001;

        entry.monitor.width = phys_w;
        entry.monitor.height = phys_h;
        entry.monitor.scale_factor = scale;

        let _ = attach_empty_input_region(&self.compositor_state, entry.window.wl_surface());
        entry.window.commit();

        if entry.configured && size_changed {
            self.events.push(OverlayEvent::SurfaceResized {
                monitor_id,
                width: phys_w,
                height: phys_h,
                scale_factor: scale,
            });
        }
    }

    fn target_for(
        conn: &Connection,
        entry: &GnomeMonitorWindow,
    ) -> Result<OverlayTarget, PlatformError> {
        let (display_handle, window_handle) =
            wayland_surface_handles(conn, entry.window.wl_surface())?;
        Ok(OverlayTarget {
            monitor: entry.monitor.clone(),
            display_handle,
            window_handle,
        })
    }
}

/// GNOME Wayland overlay backend (`xdg_toplevel` + auto-installed GNOME Shell extension).
pub struct GnomeWaylandOverlayBackend {
    conn: Connection,
    event_queue: EventQueue<GnomeWaylandState>,
    state: GnomeWaylandState,
    extension_status: GnomeExtensionStatus,
    services: LinuxServices,
    gnome_rx: mpsc::Receiver<GnomeBridgeUpdate>,
    gnome_bridge: Option<GnomeBridgeHandle>,
    backdrop_capture: LinuxBackdropCapture,
}

impl GnomeWaylandOverlayBackend {
    /// Installs/verifies the bundled GNOME Shell extension, then creates per-monitor `xdg_toplevel` overlays.
    pub fn connect(initial_preset: PresetKind, language: Language) -> Result<Self, PlatformError> {
        let extension_status = ensure_gnome_extension_installed(language);
        tracing::info!(?extension_status, "GNOME Shell extension check complete");

        let conn = Connection::connect_to_env().map_err(|e| {
            PlatformError::InitFailed(format!("failed to connect to GNOME Wayland display: {e}"))
        })?;

        let (globals, mut event_queue) = registry_queue_init::<GnomeWaylandState>(&conn)
            .map_err(|e| PlatformError::InitFailed(format!("Wayland registry init failed: {e}")))?;
        let qh = event_queue.handle();

        let registry_state = RegistryState::new(&globals);
        let output_state = OutputState::new(&globals, &qh);
        let compositor_state = CompositorState::bind(&globals, &qh)
            .map_err(|e| PlatformError::InitFailed(format!("wl_compositor bind failed: {e}")))?;
        let xdg_shell = XdgShell::bind(&globals, &qh)
            .map_err(|e| PlatformError::InitFailed(format!("xdg_wm_base bind failed: {e}")))?;
        let fractional_scale_manager = globals.bind(&qh, 1..=1, FractionalManagerData).ok();
        let viewporter = globals.bind(&qh, 1..=1, ViewporterData).ok();

        let mut state = GnomeWaylandState {
            conn: conn.clone(),
            qh,
            registry_state,
            output_state,
            compositor_state,
            xdg_shell,
            fractional_scale_manager,
            viewporter,
            windows: HashMap::new(),
            pending_destroy: HashMap::new(),
            events: Vec::new(),
        };

        event_queue.roundtrip(&mut state).map_err(|e| {
            PlatformError::InitFailed(format!("Wayland output roundtrip failed: {e}"))
        })?;

        let outputs: Vec<_> = state.output_state.outputs().collect();
        for output in &outputs {
            state.create_window_for_output(output);
        }

        event_queue.roundtrip(&mut state).map_err(|e| {
            PlatformError::InitFailed(format!("Wayland configure roundtrip failed: {e}"))
        })?;

        state.events.clear();

        tracing::info!(
            windows = state.windows.len(),
            "Initialized GNOME Wayland xdg_toplevel overlays"
        );

        let services = LinuxServices::start(initial_preset, language)?;
        let mut backdrop_capture = LinuxBackdropCapture::new(
            LinuxCaptureCapability::GnomeWayland,
            Some(services.runtime().clone()),
        );
        let initial_monitors: Vec<MonitorInfo> = state
            .windows
            .values()
            .filter(|entry| entry.configured)
            .map(|entry| entry.monitor.clone())
            .collect();
        backdrop_capture.set_monitors(initial_monitors);
        let (gnome_tx, gnome_rx) = mpsc::channel();
        let gnome_bridge = match GnomeBridgeHandle::start(services.runtime(), gnome_tx, language) {
            Ok(bridge) => Some(bridge),
            Err(err) => {
                tracing::warn!(
                    ?err,
                    "GnomeBridge failed to start; window/cursor tracking disabled"
                );
                None
            }
        };

        Ok(Self {
            conn,
            event_queue,
            state,
            extension_status,
            services,
            gnome_rx,
            gnome_bridge,
            backdrop_capture,
        })
    }
}

impl OverlayBackend for GnomeWaylandOverlayBackend {
    fn backend_kind(&self) -> SessionBackend {
        SessionBackend::GnomeWayland
    }

    fn gnome_extension_status(&self) -> GnomeExtensionStatus {
        self.extension_status.clone()
    }

    fn overlay_targets(&self) -> Vec<OverlayTarget> {
        self.state
            .windows
            .values()
            .filter(|entry| entry.configured)
            .filter_map(|entry| GnomeWaylandState::target_for(&self.conn, entry).ok())
            .collect()
    }

    fn pump_events(&mut self) -> Result<Vec<OverlayEvent>, PlatformError> {
        pump_wayland_queue(&self.conn, &mut self.event_queue, &mut self.state)?;
        let mut events = std::mem::take(&mut self.state.events);
        while let Ok(update) = self.gnome_rx.try_recv() {
            match update {
                GnomeBridgeUpdate::State { windows, cursor } => {
                    events.push(OverlayEvent::WindowsUpdated(windows));
                    events.push(OverlayEvent::CursorUpdated(cursor));
                }
                GnomeBridgeUpdate::PickupSnowball => {
                    events.push(OverlayEvent::PickupSnowball);
                }
                GnomeBridgeUpdate::ReleaseSnowball => {
                    events.push(OverlayEvent::ReleaseSnowball);
                }
                GnomeBridgeUpdate::ClickEffect { x, y } => {
                    events.push(OverlayEvent::LeftClick { x, y });
                }
                GnomeBridgeUpdate::Command(cmd) => {
                    events.push(OverlayEvent::TrayCommand(cmd));
                }
            }
        }
        let monitors_changed = events.iter().any(|e| {
            matches!(
                e,
                OverlayEvent::SurfaceReady(_)
                    | OverlayEvent::SurfaceResized { .. }
                    | OverlayEvent::SurfaceRemoved { .. }
            )
        });
        if monitors_changed {
            let monitors: Vec<MonitorInfo> = self
                .state
                .windows
                .values()
                .filter(|entry| entry.configured)
                .map(|entry| entry.monitor.clone())
                .collect();
            self.backdrop_capture.set_monitors(monitors);
        }
        self.services.drain_events(&mut events);
        let (wp_init, has_wp) = self.services.wallpaper_state();
        self.backdrop_capture.set_wallpaper_state(wp_init, has_wp);
        self.backdrop_capture.drain_events(&mut events);
        Ok(events)
    }

    fn sync_tray_state(&self, paused: bool, preset: PresetKind) {
        self.backdrop_capture.set_paused(paused);
        self.services.sync_tray(paused, preset);
    }

    fn sync_tray_scene(&self, scene: &SceneConfig) {
        self.services.sync_tray_scene(scene);
    }

    fn sync_tray_effects(&self, garland: bool, sound: bool) {
        self.services.sync_tray_effects(garland, sound);
    }

    fn sync_tray_language(&mut self, language: Language) {
        self.services.sync_tray_language(language);
        if let Some(bridge) = &self.gnome_bridge {
            bridge.set_language(language);
        }
    }

    fn set_show_in_screenshots(&mut self, show: bool) {
        self.backdrop_capture.set_show_in_screenshots(show);
    }

    fn set_live_capture(&mut self, enabled: bool, fps: u32, show_in_screenshots: bool) {
        self.backdrop_capture
            .set_live_capture(enabled, fps, show_in_screenshots);
    }

    fn ack_surface_destroyed(&mut self, monitor_id: u64) {
        if let Some(win) = self.state.pending_destroy.remove(&monitor_id) {
            if let Some(fs) = win.fractional_scale {
                fs.destroy();
            }
            if let Some(vp) = win.viewport {
                vp.destroy();
            }
            drop(win.window);
            let _ = self.conn.flush();
        }
    }
}

/// Ensures the embedded GNOME Shell extension is installed and enabled.
/// Emits a one-time notification if installed for the first time in an active Wayland session.
pub fn ensure_gnome_extension_installed(language: Language) -> GnomeExtensionStatus {
    let system_dir = PathBuf::from("/usr/share/gnome-shell/extensions").join(EXTENSION_UUID);
    let system_matches = fs::read_to_string(system_dir.join("extension.js"))
        .is_ok_and(|js| js == EXTENSION_JS)
        && fs::read_to_string(system_dir.join("metadata.json"))
            .is_ok_and(|metadata| metadata == EXTENSION_METADATA);

    let Some(base_dirs) = BaseDirs::new() else {
        if system_matches {
            return enable_and_check_gnome_extension(false, language);
        }
        return GnomeExtensionStatus::Error("unable to locate XDG data directory".to_string());
    };
    let user_dir = base_dirs
        .data_local_dir()
        .join("gnome-shell/extensions")
        .join(EXTENSION_UUID);

    let user_js = user_dir.join("extension.js");
    // A partial user directory still shadows the system copy, so repair it too.
    let user_present = user_dir.exists();
    let user_matches = fs::read_to_string(&user_js).is_ok_and(|js| js == EXTENSION_JS)
        && fs::read_to_string(user_dir.join("metadata.json"))
            .is_ok_and(|metadata| metadata == EXTENSION_METADATA);
    // A stale user copy overrides a matching system copy, so only take the fast path
    // when no user copy exists or the user copy is current.
    if system_matches && (!user_present || user_matches) {
        return enable_and_check_gnome_extension(false, language);
    }

    let first_install = !user_present;

    if let Err(err) = fs::create_dir_all(&user_dir) {
        return GnomeExtensionStatus::Error(format!("create extension dir: {err}"));
    }

    let metadata_changed =
        match sync_file_if_changed(&user_dir.join("metadata.json"), EXTENSION_METADATA) {
            Ok(changed) => changed,
            Err(err) => return GnomeExtensionStatus::Error(format!("write metadata.json: {err}")),
        };
    let extension_js_changed =
        match sync_file_if_changed(&user_dir.join("extension.js"), EXTENSION_JS) {
            Ok(changed) => changed,
            Err(err) => return GnomeExtensionStatus::Error(format!("write extension.js: {err}")),
        };

    enable_and_check_gnome_extension(
        first_install || metadata_changed || extension_js_changed,
        language,
    )
}

/// Writes `expected` when the file differs; returns whether the file was rewritten.
fn sync_file_if_changed(path: &PathBuf, expected: &str) -> std::io::Result<bool> {
    if let Ok(existing) = fs::read_to_string(path)
        && existing == expected
    {
        return Ok(false);
    }
    fs::write(path, expected)?;
    Ok(true)
}

fn enable_and_check_gnome_extension(
    needs_reload: bool,
    language: Language,
) -> GnomeExtensionStatus {
    let _ = Command::new("gnome-extensions")
        .args(["enable", EXTENSION_UUID])
        .output();

    if let Ok(output) = Command::new("gnome-extensions")
        .args(["info", EXTENSION_UUID])
        .output()
    {
        if !output.status.success() {
            if needs_reload {
                notify_relogin_required(language);
            }
            return GnomeExtensionStatus::NeedsRelogin;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        if stdout.contains("State: ACTIVE") || stdout.contains("Enabled: Yes") {
            if needs_reload {
                notify_relogin_required(language);
                return GnomeExtensionStatus::NeedsRelogin;
            }
            return GnomeExtensionStatus::Active;
        }
        if stdout.contains("State: INITIALIZED") || stdout.contains("State: DISABLED") {
            if needs_reload {
                notify_relogin_required(language);
                return GnomeExtensionStatus::NeedsRelogin;
            }
            return GnomeExtensionStatus::Disabled;
        }
    } else if needs_reload {
        notify_relogin_required(language);
        return GnomeExtensionStatus::NeedsRelogin;
    }

    if needs_reload {
        notify_relogin_required(language);
        GnomeExtensionStatus::NeedsRelogin
    } else {
        GnomeExtensionStatus::Active
    }
}

fn notify_relogin_required(language: Language) {
    let res = notify_rust::Notification::new()
        .summary(language.t(
            "DesktopEffects: Sign out of GNOME",
            "DesktopEffects: Перезайдите в сессию GNOME",
        ))
        .body(language.t(
            "The desktopeffects extension was installed or updated. Sign out and back in once to apply the changes.",
            "Расширение desktopeffects установлено или обновлено. Перелогиньтесь один раз, чтобы применить изменения.",
        ))
        .appname("desktopeffects")
        .show();
    if let Err(err) = res {
        tracing::warn!(?err, "Failed to send GNOME re-login desktop notification");
    }
}

impl CompositorHandler for GnomeWaylandState {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        let maybe_id = self
            .windows
            .iter()
            .find(|(_, entry)| entry.window.wl_surface() == surface)
            .map(|(id, _)| *id);
        if let Some(id) = maybe_id {
            if let Some(entry) = self.windows.get_mut(&id)
                && entry.scale_120.is_none()
            {
                entry.monitor.scale_factor = new_factor.max(1) as f32;
            }
            self.apply_scale_and_size(id);
        }
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for GnomeWaylandState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.create_window_for_output(&output);
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        let Some(info) = self.output_state.info(&output) else {
            return;
        };
        let id = u64::from(info.id);
        if let Some(entry) = self.windows.get_mut(&id) {
            let updated = monitor_info_from_output(&info, 0);
            entry.monitor.x = updated.x;
            entry.monitor.y = updated.y;
            entry.monitor.refresh_hz = updated.refresh_hz;
            entry.monitor.name = updated.name;
            if entry.scale_120.is_none() {
                entry.monitor.scale_factor = updated.scale_factor;
            }
        }
        self.apply_scale_and_size(id);
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        let maybe_id = self
            .windows
            .iter()
            .find(|(_, entry)| entry.output == output)
            .map(|(id, _)| *id);
        if let Some(id) = maybe_id
            && let Some(removed) = self.windows.remove(&id)
        {
            self.pending_destroy.insert(id, removed);
            self.events
                .push(OverlayEvent::SurfaceRemoved { monitor_id: id });
        }
    }
}

impl WindowHandler for GnomeWaylandState {
    fn request_close(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, window: &Window) {
        let maybe_id = self
            .windows
            .iter()
            .find(|(_, entry)| entry.window.wl_surface() == window.wl_surface())
            .map(|(id, _)| *id);
        if let Some(id) = maybe_id
            && let Some(removed) = self.windows.remove(&id)
        {
            self.pending_destroy.insert(id, removed);
            self.events
                .push(OverlayEvent::SurfaceRemoved { monitor_id: id });
        }
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        window: &Window,
        configure: WindowConfigure,
        _serial: u32,
    ) {
        let maybe_id = self
            .windows
            .iter()
            .find(|(_, entry)| entry.window.wl_surface() == window.wl_surface())
            .map(|(id, _)| *id);

        let Some(id) = maybe_id else {
            return;
        };

        let first_configure = {
            let entry = self.windows.get_mut(&id).expect("window exists");
            if let Some(w) = configure.new_size.0 {
                entry.logical_width = w.get();
            }
            if let Some(h) = configure.new_size.1 {
                entry.logical_height = h.get();
            }
            let was_configured = entry.configured;
            entry.configured = true;
            !was_configured
        };

        self.apply_scale_and_size(id);

        if first_configure
            && let Some(entry) = self.windows.get(&id)
            && let Ok(target) = Self::target_for(&self.conn, entry)
        {
            self.events.push(OverlayEvent::SurfaceReady(target));
        }
    }
}

impl ProvidesRegistryState for GnomeWaylandState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers![OutputState];
}

struct FractionalManagerData;
struct ViewporterData;

impl Dispatch<WpFractionalScaleManagerV1, FractionalManagerData> for GnomeWaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &WpFractionalScaleManagerV1,
        _event: <WpFractionalScaleManagerV1 as wayland_client::Proxy>::Event,
        _data: &FractionalManagerData,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpFractionalScaleV1, u64> for GnomeWaylandState {
    fn event(
        state: &mut Self,
        _proxy: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        monitor_id: &u64,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && scale > 0
            && let Some(entry) = state.windows.get_mut(monitor_id)
        {
            entry.scale_120 = Some(scale);
            state.apply_scale_and_size(*monitor_id);
        }
    }
}

impl Dispatch<WpViewporter, ViewporterData> for GnomeWaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &WpViewporter,
        _event: <WpViewporter as wayland_client::Proxy>::Event,
        _data: &ViewporterData,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpViewport, ()> for GnomeWaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &WpViewport,
        _event: <WpViewport as wayland_client::Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

delegate_dispatch2!(GnomeWaylandState);
delegate_registry!(GnomeWaylandState);
