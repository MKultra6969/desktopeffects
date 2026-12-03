//! Corner frost growth and cursor-driven melting.
//!
//! Ported from `WinterOverlay/src/scene.cpp` (`UpdateCornerFrost`). The CPU side
//! keeps a 192x144 melt atlas made of four 96x72 corner quadrants and uploads it
//! as an `R16Float` texture so linear filtering works without
//! `FLOAT32_FILTERABLE`.
//!
//! Units: cursor positions/velocities, patch sizes and the simulation itself are
//! in **logical monitor-local pixels** (`dpi = 1.0`). The renderer converts patch
//! sizes and vertex positions to physical pixels with `scale_factor`; the atlas
//! is resolution-independent and needs no conversion.
//!
//! Quadrant layout (same as the reference): TL `(0,0)`, TR `(1,0)`, BL `(0,1)`,
//! BR `(1,1)`. Row 0 of a quadrant is the *screen-bottom* row of that patch, which
//! matches the shader's vertex UVs (corner quads grow away from their screen
//! corner), so the atlas is uploaded row-for-row without flipping.

use bytemuck::{Pod, Zeroable};
use de_core::types::MonitorInfo;

/// Melt grid size per corner.
pub const CORNER_GRID_W: usize = 96;
/// Melt grid size per corner.
pub const CORNER_GRID_H: usize = 72;
/// Atlas width: two quadrants side by side.
pub const ATLAS_W: usize = CORNER_GRID_W * 2;
/// Atlas height: two quadrants stacked.
pub const ATLAS_H: usize = CORNER_GRID_H * 2;

/// Nominal logical patch size at the "normal" frost level.
pub const BASE_PATCH_LOGICAL: [f32; 2] = [310.0, 230.0];
/// Nominal logical patch size for deep frost (`deep_corner_frost`).
pub const WIDE_PATCH_LOGICAL: [f32; 2] = [560.0, 410.0];

/// Normalised atlas UV rect `[u0, v0, u1, v1]` for each corner quadrant.
pub const QUADRANT_UV: [[f32; 4]; 4] = [
    [0.0, 0.0, 0.5, 0.5],
    [0.5, 0.0, 1.0, 0.5],
    [0.0, 0.5, 0.5, 1.0],
    [0.5, 0.5, 1.0, 1.0],
];

const BASE_RADIUS: f32 = 56.0;
const MAX_RADIUS: f32 = 78.0;
const CURSOR_DETECT_MARGIN: f32 = 16.0;
const GROWTH_DEFAULT: f32 = 0.58;
const HEAT_EPS: f32 = 0.0005;

/// Per-frame inputs for [`CornerFrostSim::step`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CornerFrostParams {
    /// Frost rendering enabled (`AtmosphereConfig::frost_enabled`).
    pub frost_enabled: bool,
    /// Deep frost patch/`deep_corner_frost`.
    pub deep: bool,
    /// Cursor melting enabled (`corner_frost_cursor_melt`).
    pub cursor_melt: bool,
    /// `AtmosphereConfig::frost_density`, `0..=1`. Maps linearly onto the
    /// reference's light..blizzard growth targets (`0.56..0.88` normal,
    /// `1.32..1.72` deep) instead of the old `SnowDensity` enum.
    pub frost_density: f32,
    /// Current gust strength, `0..=1` (drives growth).
    pub weather_gust: f32,
}

impl Default for CornerFrostParams {
    fn default() -> Self {
        Self {
            frost_enabled: true,
            deep: false,
            cursor_melt: true,
            frost_density: 0.45,
            weather_gust: 0.0,
        }
    }
}

/// Cursor sample in logical monitor-local pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CornerFrostCursor {
    /// Current cursor position.
    pub pos: [f32; 2],
    /// Previous position; `None` means a fresh/teleporting sample.
    pub prev: Option<[f32; 2]>,
    /// Logical pixels per second; slows the brush radius down at low speed.
    pub speed: f32,
    /// Whether the cursor is inside this monitor.
    pub valid: bool,
}

