//! Ice sheet over the desktop wallpaper with window-aware cursor-scratch clearing,
//! smooth edge-to-center freeze growth, two-channel `Rg8Unorm` scratch/shavings map,
//! and rate-limited ice-dust / audio feedback events.
//!
//! CPU simulation runs in **logical** monitor-local pixels (`0..logical_w`, `0..logical_h`).
//! The packed texture buffer stores two bytes per cell (`Rg8Unorm`):
//! - `R`: scratch depth (`0` = intact ice, `255` = scratched clean)
//! - `G`: fresh crystalline shavings along the scraped boundary (settles over ~1.5s)

use bytemuck::{Pod, Zeroable};
use de_core::policy::is_own_overlay_class;
use de_core::types::{DesktopIceStyle, MonitorInfo, WindowRect};
use glam::Vec2;

use wgpu::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindingResource, Color,
    CommandEncoder, Device, Extent3d, LoadOp, Operations, RenderPassColorAttachment,
    RenderPassDescriptor, RenderPipeline, StoreOp, TextureDescriptor, TextureDimension,
    TextureFormat, TextureUsages, TextureViewDescriptor, TextureViewDimension,
};

pub(super) struct DesktopIceMaterial {
    pub(super) key: [u32; 3],
    pub(super) bind_group: BindGroup,
}

impl DesktopIceMaterial {
    pub(super) const FORMAT: TextureFormat = TextureFormat::Rgba16Float;

    pub(super) fn key(monitor: &MonitorInfo) -> [u32; 3] {
        [
            monitor.width.max(1),
            monitor.height.max(1),
            monitor.scale_factor.max(0.25).to_bits(),
        ]
    }

    pub(super) fn bake(
        device: &Device,
        encoder: &mut CommandEncoder,
        key: [u32; 3],
        pipeline: &RenderPipeline,
        ice_bind_group: &BindGroup,
        material_layout: &BindGroupLayout,
    ) -> Self {
        // Bound the cache to 53 MiB per monitor. Larger targets interpolate the material.
        let scale = (1920.0 / key[0] as f32)
            .min(1200.0 / key[1] as f32)
            .min(1.0);
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("desktop-ice-material"),
            size: Extent3d {
                width: (key[0] as f32 * scale).round().max(1.0) as u32,
                height: (key[1] as f32 * scale).round().max(1.0) as u32,
                depth_or_array_layers: 3,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: Self::FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let views = [0, 1, 2].map(|layer| {
            texture.create_view(&TextureViewDescriptor {
                dimension: Some(TextureViewDimension::D2),
                base_array_layer: layer,
                array_layer_count: Some(1),
                ..Default::default()
            })
        });
        let color_attachments = views.each_ref().map(|view| {
            Some(RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::TRANSPARENT),
                    store: StoreOp::Store,
                },
            })
        });
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("desktop-ice-bake"),
                color_attachments: &color_attachments,
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, ice_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        let view = texture.create_view(&TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("desktop-ice-material-bg"),
            layout: material_layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(&view),
            }],
        });
        Self { key, bind_group }
    }
}

const CELL_LOGICAL: f32 = 7.0;
const MAX_GRID_W: usize = 512;
const MAX_GRID_H: usize = 320;
const DEFAULT_REFREEZE_RATE: f32 = 0.06;
const BRUSH_RADIUS: f32 = 30.0;
const EDGE_RING_MULT: f32 = 1.38;

/// Wayland hover deadzone (logical px/s) when left mouse button is not held.
const HOVER_DEADZONE_SPEED: f32 = 95.0;
const HOVER_MAX_SPEED: f32 = 520.0;
const HOVER_MAX_STRENGTH: f32 = 0.72;

/// Smooth ice growth (`0 -> 1` in ~2.5s) and melt when disabled (~1.5s).
const GROWTH_RATE_PER_SEC: f32 = 1.0 / 2.5;
const MELT_RATE_PER_SEC: f32 = 1.0 / 1.5;

/// Exponential decay rate for fresh scraped shavings (`G` channel, settles in ~1.5s).
const EDGE_DECAY_RATE: f32 = 3.2;

/// Minimum interval between emitted `IceScratchEvent`s (~20 Hz).
const SCRATCH_EVENT_MIN_INTERVAL_SECS: f32 = 1.0 / 20.0;

/// Minimum change threshold before repacking bytes and flagging a GPU texture upload.
const DIRTY_DELTA_THRESHOLD: f32 = 1e-4;

/// Converts [`DesktopIceStyle`] into the WGSL `u.style` discriminant.
pub fn desktop_ice_style_id(style: DesktopIceStyle) -> u32 {
    match style {
        DesktopIceStyle::Crystalline => 0,
        DesktopIceStyle::Frosted => 1,
        DesktopIceStyle::Cracked => 2,
    }
}

