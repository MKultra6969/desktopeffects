//! GPU context, transparent swapchain configuration, and independent per-monitor render loops.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, RwLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use de_core::config::Config;
use de_core::math::clamp_dt;
use de_core::types::{
    BackdropImage, CursorState, MonitorInfo, PaceMode, SoundEvent, WindowRect,
};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use thiserror::Error;
use wgpu::{
    Backends, BlendState, Color, ColorTargetState, ColorWrites, CommandEncoderDescriptor,
    CompositeAlphaMode, CurrentSurfaceTexture, Device, DeviceDescriptor, Features, FragmentState,
    Instance, InstanceDescriptor, Limits, LoadOp, Operations, PipelineLayoutDescriptor,
    PowerPreference, PresentMode, PrimitiveState, Queue, RenderPassColorAttachment,
    RenderPassDescriptor, RenderPipeline, RenderPipelineDescriptor, RequestAdapterOptions,
    ShaderModuleDescriptor, ShaderSource, StoreOp, Surface, SurfaceColorSpace,
    SurfaceConfiguration, SurfaceTargetUnsafe, TextureFormat, TextureUsages, TextureViewDescriptor,
    VertexState,
};

/// Errors produced by the rendering subsystem.
#[derive(Debug, Error)]
pub enum RenderError {
    #[error("no suitable GPU adapter found for surface")]
    NoAdapter,
    #[error("failed to request GPU device: {0}")]
    DeviceRequest(#[from] wgpu::RequestDeviceError),
    #[error("failed to create wgpu surface: {0}")]
    CreateSurface(#[from] wgpu::CreateSurfaceError),
    #[error("surface configuration failed: {0}")]
    SurfaceConfig(String),
    #[error("surface validation failed while acquiring next frame")]
    SurfaceValidation,
}

/// Raw platform window/display handles for creating an overlay `wgpu::Surface`.
#[derive(Debug, Clone, Copy)]
pub struct SurfaceHandles {
    pub display_handle: RawDisplayHandle,
    pub window_handle: RawWindowHandle,
}

// SAFETY: `RawDisplayHandle` and `RawWindowHandle` are opaque C/Wayland/X11 identifiers;
// callers ensure the underlying platform objects outlive the created `wgpu::Surface`.
unsafe impl Send for SurfaceHandles {}

/// Configures `surface` under the exclusive `configure_gate` write lock, waiting for any
/// prior submissions to drain and catching validation errors instead of panicking.
fn configure_surface_guarded(
    device: &Device,
    surface: &Surface<'static>,
    config: &SurfaceConfiguration,
    configure_gate: &RwLock<()>,
) -> Result<(), RenderError> {
    let _write_guard = configure_gate
        .write()
        .unwrap_or_else(|err| err.into_inner());
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    surface.configure(device, config);
    if let Some(err) = pollster::block_on(scope.pop()) {
        return Err(RenderError::SurfaceConfig(err.to_string()));
    }
    Ok(())
}

/// Shared GPU instance, adapter, logical device, and queue.
pub struct GpuContext {
    instance: Instance,
    adapter: Option<wgpu::Adapter>,
    device: Option<Arc<Device>>,
    queue: Option<Arc<Queue>>,
    /// Shared read/write gate: render threads take `.read()` across `queue.submit()` and
    /// `queue.present()` (which also allocates a transition submission in `wgpu_core`), while
    /// `surface.configure()` takes `.write()` so `wgpu_core` never hits `GpuWaitTimeout`.
    configure_gate: Arc<RwLock<()>>,
}

impl GpuContext {
    /// Initializes the graphics backend (DX12 on Windows, Metal on macOS, Vulkan on Linux).
    pub fn new() -> Self {
        let mut desc = InstanceDescriptor::new_without_display_handle();
        if cfg!(target_os = "windows") {
            desc.backends = Backends::DX12;
            desc.backend_options.dx12.presentation_system = wgpu::Dx12SwapchainKind::DxgiFromVisual;
        } else if cfg!(target_os = "macos") {
            desc.backends = Backends::METAL;
        } else {
            desc.backends = Backends::VULKAN;
        }
        let instance = Instance::new(desc);
        Self {
            instance,
            adapter: None,
            device: None,
            queue: None,
            configure_gate: Arc::new(RwLock::new(())),
        }
    }

    pub fn device(&self) -> Option<&Arc<Device>> {
        self.device.as_ref()
    }

    pub fn queue(&self) -> Option<&Arc<Queue>> {
        self.queue.as_ref()
    }

    /// Creates and configures a transparent `MonitorSurface` for the given monitor and handles.
    ///
    /// # Safety
    /// The caller must guarantee that `handles.display_handle` and `handles.window_handle`
    /// remain valid until after the returned `MonitorSurface` (and any render thread owning it)
    /// has been dropped.
    pub unsafe fn create_monitor_surface(
        &mut self,
        monitor: MonitorInfo,
        handles: SurfaceHandles,
        debug_visual: bool,
    ) -> Result<MonitorSurface, RenderError> {
        let target = SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(handles.display_handle),
            raw_window_handle: handles.window_handle,
        };
        // SAFETY: Caller guarantees raw handles stay valid until MonitorSurface is dropped.
        let surface: Surface<'static> = unsafe { self.instance.create_surface_unsafe(target)? };

        if self.adapter.is_none() || self.device.is_none() || self.queue.is_none() {
            // Respect `WGPU_POWER_PREF` when set; on Windows default to `None` so DXGI's
            // per-app Graphics Settings (System -> Display -> Graphics) aren't overridden
            // by `wgpu`'s `LowPower` re-sorting.
            let default_pref = if cfg!(target_os = "windows") {
                PowerPreference::None
            } else {
                PowerPreference::LowPower
            };
            let power_preference = PowerPreference::from_env().unwrap_or(default_pref);

            let adapter =
                pollster::block_on(self.instance.request_adapter(&RequestAdapterOptions {
                    power_preference,
                    compatible_surface: Some(&surface),
                    force_fallback_adapter: false,
                    apply_limit_buckets: false,
                }))
                .or_else(|_| {
                    pollster::block_on(self.instance.request_adapter(&RequestAdapterOptions {
                        power_preference: PowerPreference::HighPerformance,
                        compatible_surface: Some(&surface),
                        force_fallback_adapter: false,
                        apply_limit_buckets: false,
                    }))
                })
                .map_err(|_| RenderError::NoAdapter)?;

            let info = adapter.get_info();
            tracing::info!(
                adapter = %info.name,
                backend = ?info.backend,
                device_type = ?info.device_type,
                "Selected GPU adapter"
            );

            let adapter_limits = adapter.limits();
            let required_limits = select_device_limits(&adapter_limits);
            let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
                label: Some("desktopeffects-device"),
                required_features: Features::empty(),
                required_limits,
                memory_hints: Default::default(),
                trace: Default::default(),
                experimental_features: Default::default(),
            }))?;