/// Shader-side uniform block consumed by `shaders/corner_frost.wgsl`.
///
/// Bind at `@group(0) @binding(0)`; the melt atlas is binding 1 and its sampler
/// binding 2. Dynamic geometry fields (`screen_size`, `dpi`, `time`) are physical
/// pixels; `growth`/`corner_wide`/`has_melt_map` come from [`CornerFrostSim`].
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuCornerFrostUniforms {
    /// Monitor size in physical pixels.
    pub screen_size: [f32; 2],
    pub dpi: f32,
    pub time: f32,
    /// Top ridge height in physical pixels.
    pub frost_height_px: f32,
    pub opacity: f32,
    pub monitor_seed: f32,
    /// `0..=1.82` frost growth.
    pub growth: f32,
    /// Non-zero selects the wide (deep) patch.
    pub corner_wide: u32,
    /// Non-zero enables atlas sampling.
    pub has_melt_map: u32,
    /// Non-zero when the swapchain is premultiplied.
    pub premultiplied: u32,
    pub _pad: u32,
}

impl GpuCornerFrostUniforms {
    /// Copies the simulation-owned fields (`growth`, `corner_wide`, `has_melt_map`).
    pub fn apply_sim(&mut self, sim: &CornerFrostSim) {
        self.growth = sim.growth;
        self.corner_wide = u32::from(sim.wide);
        self.has_melt_map = u32::from(sim.melt_active);
    }
}

/// Per-monitor corner-frost heat/melt simulation.
pub struct CornerFrostSim {
    heat: Vec<f32>,
    melt: Vec<f32>,
    scratch: Vec<f32>,
    active: [bool; 4],
    atlas: Vec<u16>,
    growth: f32,
    wide: bool,
    melt_active: bool,
    cursor_warmth: f32,
    cursor_radius: f32,
    had_live_heat: bool,
    atlas_dirty: bool,
}

impl Default for CornerFrostSim {
    fn default() -> Self {
        Self::new()
    }
}

impl CornerFrostSim {
    pub fn new() -> Self {
        Self {
            heat: vec![0.0; ATLAS_W * ATLAS_H],
            melt: vec![0.0; ATLAS_W * ATLAS_H],
            scratch: vec![0.0; CORNER_GRID_W * CORNER_GRID_H],
            active: [false; 4],
            atlas: vec![0; ATLAS_W * ATLAS_H],
            growth: GROWTH_DEFAULT,
            wide: false,
            melt_active: false,
            cursor_warmth: 0.0,
            cursor_radius: BASE_RADIUS,
            had_live_heat: false,
            atlas_dirty: true,
        }
    }

    /// Clears all heat/melt and requests one zeroed atlas upload.
    pub fn clear(&mut self) {
        let had_content = self.melt_active || self.active.iter().any(|&a| a);
        if had_content {
            self.heat.fill(0.0);
            self.melt.fill(0.0);
            self.active = [false; 4];
            self.melt_active = false;
            self.atlas.fill(0);
            self.atlas_dirty = true;
        }
        self.growth = 0.0;
        self.wide = false;
        self.cursor_warmth = 0.0;
        self.cursor_radius = BASE_RADIUS;
        self.had_live_heat = false;
    }