/// GPU uniform block for `desktop_ice.wgsl` (80 bytes, 16-byte aligned).
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default, PartialEq)]
pub struct DesktopIceUniforms {
    /// Physical monitor dimensions in pixels.
    pub screen_size: [f32; 2],
    /// DPI / scale factor (`monitor.scale_factor.max(0.25)`).
    pub dpi: f32,
    /// Elapsed animation time in seconds.
    pub time: f32,
    /// Visual ice intensity (`0..=1`).
    pub intensity: f32,
    /// Smooth edge-to-center freeze progression (`0..=1`).
    pub growth: f32,
    /// Crystal optical style (`0 = Crystalline`, `1 = Frosted`, `2 = Cracked`).
    pub style: u32,
    /// Refraction offset multiplier for Liquid Glass backdrop (`0..=1.5`).
    pub refraction_strength: f32,
    /// Frosted blur mix strength (`0..=1`).
    pub blur_strength: f32,
    /// Non-zero when `backdrop_sharp_tex` and `backdrop_blur_tex` contain valid wallpaper imagery.
    pub has_backdrop: u32,
    /// Non-zero when swapchain expects premultiplied alpha output.
    pub premultiplied: u32,
    /// Time-of-day tint strength (`0..=1`).
    pub time_of_day_tint: f32,
    /// Local wall-clock hour (`0..24`).
    pub time_of_day_hour: f32,
    /// Stable per-monitor procedural seed.
    pub monitor_seed: f32,
    /// Number of active entries in `windows: array<GpuWindowRect>`.
    pub window_count: u32,
    /// Non-zero when garland lighting is enabled.
    pub garland_enabled: u32,
    /// Number of active entries in `garland_bulbs: array<BulbInstance>`.
    pub bulb_count: u32,
    pub _pad: [u32; 3],
}

/// Cursor sample in logical monitor-local pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DesktopIceCursor {
    pub pos: [f32; 2],
    pub prev: Option<[f32; 2]>,
    /// Logical pixels per second; slow hover below 95 px/s does not mark the ice.
    pub speed: f32,
    /// Left button held (where the backend reports it); hover speed scratches on
    /// compositors that do not forward button state.
    pub left_down: bool,
    pub valid: bool,
}

/// Rate-limited feedback event emitted when the cursor actively scrapes desktop ice.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct IceScratchEvent {
    /// Cursor position in logical monitor-local pixels.
    pub pos_logical: Vec2,
    /// Cursor velocity in logical pixels per second.
    pub vel_logical: Vec2,
    /// Normalized scrape intensity (`0..=1`).
    pub intensity: f32,
}

/// Per-frame output from [`DesktopIceSim::step_ice`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DesktopIceStepOutput {
    /// True when new ice was scratched this frame.
    pub touched: bool,
    /// True while existing scratches are refreezing or scraped shavings are settling.
    pub active_refreeze: bool,
    /// True while the ice sheet is actively growing in or melting out.
    pub active_growth: bool,
    /// Rate-limited scrape feedback events for ice-dust debris and brush audio.
    pub scratch_events: Vec<IceScratchEvent>,
}

/// Returns true if `pos_logical` (monitor-local logical px) is covered by a visible
/// non-wallpaper window or panel on `monitor`.
///
/// Minimized windows, windows on other virtual desktops, our own overlay windows, and
/// full-screen desktop background windows (`is_desktop_or_panel` covering >= 88% of the
/// monitor area, such as `plasmashell` desktop) are excluded. Normal panels/taskbars and
/// application windows DO cover the wallpaper and block scratching.
pub fn is_covered_by_window(
    monitor: &MonitorInfo,
    windows: &[WindowRect],
    pos_logical: [f32; 2],
) -> bool {
    let blocking = collect_blocking_rects(monitor, windows);
    is_point_covered(pos_logical[0], pos_logical[1], &blocking)
}

fn collect_blocking_rects(monitor: &MonitorInfo, windows: &[WindowRect]) -> Vec<[f32; 4]> {
    let mon_w = monitor.logical_width().max(1.0);
    let mon_h = monitor.logical_height().max(1.0);
    let mon_area = mon_w * mon_h;
    let mut rects = Vec::with_capacity(windows.len());

    for w in windows {
        if w.width == 0 || w.height == 0 {
            continue;
        }
        if w.is_minimized || w.is_on_other_desktop || is_own_overlay_class(&w.app_class) {
            continue;
        }
        let lx = (w.x - monitor.x) as f32;
        let ly = (w.y - monitor.y) as f32;
        let lw = w.width as f32;
        let lh = w.height as f32;
        let rx = lx + lw;
        let ry = ly + lh;
        if rx <= 0.0 || ry <= 0.0 || lx >= mon_w || ly >= mon_h {
            continue;
        }
        // Exclude full-screen desktop/wallpaper windows (e.g. plasmashell desktop)
        // while keeping regular panels/docks and normal application windows as blockers.
        if w.is_desktop_or_panel {
            let clipped_w = (rx.min(mon_w) - lx.max(0.0)).max(0.0);
            let clipped_h = (ry.min(mon_h) - ly.max(0.0)).max(0.0);
            if clipped_w * clipped_h >= mon_area * 0.88 {
                continue;
            }
        }
        rects.push([lx, ly, rx, ry]);
    }
    rects
}

#[inline]
fn is_point_covered(x: f32, y: f32, blocking: &[[f32; 4]]) -> bool {
    blocking
        .iter()
        .any(|r| x >= r[0] && x < r[2] && y >= r[1] && y < r[3])
}