            self.adapter = Some(adapter);
            self.device = Some(Arc::new(device));
            self.queue = Some(Arc::new(queue));
        }

        let adapter = self.adapter.as_ref().expect("adapter initialized");
        let device = Arc::clone(self.device.as_ref().expect("device initialized"));
        let queue = Arc::clone(self.queue.as_ref().expect("queue initialized"));

        let caps = surface.get_capabilities(adapter);
        if caps.formats.is_empty() {
            return Err(RenderError::SurfaceConfig(format!(
                "surface on monitor {} is incompatible with adapter",
                monitor.name
            )));
        }

        let format = select_surface_format(&caps.formats);
        let alpha_override = std::env::var("DE_MACOS_ALPHA_MODE").ok();
        let alpha_mode =
            select_alpha_mode_with_override(&caps.alpha_modes, alpha_override.as_deref());
        if let Some(raw) = alpha_override.as_deref() {
            tracing::info!(
                requested = %raw,
                selected = ?alpha_mode,
                supported = ?caps.alpha_modes,
                "Evaluated DE_MACOS_ALPHA_MODE override"
            );
        }
        let present_mode = select_present_mode(&caps.present_modes);

        let width = monitor.width.max(1);
        let height = monitor.height.max(1);

        let config = SurfaceConfiguration {
            usage: TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: SurfaceColorSpace::Auto,
            width,
            height,
            present_mode,
            desired_maximum_frame_latency: if cfg!(target_os = "macos") { 1 } else { 2 },
            alpha_mode,
            view_formats: vec![],
        };
        configure_surface_guarded(&device, &surface, &config, &self.configure_gate)?;

        tracing::info!(
            monitor = %monitor.name,
            width,
            height,
            refresh_hz = monitor.refresh_hz,
            scale = monitor.scale_factor,
            ?format,
            ?alpha_mode,
            ?present_mode,
            "Configured transparent overlay swapchain"
        );

        let debug_pipeline = if debug_visual {
            Some(create_debug_border_pipeline(
                &device,
                format,
                cfg!(target_os = "macos") || alpha_mode == CompositeAlphaMode::PreMultiplied,
            ))
        } else {
            None
        };

        Ok(MonitorSurface {
            monitor,
            surface,
            config,
            device,
            queue,
            configure_gate: Arc::clone(&self.configure_gate),
            debug_pipeline,
            scene: None,
            wallpaper: None,
            wallpaper_visible: false,
        })
    }
}

impl Default for GpuContext {
    fn default() -> Self {
        Self::new()
    }
}

/// Dynamic simulation pace requested by a scene renderer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum PaceHint {
    /// Quiet snowfall or idle drifts (~24-30 FPS, integer divisor of monitor refresh).
    #[default]
    Calm,
    /// Active clumps, gusts, splashes, or flowing glass drops (>=60 FPS on high-refresh displays).
    Lively,
    /// Recent cursor sweep or window dragging/shaking (up to monitor refresh / cap).
    Interactive,
}

impl PaceHint {
    pub fn as_code(self) -> u32 {
        match self {
            Self::Calm => 0,
            Self::Lively => 1,
            Self::Interactive => 2,
        }
    }

    pub fn label_from_code(code: u32) -> &'static str {
        match code {
            0 => "Calm",
            1 => "Lively",
            2 => "Interactive",
            _ => "Fixed",
        }
    }
}

/// Shared desktop scene inputs read cheaply across all independent monitor render threads.
#[derive(Debug, Clone)]
pub struct SharedSceneState {
    pub config: Config,
    pub windows: Arc<Vec<WindowRect>>,
    pub monitor_layout: Arc<Vec<MonitorInfo>>,
    pub cursor: CursorState,
    pub wallpaper_tint: [f32; 3],
    pub wallpaper_backdrop: Option<BackdropImage>,
    pub live_backdrops: Arc<BTreeMap<u64, BackdropImage>>,
    pub blow_away_seq: u64,
    pub snowball_pickup_seq: u64,
    pub snowball_release_seq: u64,
    pub left_click_seq: u64,
    /// Global logical coordinates of the press identified by `left_click_seq`.
    pub last_click_pos: [f32; 2],
    pub drop_icicles_seq: u64,
    pub regrow_icicles_seq: u64,
    pub clear_condensation_seq: u64,
    pub reset_desktop_ice_seq: u64,
    pub sound_tx: Option<mpsc::Sender<SoundEvent>>,
    pub debug_visual: bool,
    pub revision: u64,
}