    /// Advances growth, cursor heat, diffusion, melt and refreeze.
    pub fn step(
        &mut self,
        monitor: &MonitorInfo,
        dt: f32,
        params: CornerFrostParams,
        cursor: Option<CornerFrostCursor>,
    ) {
        let dt = if dt.is_finite() {
            dt.clamp(0.0, 0.1)
        } else {
            0.0
        };

        if !params.frost_enabled {
            self.clear();
            return;
        }

        let w = monitor.logical_width().max(1.0);
        let h = monitor.logical_height().max(1.0);

        let density = params.frost_density.clamp(0.0, 1.0);
        let gust = params.weather_gust.clamp(0.0, 1.0);
        let (target_growth, growth_rate) = if params.deep {
            let base = 1.32 + 0.40 * density;
            let target = (base + gust * 0.14).clamp(0.0, 1.82);
            (target, if target > self.growth { 0.026 } else { 0.045 })
        } else {
            let base = 0.56 + 0.32 * density;
            ((base + gust * 0.14).clamp(0.0, 1.0), 0.22)
        };
        self.growth += (target_growth - self.growth) * (1.0 - (-growth_rate * dt).exp());

        let base_w = BASE_PATCH_LOGICAL[0].min(w * 0.28);
        let base_h = BASE_PATCH_LOGICAL[1].min(h * 0.28);
        let wide_w = WIDE_PATCH_LOGICAL[0].min(w * 0.44);
        let wide_h = WIDE_PATCH_LOGICAL[1].min(h * 0.44);

        let want_wide = params.deep || self.growth > 1.02;
        if want_wide != self.wide {
            if self.active.iter().any(|&a| a) {
                let old_w = if self.wide { wide_w } else { base_w };
                let old_h = if self.wide { wide_h } else { base_h };
                let new_w = if want_wide { wide_w } else { base_w };
                let new_h = if want_wide { wide_h } else { base_h };
                remap_quadrants(&mut self.heat, self.active, old_w, old_h, new_w, new_h);
                remap_quadrants(&mut self.melt, self.active, old_w, old_h, new_w, new_h);
            }
            self.wide = want_wide;
        }

        let frost_w = if self.wide { wide_w } else { base_w };
        let frost_h = if self.wide { wide_h } else { base_h };

        let detect_w = frost_w + MAX_RADIUS + CURSOR_DETECT_MARGIN;
        let detect_h = frost_h + MAX_RADIUS + CURSOR_DETECT_MARGIN;
        let in_corner_zone = |px: f32, py: f32| -> bool {
            if px < -MAX_RADIUS || px > w + MAX_RADIUS || py < -MAX_RADIUS || py > h + MAX_RADIUS {
                return false;
            }
            let near_left = px <= detect_w;
            let near_right = px >= w - detect_w;
            let near_top = py <= detect_h;
            let near_bot = py >= h - detect_h;
            (near_left || near_right) && (near_top || near_bot)
        };

        let live_cursor = cursor.filter(|c| c.valid && params.cursor_melt);
        let cursor_in_corner = live_cursor.is_some_and(|c| in_corner_zone(c.pos[0], c.pos[1]));

        let mut touched = false;

        if let (true, Some(cur)) = (cursor_in_corner, live_cursor) {
            let stroke = cur.prev.map(|p| [cur.pos[0] - p[0], cur.pos[1] - p[1]]);
            let stroke_len = stroke.map_or(0.0, |s| s[0].hypot(s[1]));
            let is_teleport = cur.prev.is_none() || stroke_len > 450.0;

            if is_teleport {
                if self.had_live_heat {
                    self.cursor_warmth *= 0.25;
                }
                self.cursor_radius = BASE_RADIUS;
            }
            self.cursor_warmth += (1.0 - self.cursor_warmth) * (1.0 - (-6.0 * dt).exp());

            let cursor_speed = cur.speed.max(0.0);
            let target_radius =
                MAX_RADIUS - (MAX_RADIUS - BASE_RADIUS) * smoothstep(40.0, 320.0, cursor_speed);
            self.cursor_radius += (target_radius - self.cursor_radius) * (1.0 - (-2.2 * dt).exp());

            let brush_r = self.cursor_radius;
            let brush_r_sq = (brush_r * brush_r).max(1.0);
            let inv_brush_r_sq = 1.0 / brush_r_sq;
            let use_segment = !is_teleport && stroke_len > 0.5;
            let (ax, ay) = if use_segment {
                let p = cur.prev.unwrap_or(cur.pos);
                (p[0], p[1])
            } else {
                (cur.pos[0], cur.pos[1])
            };
            let (bx, by) = (cur.pos[0], cur.pos[1]);

            let seg_min_x = ax.min(bx);
            let seg_max_x = ax.max(bx);
            let seg_min_y = ay.min(by);
            let seg_max_y = ay.max(by);

            let substeps = if use_segment {
                ((stroke_len / 8.0).ceil() as i32).clamp(1, 12) as usize
            } else {
                1
            };
            let sub_dt = dt / substeps as f32;
            let heat_in_alpha = 1.0 - (-16.0 * sub_dt).exp();
            let heat_peak = 1.26 * self.cursor_warmth;

            let mut sub_x = [0.0f32; 12];
            let mut sub_y = [0.0f32; 12];
            for s in 0..substeps {
                let frac = (s as f32 + 0.5) / substeps as f32;
                sub_x[s] = ax + (bx - ax) * frac;
                sub_y[s] = ay + (by - ay) * frac;
            }

            let inv_grid_w = 1.0 / (CORNER_GRID_W - 1) as f32;
            let inv_grid_h = 1.0 / (CORNER_GRID_H - 1) as f32;

            if self.cursor_warmth > 0.005 && frost_w > 1.0 && frost_h > 1.0 {
                for c in 0..4 {
                    let is_right = (c & 1) != 0;
                    let is_bot = (c & 2) != 0;
                    let cx_min = if is_right { w - frost_w } else { 0.0 };
                    let cx_max = if is_right { w } else { frost_w };
                    let cy_min = if is_bot { h - frost_h } else { 0.0 };
                    let cy_max = if is_bot { h } else { frost_h };

                    if seg_max_x < cx_min - brush_r
                        || seg_min_x > cx_max + brush_r
                        || seg_max_y < cy_min - brush_r
                        || seg_min_y > cy_max + brush_r
                    {
                        continue;
                    }

                    let u_min = if is_right {
                        (w - (seg_max_x + brush_r)) / frost_w
                    } else {
                        (seg_min_x - brush_r) / frost_w
                    };
                    let u_max = if is_right {
                        (w - (seg_min_x - brush_r)) / frost_w
                    } else {
                        (seg_max_x + brush_r) / frost_w
                    };
                    let v_min = if is_bot {
                        (h - (seg_max_y + brush_r)) / frost_h
                    } else {
                        (seg_min_y - brush_r) / frost_h
                    };
                    let v_max = if is_bot {
                        (h - (seg_min_y - brush_r)) / frost_h
                    } else {
                        (seg_max_y + brush_r) / frost_h
                    };

                    let gx0 = ((u_min * (CORNER_GRID_W - 1) as f32).floor() as i32)
                        .clamp(0, CORNER_GRID_W as i32 - 1) as usize;
                    let gx1 = ((u_max * (CORNER_GRID_W - 1) as f32).ceil() as i32)
                        .clamp(0, CORNER_GRID_W as i32 - 1) as usize;
                    let gy0 = ((v_min * (CORNER_GRID_H - 1) as f32).floor() as i32)
                        .clamp(0, CORNER_GRID_H as i32 - 1) as usize;
                    let gy1 = ((v_max * (CORNER_GRID_H - 1) as f32).ceil() as i32)
                        .clamp(0, CORNER_GRID_H as i32 - 1) as usize;

                    let base_x = if is_right { CORNER_GRID_W } else { 0 };
                    let base_y = if is_bot { CORNER_GRID_H } else { 0 };

                    for gy in gy0..=gy1 {
                        let v = gy as f32 * inv_grid_h;
                        let wy = if is_bot { h - v * frost_h } else { v * frost_h };
                        let row_off = (base_y + gy) * ATLAS_W + base_x;
                        for gx in gx0..=gx1 {
                            let u = gx as f32 * inv_grid_w;
                            let wx = if is_right {
                                w - u * frost_w
                            } else {
                                u * frost_w
                            };

                            let idx = row_off + gx;
                            let mut h_val = self.heat[idx];
                            let mut updated = false;

                            if substeps == 1 {
                                let dx = wx - bx;
                                let dy = wy - by;
                                let d_sq = dx * dx + dy * dy;
                                if d_sq < brush_r_sq {
                                    let q = 1.0 - d_sq * inv_brush_r_sq;
                                    let target_heat = q * q * heat_peak;
                                    if target_heat > h_val {
                                        h_val += (target_heat - h_val) * heat_in_alpha;
                                        updated = true;
                                    }
                                }
                            } else {
                                if point_to_segment_dist_sq(wx, wy, ax, ay, bx, by) >= brush_r_sq {
                                    continue;
                                }
                                for s in 0..substeps {
                                    let dx = wx - sub_x[s];
                                    let dy = wy - sub_y[s];
                                    let d_sq = dx * dx + dy * dy;
                                    if d_sq < brush_r_sq {
                                        let q = 1.0 - d_sq * inv_brush_r_sq;
                                        let target_heat = q * q * heat_peak;
                                        if target_heat > h_val {
                                            h_val += (target_heat - h_val) * heat_in_alpha;
                                            updated = true;
                                        }
                                    }
                                }
                            }

                            if updated {
                                self.heat[idx] = h_val;
                                if h_val > HEAT_EPS {
                                    self.active[c] = true;
                                }
                            }
                        }
                    }
                }
            }

            self.had_live_heat = true;
            touched = true;
        } else {
            self.had_live_heat = false;
            self.cursor_warmth *= (-4.5 * dt).exp();
            if self.cursor_warmth < 0.001 {
                self.cursor_warmth = 0.0;
            }
            self.cursor_radius += (BASE_RADIUS - self.cursor_radius) * (1.0 - (-2.5 * dt).exp());
        }

        let diff_rate = if self.wide { 2.2 } else { 3.8 };
        let diff_coeff = (diff_rate * dt).min(0.18);
        let heat_decay = (-1.45 * dt).exp();
        let thaw_alpha = 1.0 - (-1.85 * dt).exp();
        let cool_rate = if params.deep { 0.052 } else { 0.105 };

        let mut any_melt = false;
        for c in 0..4 {
            if !self.active[c] {
                continue;
            }
            touched = true;

            let base_x = if (c & 1) != 0 { CORNER_GRID_W } else { 0 };
            let base_y = if (c & 2) != 0 { CORNER_GRID_H } else { 0 };

            for gy in 0..CORNER_GRID_H {
                let row = (base_y + gy) * ATLAS_W + base_x;
                let row_up = if gy > 0 { row - ATLAS_W } else { row };
                let row_down = if gy + 1 < CORNER_GRID_H {
                    Some(row + ATLAS_W)
                } else {
                    None
                };
                for gx in 0..CORNER_GRID_W {
                    let center = self.heat[row + gx];
                    let left = if gx > 0 {
                        self.heat[row + gx - 1]
                    } else {
                        center
                    };
                    let right = if gx + 1 < CORNER_GRID_W {
                        self.heat[row + gx + 1]
                    } else {
                        0.0
                    };
                    let up = self.heat[row_up + gx];
                    let down = row_down.map_or(0.0, |r| self.heat[r + gx]);

                    let mut nh = (center + diff_coeff * (left + right + up + down - 4.0 * center))
                        * heat_decay;
                    if nh < HEAT_EPS {
                        nh = 0.0;
                    }
                    self.scratch[gy * CORNER_GRID_W + gx] = nh;
                }
            }

            let mut corner_has_any = false;
            let mut corner_has_melt = false;
            for gy in 0..CORNER_GRID_H {
                let row = (base_y + gy) * ATLAS_W + base_x;
                for gx in 0..CORNER_GRID_W {
                    let idx = row + gx;
                    let h_val = self.scratch[gy * CORNER_GRID_W + gx];
                    self.heat[idx] = h_val;

                    let mut m_val = self.melt[idx];
                    if h_val > m_val {
                        m_val = (m_val + (h_val - m_val) * thaw_alpha).min(1.0);
                    } else if m_val > 0.0 {
                        let cool_frac = 1.0 - (h_val / m_val.max(0.05)).clamp(0.0, 1.0);
                        let smooth_cool = cool_frac * cool_frac * (3.0 - 2.0 * cool_frac);
                        m_val = (m_val - cool_rate * smooth_cool * dt).max(0.0);
                    }
                    if m_val < HEAT_EPS {
                        m_val = 0.0;
                    }
                    self.melt[idx] = m_val;

                    corner_has_any |= h_val > 0.0 || m_val > 0.0;
                    corner_has_melt |= m_val > 0.0;
                }
            }

            self.active[c] = corner_has_any;
            any_melt |= corner_has_melt;
        }

        self.melt_active = any_melt;

        if touched {
            pack_atlas(&mut self.atlas, &self.melt);
            self.atlas_dirty = true;
        }
    }

