// Pass 4: 1D Window-Anchored Icicles along window bottom edges + Top-Bezel icicles + Screen-Border Frost.
// Storing icicle lengths per window ledge slot keeps icicles pinned smoothly to moving windows
// without re-spawning or flickering, shattering only on real shaking (`agitation`) or close.

struct SimUniforms {
    screen_size: vec2<f32>,
    grid_size: vec2<u32>,
    cell_px: f32,
    scale_factor: f32,
    dt: f32,
    time: f32,
    wind_vec: vec2<f32>,
    gustiness: f32,
    turbulence_octaves: u32,
    active_particles: u32,
    window_count: u32,
    flake_size_px: f32,
    style_mix: f32,
    accumulation_rate: f32,
    max_drift_px: f32,
    avalanche_rate: f32,
    melt_rate: f32,
    depth_layers: u32,
    drift_smoothing: u32,
    premultiplied: u32,
    frame_seed: u32,
    cursor_pos: vec2<f32>,
    cursor_vel: vec2<f32>,
    cursor_radius_px: f32,
    cursor_force: f32,
    window_shake_sensitivity: f32,
    delta_count: u32,
    icicles_enabled: u32,
    icicle_max_len_px: f32,
    icicles_detail: u32,
    frost_enabled: u32,
    frost_density: f32,
    frost_detail: u32,
    fog_intensity: f32,
    fog_level: u32,
    time_of_day_tint: f32,
    time_of_day_hour: f32,
    spawn_capacity: u32,
    wind_gust_enabled: u32,
    prev_cursor_pos: vec2<f32>,
    snow_opacity: f32,
    sparkles_enabled: u32,
    shadow_tint: vec3<f32>,
    blow_gust_active: u32,
    blow_gust_x: f32,
    blow_gust_dir: f32,
    snow_enabled: u32,
    rain_mist_intensity: f32,
    snow_style: u32,
    snow_shape: u32,
    garland_enabled: u32,
    bulb_count: u32,
    click_puff_pos: vec2<f32>,
    click_puff_strength: f32,
    weather_gust: f32,
    corner_frost_growth: f32,
    corner_frost_wide: u32,
    has_melt_map: u32,
    monitor_seed: f32,
    frost_height_px: f32,
    left_down: u32,
};

struct GpuLedgeMeta {
    origin_x: f32,
    origin_y: f32,
    width_px: f32,
    col_width_px: f32,
    offset_x: f32,
    offset_y: f32,
    vel_x: f32,
    vel_y: f32,
    col_count: u32,
    col_shift: i32,
    agitation: f32,
    regrowth_alpha: f32,
    corner_radius_px: f32,
    scrape_cols: u32,
    flags: u32,
    max_drift_px: f32,
};

struct MaskCell {
    owner_id: u32,
    flags: u32,
    slot_idx: u32,
    _pad0: u32,
};

struct SpawnParticle {
    pos: vec2<f32>,
    vel: vec2<f32>,
    size: f32,
    flags: u32,
    _pad0: u32,
    _pad1: u32,
};

struct SpawnCtrl {
    write_head: atomic<u32>,
    read_head: atomic<u32>,
};

const MAX_LEDGE_COLS: u32 = 1024u;
const MAX_LEDGE_SLOTS: u32 = 256u;
const FLOOR_LEDGE_SLOT: u32 = 255u;

const LEDGE_FLAG_BREAK_LOOSE: u32 = 1u;
const LEDGE_FLAG_CLOSE_BURST: u32 = 2u;
const LEDGE_FLAG_TELEPORTED: u32 = 4u;
const LEDGE_FLAG_CLEAR_SLOT: u32 = 8u;
const LEDGE_FLAG_IS_FLOOR: u32 = 16u;
const LEDGE_FLAG_ACTIVE: u32 = 128u;
const LEDGE_FLAG_IS_PANEL: u32 = 256u;

const MASK_IS_BOTTOM_EDGE: u32 = 2u;
const MASK_IS_TOP_BEZEL: u32 = 8u;
const TOP_EDGE_OWNER_ID: u32 = 0xFFFFFFFEu;

