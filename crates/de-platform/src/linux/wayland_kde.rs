//! Linux KDE Plasma Wayland overlay backend (`smithay-client-toolkit` + `zwlr_layer_shell_v1`).
//!
//! Creates one `Layer::Overlay` surface per `wl_output`, anchors it across the full output with
//! `exclusive_zone(-1)`, `KeyboardInteractivity::None`, an empty `wl_region` input mask, and
//! fractional scaling (`wp_fractional_scale_v1` + `wp_viewporter`) when advertised by KWin.

use std::collections::HashMap;
use std::sync::mpsc;

use de_core::config::SceneConfig;
use de_core::presets::PresetKind;
use de_core::types::{Language, MonitorInfo, SessionBackend};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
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
use super::kwin_bridge::{KWinBridgeHandle, KWinBridgeUpdate};
use super::services::LinuxServices;
use super::wayland_common::{
    attach_empty_input_region, monitor_info_from_output, pump_wayland_queue,
    wayland_surface_handles,
};
use crate::{OverlayBackend, OverlayEvent, OverlayTarget, PlatformError};

struct KdeMonitorSurface {
    monitor: MonitorInfo,
    output: wl_output::WlOutput,
    layer_surface: LayerSurface,
    viewport: Option<WpViewport>,
    fractional_scale: Option<WpFractionalScaleV1>,
    logical_width: u32,
    logical_height: u32,
    scale_120: Option<u32>,
    configured: bool,
}

struct KdeWaylandState {
    conn: Connection,
    qh: QueueHandle<Self>,
    registry_state: RegistryState,
    output_state: OutputState,
    compositor_state: CompositorState,
    layer_shell: LayerShell,
    fractional_scale_manager: Option<WpFractionalScaleManagerV1>,
    viewporter: Option<WpViewporter>,
    surfaces: HashMap<u64, KdeMonitorSurface>,
    pending_destroy: HashMap<u64, KdeMonitorSurface>,
    events: Vec<OverlayEvent>,
}