/// Per-monitor scratch & fresh-shavings simulation for the desktop wallpaper ice sheet.
pub struct DesktopIceSim {
    grid_w: usize,
    grid_h: usize,
    logical_w: f32,
    logical_h: f32,
    /// `R` channel: scratch depth (`0..=1`, 0 = intact ice, 1 = wiped clean).
    scratch: Vec<f32>,
    /// `G` channel: fresh crystalline shavings along scraped borders (`0..=1`).
    edge: Vec<f32>,
    /// Interleaved `Rg8Unorm` bytes (`2 * grid_w * grid_h`).
    bytes: Vec<u8>,
    /// Smooth edge-to-center freeze progression (`0..=1`).
    growth: f32,
    /// Accumulated sub-threshold delta so very slow refreeze still uploads smoothly.
    pending_delta: f32,
    /// Remaining cooldown before the next `IceScratchEvent` can be emitted.
    event_cooldown: f32,
    dirty: bool,
    has_scratch: bool,
    has_edge: bool,
    ready: bool,
}

impl Default for DesktopIceSim {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopIceSim {
    pub fn new() -> Self {
        Self {
            grid_w: 0,
            grid_h: 0,
            logical_w: 0.0,
            logical_h: 0.0,
            scratch: Vec::new(),
            edge: Vec::new(),
            bytes: Vec::new(),
            growth: 0.0,
            pending_delta: 0.0,
            event_cooldown: 0.0,
            dirty: true,
            has_scratch: false,
            has_edge: false,
            ready: false,
        }
    }

    /// Rebuilds the grid when the monitor's logical size changes.
    pub fn ensure_size(&mut self, monitor: &MonitorInfo) {
        let logical_w = monitor.logical_width().max(2.0);
        let logical_h = monitor.logical_height().max(2.0);
        let mut cell = CELL_LOGICAL;
        if logical_w / cell > MAX_GRID_W as f32 {
            cell = logical_w / MAX_GRID_W as f32;
        }
        if logical_h / cell > MAX_GRID_H as f32 {
            cell = logical_h / MAX_GRID_H as f32;
        }
        let grid_w = (logical_w / cell).ceil().max(1.0) as usize;
        let grid_h = (logical_h / cell).ceil().max(1.0) as usize;

        if self.ready
            && self.grid_w == grid_w
            && self.grid_h == grid_h
            && (self.logical_w - logical_w).abs() < 0.5
            && (self.logical_h - logical_h).abs() < 0.5
        {
            return;
        }

        let cell_count = grid_w * grid_h;
        self.grid_w = grid_w;
        self.grid_h = grid_h;
        self.logical_w = logical_w;
        self.logical_h = logical_h;
        self.scratch.resize(cell_count, 0.0);
        self.scratch.fill(0.0);
        self.edge.resize(cell_count, 0.0);
        self.edge.fill(0.0);
        self.bytes.resize(cell_count * 2, 0);
        self.bytes.fill(0);
        self.pending_delta = 0.0;
        self.has_scratch = false;
        self.has_edge = false;
        self.ready = true;
        self.dirty = true;
    }