@group(0) @binding(0) var<uniform> u: SimUniforms;
@group(0) @binding(1) var<storage, read> mask_grid: array<MaskCell>;
@group(0) @binding(2) var<storage, read> ledge_metas: array<GpuLedgeMeta>;
@group(0) @binding(3) var<storage, read> icicle_in: array<f32>;
@group(0) @binding(4) var<storage, read_write> icicle_out: array<f32>;
@group(0) @binding(5) var<storage, read_write> spawn_ctrl: SpawnCtrl;
@group(0) @binding(6) var<storage, read_write> spawn_ring: array<SpawnParticle>;

fn hash_u32(x: u32) -> u32 {
    var s = x * 747796405u + 2891336453u;
    s = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
    return (s >> 22u) ^ s;
}

fn rand01(seed: u32) -> f32 {
    return f32(hash_u32(seed) & 0x00FFFFFFu) / 16777216.0;
}

fn push_ice_shard(pos: vec2<f32>, vel: vec2<f32>, size: f32, source_slot: u32) {
    if (u.spawn_capacity == 0u) {
        return;
    }
    let w = atomicLoad(&spawn_ctrl.write_head);
    let r = atomicLoad(&spawn_ctrl.read_head);
    if (w - r >= u.spawn_capacity) {
        return;
    }
    let slot = atomicAdd(&spawn_ctrl.write_head, 1u) % u.spawn_capacity;
    spawn_ring[slot] = SpawnParticle(pos, vel, size, 1u | (source_slot << 16u), 0u, 0u);
}

fn tooth_target_len(tooth_id: u32, slot_seed: u32) -> f32 {
    let tooth_seed = hash_u32(tooth_id * 7919u ^ slot_seed ^ 0x9E3779B9u);
    let h1 = rand01(tooth_seed);
    let h2 = rand01(tooth_seed + 131u);
    let h3 = rand01(tooth_seed + 409u);
    let cluster = 0.5 + 0.5 * sin(f32(tooth_id) * 0.63 + f32(slot_seed & 255u) * 0.21);
    let raw_len = pow(h1, 1.35) * 0.72 + h2 * 0.28;
    let tooth_mask = clamp(0.08 + raw_len * mix(0.45, 1.05, cluster) + select(0.0, 0.14, h3 > 0.78), 0.08, 1.0);
    return u.icicle_max_len_px * u.scale_factor * tooth_mask;
}