impl KdeWaylandState {
    fn create_surface_for_output(&mut self, output: &wl_output::WlOutput) {
        let Some(info) = self.output_state.info(output) else {
            return;
        };
        let monitor_id = u64::from(info.id);
        if self.surfaces.contains_key(&monitor_id) {
            return;
        }

        let monitor = monitor_info_from_output(&info, self.surfaces.len());
        let wl_surface = self.compositor_state.create_surface(&self.qh);

        let viewport = self
            .viewporter
            .as_ref()
            .map(|vp| vp.get_viewport(&wl_surface, &self.qh, ()));
        let fractional_scale = self
            .fractional_scale_manager
            .as_ref()
            .map(|fs| fs.get_fractional_scale(&wl_surface, &self.qh, monitor_id));

        let layer_surface = self.layer_shell.create_layer_surface(
            &self.qh,
            wl_surface,
            Layer::Overlay,
            Some("desktopeffects-overlay"),
            Some(output),
        );
        layer_surface.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer_surface.set_exclusive_zone(-1);
        layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
        if let Err(err) =
            attach_empty_input_region(&self.compositor_state, layer_surface.wl_surface())
        {
            tracing::warn!(?err, "Failed to attach initial empty wl_region");
        }
        layer_surface.commit();

        let (lw, lh) = info.logical_size.unwrap_or((
            (monitor.width as f32 / monitor.scale_factor).round() as i32,
            (monitor.height as f32 / monitor.scale_factor).round() as i32,
        ));

        self.surfaces.insert(
            monitor_id,
            KdeMonitorSurface {
                monitor,
                output: output.clone(),
                layer_surface,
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
        let Some(entry) = self.surfaces.get_mut(&monitor_id) else {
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
            let int_scale = scale.round().max(1.0) as i32;
            let _ = entry.layer_surface.set_buffer_scale(int_scale as u32);
        }

        let size_changed = entry.monitor.width != phys_w
            || entry.monitor.height != phys_h
            || (entry.monitor.scale_factor - scale).abs() > 0.001;

        entry.monitor.width = phys_w;
        entry.monitor.height = phys_h;
        entry.monitor.scale_factor = scale;

        let _ = attach_empty_input_region(&self.compositor_state, entry.layer_surface.wl_surface());
        entry.layer_surface.commit();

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
        entry: &KdeMonitorSurface,
    ) -> Result<OverlayTarget, PlatformError> {
        let (display_handle, window_handle) =
            wayland_surface_handles(conn, entry.layer_surface.wl_surface())?;
        Ok(OverlayTarget {
            monitor: entry.monitor.clone(),
            display_handle,
            window_handle,
        })
    }
}

/// KDE Wayland overlay manager using `wlr-layer-shell`, `KWinBridge`, tray, and UPower.
pub struct KdeWaylandOverlayBackend {
    conn: Connection,
    event_queue: EventQueue<KdeWaylandState>,
    state: KdeWaylandState,
    services: LinuxServices,
    kwin_rx: mpsc::Receiver<KWinBridgeUpdate>,
    _kwin_bridge: Option<KWinBridgeHandle>,
    backdrop_capture: LinuxBackdropCapture,
    show_in_screenshots: bool,
}

impl KdeWaylandOverlayBackend {
    /// Connects to the Wayland compositor, creates overlay layer surfaces on all outputs,
    /// starts `KWinBridge`, tray, and UPower monitoring, and waits for initial configures.
    pub fn connect(initial_preset: PresetKind, language: Language) -> Result<Self, PlatformError> {
        let conn = Connection::connect_to_env().map_err(|e| {
            PlatformError::InitFailed(format!("failed to connect to Wayland display: {e}"))
        })?;

        let (globals, mut event_queue) = registry_queue_init::<KdeWaylandState>(&conn)
            .map_err(|e| PlatformError::InitFailed(format!("Wayland registry init failed: {e}")))?;
        let qh = event_queue.handle();

        let registry_state = RegistryState::new(&globals);
        let output_state = OutputState::new(&globals, &qh);
        let compositor_state = CompositorState::bind(&globals, &qh)
            .map_err(|e| PlatformError::InitFailed(format!("wl_compositor bind failed: {e}")))?;
        let layer_shell = LayerShell::bind(&globals, &qh).map_err(|e| {
            PlatformError::InitFailed(format!("zwlr_layer_shell_v1 bind failed: {e}"))
        })?;
        let fractional_scale_manager = globals.bind(&qh, 1..=1, FractionalManagerData).ok();
        let viewporter = globals.bind(&qh, 1..=1, ViewporterData).ok();

        let mut state = KdeWaylandState {
            conn: conn.clone(),
            qh,
            registry_state,
            output_state,
            compositor_state,
            layer_shell,
            fractional_scale_manager,
            viewporter,
            surfaces: HashMap::new(),
            pending_destroy: HashMap::new(),
            events: Vec::new(),
        };

        // Roundtrip 1: populate wl_output/xdg_output properties.
        event_queue.roundtrip(&mut state).map_err(|e| {
            PlatformError::InitFailed(format!("Wayland output roundtrip failed: {e}"))
        })?;

        let outputs: Vec<_> = state.output_state.outputs().collect();
        for output in &outputs {
            state.create_surface_for_output(output);
        }

        // Roundtrip 2: receive initial LayerSurface::configure + preferred fractional scale.
        event_queue.roundtrip(&mut state).map_err(|e| {
            PlatformError::InitFailed(format!("Wayland configure roundtrip failed: {e}"))
        })?;

        // Drain initial SurfaceReady events so initial targets are exposed via `overlay_targets()`.
        state.events.clear();

        tracing::info!(
            surfaces = state.surfaces.len(),
            fractional_scale = state.fractional_scale_manager.is_some(),
            viewporter = state.viewporter.is_some(),
            "Initialized KDE Wayland layer-shell overlays"
        );

        let services = LinuxServices::start(initial_preset, language)?;
        let mut backdrop_capture = LinuxBackdropCapture::new(
            LinuxCaptureCapability::KdeWayland,
            Some(services.runtime().clone()),
        );
        let initial_monitors: Vec<MonitorInfo> = state
            .surfaces
            .values()
            .filter(|entry| entry.configured)
            .map(|entry| entry.monitor.clone())
            .collect();
        backdrop_capture.set_monitors(initial_monitors);
        let (kwin_tx, kwin_rx) = mpsc::channel();
        let kwin_bridge = match KWinBridgeHandle::start(services.runtime().clone(), kwin_tx) {
            Ok(bridge) => Some(bridge),
            Err(err) => {
                tracing::warn!(
                    ?err,
                    "KWinBridge failed to start; window/cursor tracking disabled"
                );
                None
            }
        };

        Ok(Self {
            conn,
            event_queue,
            state,
            services,
            kwin_rx,
            _kwin_bridge: kwin_bridge,
            backdrop_capture,
            show_in_screenshots: false,
        })
    }

    fn sync_kwin_capture_privacy(&self) {
        if let Some(bridge) = &self._kwin_bridge {
            // Respect the user's screenshot visibility setting directly — when the overlay is
            // visible in capture (or on KWin < 6.6 without `excludeFromCapture`), the GPU
            // clean-backdrop pass strips our own droplets/condensation automatically.
            bridge.set_show_in_screenshots(self.show_in_screenshots);
        }
    }
}

impl OverlayBackend for KdeWaylandOverlayBackend {
    fn backend_kind(&self) -> SessionBackend {
        SessionBackend::KdeWayland
    }

    fn overlay_targets(&self) -> Vec<OverlayTarget> {
        self.state
            .surfaces
            .values()
            .filter(|entry| entry.configured)
            .filter_map(|entry| KdeWaylandState::target_for(&self.conn, entry).ok())
            .collect()
    }

    fn pump_events(&mut self) -> Result<Vec<OverlayEvent>, PlatformError> {
        pump_wayland_queue(&self.conn, &mut self.event_queue, &mut self.state)?;
        let mut events = std::mem::take(&mut self.state.events);
        while let Ok(update) = self.kwin_rx.try_recv() {
            match update {
                KWinBridgeUpdate::State { windows, cursor } => {
                    events.push(OverlayEvent::WindowsUpdated(windows));
                    events.push(OverlayEvent::CursorUpdated(cursor));
                }
                KWinBridgeUpdate::PickupSnowball => {
                    events.push(OverlayEvent::PickupSnowball);
                }
                KWinBridgeUpdate::ClickEffect { x, y } => {
                    events.push(OverlayEvent::LeftClick { x, y });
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
                .surfaces
                .values()
                .filter(|entry| entry.configured)
                .map(|entry| entry.monitor.clone())
                .collect();
            self.backdrop_capture.set_monitors(monitors);
        }
        self.services.drain_events(&mut events);
        if let Some(bridge) = &self._kwin_bridge {
            self.backdrop_capture
                .set_kwin_exclusion_confirmed(bridge.exclude_from_capture_supported());
        }
        self.sync_kwin_capture_privacy();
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
    }

    fn set_show_in_screenshots(&mut self, show: bool) {
        self.show_in_screenshots = show;
        self.backdrop_capture.set_show_in_screenshots(show);
        self.sync_kwin_capture_privacy();
    }

    fn set_live_capture(&mut self, enabled: bool, fps: u32, show_in_screenshots: bool) {
        self.show_in_screenshots = show_in_screenshots;
        if let Some(bridge) = &self._kwin_bridge {
            self.backdrop_capture
                .set_kwin_exclusion_confirmed(bridge.exclude_from_capture_supported());
        }
        self.backdrop_capture
            .set_live_capture(enabled, fps, show_in_screenshots);
        self.sync_kwin_capture_privacy();
    }

    fn ack_surface_destroyed(&mut self, monitor_id: u64) {
        if let Some(surface) = self.state.pending_destroy.remove(&monitor_id) {
            if let Some(fs) = surface.fractional_scale {
                fs.destroy();
            }
            if let Some(vp) = surface.viewport {
                vp.destroy();
            }
            drop(surface.layer_surface);
            let _ = self.conn.flush();
        }
    }
}

impl CompositorHandler for KdeWaylandState {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        let maybe_id = self
            .surfaces
            .iter()
            .find(|(_, entry)| entry.layer_surface.wl_surface() == surface)
            .map(|(id, _)| *id);
        if let Some(id) = maybe_id {
            if let Some(entry) = self.surfaces.get_mut(&id)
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

impl OutputHandler for KdeWaylandState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.create_surface_for_output(&output);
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
        if let Some(entry) = self.surfaces.get_mut(&id) {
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
            .surfaces
            .iter()
            .find(|(_, entry)| entry.output == output)
            .map(|(id, _)| *id);
        if let Some(id) = maybe_id
            && let Some(removed) = self.surfaces.remove(&id)
        {
            self.pending_destroy.insert(id, removed);
            self.events
                .push(OverlayEvent::SurfaceRemoved { monitor_id: id });
        }
    }
}

impl LayerShellHandler for KdeWaylandState {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, layer: &LayerSurface) {
        let maybe_id = self
            .surfaces
            .iter()
            .find(|(_, entry)| entry.layer_surface.wl_surface() == layer.wl_surface())
            .map(|(id, _)| *id);
        if let Some(id) = maybe_id
            && let Some(removed) = self.surfaces.remove(&id)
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
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        let maybe_id = self
            .surfaces
            .iter()
            .find(|(_, entry)| entry.layer_surface.wl_surface() == layer.wl_surface())
            .map(|(id, _)| *id);

        let Some(id) = maybe_id else {
            return;
        };

        let first_configure = {
            let entry = self.surfaces.get_mut(&id).expect("surface exists");
            if configure.new_size.0 > 0 {
                entry.logical_width = configure.new_size.0;
            }
            if configure.new_size.1 > 0 {
                entry.logical_height = configure.new_size.1;
            }
            let was_configured = entry.configured;
            entry.configured = true;
            !was_configured
        };

        self.apply_scale_and_size(id);

        if first_configure
            && let Some(entry) = self.surfaces.get(&id)
            && let Ok(target) = Self::target_for(&self.conn, entry)
        {
            self.events.push(OverlayEvent::SurfaceReady(target));
        }
    }
}

impl ProvidesRegistryState for KdeWaylandState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers![OutputState];
}

struct FractionalManagerData;
struct ViewporterData;

impl Dispatch<WpFractionalScaleManagerV1, FractionalManagerData> for KdeWaylandState {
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

impl Dispatch<WpFractionalScaleV1, u64> for KdeWaylandState {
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
            && let Some(entry) = state.surfaces.get_mut(monitor_id)
        {
            entry.scale_120 = Some(scale);
            state.apply_scale_and_size(*monitor_id);
        }
    }
}

impl Dispatch<WpViewporter, ViewporterData> for KdeWaylandState {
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

impl Dispatch<WpViewport, ()> for KdeWaylandState {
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

delegate_dispatch2!(KdeWaylandState);
delegate_registry!(KdeWaylandState);