impl Default for SharedSceneState {
    fn default() -> Self {
        Self {
            config: Config::default(),
            windows: Arc::new(Vec::new()),
            monitor_layout: Arc::new(Vec::new()),
            cursor: CursorState::default(),
            wallpaper_tint: [0.76, 0.87, 0.98],
            wallpaper_backdrop: None,
            live_backdrops: Arc::new(BTreeMap::new()),
            blow_away_seq: 0,
            snowball_pickup_seq: 0,
            snowball_release_seq: 0,
            left_click_seq: 0,
            last_click_pos: [0.0; 2],
            drop_icicles_seq: 0,
            regrow_icicles_seq: 0,
            clear_condensation_seq: 0,
            reset_desktop_ice_seq: 0,
            sound_tx: None,
            debug_visual: false,
            revision: 0,
        }
    }
}

impl SharedSceneState {
    pub fn record_click(&mut self, x: f32, y: f32) {
        self.last_click_pos = [x, y];
        self.left_click_seq = self.left_click_seq.wrapping_add(1);
    }

    pub fn drop_all_icicles(&mut self) {
        self.drop_icicles_seq = self.drop_icicles_seq.wrapping_add(1);
    }

    pub fn regrow_all_icicles(&mut self) {
        self.regrow_icicles_seq = self.regrow_icicles_seq.wrapping_add(1);
    }

    pub fn clear_condensation(&mut self) {
        self.clear_condensation_seq = self.clear_condensation_seq.wrapping_add(1);
    }

    pub fn reset_desktop_ice(&mut self) {
        self.reset_desktop_ice_seq = self.reset_desktop_ice_seq.wrapping_add(1);
    }
}

/// Per-frame GPU context passed to scene renderers by `MonitorSurface`.
pub struct SceneRenderContext<'a> {
    pub device: &'a Device,
    pub queue: &'a Queue,
    pub encoder: &'a mut wgpu::CommandEncoder,
    pub target_view: &'a wgpu::TextureView,
    pub surface_format: TextureFormat,
    pub alpha_mode: CompositeAlphaMode,
    pub monitor: &'a MonitorInfo,
    pub dt_secs: f32,
    pub state: &'a SharedSceneState,
}