@compute @workgroup_size(64, 1, 1)
fn cs_icicles(@builtin(global_invocation_id) gid: vec3<u32>) {
    let col = gid.x;
    let slot = gid.y;
    if (col >= MAX_LEDGE_COLS || slot >= MAX_LEDGE_SLOTS) {
        return;
    }

    let cell_idx = slot * MAX_LEDGE_COLS + col;
    if (u.snow_enabled == 0u || u.icicles_enabled == 0u || u.icicles_detail == 0u) {
        icicle_out[cell_idx] = 0.0;
        return;
    }

    let lm = ledge_metas[slot];
    // Preserve dormant windows untouched in VRAM.
    if ((lm.flags & LEDGE_FLAG_ACTIVE) == 0u) {
        icicle_out[cell_idx] = icicle_in[cell_idx];
        return;
    }

    let col_count = clamp(lm.col_count, 1u, MAX_LEDGE_COLS);
    if (col >= col_count) {
        icicle_out[cell_idx] = 0.0;
        return;
    }

    let is_top_bezel = (lm.flags & LEDGE_FLAG_IS_FLOOR) != 0u;
    let is_panel = (lm.flags & LEDGE_FLAG_IS_PANEL) != 0u && !is_top_bezel;
    if (is_panel) {
        icicle_out[cell_idx] = 0.0;
        return;
    }

    let col_w = max(lm.col_width_px, 1.0);
    let world_x = lm.origin_x + (f32(col) + 0.5) * col_w;
    let world_y = select(lm.origin_y + 16.0, 0.0, is_top_bezel);
    let seed_base = cell_idx ^ u.frame_seed;

    // Close / Clear / Teleport
    if ((lm.flags & (LEDGE_FLAG_CLOSE_BURST | LEDGE_FLAG_CLEAR_SLOT | LEDGE_FLAG_TELEPORTED)) != 0u) {
        let cur_len = icicle_in[cell_idx];
        if ((lm.flags & (LEDGE_FLAG_CLOSE_BURST | LEDGE_FLAG_TELEPORTED)) != 0u
            && cur_len > 5.0 * u.scale_factor
            && (col % 6u) == 0u
        ) {
            push_ice_shard(
                vec2<f32>(world_x, world_y + cur_len * 0.5),
                vec2<f32>(lm.vel_x * 0.35, 65.0),
                clamp(cur_len / (18.0 * u.scale_factor), 0.7, 1.5),
                slot
            );
        }
        icicle_out[cell_idx] = 0.0;
        return;
    }

    // Shift icicles smoothly with window left-edge resize (not inertial snow offset!)
    let base_idx = slot * MAX_LEDGE_COLS;
    var len_px = icicle_in[cell_idx];

    // Only shatter on actual strong shake / break-loose, NEVER on smooth dragging!
    let hard_shake = !is_top_bezel && (lm.agitation > 0.75 || (lm.flags & LEDGE_FLAG_BREAK_LOOSE) != 0u);
    if (hard_shake && len_px > 4.0 * u.scale_factor) {
        if ((col % 5u) == 0u && rand01(seed_base + 99u) < 0.38) {
            push_ice_shard(
                vec2<f32>(world_x, world_y + len_px * 0.5),
                vec2<f32>(lm.vel_x * 0.35, 75.0),
                clamp(len_px / (18.0 * u.scale_factor), 0.7, 1.5),
                slot
            );
        }
        len_px = len_px * 0.25;
    } else {
        let cell_w = max(13.0 * u.scale_factor, u.cell_px);
        let local_x = (f32(col) + 0.5) * col_w;
        // Skip rounded corner region so icicles don't hang in air beside curved window corners
        let dist_edge = min(local_x, lm.width_px - local_x);
        if (!is_top_bezel && lm.corner_radius_px > 1.0 && dist_edge < lm.corner_radius_px * 0.85) {
            icicle_out[cell_idx] = 0.0;
            return;
        }
        let tooth_id = u32(floor(local_x / cell_w));
        let slot_seed = select(slot * 7919u + 17u, TOP_EDGE_OWNER_ID, is_top_bezel);
        let target_len = tooth_target_len(tooth_id, slot_seed);
        let growth_rate = (7.5 + u.melt_rate * 12.0 + u.accumulation_rate * 4.5) * u.scale_factor;
        let ratio = clamp(target_len / max(u.icicle_max_len_px * u.scale_factor, 1.0), 0.08, 1.0);
        // Grow continuously from 0.0 (no instant 38% pop-in!)
        len_px = min(target_len, len_px + growth_rate * u.dt * (0.4 + 0.6 * ratio));
    }

    icicle_out[cell_idx] = len_px;
}

// ---------- Fullscreen Vertex & Fragment Shaders for Icicles and Border Frost ----------

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) px: vec2<f32>,
    @location(1) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) idx: u32) -> VsOut {
    var out: VsOut;
    let x = f32((idx & 1u) * 4u) - 1.0;
    let y = f32((idx & 2u) * 2u) - 1.0;
    out.pos = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>((x + 1.0) * 0.5, (1.0 - y) * 0.5);
    out.px = out.uv * u.screen_size;
    return out;
}

fn time_of_day_color() -> vec3<f32> {
    if (u.time_of_day_tint <= 0.01) {
        return vec3<f32>(1.0, 1.0, 1.0);
    }
    let h = u.time_of_day_hour;
    var tint = vec3<f32>(1.0, 1.0, 1.0);
    if (h < 5.5 || h >= 21.0) {
        tint = vec3<f32>(0.76, 0.87, 1.0);
    } else if (h < 8.5) {
        let t = smoothstep(5.5, 8.5, h);
        tint = mix(vec3<f32>(1.0, 0.86, 0.78), vec3<f32>(1.0, 1.0, 1.0), t);
    } else if (h >= 17.0 && h < 21.0) {
        let t = smoothstep(17.0, 21.0, h);
        tint = mix(vec3<f32>(1.0, 0.85, 0.74), vec3<f32>(0.76, 0.87, 1.0), t);
    }
    return mix(vec3<f32>(1.0, 1.0, 1.0), tint, clamp(u.time_of_day_tint, 0.0, 1.0));
}