    pub fn growth(&self) -> f32 {
        self.growth
    }

    pub fn wide(&self) -> bool {
        self.wide
    }

    pub fn has_melt(&self) -> bool {
        self.melt_active
    }

    pub fn is_active(&self) -> bool {
        self.melt_active || self.active.iter().any(|&a| a)
    }

    /// Melt atlas texels, row-major, ready for an `R16Float` 192x144 texture.
    pub fn atlas_texels(&self) -> &[u16] {
        &self.atlas
    }

    /// Little-endian bytes of [`Self::atlas_texels`].
    pub fn atlas_bytes(&self) -> &[u8] {
        bytemuck::cast_slice(&self.atlas)
    }

    /// Atlas dimensions in texels.
    pub fn atlas_size(&self) -> (u32, u32) {
        (ATLAS_W as u32, ATLAS_H as u32)
    }

    /// True when the atlas changed and needs re-uploading.
    pub fn atlas_dirty(&self) -> bool {
        self.atlas_dirty
    }

    /// Returns and clears the pending-upload flag.
    pub fn take_atlas_dirty(&mut self) -> bool {
        std::mem::take(&mut self.atlas_dirty)
    }

    /// Current frost patch size in logical pixels.
    pub fn patch_logical(&self) -> [f32; 2] {
        let wide = if self.wide {
            WIDE_PATCH_LOGICAL
        } else {
            BASE_PATCH_LOGICAL
        };
        [wide[0], wide[1]]
    }