    /// Advances smooth growth/melt, refreezing, fresh-shavings settling, and window-aware
    /// cursor scratching.
    #[allow(clippy::too_many_arguments)]
    pub fn step_ice(
        &mut self,
        monitor: &MonitorInfo,
        windows: &[WindowRect],
        dt: f32,
        enabled: bool,
        intensity: f32,
        refreeze_rate: f32,
        cursor: Option<DesktopIceCursor>,
    ) -> DesktopIceStepOutput {
        self.ensure_size(monitor);
        if !self.ready {
            return DesktopIceStepOutput::default();
        }

        let dt = if dt.is_finite() {
            dt.clamp(0.0, 0.1)
        } else {
            0.0
        };
        let intensity = if intensity.is_finite() {
            intensity.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let refreeze_rate = if refreeze_rate.is_finite() {
            refreeze_rate.clamp(0.0, 0.5)
        } else {
            DEFAULT_REFREEZE_RATE
        };

        self.event_cooldown = (self.event_cooldown - dt).max(0.0);

        // Smooth edge-to-center freeze growth when enabled, smooth melt when disabled.
        let prev_growth = self.growth;
        if enabled && intensity > 0.001 {
            self.growth = (self.growth + dt * GROWTH_RATE_PER_SEC).min(1.0);
        } else {
            self.growth = (self.growth - dt * MELT_RATE_PER_SEC).max(0.0);
        }
        let active_growth = (self.growth - prev_growth).abs() > 1e-5;

        if !enabled || intensity <= 0.001 {
            if self.growth <= 0.0 {
                self.clear();
            } else if self.has_edge {
                // Let fresh shavings settle while ice melts out.
                let edge_decay = (-EDGE_DECAY_RATE * dt).exp();
                let mut max_delta = 0.0f32;
                let mut any_edge = false;
                for e in &mut self.edge {
                    if *e > 0.0 {
                        let old = *e;
                        *e *= edge_decay;
                        if *e < 0.004 {
                            *e = 0.0;
                        }
                        max_delta = max_delta.max((old - *e).abs());
                        if *e > 0.0 {
                            any_edge = true;
                        }
                    }
                }
                self.has_edge = any_edge;
                if max_delta > 0.0 {
                    self.pending_delta += max_delta;
                    if self.pending_delta > DIRTY_DELTA_THRESHOLD {
                        self.pack_bytes();
                        self.pending_delta = 0.0;
                        self.dirty = true;
                    }
                }
            }
            return DesktopIceStepOutput {
                touched: false,
                active_refreeze: false,
                active_growth,
                scratch_events: Vec::new(),
            };
        }

        let mut max_delta = 0.0f32;
        let mut active_refreeze = false;

        // Refreeze existing scratches.
        if self.has_scratch && refreeze_rate > 1e-5 && dt > 0.0 {
            let decay = (-refreeze_rate * dt).exp();
            let mut any_scratch = false;
            for value in &mut self.scratch {
                if *value > 0.0 {
                    let old = *value;
                    *value *= decay;
                    if *value < 0.004 {
                        *value = 0.0;
                    }
                    max_delta = max_delta.max((old - *value).abs());
                    if *value > 0.0 {
                        any_scratch = true;
                    }
                }
            }
            self.has_scratch = any_scratch;
            active_refreeze = true;
        }

        // Settle fresh scraped shavings (G channel, ~1.5s).
        if self.has_edge && dt > 0.0 {
            let edge_decay = (-EDGE_DECAY_RATE * dt).exp();
            let mut any_edge = false;
            for value in &mut self.edge {
                if *value > 0.0 {
                    let old = *value;
                    *value *= edge_decay;
                    if *value < 0.004 {
                        *value = 0.0;
                    }
                    max_delta = max_delta.max((old - *value).abs());
                    if *value > 0.0 {
                        any_edge = true;
                    }
                }
            }
            self.has_edge = any_edge;
            active_refreeze = true;
        }

        let mut touched = false;
        let mut scratch_events = Vec::new();

        if let Some(c) = cursor.filter(|c| c.valid) {
            let speed = if c.speed.is_finite() {
                c.speed.max(0.0)
            } else {
                0.0
            };
            let strength = if c.left_down {
                1.0
            } else if speed < HOVER_DEADZONE_SPEED {
                0.0
            } else {
                smoothstep(HOVER_DEADZONE_SPEED, HOVER_MAX_SPEED, speed) * HOVER_MAX_STRENGTH
            };

            if strength > 0.01 {
                let blocking = collect_blocking_rects(monitor, windows);
                // Do not scratch when the cursor itself is over a visible window or panel.
                if !is_point_covered(c.pos[0], c.pos[1], &blocking) {
                    let mut prev = c.prev.unwrap_or(c.pos);
                    let jump =
                        ((c.pos[0] - prev[0]).powi(2) + (c.pos[1] - prev[1]).powi(2)).sqrt();
                    if !jump.is_finite()
                        || jump > 260.0
                        || is_point_covered(prev[0], prev[1], &blocking)
                    {
                        prev = c.pos;
                    }

                    let brush = BRUSH_RADIUS * (0.75 + 0.25 * strength);
                    let brush_sq = (brush * brush).max(1.0);
                    let edge_outer = brush * EDGE_RING_MULT;
                    let edge_outer_sq = edge_outer * edge_outer;

                    let cell_w = (self.logical_w / self.grid_w as f32).max(0.5);
                    let cell_h = (self.logical_h / self.grid_h as f32).max(0.5);

                    let min_x = prev[0].min(c.pos[0]) - edge_outer;
                    let max_x = prev[0].max(c.pos[0]) + edge_outer;
                    let min_y = prev[1].min(c.pos[1]) - edge_outer;
                    let max_y = prev[1].max(c.pos[1]) + edge_outer;
                    let gx0 = ((min_x / cell_w).floor() as i32).clamp(0, self.grid_w as i32 - 1);
                    let gx1 = ((max_x / cell_w).ceil() as i32).clamp(0, self.grid_w as i32 - 1);
                    let gy0 = ((min_y / cell_h).floor() as i32).clamp(0, self.grid_h as i32 - 1);
                    let gy1 = ((max_y / cell_h).ceil() as i32).clamp(0, self.grid_h as i32 - 1);

                    let mut fresh_scrape_peak = 0.0f32;

                    // Pass 1: carve scratch depth (R channel), skipping cells covered by
                    // windows or whose closest segment point falls behind a window.
                    for gy in gy0..=gy1 {
                        let wy = (gy as f32 + 0.5) * cell_h;
                        let row = gy as usize * self.grid_w;
                        for gx in gx0..=gx1 {
                            let wx = (gx as f32 + 0.5) * cell_w;
                            if is_point_covered(wx, wy, &blocking) {
                                continue;
                            }
                            let (dist_sq, cx, cy) =
                                point_segment_closest(wx, wy, prev[0], prev[1], c.pos[0], c.pos[1]);
                            if dist_sq >= brush_sq {
                                continue;
                            }
                            if !blocking.is_empty() && is_point_covered(cx, cy, &blocking) {
                                continue;
                            }
                            let q = 1.0 - (dist_sq / brush_sq).sqrt();
                            let target = (strength * (0.38 + 0.62 * q)).clamp(0.0, 1.0);
                            let idx = row + gx as usize;
                            let delta = target - self.scratch[idx];
                            if delta > DIRTY_DELTA_THRESHOLD {
                                self.scratch[idx] = target;
                                max_delta = max_delta.max(delta);
                                fresh_scrape_peak = fresh_scrape_peak.max(delta);
                                touched = true;
                            }
                        }
                    }

                    // Pass 2: stamp sparkling fresh scraped shavings (G channel) along the
                    // broken crystal rim only when new ice was actually scraped.
                    if fresh_scrape_peak > 0.005 {
                        let fresh_factor = (fresh_scrape_peak * 2.5).clamp(0.2, 1.0);
                        for gy in gy0..=gy1 {
                            let wy = (gy as f32 + 0.5) * cell_h;
                            let row = gy as usize * self.grid_w;
                            for gx in gx0..=gx1 {
                                let wx = (gx as f32 + 0.5) * cell_w;
                                if is_point_covered(wx, wy, &blocking) {
                                    continue;
                                }
                                let (dist_sq, cx, cy) = point_segment_closest(
                                    wx, wy, prev[0], prev[1], c.pos[0], c.pos[1],
                                );
                                if dist_sq >= edge_outer_sq {
                                    continue;
                                }
                                if !blocking.is_empty() && is_point_covered(cx, cy, &blocking) {
                                    continue;
                                }
                                let norm = dist_sq.sqrt() / brush;
                                if norm < 0.45 {
                                    continue;
                                }
                                let ring = (-((norm - 0.96) / 0.28).powi(2)).exp();
                                let idx = row + gx as usize;
                                let ice_presence = 1.0 - self.scratch[idx] * 0.55;
                                let target_edge =
                                    (ring * strength * fresh_factor * ice_presence).clamp(0.0, 1.0);
                                let delta = target_edge - self.edge[idx];
                                if delta > DIRTY_DELTA_THRESHOLD {
                                    self.edge[idx] = target_edge;
                                    max_delta = max_delta.max(delta);
                                    self.has_edge = true;
                                }
                            }
                        }
                    }

                    if touched {
                        self.has_scratch = true;
                        if self.event_cooldown <= 0.0 {
                            let seg = Vec2::new(c.pos[0] - prev[0], c.pos[1] - prev[1]);
                            let seg_len = seg.length();
                            let vel_logical = if seg_len > 0.5 {
                                let mag = speed.max(seg_len / dt.max(1e-3)).min(2400.0);
                                (seg / seg_len) * mag
                            } else {
                                Vec2::ZERO
                            };
                            let ev_intensity = (strength
                                * (0.45 + 0.55 * (fresh_scrape_peak * 2.5).clamp(0.0, 1.0))
                                * intensity)
                                .clamp(0.05, 1.0);
                            scratch_events.push(IceScratchEvent {
                                pos_logical: Vec2::new(c.pos[0], c.pos[1]),
                                vel_logical,
                                intensity: ev_intensity,
                            });
                            self.event_cooldown = SCRATCH_EVENT_MIN_INTERVAL_SECS;
                        }
                    }
                }
            }
        }

        if max_delta > 0.0 {
            self.pending_delta += max_delta;
            if touched || self.pending_delta > DIRTY_DELTA_THRESHOLD {
                self.pack_bytes();
                self.pending_delta = 0.0;
                self.dirty = true;
            }
        }

        DesktopIceStepOutput {
            touched,
            active_refreeze,
            active_growth,
            scratch_events,
        }
    }

    /// Backwards-compatible wrapper around [`Self::step_ice`] for single-argument callers.
    pub fn step(
        &mut self,
        monitor: &MonitorInfo,
        dt: f32,
        enabled: bool,
        cursor: Option<DesktopIceCursor>,
    ) -> bool {
        if !enabled {
            self.clear();
            self.growth = 0.0;
            return false;
        }
        self.step_ice(
            monitor,
            &[],
            dt,
            enabled,
            1.0,
            DEFAULT_REFREEZE_RATE,
            cursor,
        )
        .touched
    }

    /// Clears all scratches and fresh shavings and requests one zeroed upload if needed.
    pub fn clear(&mut self) {
        if self.has_scratch || self.has_edge {
            self.scratch.fill(0.0);
            self.edge.fill(0.0);
            self.bytes.fill(0);
            self.has_scratch = false;
            self.has_edge = false;
            self.pending_delta = 0.0;
            self.dirty = true;
        }
    }

    /// Clears all scratches/shavings and resets freeze growth to `0.0` so the ice sheet
    /// smoothly regrows from the edges inward.
    pub fn reset(&mut self) {
        self.clear();
        self.growth = 0.0;
        self.event_cooldown = 0.0;
    }

    /// Current smooth edge-to-center freeze growth (`0..=1`).
    pub fn growth(&self) -> f32 {
        self.growth
    }

    pub fn is_ready(&self) -> bool {
        self.ready
    }

    pub fn has_scratch(&self) -> bool {
        self.has_scratch
    }

    pub fn grid_size(&self) -> (u32, u32) {
        (self.grid_w as u32, self.grid_h as u32)
    }

    /// Interleaved `Rg8Unorm` texture bytes (`2 * grid_w * grid_h`).
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Returns and clears the pending-upload flag.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// Forces the next frame to upload the scratch texture again (GPU resources were rebuilt).
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    fn pack_bytes(&mut self) {
        for (idx, (&s, &e)) in self.scratch.iter().zip(&self.edge).enumerate() {
            let base = idx * 2;
            self.bytes[base] = (s.clamp(0.0, 1.0) * 255.0).round() as u8;
            self.bytes[base + 1] = (e.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let denom = (edge1 - edge0).max(1e-6);
    let t = ((x - edge0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Returns `(dist_sq, closest_x, closest_y)` from point `(px, py)` to segment `(ax, ay)-(bx, by)`.
#[inline]
fn point_segment_closest(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> (f32, f32, f32) {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = (bax * bax + bay * bay).max(1e-6);
    let t = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
    let cx = ax + bax * t;
    let cy = ay + bay * t;
    let dx = px - cx;
    let dy = py - cy;
    (dx * dx + dy * dy, cx, cy)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor() -> MonitorInfo {
        MonitorInfo {
            id: 1,
            name: "TEST".into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
            refresh_hz: 60.0,
        }
    }

    fn sample_window(x: i32, y: i32, w: u32, h: u32) -> WindowRect {
        WindowRect {
            id: 42,
            x,
            y,
            width: w,
            height: h,
            z_order: 1,
            is_minimized: false,
            is_fullscreen: false,
            is_desktop_or_panel: false,
            is_maximized: false,
            is_on_other_desktop: false,
            app_class: "firefox".into(),
        }
    }

    #[test]
    fn grid_covers_monitor_and_packs_rg8_bytes() {
        let m = monitor();
        let mut sim = DesktopIceSim::new();
        sim.ensure_size(&m);
        let (w, h) = sim.grid_size();
        assert!(w > 100 && h > 50, "grid should be reasonably fine");
        assert!(w <= MAX_GRID_W as u32 && h <= MAX_GRID_H as u32);
        assert_eq!(sim.bytes().len(), (w * h * 2) as usize);
    }

    #[test]
    fn scratching_is_blocked_over_visible_windows_and_panels_but_not_desktop_bg() {
        let m = monitor();
        let mut sim = DesktopIceSim::new();
        sim.ensure_size(&m);
        let _ = sim.take_dirty();

        let app_win = sample_window(300, 200, 500, 400);
        let taskbar = WindowRect {
            id: 100,
            x: 0,
            y: 1030,
            width: 1920,
            height: 50,
            z_order: 2,
            is_desktop_or_panel: true,
            app_class: "plasmashell".into(),
            ..Default::default()
        };
        let desktop_bg = WindowRect {
            id: 101,
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            z_order: 0,
            is_desktop_or_panel: true,
            app_class: "plasmashell".into(),
            ..Default::default()
        };
        let minimized_win = WindowRect {
            id: 102,
            x: 100,
            y: 100,
            width: 200,
            height: 200,
            is_minimized: true,
            app_class: "code".into(),
            ..Default::default()
        };
        let other_desk_win = WindowRect {
            id: 103,
            x: 100,
            y: 100,
            width: 200,
            height: 200,
            is_on_other_desktop: true,
            app_class: "code".into(),
            ..Default::default()
        };
        let own_overlay = WindowRect {
            id: 104,
            x: 100,
            y: 100,
            width: 200,
            height: 200,
            app_class: "desktopeffects".into(),
            ..Default::default()
        };
        let windows = vec![
            desktop_bg,
            app_win,
            taskbar,
            minimized_win,
            other_desk_win,
            own_overlay,
        ];

        // Over visible application window -> blocked.
        let over_app = DesktopIceCursor {
            pos: [500.0, 350.0],
            prev: Some([450.0, 350.0]),
            speed: 800.0,
            left_down: true,
            valid: true,
        };
        let out_app = sim.step_ice(&m, &windows, 1.0 / 60.0, true, 0.8, 0.06, Some(over_app));
        assert!(!out_app.touched);
        assert!(out_app.scratch_events.is_empty());
        assert!(sim.bytes().iter().all(|&b| b == 0));

        // Over taskbar panel -> blocked.
        let over_panel = DesktopIceCursor {
            pos: [960.0, 1055.0],
            prev: Some([920.0, 1055.0]),
            speed: 600.0,
            left_down: true,
            valid: true,
        };
        let out_panel = sim.step_ice(&m, &windows, 1.0 / 60.0, true, 0.8, 0.06, Some(over_panel));
        assert!(!out_panel.touched);
        assert!(sim.bytes().iter().all(|&b| b == 0));

        // Over wallpaper (only covered by desktop_bg, minimized, other-desktop, own overlay) -> scratches!
        let over_wall = DesktopIceCursor {
            pos: [150.0, 150.0],
            prev: Some([120.0, 150.0]),
            speed: 600.0,
            left_down: true,
            valid: true,
        };
        let out_wall = sim.step_ice(&m, &windows, 1.0 / 60.0, true, 0.8, 0.06, Some(over_wall));
        assert!(out_wall.touched);
        assert_eq!(out_wall.scratch_events.len(), 1);
        assert!(sim.bytes().as_chunks::<2>().0.iter().any(|rg| rg[0] > 0));
        assert!(sim.bytes().as_chunks::<2>().0.iter().any(|rg| rg[1] > 0));
    }

    #[test]
    fn sweeping_across_narrow_window_never_scratches_behind_it() {
        let m = monitor();
        let mut sim = DesktopIceSim::new();
        sim.ensure_size(&m);

        // Narrow vertical window spanning x in [400..480], y in [200..600].
        let narrow = [sample_window(400, 200, 80, 400)];
        let sweep = DesktopIceCursor {
            pos: [520.0, 400.0],
            prev: Some([360.0, 400.0]),
            speed: 900.0,
            left_down: true,
            valid: true,
        };
        let out = sim.step_ice(&m, &narrow, 1.0 / 60.0, true, 0.8, 0.06, Some(sweep));
        assert!(out.touched);

        let (gw, gh) = sim.grid_size();
        let cell_w = m.logical_width() / gw as f32;
        let cell_h = m.logical_height() / gh as f32;
        for gy in 0..gh {
            let wy = (gy as f32 + 0.5) * cell_h;
            for gx in 0..gw {
                let wx = (gx as f32 + 0.5) * cell_w;
                if (400.0..480.0).contains(&wx) && (200.0..600.0).contains(&wy) {
                    let base = (gy as usize * gw as usize + gx as usize) * 2;
                    assert_eq!(
                        sim.bytes()[base],
                        0,
                        "cell ({wx}, {wy}) behind window must stay unscratched"
                    );
                    assert_eq!(
                        sim.bytes()[base + 1],
                        0,
                        "edge shaving ({wx}, {wy}) behind window must stay 0"
                    );
                }
            }
        }
    }

    #[test]
    fn hover_deadzone_blocks_slow_cursor_and_left_down_scratches_immediately() {
        let m = monitor();
        let mut sim = DesktopIceSim::new();
        sim.ensure_size(&m);
        let _ = sim.take_dirty();

        // Slow hover (< 95 px/s) without left_down must NOT scratch.
        let slow_hover = DesktopIceCursor {
            pos: [400.0, 300.0],
            prev: Some([398.0, 300.0]),
            speed: 80.0,
            left_down: false,
            valid: true,
        };
        let out = sim.step_ice(&m, &[], 1.0 / 60.0, true, 0.75, 0.06, Some(slow_hover));
        assert!(!out.touched);
        assert!(out.scratch_events.is_empty());
        assert!(!sim.take_dirty());

        // Fast hover (> 95 px/s) without left_down scratches smoothly.
        let fast_hover = DesktopIceCursor {
            pos: [420.0, 300.0],
            prev: Some([400.0, 300.0]),
            speed: 350.0,
            left_down: false,
            valid: true,
        };
        let out_fast = sim.step_ice(&m, &[], 1.0 / 60.0, true, 0.75, 0.06, Some(fast_hover));
        assert!(out_fast.touched);
        assert!(sim.take_dirty());

        // Stationary left_down scratches immediately at full strength.
        sim.clear();
        let _ = sim.take_dirty();
        let press = DesktopIceCursor {
            pos: [700.0, 500.0],
            prev: None,
            speed: 0.0,
            left_down: true,
            valid: true,
        };
        let out_press = sim.step_ice(&m, &[], 1.0 / 60.0, true, 0.75, 0.06, Some(press));
        assert!(out_press.touched);
        assert!(sim.take_dirty());
        let peak_r = sim
            .bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|rg| rg[0])
            .max()
            .unwrap_or(0);
        assert!(peak_r >= 220, "left_down should carve a deep scratch, got {peak_r}");
    }

    #[test]
    fn smooth_growth_refreeze_and_idle_dirty_settle() {
        let m = monitor();
        let mut sim = DesktopIceSim::new();
        sim.ensure_size(&m);
        let _ = sim.take_dirty();
        assert_eq!(sim.growth(), 0.0);

        // Grow over ~2.5s (160 frames at 60Hz).
        let mut saw_growth = false;
        for _ in 0..160 {
            let out = sim.step_ice(&m, &[], 1.0 / 60.0, true, 0.75, 0.06, None);
            saw_growth |= out.active_growth;
        }
        assert!(saw_growth);
        assert!((sim.growth() - 1.0).abs() < 1e-4);

        // Idle at full growth with no scratches -> not dirty, not refreezing, not growing.
        let idle = sim.step_ice(&m, &[], 1.0 / 60.0, true, 0.75, 0.06, None);
        assert!(!idle.active_growth);
        assert!(!idle.active_refreeze);
        assert!(!sim.take_dirty());

        // Scratch, then let it fully refreeze and settle.
        let cursor = DesktopIceCursor {
            pos: [400.0, 300.0],
            prev: Some([300.0, 300.0]),
            speed: 900.0,
            left_down: true,
            valid: true,
        };
        let scratched = sim.step_ice(&m, &[], 1.0 / 60.0, true, 0.75, 0.12, Some(cursor));
        assert!(scratched.touched);
        assert!(sim.take_dirty());

        for _ in 0..8_000 {
            let _ = sim.step_ice(&m, &[], 1.0 / 60.0, true, 0.75, 0.12, None);
        }
        let _ = sim.take_dirty(); // drain final zero upload if it occurred on last step
        let settled = sim.step_ice(&m, &[], 1.0 / 60.0, true, 0.75, 0.12, None);
        assert!(!settled.active_refreeze);
        assert!(!settled.active_growth);
        assert!(!sim.take_dirty());
        assert!(sim.bytes().iter().all(|&b| b == 0));

        // reset() returns growth to 0 and clears state.
        sim.reset();
        assert_eq!(sim.growth(), 0.0);
    }

    #[test]
    fn scratch_events_are_rate_limited() {
        let m = monitor();
        let mut sim = DesktopIceSim::new();
        sim.ensure_size(&m);
        let mut total_events = 0usize;
        // 60 frames = 1 second of continuous scratching across fresh ice.
        for i in 0..60 {
            let x = 100.0 + i as f32 * 25.0;
            let cursor = DesktopIceCursor {
                pos: [x, 400.0],
                prev: Some([x - 25.0, 400.0]),
                speed: 1500.0,
                left_down: true,
                valid: true,
            };
            let out = sim.step_ice(&m, &[], 1.0 / 60.0, true, 0.8, 0.06, Some(cursor));
            total_events += out.scratch_events.len();
        }
        assert!(
            (15..=25).contains(&total_events),
            "expected ~20 Hz rate-limited events over 1s, got {total_events}"
        );
    }

    #[test]
    fn legacy_step_disabling_clears_scratch() {
        let m = monitor();
        let mut sim = DesktopIceSim::new();
        sim.ensure_size(&m);
        let cursor = DesktopIceCursor {
            pos: [100.0, 100.0],
            prev: None,
            speed: 0.0,
            left_down: true,
            valid: true,
        };
        assert!(sim.step(&m, 1.0 / 60.0, true, Some(cursor)));
        assert!(sim.has_scratch);
        assert!(!sim.step(&m, 1.0 / 60.0, false, None));
        assert!(!sim.has_scratch);
        assert!(sim.bytes().iter().all(|&b| b == 0));
    }

    #[test]
    fn uniforms_layout_and_wgsl_validate_cleanly() {
        assert_eq!(std::mem::size_of::<DesktopIceUniforms>(), 80);
        assert_eq!(std::mem::size_of::<DesktopIceUniforms>() % 16, 0);
        assert_eq!(std::mem::offset_of!(DesktopIceUniforms, screen_size), 0);
        assert_eq!(std::mem::offset_of!(DesktopIceUniforms, dpi), 8);
        assert_eq!(std::mem::offset_of!(DesktopIceUniforms, time), 12);
        assert_eq!(std::mem::offset_of!(DesktopIceUniforms, intensity), 16);
        assert_eq!(std::mem::offset_of!(DesktopIceUniforms, growth), 20);
        assert_eq!(std::mem::offset_of!(DesktopIceUniforms, style), 24);
        assert_eq!(
            std::mem::offset_of!(DesktopIceUniforms, refraction_strength),
            28
        );
        assert_eq!(std::mem::offset_of!(DesktopIceUniforms, blur_strength), 32);
        assert_eq!(std::mem::offset_of!(DesktopIceUniforms, has_backdrop), 36);
        assert_eq!(std::mem::offset_of!(DesktopIceUniforms, premultiplied), 40);
        assert_eq!(
            std::mem::offset_of!(DesktopIceUniforms, time_of_day_tint),
            44
        );
        assert_eq!(
            std::mem::offset_of!(DesktopIceUniforms, time_of_day_hour),
            48
        );
        assert_eq!(std::mem::offset_of!(DesktopIceUniforms, monitor_seed), 52);
        assert_eq!(std::mem::offset_of!(DesktopIceUniforms, window_count), 56);
        assert_eq!(
            std::mem::offset_of!(DesktopIceUniforms, garland_enabled),
            60
        );
        assert_eq!(std::mem::offset_of!(DesktopIceUniforms, bulb_count), 64);

        let src = include_str!("../shaders/desktop_ice.wgsl");
        let module = naga::front::wgsl::parse_str(src).unwrap_or_else(|e| {
            panic!(
                "WGSL parse failed for desktop_ice.wgsl:\n{}",
                e.emit_to_string(src)
            )
        });
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .unwrap_or_else(|e| panic!("WGSL validation failed for desktop_ice.wgsl: {e:?}"));

        // Verify WGSL DesktopIceUniforms struct span and member offsets match Rust exactly.
        let (_, ty) = module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("DesktopIceUniforms"))
            .expect("DesktopIceUniforms struct missing in desktop_ice.wgsl");
        let naga::TypeInner::Struct { members, span } = &ty.inner else {
            panic!("DesktopIceUniforms must be a struct");
        };
        assert_eq!(*span as usize, std::mem::size_of::<DesktopIceUniforms>());
        for (name, offset) in [
            ("screen_size", std::mem::offset_of!(DesktopIceUniforms, screen_size)),
            ("dpi", std::mem::offset_of!(DesktopIceUniforms, dpi)),
            ("time", std::mem::offset_of!(DesktopIceUniforms, time)),
            ("intensity", std::mem::offset_of!(DesktopIceUniforms, intensity)),
            ("growth", std::mem::offset_of!(DesktopIceUniforms, growth)),
            ("style", std::mem::offset_of!(DesktopIceUniforms, style)),
            (
                "refraction_strength",
                std::mem::offset_of!(DesktopIceUniforms, refraction_strength),
            ),
            (
                "blur_strength",
                std::mem::offset_of!(DesktopIceUniforms, blur_strength),
            ),
            (
                "has_backdrop",
                std::mem::offset_of!(DesktopIceUniforms, has_backdrop),
            ),
            (
                "premultiplied",
                std::mem::offset_of!(DesktopIceUniforms, premultiplied),
            ),
            (
                "time_of_day_tint",
                std::mem::offset_of!(DesktopIceUniforms, time_of_day_tint),
            ),
            (
                "time_of_day_hour",
                std::mem::offset_of!(DesktopIceUniforms, time_of_day_hour),
            ),
            (
                "monitor_seed",
                std::mem::offset_of!(DesktopIceUniforms, monitor_seed),
            ),
            (
                "window_count",
                std::mem::offset_of!(DesktopIceUniforms, window_count),
            ),
            (
                "garland_enabled",
                std::mem::offset_of!(DesktopIceUniforms, garland_enabled),
            ),
            ("bulb_count", std::mem::offset_of!(DesktopIceUniforms, bulb_count)),
        ] {
            let member = members
                .iter()
                .find(|m| m.name.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("missing WGSL member DesktopIceUniforms.{name}"));
            assert_eq!(member.offset as usize, offset, "DesktopIceUniforms.{name}");
        }
    }
}