fn format_output(rgb: vec3<f32>, alpha: f32) -> vec4<f32> {
    let tinted = rgb * time_of_day_color();
    let a = clamp(alpha, 0.0, 1.0);
    if (u.premultiplied != 0u) {
        return vec4<f32>(tinted * a, a);
    }
    return vec4<f32>(tinted, a);
}

fn blend_premul(dst: vec4<f32>, src_premul: vec4<f32>) -> vec4<f32> {
    return src_premul + dst * (1.0 - src_premul.a);
}

fn finalize_premul(premul: vec4<f32>) -> vec4<f32> {
    if (premul.a <= 0.001) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let straight_rgb = premul.rgb / premul.a;
    return format_output(straight_rgb, premul.a);
}

fn shade_icicle_cone(
    local_px_x: f32,
    cell_w: f32,
    tooth_id_i: i32,
    slot_seed: u32,
    dist_below: f32,
    len_px: f32,
) -> vec4<f32> {
    if (tooth_id_i < 0 || dist_below < 0.0 || dist_below > len_px || len_px <= 1.5) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let tid = u32(tooth_id_i);
    let seed = hash_u32(tid * 7919u ^ slot_seed ^ 0x9E3779B9u);
    let h_jit = rand01(seed + 17u);
    let h_wid = rand01(seed + 53u);
    let h_rip = rand01(seed + 109u);
    let h_lean = rand01(seed + 223u);

    let center_x = (f32(tid) + 0.5 + (h_jit - 0.5) * 0.34) * cell_w;
    let t = dist_below / max(len_px, 1.0);
    let lean_px = (h_lean - 0.5) * 2.4 * u.scale_factor * t * t;
    let dx = local_px_x - (center_x + lean_px);

    let ripple = 1.0 + 0.09 * sin(t * 15.0 + h_rip * 6.28318) + 0.05 * cos(t * 28.0 - h_jit * 6.28318);
    let base_half_w = cell_w * mix(0.46, 0.68, h_wid);
    let root_flare = smoothstep(0.18, 0.0, t) * cell_w * 0.28;
    let tip_round = mix(0.03, 0.08, h_wid);
    let half_w = (base_half_w * mix(1.0, tip_round, pow(t, 0.66)) + root_flare) * ripple;

    let abs_dx = abs(dx);
    if (abs_dx > half_w) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let u_norm = dx / max(half_w, 0.5);
    let u_abs = abs(u_norm);
    let px_aa = clamp(1.25 / max(half_w, 1.25), 0.08, 0.42);
    let edge_aa = smoothstep(1.0, max(0.0, 1.0 - px_aa), u_abs);

    let fresnel_rim = pow(u_abs, 2.35) * 0.52;
    let spec_primary = exp(-pow((u_norm + 0.34) * 3.8, 2.0)) * (0.78 - 0.28 * t);
    let spec_secondary = exp(-pow((u_norm - 0.45) * 4.5, 2.0)) * 0.24 * (1.0 - 0.4 * t);
    let internal_vein = (0.5 + 0.5 * sin(t * 22.0 + u_norm * 4.0 + h_rip * 6.28)) * 0.08;
    let root_frost = smoothstep(0.14, 0.0, t) * 0.32;
    let tip_drop = smoothstep(0.84, 0.96, t) * (1.0 - u_abs * u_abs) * 0.22;

    let glass_body = vec3<f32>(0.60, 0.84, 0.98);
    let highlight_col = vec3<f32>(0.96, 0.99, 1.0);
    let highlight_mix = clamp(spec_primary + spec_secondary + fresnel_rim * 0.65 + root_frost + tip_drop, 0.0, 1.0);
    let ice_col = mix(glass_body, highlight_col, highlight_mix);

    let body_alpha = mix(0.24, 0.11, t) + internal_vein;
    let alpha = clamp(body_alpha + fresnel_rim * 0.42 + spec_primary * 0.46 + spec_secondary * 0.22 + root_frost * 0.40 + tip_drop * 0.35, 0.0, 0.80) * edge_aa;
    return vec4<f32>(ice_col * alpha, alpha);
}