    /// Highest melt value in the atlas (diagnostics/tests).
    pub fn melt_peak(&self) -> f32 {
        self.melt.iter().copied().fold(0.0, f32::max)
    }
}

/// Converts a melt value to IEEE-754 binary16 bits.
///
/// The atlas stores coverage in `[0, 1]`, so negative and non-finite inputs
/// saturate to `0.0` and values above one saturate to `0x3C00` (1.0).
pub fn f32_to_f16(v: f32) -> u16 {
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    let v = v.min(1.0);
    let bits = v.to_bits();
    let exp = ((bits >> 23) & 0xFF) as i32 - 127;
    let mant = bits & 0x7F_FFFF;

    if exp < -14 {
        // Subnormal half: value = (0x800000 + mant) * 2^(exp - 23), stored as
        // m * 2^-24, so m = sig >> -(exp + 1).
        let shift = (-(exp + 1)) as u32;
        if shift >= 32 {
            return 0;
        }
        let sig = 0x80_0000 | mant;
        let mut m = sig >> shift;
        let rem = sig & ((1u32 << shift) - 1);
        let halfway = 1u32 << (shift - 1);
        if rem > halfway || (rem == halfway && (m & 1) == 1) {
            m += 1;
        }
        return m as u16;
    }

    let mut half_exp = (exp + 15) as u32;
    let mut half_mant = mant >> 13;
    let rem = mant & 0x1FFF;
    if rem > 0x1000 || (rem == 0x1000 && (half_mant & 1) == 1) {
        half_mant += 1;
        if half_mant == 0x400 {
            half_mant = 0;
            half_exp += 1;
        }
    }
    if half_exp >= 0x1F {
        return 0x3C00;
    }
    ((half_exp << 10) | half_mant) as u16
}