/// Scene renderer attached to a single monitor overlay (`de-scene-snow`, etc.).
pub trait OverlaySceneRenderer: Send {
    /// Runs compute simulation passes prior to opening the swapchain render pass.
    fn prepare_and_simulate(&mut self, ctx: &mut SceneRenderContext<'_>);

    /// Draws the scene into the active render pass (cleared to transparent before calling).
    fn render_into_pass(
        &mut self,
        pass: &mut wgpu::RenderPass<'_>,
        monitor: &MonitorInfo,
        state: &SharedSceneState,
    );

    fn wallpaper_visible(&self) -> bool {
        false
    }

    fn render_wallpaper(&self, _pass: &mut wgpu::RenderPass<'_>) {}

    /// Reports the adaptive pacing tier needed by the current simulation activity.
    fn desired_pace(&self) -> PaceHint {
        PaceHint::Interactive
    }
}

/// Configured `wgpu` surface bound to a single monitor's overlay window.
pub struct MonitorSurface {
    monitor: MonitorInfo,
    surface: Surface<'static>,
    config: SurfaceConfiguration,
    device: Arc<Device>,
    queue: Arc<Queue>,
    configure_gate: Arc<RwLock<()>>,
    debug_pipeline: Option<RenderPipeline>,
    scene: Option<Box<dyn OverlaySceneRenderer>>,
    wallpaper: Option<Box<MonitorSurface>>,
    wallpaper_visible: bool,
}

impl MonitorSurface {
    pub fn monitor(&self) -> &MonitorInfo {
        &self.monitor
    }

    pub fn device(&self) -> &Arc<Device> {
        &self.device
    }

    pub fn queue(&self) -> &Arc<Queue> {
        &self.queue
    }

    pub fn surface_format(&self) -> TextureFormat {
        self.config.format
    }

    pub fn alpha_mode(&self) -> CompositeAlphaMode {
        self.config.alpha_mode
    }

    pub fn present_mode(&self) -> PresentMode {
        self.config.present_mode
    }

    pub fn attach_scene(&mut self, scene: Box<dyn OverlaySceneRenderer>) {
        self.scene = Some(scene);
    }

    pub fn attach_wallpaper(&mut self, surface: MonitorSurface) {
        self.wallpaper = Some(Box::new(surface));
    }

    pub fn desired_pace(&self) -> PaceHint {
        self.scene
            .as_ref()
            .map(|s| s.desired_pace())
            .unwrap_or(PaceHint::Calm)
    }

    /// Updates swapchain dimensions after compositor configure or output resize.
    pub fn resize(&mut self, width: u32, height: u32) {
        if let Some(wallpaper) = self.wallpaper.as_mut() {
            wallpaper.resize(width, height);
        }
        let w = width.max(1);
        let h = height.max(1);
        if self.config.width == w && self.config.height == h {
            return;
        }
        self.config.width = w;
        self.config.height = h;
        self.monitor.width = w;
        self.monitor.height = h;
        if let Err(err) = configure_surface_guarded(
            &self.device,
            &self.surface,
            &self.config,
            &self.configure_gate,
        ) {
            tracing::warn!(
                monitor = %self.monitor.name,
                ?err,
                "Failed to reconfigure overlay surface on resize"
            );
        }
    }

    /// Clears the overlay surface immediately to full transparency and presents.
    /// Returns `Ok(true)` if a transparent frame was presented, or `Ok(false)` if the swapchain
    /// was temporarily unavailable (`Timeout`/`Occluded`/`Outdated` after reconfigure) and should be retried.
    pub fn clear_transparent(&mut self) -> Result<bool, RenderError> {
        let overlay_cleared = self.clear_surface()?;
        if self.wallpaper_visible
            && let Some(wallpaper) = &mut self.wallpaper
        {
            self.wallpaper_visible = !wallpaper.clear_surface()?;
        }
        Ok(overlay_cleared && !self.wallpaper_visible)
    }

    fn clear_surface(&mut self) -> Result<bool, RenderError> {
        for attempt in 0..2 {
            let needs_reconfigure = {
                let _read_guard = self
                    .configure_gate
                    .read()
                    .unwrap_or_else(|err| err.into_inner());
                let frame = match self.surface.get_current_texture() {
                    CurrentSurfaceTexture::Success(frame)
                    | CurrentSurfaceTexture::Suboptimal(frame) => Some(frame),
                    CurrentSurfaceTexture::Outdated | CurrentSurfaceTexture::Lost => None,
                    CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Occluded => {
                        return Ok(false);
                    }
                    CurrentSurfaceTexture::Validation => {
                        return Err(RenderError::SurfaceValidation);
                    }
                };
                if let Some(frame) = frame {
                    let view = frame.texture.create_view(&TextureViewDescriptor::default());
                    let mut encoder =
                        self.device
                            .create_command_encoder(&CommandEncoderDescriptor {
                                label: Some("overlay-clear-transparent"),
                            });
                    {
                        let _pass = encoder.begin_render_pass(&RenderPassDescriptor {
                            label: Some("overlay-clear-transparent-pass"),
                            color_attachments: &[Some(RenderPassColorAttachment {
                                view: &view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: Operations {
                                    load: LoadOp::Clear(Color::TRANSPARENT),
                                    store: StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                    }
                    self.queue.submit(Some(encoder.finish()));
                    self.queue.present(frame);
                    false
                } else {
                    true
                }
            };
            if needs_reconfigure {
                configure_surface_guarded(
                    &self.device,
                    &self.surface,
                    &self.config,
                    &self.configure_gate,
                )?;
                if attempt == 0 {
                    continue;
                }
                return Ok(false);
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// Simulates and renders one frame into the transparent overlay surface and presents it.
    pub fn render_frame(
        &mut self,
        dt_secs: f32,
        shared_state: &SharedSceneState,
    ) -> Result<(), RenderError> {
        let mut scene = self.scene.take();
        let result = (|| {
            self.render_surface(dt_secs, shared_state, &mut scene, false)?;
            if let Some(wallpaper) = &mut self.wallpaper {
                if scene
                    .as_ref()
                    .is_some_and(|scene| scene.wallpaper_visible())
                {
                    self.wallpaper_visible = true;
                    wallpaper.render_surface(dt_secs, shared_state, &mut scene, true)?;
                } else if self.wallpaper_visible && wallpaper.clear_surface()? {
                    self.wallpaper_visible = false;
                }
            }
            Ok(())
        })();
        self.scene = scene;
        result
    }

    fn render_surface(
        &mut self,
        dt_secs: f32,
        shared_state: &SharedSceneState,
        scene: &mut Option<Box<dyn OverlaySceneRenderer>>,
        wallpaper_only: bool,
    ) -> Result<(), RenderError> {
        let mut reconfigure_after = false;
        let mut needs_reconfigure_now = false;
        {
            let _read_guard = self
                .configure_gate
                .read()
                .unwrap_or_else(|err| err.into_inner());
            let frame = match self.surface.get_current_texture() {
                CurrentSurfaceTexture::Success(frame) => Some(frame),
                CurrentSurfaceTexture::Suboptimal(frame) => {
                    reconfigure_after = true;
                    Some(frame)
                }
                CurrentSurfaceTexture::Outdated | CurrentSurfaceTexture::Lost => {
                    needs_reconfigure_now = true;
                    None
                }
                CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Occluded => return Ok(()),
                CurrentSurfaceTexture::Validation => return Err(RenderError::SurfaceValidation),
            };

            if let Some(frame) = frame {
                let view = frame.texture.create_view(&TextureViewDescriptor::default());
                let mut encoder =
                    self.device
                        .create_command_encoder(&CommandEncoderDescriptor {
                            label: Some("overlay-frame-encoder"),
                        });

                let mut ctx = SceneRenderContext {
                    device: &self.device,
                    queue: &self.queue,
                    encoder: &mut encoder,
                    target_view: &view,
                    surface_format: self.config.format,
                    alpha_mode: self.config.alpha_mode,
                    monitor: &self.monitor,
                    dt_secs: clamp_dt(dt_secs),
                    state: shared_state,
                };

                if !wallpaper_only && let Some(scene) = scene.as_mut() {
                    scene.prepare_and_simulate(&mut ctx);
                }

                {
                    let mut pass = ctx.encoder.begin_render_pass(&RenderPassDescriptor {
                        label: Some("overlay-composite-pass"),
                        color_attachments: &[Some(RenderPassColorAttachment {
                            view: ctx.target_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: Operations {
                                load: LoadOp::Clear(Color::TRANSPARENT),
                                store: StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });

                    if let Some(scene) = scene.as_mut() {
                        if wallpaper_only {
                            scene.render_wallpaper(&mut pass);
                        } else {
                            scene.render_into_pass(&mut pass, ctx.monitor, ctx.state);
                        }
                    }

                    if let Some(pipeline) = &self.debug_pipeline {
                        pass.set_pipeline(pipeline);
                        pass.draw(0..3, 0..1);
                    }
                }

                self.queue.submit(Some(encoder.finish()));
                self.queue.present(frame);
            }
        }

        if needs_reconfigure_now || reconfigure_after {
            configure_surface_guarded(
                &self.device,
                &self.surface,
                &self.config,
                &self.configure_gate,
            )?;
        }
        Ok(())
    }
}

/// Commands sent from the platform event loop to a monitor's independent render thread.
#[derive(Debug, Clone, Copy)]
pub enum SurfaceCommand {
    Resize { width: u32, height: u32 },
    SetPaused(bool),
    SetMonitorEnabled(bool),
    SetFpsCap(u32),
    Shutdown,
}

/// Handle to an independent per-monitor render worker thread.
/// Ensures a slow 60 Hz monitor never blocks a 144 Hz monitor.
pub struct MonitorRenderWorker {
    monitor: MonitorInfo,
    tx: mpsc::Sender<SurfaceCommand>,
    running: Arc<AtomicBool>,
    fps_tenths: Arc<AtomicU32>,
    pace_code: Arc<AtomicU32>,
    join: Option<JoinHandle<()>>,
}

impl MonitorRenderWorker {
    /// Spawns a dedicated render thread for `surface`, pacing frames to `monitor.target_frame_time()`.
    pub fn spawn(
        mut surface: MonitorSurface,
        fps_cap: u32,
        shared_state: Arc<RwLock<SharedSceneState>>,
    ) -> Self {
        let monitor = surface.monitor.clone();
        let monitor_name = monitor.name.clone();
        let (tx, rx) = mpsc::channel::<SurfaceCommand>();
        let running = Arc::new(AtomicBool::new(true));
        let running_clone = Arc::clone(&running);
        let fps_tenths = Arc::new(AtomicU32::new(0));
        let fps_clone = Arc::clone(&fps_tenths);
        let pace_code = Arc::new(AtomicU32::new(PaceHint::Calm.as_code()));
        let pace_clone = Arc::clone(&pace_code);

        let join = thread::Builder::new()
            .name(format!("de-render-{}", monitor_name))
            .spawn(move || {
                let mut paused = false;
                let mut monitor_enabled = true;
                let mut pending_clear = false;
                let mut current_fps_cap = fps_cap;
                let mut next_tick = Instant::now();
                let mut last_frame_time = Instant::now();
                let mut frames_in_window: u32 = 0;
                let mut window_start = Instant::now();
                let mut frames_for_telemetry: u32 = 0;
                let mut telemetry_start = Instant::now();

                while running_clone.load(Ordering::Relaxed) {
                    while let Ok(cmd) = rx.try_recv() {
                        match cmd {
                            SurfaceCommand::Resize { width, height } => {
                                surface.resize(width, height);
                                if paused || !monitor_enabled {
                                    pending_clear = true;
                                }
                            }
                            SurfaceCommand::SetPaused(p) => {
                                if !paused && p {
                                    pending_clear = true;
                                    fps_clone.store(0, Ordering::Relaxed);
                                }
                                if !p {
                                    pending_clear = false;
                                }
                                paused = p;
                            }
                            SurfaceCommand::SetMonitorEnabled(enabled) => {
                                if monitor_enabled && !enabled {
                                    pending_clear = true;
                                    fps_clone.store(0, Ordering::Relaxed);
                                }
                                if enabled && !paused {
                                    pending_clear = false;
                                }
                                monitor_enabled = enabled;
                            }
                            SurfaceCommand::SetFpsCap(cap) => {
                                current_fps_cap = cap;
                                next_tick = Instant::now();
                            }
                            SurfaceCommand::Shutdown => {
                                running_clone.store(false, Ordering::Relaxed);
                                break;
                            }
                        }
                    }

                    if !running_clone.load(Ordering::Relaxed) {
                        break;
                    }

                    if paused || !monitor_enabled {
                        if pending_clear {
                            match surface.clear_transparent() {
                                Ok(true) => pending_clear = false,
                                Ok(false) => {}
                                Err(err) => {
                                    tracing::warn!(
                                        monitor = %surface.monitor.name,
                                        ?err,
                                        "Failed to clear paused overlay surface"
                                    );
                                    pending_clear = false;
                                }
                            }
                        }
                        thread::sleep(Duration::from_millis(25));
                        next_tick = Instant::now();
                        last_frame_time = Instant::now();
                        continue;
                    }

                    let frame_now = Instant::now();
                    let dt = frame_now.duration_since(last_frame_time).as_secs_f32();
                    last_frame_time = frame_now;

                    let snapshot = {
                        let guard = shared_state.read().expect("SharedSceneState lock poisoned");
                        guard.clone()
                    };

                    if let Err(err) = surface.render_frame(dt, &snapshot) {
                        tracing::warn!(
                            monitor = %surface.monitor.name,
                            ?err,
                            "Overlay frame render error"
                        );
                    }

                    let pace_mode = snapshot.config.performance.pace_mode;
                    let scene_pace = surface.desired_pace();
                    let stored_code = match pace_mode {
                        PaceMode::Adaptive => scene_pace.as_code(),
                        PaceMode::Fixed => 3,
                    };
                    pace_clone.store(stored_code, Ordering::Relaxed);
                    let target_dt = paced_frame_interval(
                        &surface.monitor,
                        current_fps_cap,
                        pace_mode,
                        scene_pace,
                    );

                    frames_for_telemetry += 1;
                    let tel_elapsed = telemetry_start.elapsed();
                    if tel_elapsed >= Duration::from_millis(500) {
                        let fps = frames_for_telemetry as f32 / tel_elapsed.as_secs_f32();
                        fps_clone.store((fps * 10.0).round() as u32, Ordering::Relaxed);
                        frames_for_telemetry = 0;
                        telemetry_start = Instant::now();
                    }

                    frames_in_window += 1;
                    let elapsed = window_start.elapsed();
                    if elapsed >= Duration::from_secs(5) {
                        let fps = frames_in_window as f32 / elapsed.as_secs_f32();
                        tracing::debug!(
                            monitor = %surface.monitor.name,
                            fps = format_args!("{fps:.1}"),
                            pace = PaceHint::label_from_code(stored_code),
                            "Monitor overlay render heartbeat"
                        );
                        frames_in_window = 0;
                        window_start = Instant::now();
                    }

                    next_tick += target_dt;
                    let now = Instant::now();
                    if next_tick > now {
                        thread::sleep(next_tick - now);
                    } else {
                        next_tick = now;
                    }
                }
            })
            .expect("failed to spawn monitor render thread");

        Self {
            monitor,
            tx,
            running,
            fps_tenths,
            pace_code,
            join: Some(join),
        }
    }

    pub fn monitor_id(&self) -> u64 {
        self.monitor.id
    }

    pub fn monitor_name(&self) -> &str {
        &self.monitor.name
    }

    pub fn monitor_info(&self) -> &MonitorInfo {
        &self.monitor
    }

    pub fn current_fps(&self) -> f32 {
        self.fps_tenths.load(Ordering::Relaxed) as f32 / 10.0
    }

    pub fn current_pace_label(&self) -> &'static str {
        PaceHint::label_from_code(self.pace_code.load(Ordering::Relaxed))
    }

    pub fn send(&self, cmd: SurfaceCommand) {
        let _ = self.tx.send(cmd);
    }

    /// Signals shutdown and waits for the `wgpu::Surface` to be dropped before platform window cleanup.
    pub fn stop_and_join(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        let _ = self.tx.send(SurfaceCommand::Shutdown);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MonitorRenderWorker {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

/// Computes target frame interval from monitor refresh rate and optional user/preset FPS cap.
/// Never exceeds the monitor's physical refresh rate when a cap is active.
pub fn effective_frame_interval(monitor: &MonitorInfo, fps_cap: u32) -> Duration {
    let monitor_hz = if monitor.refresh_hz.is_finite() && monitor.refresh_hz >= 1.0 {
        monitor.refresh_hz
    } else {
        60.0
    };
    if fps_cap > 0 {
        let clamped_hz = monitor_hz.min(fps_cap as f32).max(1.0);
        return Duration::from_secs_f64(1.0 / f64::from(clamped_hz));
    }
    Duration::from_secs_f64(1.0 / f64::from(monitor_hz))
}

/// Computes target frame interval taking adaptive `PaceMode` and `PaceHint` into account.
/// Uses clean integer divisors of the monitor's refresh rate so motion stays judder-free.
pub fn paced_frame_interval(
    monitor: &MonitorInfo,
    fps_cap: u32,
    pace_mode: PaceMode,
    pace: PaceHint,
) -> Duration {
    let monitor_hz = if monitor.refresh_hz.is_finite() && monitor.refresh_hz >= 1.0 {
        monitor.refresh_hz
    } else {
        60.0
    };
    let ceiling_hz = if fps_cap > 0 {
        monitor_hz.min(fps_cap as f32).max(1.0)
    } else {
        monitor_hz
    };

    let target_hz = match (pace_mode, pace) {
        (PaceMode::Fixed, _) | (PaceMode::Adaptive, PaceHint::Interactive) => ceiling_hz,
        (PaceMode::Adaptive, PaceHint::Lively) => {
            if ceiling_hz <= 60.0 {
                ceiling_hz
            } else {
                // Floor (not ceil) keeps 144 Hz at 72 FPS instead of dropping to 48 FPS.
                let div = (monitor_hz / 60.0).floor().max(1.0);
                (monitor_hz / div).min(ceiling_hz).max(60.0)
            }
        }
        (PaceMode::Adaptive, PaceHint::Calm) => {
            if ceiling_hz <= 30.0 {
                ceiling_hz
            } else {
                let div = (monitor_hz / 28.0).round().max(1.0);
                (monitor_hz / div).clamp(20.0, 30.0).min(ceiling_hz)
            }
        }
    };

    Duration::from_secs_f64(1.0 / f64::from(target_hz.max(1.0)))
}

/// Selects the preferred composite alpha mode (`PreMultiplied` -> `PostMultiplied` -> `Inherit` -> `Opaque`).
pub fn select_alpha_mode(supported: &[CompositeAlphaMode]) -> CompositeAlphaMode {
    select_alpha_mode_with_override(supported, None)
}

/// Selects a composite alpha mode, honoring an optional `DE_MACOS_ALPHA_MODE` override
/// (`premultiplied`, `postmultiplied`, `opaque`, `inherit`) when supported by the surface.
pub fn select_alpha_mode_with_override(
    supported: &[CompositeAlphaMode],
    override_str: Option<&str>,
) -> CompositeAlphaMode {
    if let Some(raw) = override_str {
        let requested = match raw.trim().to_ascii_lowercase().as_str() {
            "premultiplied" | "pre" => Some(CompositeAlphaMode::PreMultiplied),
            "postmultiplied" | "post" => Some(CompositeAlphaMode::PostMultiplied),
            "opaque" => Some(CompositeAlphaMode::Opaque),
            "inherit" => Some(CompositeAlphaMode::Inherit),
            _ => None,
        };
        if let Some(mode) = requested
            && supported.contains(&mode)
        {
            return mode;
        }
    }
    for preferred in [
        CompositeAlphaMode::PreMultiplied,
        CompositeAlphaMode::PostMultiplied,
        CompositeAlphaMode::Inherit,
        CompositeAlphaMode::Opaque,
    ] {
        if supported.contains(&preferred) {
            return preferred;
        }
    }
    supported
        .first()
        .copied()
        .unwrap_or(CompositeAlphaMode::Opaque)
}

/// Builds `wgpu::Limits` starting from `Limits::default()` and raising storage/buffer ceilings up
/// to 512 MiB when supported by the adapter so high-DPI (Retina/5K) full-screen mask grids do not
/// hit the 128 MiB WebGPU baseline binding cap.
fn select_device_limits(adapter_limits: &Limits) -> Limits {
    const PREFERRED_MAX_BINDING_BYTES: u64 = 512 * 1024 * 1024;
    const PREFERRED_MAX_BUFFER_BYTES: u64 = 512 * 1024 * 1024;

    let mut limits = Limits::default();
    if adapter_limits.max_storage_buffer_binding_size > limits.max_storage_buffer_binding_size {
        limits.max_storage_buffer_binding_size = adapter_limits
            .max_storage_buffer_binding_size
            .min(PREFERRED_MAX_BINDING_BYTES);
    }
    if adapter_limits.max_buffer_size > limits.max_buffer_size {
        limits.max_buffer_size = adapter_limits
            .max_buffer_size
            .min(PREFERRED_MAX_BUFFER_BYTES);
    }
    limits
}

/// Probes the default platform GPU adapter (Metal on macOS, DX12 on Windows, Vulkan on Linux)
/// and returns a human-readable multi-line summary for `--diagnose`.
pub fn diagnose_gpu_adapter() -> String {
    let ctx = GpuContext::new();
    let adapter = pollster::block_on(ctx.instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::LowPower,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .or_else(|_| {
        pollster::block_on(ctx.instance.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
    });

    match adapter {
        Ok(adapter) => {
            let info = adapter.get_info();
            let features = adapter.features();
            let limits = adapter.limits();
            format!(
                "adapter: {} (backend={:?}, type={:?}, vendor=0x{:04x}, device=0x{:04x})\ndriver: {} ({})\nmax_texture_2d: {}, max_storage_buffer_binding_size: {}, features: {:?}",
                info.name,
                info.backend,
                info.device_type,
                info.vendor,
                info.device,
                info.driver,
                info.driver_info,
                limits.max_texture_dimension_2d,
                limits.max_storage_buffer_binding_size,
                features,
            )
        }
        Err(err) => format!("no suitable GPU adapter found: {err}"),
    }
}

/// Selects `Mailbox` when supported so mixed refresh-rate monitors never stall each other.
pub fn select_present_mode(supported: &[PresentMode]) -> PresentMode {
    for preferred in [
        PresentMode::Mailbox,
        PresentMode::AutoVsync,
        PresentMode::Fifo,
    ] {
        if supported.contains(&preferred) {
            return preferred;
        }
    }
    supported.first().copied().unwrap_or(PresentMode::Fifo)
}

/// Selects an appropriate non-sRGB or preferred surface format for transparent compositing.
pub fn select_surface_format(supported: &[TextureFormat]) -> TextureFormat {
    for preferred in [TextureFormat::Bgra8Unorm, TextureFormat::Rgba8Unorm] {
        if supported.contains(&preferred) {
            return preferred;
        }
    }
    supported[0]
}

fn create_debug_border_pipeline(
    device: &Device,
    format: TextureFormat,
    premultiplied: bool,
) -> RenderPipeline {
    let alpha_expr = if premultiplied {
        "return vec4<f32>(rgb * a, a);"
    } else {
        "return vec4<f32>(rgb, a);"
    };

    let shader_src = format!(
        r#"
struct VsOut {{
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {{
    var out: VsOut;
    let x = f32((idx & 1u) * 4u) - 1.0;
    let y = f32((idx & 2u) * 2u) - 1.0;
    out.pos = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>((x + 1.0) * 0.5, (1.0 - y) * 0.5);
    return out;
}}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {{
    let edge = min(min(in.uv.x, 1.0 - in.uv.x), min(in.uv.y, 1.0 - in.uv.y));
    if (edge < 0.0025) {{
        let rgb = vec3<f32>(0.45, 0.85, 1.0);
        let a = 0.35;
        {alpha_expr}
    }}
    return vec4<f32>(0.0, 0.0, 0.0, 0.0);
}}
"#
    );

    let module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("overlay-debug-border-shader"),
        source: ShaderSource::Wgsl(shader_src.into()),
    });

    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("overlay-debug-border-layout"),
        bind_group_layouts: &[],
        immediate_size: 0,
    });

    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("overlay-debug-border-pipeline"),
        layout: Some(&layout),
        vertex: VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            targets: &[Some(ColorTargetState {
                format,
                blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: PrimitiveState::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winter_events_are_independent_in_monitor_snapshots() {
        let mut state = SharedSceneState::default();
        let previous = state.clone();
        state.record_click(-10.5, 42.0);
        state.drop_all_icicles();
        state.regrow_all_icicles();
        state.record_click(0.0, 12.5);
        assert_eq!(previous.left_click_seq, 0);
        assert_eq!(previous.last_click_pos, [0.0; 2]);
        assert_eq!(state.left_click_seq, 2);
        assert_eq!(state.drop_icicles_seq, 1);
        assert_eq!(state.regrow_icicles_seq, 1);
        assert_eq!(state.last_click_pos, [0.0, 12.5]);
        assert!(state.sound_tx.is_none());
    }

    #[test]
    fn alpha_mode_prefers_premultiplied_then_postmultiplied() {
        assert_eq!(
            select_alpha_mode(&[
                CompositeAlphaMode::Opaque,
                CompositeAlphaMode::PostMultiplied,
                CompositeAlphaMode::PreMultiplied,
            ]),
            CompositeAlphaMode::PreMultiplied
        );
        assert_eq!(
            select_alpha_mode(&[
                CompositeAlphaMode::Opaque,
                CompositeAlphaMode::PostMultiplied
            ]),
            CompositeAlphaMode::PostMultiplied
        );
        assert_eq!(
            select_alpha_mode(&[CompositeAlphaMode::Opaque]),
            CompositeAlphaMode::Opaque
        );
    }

    #[test]
    fn alpha_mode_override_honors_supported_modes_and_falls_back() {
        let supported = [
            CompositeAlphaMode::Opaque,
            CompositeAlphaMode::PostMultiplied,
            CompositeAlphaMode::PreMultiplied,
        ];
        assert_eq!(
            select_alpha_mode_with_override(&supported, Some("postmultiplied")),
            CompositeAlphaMode::PostMultiplied
        );
        assert_eq!(
            select_alpha_mode_with_override(&supported, Some("OPAQUE")),
            CompositeAlphaMode::Opaque
        );
        assert_eq!(
            select_alpha_mode_with_override(&supported, Some("inherit")),
            CompositeAlphaMode::PreMultiplied
        );
        assert_eq!(
            select_alpha_mode_with_override(&supported, Some("unknown")),
            CompositeAlphaMode::PreMultiplied
        );
    }

    #[test]
    fn present_mode_prefers_mailbox_for_heterogeneous_monitors() {
        assert_eq!(
            select_present_mode(&[PresentMode::Fifo, PresentMode::Mailbox]),
            PresentMode::Mailbox
        );
        assert_eq!(select_present_mode(&[PresentMode::Fifo]), PresentMode::Fifo);
    }

    #[test]
    fn frame_interval_respects_fps_cap_or_monitor_hz() {
        let m144 = MonitorInfo {
            id: 1,
            name: "DP-1".into(),
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
            scale_factor: 1.0,
            refresh_hz: 144.0,
        };
        let m60 = MonitorInfo {
            id: 2,
            name: "HDMI-A-2".into(),
            x: 2560,
            y: 0,
            width: 1366,
            height: 768,
            scale_factor: 1.0,
            refresh_hz: 60.0,
        };
        assert!(effective_frame_interval(&m144, 0) < Duration::from_millis(8));
        assert_eq!(
            effective_frame_interval(&m144, 30),
            Duration::from_secs_f64(1.0 / 30.0)
        );
        assert_eq!(
            effective_frame_interval(&m60, 144),
            Duration::from_secs_f64(1.0 / 60.0)
        );

        let calm_144 = paced_frame_interval(&m144, 0, PaceMode::Adaptive, PaceHint::Calm);
        assert!(calm_144 >= Duration::from_millis(33));
        let lively_144 = paced_frame_interval(&m144, 0, PaceMode::Adaptive, PaceHint::Lively);
        assert!(
            lively_144 <= Duration::from_secs_f64(1.0 / 60.0),
            "Lively must stay at >=60 FPS on high-refresh monitors"
        );
        let interactive_144 =
            paced_frame_interval(&m144, 0, PaceMode::Adaptive, PaceHint::Interactive);
        assert!(interactive_144 < Duration::from_millis(8));
        let fixed_144 = paced_frame_interval(&m144, 0, PaceMode::Fixed, PaceHint::Calm);
        assert_eq!(fixed_144, interactive_144);
    }

    #[test]
    fn device_limits_raise_storage_binding_ceiling_when_adapter_supports_it() {
        let high_end = Limits {
            max_storage_buffer_binding_size: u64::from(u32::MAX - 3),
            max_buffer_size: 4 * 1024 * 1024 * 1024,
            ..Limits::default()
        };
        let selected = select_device_limits(&high_end);
        assert_eq!(selected.max_storage_buffer_binding_size, 512 * 1024 * 1024);
        assert_eq!(selected.max_buffer_size, 512 * 1024 * 1024);

        let baseline = Limits::default();
        let selected_base = select_device_limits(&baseline);
        assert_eq!(
            selected_base.max_storage_buffer_binding_size,
            baseline.max_storage_buffer_binding_size
        );
        assert_eq!(selected_base.max_buffer_size, baseline.max_buffer_size);
    }
}