fn sample_icicle_len(slot: u32, local_x: f32) -> f32 {
    let lm = ledge_metas[slot];
    let col_count = clamp(lm.col_count, 1u, MAX_LEDGE_COLS);
    let col_w = max(lm.col_width_px, 1.0);
    let col = i32(floor(local_x / col_w));
    if (col < 0 || col >= i32(col_count)) {
        return 0.0;
    }
    return icicle_in[slot * MAX_LEDGE_COLS + u32(col)] * lm.regrowth_alpha;
}

@fragment
fn fs_icicles(in: VsOut) -> @location(0) vec4<f32> {
    if (u.snow_enabled == 0u || u.icicles_enabled == 0u || u.icicles_detail == 0u || u.grid_size.x == 0u || u.grid_size.y == 0u) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let cell_w = max(13.0 * u.scale_factor, u.cell_px);
    let pixel_gx = u32(clamp(in.px.x / u.cell_px, 0.0, f32(u.grid_size.x - 1u)));
    let gy = u32(clamp(in.px.y / u.cell_px, 0.0, f32(u.grid_size.y - 1u)));
    let here = mask_grid[gy * u.grid_size.x + pixel_gx];
    let here_z = (here.flags >> 8u) & 0xFFFFu;

    // Top screen-bezel icicles hang from y = 0 using slot 255
    if (in.px.y <= u.icicle_max_len_px * u.scale_factor + 2.0) {
        let base_tid = i32(floor(in.px.x / cell_w));
        var top_accum = vec4<f32>(0.0, 0.0, 0.0, 0.0);
        for (var off: i32 = -1; off <= 1; off = off + 1) {
            let tid = base_tid + off;
            if (tid >= 0) {
                let anchor_px_x = (f32(tid) + 0.5) * cell_w;
                let gx = u32(clamp(anchor_px_x / u.cell_px, 0.0, f32(u.grid_size.x - 1u)));
                let top_m = mask_grid[gx];
                if ((top_m.flags & MASK_IS_TOP_BEZEL) != 0u) {
                    let len_px = sample_icicle_len(FLOOR_LEDGE_SLOT, anchor_px_x);
                    if (len_px > 1.5) {
                        let cone = shade_icicle_cone(in.px.x, cell_w, tid, TOP_EDGE_OWNER_ID, in.px.y, len_px);
                        if (cone.a > 0.001) {
                            top_accum = blend_premul(top_accum, cone);
                        }
                    }
                }
            }
        }
        if (top_accum.a > 0.001) {
            return finalize_premul(top_accum);
        }
    }

    let max_scan = u32(ceil((u.icicle_max_len_px * u.scale_factor) / u.cell_px)) + 3u;
    let start_y = select(0u, gy - max_scan, gy > max_scan);

    var sy: u32 = gy;
    loop {
        let center_idx = sy * u.grid_size.x + pixel_gx;
        let m = mask_grid[center_idx];
        let m_z = (m.flags >> 8u) & 0xFFFFu;
        if ((m.flags & MASK_IS_BOTTOM_EDGE) != 0u && sy > 0u) {
            if (here_z > m_z) {
                return vec4<f32>(0.0, 0.0, 0.0, 0.0);
            }
            let slot = min(m.slot_idx, FLOOR_LEDGE_SLOT - 1u);
            let lm = ledge_metas[slot];
            let local_x = in.px.x - lm.origin_x;
            let base_tid = i32(floor(local_x / cell_w));
            let edge_bottom_px = f32(sy + 1u) * u.cell_px;
            let dist_below = in.px.y - edge_bottom_px;
            let slot_seed = slot * 7919u + 17u;

            var accum = vec4<f32>(0.0, 0.0, 0.0, 0.0);
            for (var off: i32 = -1; off <= 1; off = off + 1) {
                let tid = base_tid + off;
                if (tid >= 0) {
                    let anchor_local_x = (f32(tid) + 0.5) * cell_w;
                    let anchor_world_x = lm.origin_x + anchor_local_x;
                    if (anchor_world_x >= 0.0 && anchor_world_x < u.screen_size.x) {
                        let gx = u32(clamp(anchor_world_x / u.cell_px, 0.0, f32(u.grid_size.x - 1u)));
                        let n_m = mask_grid[sy * u.grid_size.x + gx];
                        if ((n_m.flags & MASK_IS_BOTTOM_EDGE) != 0u && n_m.owner_id == m.owner_id) {
                            let len_px = sample_icicle_len(slot, anchor_local_x);
                            if (len_px > 1.5) {
                                let cone = shade_icicle_cone(local_x, cell_w, tid, slot_seed, dist_below, len_px);
                                if (cone.a > 0.001) {
                                    accum = blend_premul(accum, cone);
                                }
                            }
                        }
                    }
                }
            }
            if (accum.a > 0.001) {
                return finalize_premul(accum);
            }
            break;
        }
        if (sy < gy && m.owner_id != here.owner_id && m_z > here_z) {
            break;
        }
        if (sy <= start_y) {
            break;
        }
        sy = sy - 1u;
    }

    return vec4<f32>(0.0, 0.0, 0.0, 0.0);
}