fn pack_atlas(atlas: &mut [u16], melt: &[f32]) {
    for (dst, &src) in atlas.iter_mut().zip(melt) {
        *dst = f32_to_f16(src);
    }
}

/// Bilinearly resamples every active quadrant from an old patch size to a new one.
fn remap_quadrants(
    grid: &mut [f32],
    active: [bool; 4],
    old_w: f32,
    old_h: f32,
    new_w: f32,
    new_h: f32,
) {
    let mut remapped = vec![0.0f32; ATLAS_W * ATLAS_H];
    let inv_w = 1.0 / (CORNER_GRID_W - 1) as f32;
    let inv_h = 1.0 / (CORNER_GRID_H - 1) as f32;
    let old_w = old_w.max(1.0);
    let old_h = old_h.max(1.0);

    for (c, &is_active) in active.iter().enumerate() {
        if !is_active {
            continue;
        }
        let base_x = if (c & 1) != 0 { CORNER_GRID_W } else { 0 };
        let base_y = if (c & 2) != 0 { CORNER_GRID_H } else { 0 };

        for gy in 0..CORNER_GRID_H {
            let py = gy as f32 * inv_h * new_h;
            let old_v = py / old_h;
            if old_v > 1.0 {
                continue;
            }
            let fy = old_v * (CORNER_GRID_H - 1) as f32;
            let y0 = (fy as i32).clamp(0, CORNER_GRID_H as i32 - 1) as usize;
            let y1 = (y0 + 1).min(CORNER_GRID_H - 1);
            let ty = fy - y0 as f32;

            for gx in 0..CORNER_GRID_W {
                let px = gx as f32 * inv_w * new_w;
                let old_u = px / old_w;
                if old_u > 1.0 {
                    continue;
                }
                let fx = old_u * (CORNER_GRID_W - 1) as f32;
                let x0 = (fx as i32).clamp(0, CORNER_GRID_W as i32 - 1) as usize;
                let x1 = (x0 + 1).min(CORNER_GRID_W - 1);
                let tx = fx - x0 as f32;

                let r0 = (base_y + y0) * ATLAS_W + base_x;
                let r1 = (base_y + y1) * ATLAS_W + base_x;
                let v00 = grid[r0 + x0];
                let v10 = grid[r0 + x1];
                let v01 = grid[r1 + x0];
                let v11 = grid[r1 + x1];
                let top = v00 + (v10 - v00) * tx;
                let bot = v01 + (v11 - v01) * tx;
                remapped[(base_y + gy) * ATLAS_W + base_x + gx] = top + (bot - top) * ty;
            }
        }
    }

    grid.copy_from_slice(&remapped);
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn point_to_segment_dist_sq(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = (bax * bax + bay * bay).max(1e-6);
    let t = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
    let dx = pax - bax * t;
    let dy = pay - bay * t;
    dx * dx + dy * dy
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

    fn cursor(x: f32, y: f32) -> CornerFrostCursor {
        CornerFrostCursor {
            pos: [x, y],
            prev: Some([x, y]),
            speed: 120.0,
            valid: true,
        }
    }

    fn warm_corner(sim: &mut CornerFrostSim, m: &MonitorInfo, pos: [f32; 2]) {
        for _ in 0..60 {
            sim.step(
                m,
                1.0 / 60.0,
                CornerFrostParams::default(),
                Some(cursor(pos[0], pos[1])),
            );
        }
    }

    fn quadrant_peak(sim: &CornerFrostSim, corner: usize) -> f32 {
        let base_x = if (corner & 1) != 0 { CORNER_GRID_W } else { 0 };
        let base_y = if (corner & 2) != 0 { CORNER_GRID_H } else { 0 };
        let mut peak = 0.0f32;
        for gy in 0..CORNER_GRID_H {
            let row = (base_y + gy) * ATLAS_W + base_x;
            for gx in 0..CORNER_GRID_W {
                peak = peak.max(sim.melt[row + gx]);
            }
        }
        peak
    }

    #[test]
    fn f32_to_f16_known_values() {
        assert_eq!(f32_to_f16(0.0), 0x0000);
        assert_eq!(f32_to_f16(1.0), 0x3C00);
        assert_eq!(f32_to_f16(0.5), 0x3800);
        assert_eq!(f32_to_f16(-1.0), 0x0000);
        assert_eq!(f32_to_f16(f32::NAN), 0x0000);
        assert_eq!(f32_to_f16(f32::INFINITY), 0x0000);
        // Subnormal half and round-to-nearest-even.
        assert_eq!(f32_to_f16(2.0f32.powi(-24)), 0x0001);
        assert_eq!(f32_to_f16(2.0), 0x3C00);
    }

    #[test]
    fn struct_sizes() {
        assert_eq!(std::mem::size_of::<GpuCornerFrostUniforms>(), 48);
        assert_eq!(ATLAS_W, 192);
        assert_eq!(ATLAS_H, 144);
    }

    #[test]
    fn warming_melts_then_refreezes() {
        let m = monitor();
        let mut sim = CornerFrostSim::new();
        assert!(sim.take_atlas_dirty(), "new sim needs its first upload");

        warm_corner(&mut sim, &m, [20.0, 20.0]);
        assert!(sim.has_melt(), "cursor heat should melt frost");
        assert!(sim.melt_peak() > 0.2);
        assert_eq!(sim.atlas_bytes().len(), ATLAS_W * ATLAS_H * 2);

        // Cursor leaves: heat decays and melt refreezes.
        for _ in 0..1200 {
            sim.step(&m, 1.0 / 60.0, CornerFrostParams::default(), None);
        }
        assert!(!sim.has_melt(), "melt should refreeze when left alone");
        assert_eq!(sim.melt_peak(), 0.0);
        assert!(!sim.is_active());

        let _ = sim.take_atlas_dirty();
        for _ in 0..60 {
            sim.step(&m, 1.0 / 60.0, CornerFrostParams::default(), None);
        }
        assert!(!sim.atlas_dirty(), "idle sim must not re-upload the atlas");
    }

    #[test]
    fn remap_keeps_all_quadrants() {
        let m = monitor();
        let mut sim = CornerFrostSim::new();
        let w = m.logical_width();
        let h = m.logical_height();
        let corners = [
            [20.0, 20.0],
            [w - 20.0, 20.0],
            [20.0, h - 20.0],
            [w - 20.0, h - 20.0],
        ];
        for pos in corners {
            warm_corner(&mut sim, &m, pos);
        }
        for corner in 0..4 {
            assert!(
                quadrant_peak(&sim, corner) > 0.1,
                "corner {corner} should have melt"
            );
        }

        // Toggling deep frost swaps to the wide patch and remaps in place.
        let params = CornerFrostParams {
            deep: true,
            ..CornerFrostParams::default()
        };
        sim.step(&m, 1.0 / 60.0, params, None);
        assert!(sim.wide());
        for corner in 0..4 {
            assert!(
                quadrant_peak(&sim, corner) > 0.05,
                "corner {corner} lost its melt during remap"
            );
        }
    }

    #[test]
    fn atlas_is_packed_and_uniforms_follow_sim() {
        let m = monitor();
        let mut sim = CornerFrostSim::new();
        assert_eq!(sim.atlas_size(), (192, 144));
        assert_eq!(sim.atlas_texels().len(), ATLAS_W * ATLAS_H);
        assert_eq!(sim.atlas_bytes().len(), ATLAS_W * ATLAS_H * 2);

        warm_corner(&mut sim, &m, [20.0, 20.0]);
        assert!(sim.atlas_texels().iter().any(|&v| v != 0));

        let mut u = GpuCornerFrostUniforms::default();
        u.apply_sim(&sim);
        assert_eq!(u.corner_wide, 0);
        assert_eq!(u.has_melt_map, 1);
        assert!(u.growth > 0.0);
    }

    #[test]
    fn wgsl_parses_and_validates() {
        let src = include_str!("../shaders/corner_frost.wgsl");
        let module = naga::front::wgsl::parse_str(src).expect("corner_frost.wgsl parses");
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .expect("corner_frost.wgsl validates");

        let names: Vec<&str> = module
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        for expected in [
            "vs_top_frost",
            "fs_top_frost",
            "vs_corner_frost",
            "fs_corner_frost",
        ] {
            assert!(names.contains(&expected), "missing entry point {expected}");
        }
    }
}