fn hash22(p: vec2<f32>) -> vec2<f32> {
    let n = vec2<f32>(dot(p, vec2<f32>(127.1, 311.7)), dot(p, vec2<f32>(269.5, 183.3)));
    return fract(sin(n) * 43758.5453);
}

fn voronoi_edge(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    var md = 8.0;
    for (var y: i32 = -1; y <= 1; y = y + 1) {
        for (var x: i32 = -1; x <= 1; x = x + 1) {
            let g = vec2<f32>(f32(x), f32(y));
            let o = hash22(i + g);
            let r = g + o - f;
            md = min(md, dot(r, r));
        }
    }
    return sqrt(md);
}

fn fbm_frost(p: vec2<f32>, octaves: u32) -> f32 {
    var v = 0.0;
    var amp = 0.55;
    var freq = 1.0;
    for (var i: u32 = 0u; i < octaves; i = i + 1u) {
        v = v + amp * (1.0 - voronoi_edge(p * freq));
        freq = freq * 2.15;
        amp = amp * 0.5;
    }
    return v;
}

@fragment
fn fs_frost(in: VsOut) -> @location(0) vec4<f32> {
    if (u.snow_enabled == 0u || u.frost_enabled == 0u || u.frost_detail == 0u || u.frost_density <= 0.005) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let min_dim = max(min(u.screen_size.x, u.screen_size.y), 1.0);
    let edge_dist = min(min(in.uv.x, 1.0 - in.uv.x), min(in.uv.y, 1.0 - in.uv.y));
    let corner_dist = length(min(in.uv, 1.0 - in.uv));
    let reach = mix(0.03, 0.22, clamp(u.frost_density + u.fog_intensity * 0.25, 0.0, 1.2));

    if (edge_dist > reach && corner_dist > reach * 1.45) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let coord = (in.px / max(u.scale_factor, 0.25)) * 0.035;
    let crystal = fbm_frost(coord, clamp(u.frost_detail, 1u, 3u));
    let border_mask = max(
        smoothstep(reach, 0.0, edge_dist),
        smoothstep(reach * 1.45, 0.0, corner_dist) * 0.85
    );
    let feather = smoothstep(0.38, 0.92, crystal * 0.72 + border_mask * 0.55) * border_mask;
    let frost_alpha = feather * clamp(u.frost_density, 0.0, 1.0) * 0.55 * clamp(min_dim / 600.0, 0.6, 1.0);
    let frost_rgb = mix(vec3<f32>(0.80, 0.92, 1.0), vec3<f32>(0.98, 0.99, 1.0), crystal);

    return format_output(frost_rgb, frost_alpha);
}
