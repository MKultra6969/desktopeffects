// Pass 2: 1D Window & Floor Snow-Ledge Physics (`SnowLayer` model).
// Handles subpixel inertial shifts, resize-stationary drift, vertical break-off into clumps,
// oscillatory shake liquefaction, rounded corner bed slopes, screen-edge scraping,
// blow-away wind gusts, cursor sweeping, Laplacian relaxation, avalanche, wind erosion, and melt.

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

struct LedgeCell {
    mass: f32,
    wetness: f32,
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

const LEDGE_FLAG_BREAK_LOOSE: u32 = 1u;
const LEDGE_FLAG_CLOSE_BURST: u32 = 2u;
const LEDGE_FLAG_TELEPORTED: u32 = 4u;
const LEDGE_FLAG_CLEAR_SLOT: u32 = 8u;
const LEDGE_FLAG_IS_FLOOR: u32 = 16u;
const LEDGE_FLAG_SCRAPE_LEFT: u32 = 32u;
const LEDGE_FLAG_SCRAPE_RIGHT: u32 = 64u;
const LEDGE_FLAG_ACTIVE: u32 = 128u;

const CLING_SLOPE: f32 = 1.40;
const SCRAPE_PACKING: f32 = 0.60;

@group(0) @binding(0) var<uniform> u: SimUniforms;
@group(0) @binding(1) var<storage, read> ledge_metas: array<GpuLedgeMeta>;
@group(0) @binding(2) var<storage, read> ledge_in: array<LedgeCell>;
@group(0) @binding(3) var<storage, read_write> ledge_out: array<LedgeCell>;
@group(0) @binding(4) var<storage, read_write> ledge_deposit: array<atomic<u32>>;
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

fn push_spawn(pos: vec2<f32>, vel: vec2<f32>, size: f32, flags: u32, source_slot: u32) {
    if (u.spawn_capacity == 0u) {
        return;
    }
    let w = atomicLoad(&spawn_ctrl.write_head);
    let r = atomicLoad(&spawn_ctrl.read_head);
    if (w - r >= u.spawn_capacity) {
        return;
    }
    let slot = atomicAdd(&spawn_ctrl.write_head, 1u) % u.spawn_capacity;
    spawn_ring[slot] = SpawnParticle(pos, vel, size, flags | (source_slot << 16u), 0u, 0u);
}

fn corner_bed_drop(col: u32, col_count: u32, col_w: f32, r: f32) -> f32 {
    if (r <= 0.5 || col_count < 2u) {
        return 0.0;
    }
    let x_center = (f32(col) + 0.5) * col_w;
    let total_w = f32(col_count) * col_w;
    let dist_edge = min(x_center, max(0.0, total_w - x_center));
    if (dist_edge >= r) {
        return 0.0;
    }
    let dx = r - dist_edge;
    let y = sqrt(max(0.0, r * r - dx * dx));
    return max(0.0, r - y);
}

fn sample_in_mass(base_idx: u32, col_i: i32, col_count: u32) -> f32 {
    if (col_i < 0 || col_i >= i32(col_count)) {
        return 0.0;
    }
    return ledge_in[base_idx + u32(col_i)].mass;
}

@compute @workgroup_size(64, 1, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let col = gid.x;
    let slot = gid.y;
    if (col >= MAX_LEDGE_COLS || slot >= MAX_LEDGE_SLOTS) {
        return;
    }

    let lm = ledge_metas[slot];
    let cell_idx = slot * MAX_LEDGE_COLS + col;
    let deposited_units = atomicExchange(&ledge_deposit[cell_idx], 0u);

    // Dormant slots stay preserved untouched in VRAM.
    if ((lm.flags & LEDGE_FLAG_ACTIVE) == 0u) {
        ledge_out[cell_idx] = ledge_in[cell_idx];
        return;
    }

    let col_count = clamp(lm.col_count, 1u, MAX_LEDGE_COLS);
    let seed_base = cell_idx ^ u.frame_seed;

    if (col >= col_count) {
        ledge_out[cell_idx] = LedgeCell(0.0, 0.0);
        return;
    }

    let col_w = max(lm.col_width_px, 1.0);
    let world_x = lm.origin_x + lm.offset_x + (f32(col) + 0.5) * col_w;
    let bed_drop = corner_bed_drop(col, col_count, col_w, lm.corner_radius_px);
    let world_y = lm.origin_y - lm.offset_y + bed_drop;
    let base_idx = slot * MAX_LEDGE_COLS;

    // Close burst: drop cohesive 2..7-column rotating clumps when window truly closes
    if ((lm.flags & LEDGE_FLAG_CLOSE_BURST) != 0u) {
        let cur = ledge_in[cell_idx];
        if (cur.mass > 0.75 && (col % 4u) == 0u) {
            let clump_size = clamp(0.95 + cur.mass * 0.06, 0.9, 2.1);
            let vx = lm.vel_x * 0.45 + (rand01(seed_base + 1u) - 0.5) * 115.0;
            let vy = lm.vel_y * 0.35 + 25.0 + rand01(seed_base + 2u) * 55.0;
            push_spawn(vec2<f32>(world_x, world_y - cur.mass * 0.5), vec2<f32>(vx, vy), clump_size, 2u, slot);
        }
        ledge_out[cell_idx] = LedgeCell(0.0, 0.0);
        return;
    }

    if ((lm.flags & LEDGE_FLAG_CLEAR_SLOT) != 0u || (lm.flags & LEDGE_FLAG_TELEPORTED) != 0u || u.snow_enabled == 0u) {
        if ((lm.flags & LEDGE_FLAG_TELEPORTED) != 0u && ledge_in[cell_idx].mass > 1.2 && (col % 5u) == 0u) {
            let vx = (rand01(seed_base + 3u) - 0.5) * 90.0;
            let vy = 25.0 + rand01(seed_base + 4u) * 40.0;
            push_spawn(vec2<f32>(world_x, world_y), vec2<f32>(vx, vy), 1.15, 2u, slot);
        }
        ledge_out[cell_idx] = LedgeCell(0.0, 0.0);
        return;
    }

    // Shift columns if window resized left edge or snowcap slid >= 1 column via inertia
    var cell = LedgeCell(0.0, 0.0);
    let src_col_i = i32(col) - lm.col_shift;
    if (src_col_i >= 0 && src_col_i < i32(col_count)) {
        cell = ledge_in[base_idx + u32(src_col_i)];
    }

    // Overhanging edge columns fall off when snowcap slides horizontally
    if (lm.col_shift != 0) {
        let edge_check = i32(col) + lm.col_shift;
        if (edge_check < 0 || edge_check >= i32(col_count)) {
            let overhang = ledge_in[cell_idx];
            if (overhang.mass > 0.75 && (col % 2u) == 0u) {
                let side = select(1.0, -1.0, edge_check < 0);
                let vx = lm.vel_x * 0.65 + side * (35.0 + rand01(seed_base + 5u) * 40.0);
                let vy = lm.vel_y * 0.50 + 20.0;
                push_spawn(vec2<f32>(world_x, world_y - overhang.mass * 0.5), vec2<f32>(vx, vy), clamp(0.9 + overhang.mass * 0.04, 0.9, 1.8), 2u, slot);
            }
        }
    }

    // Vertical break-loose when window yanked downward > BREAK_LIFT
    if ((lm.flags & LEDGE_FLAG_BREAK_LOOSE) != 0u) {
        if (cell.mass > 0.8 && (col % 3u) == 0u) {
            let vx = lm.vel_x * 0.35 + (rand01(seed_base + 6u) - 0.5) * 95.0;
            let vy = (rand01(seed_base + 7u) - 0.2) * 40.0;
            push_spawn(vec2<f32>(world_x, world_y - cell.mass * 0.5), vec2<f32>(vx, vy), clamp(1.05 + cell.mass * 0.05, 1.0, 2.2), 2u, slot);
        }
        ledge_out[cell_idx] = LedgeCell(0.0, 0.0);
        return;
    }

    // Screen-edge scraping wedge packing (`PACKING = 0.6`) + crumbling (`0.4`)
    if ((lm.flags & LEDGE_FLAG_SCRAPE_LEFT) != 0u && lm.scrape_cols > 0u) {
        let wedge_cols = min(col_count / 3u, lm.scrape_cols * 3u + 6u);
        if (col < wedge_cols) {
            let frac = 1.0 - f32(col) / max(f32(wedge_cols), 1.0);
            cell.mass = cell.mass + frac * SCRAPE_PACKING * 2.5 * u.scale_factor;
            if (col < 3u && rand01(seed_base + 8u) < 0.35) {
                push_spawn(vec2<f32>(max(2.0, world_x), world_y - cell.mass), vec2<f32>(45.0 + rand01(seed_base + 9u) * 55.0, -35.0), 1.0, 2u, slot);
            }
        }
    } else if ((lm.flags & LEDGE_FLAG_SCRAPE_RIGHT) != 0u && lm.scrape_cols > 0u) {
        let wedge_cols = min(col_count / 3u, lm.scrape_cols * 3u + 6u);
        let dist_r = (col_count - 1u) - col;
        if (dist_r < wedge_cols) {
            let frac = 1.0 - f32(dist_r) / max(f32(wedge_cols), 1.0);
            cell.mass = cell.mass + frac * SCRAPE_PACKING * 2.5 * u.scale_factor;
            if (dist_r < 3u && rand01(seed_base + 10u) < 0.35) {
                push_spawn(vec2<f32>(min(u.screen_size.x - 2.0, world_x), world_y - cell.mass), vec2<f32>(-45.0 - rand01(seed_base + 11u) * 55.0, -35.0), 1.0, 2u, slot);
            }
        }
    }

    // Organic dune cap profile
    let lx = world_x / max(u.scale_factor, 0.25);
    let phase_seed = f32(slot) * 0.713;
    let wind_shift = u.time * clamp(u.wind_vec.x * 0.004, -0.8, 0.8);
    let dune_wave = 0.50
        + 0.27 * sin(lx * 0.024 + phase_seed + wind_shift)
        + 0.15 * sin(lx * 0.057 - phase_seed * 1.7 + wind_shift * 1.2)
        + 0.08 * cos(lx * 0.110 - phase_seed * 0.6);
    let local_max_mass = lm.max_drift_px * clamp(0.40 + 0.60 * dune_wave, 0.36, 1.0);

    // Add newly landed flakes
    let gain = (f32(deposited_units) / 1000.0) * 1.85 * u.scale_factor;
    let base_mass = cell.mass;
    cell.mass = base_mass + gain;

    // Oscillatory shake liquefaction & random clump shedding
    if (lm.agitation > 0.25 && cell.mass > 0.8) {
        let shed_prob = clamp((lm.agitation - 0.25) * 0.085, 0.0, 0.35);
        if (rand01(seed_base + 12u) < shed_prob) {
            let take = cell.mass * clamp(0.18 + lm.agitation * 0.12, 0.15, 0.55);
            cell.mass = cell.mass - take;
            if (take > 0.4 && (col % 2u) == 0u) {
                let vx = lm.vel_x * 0.3 + (rand01(seed_base + 13u) - 0.5) * 140.0;
                let vy = lm.vel_y * 0.2 + 25.0 + rand01(seed_base + 14u) * 45.0;
                push_spawn(vec2<f32>(world_x, world_y - cell.mass * 0.5), vec2<f32>(vx, vy), clamp(0.9 + take * 0.08, 0.9, 1.8), 2u, slot);
            }
        }
    }

    // Blow-away wind gust wave (clears drifts cleanly across screen)
    if (u.blow_gust_active != 0u && cell.mass > 0.05) {
        let dist_front = abs(world_x - u.blow_gust_x);
        let front_w = 180.0 * u.scale_factor;
        if (dist_front < front_w) {
            let strength = 1.0 - dist_front / front_w;
            let lift = min(cell.mass, cell.mass * clamp(strength * u.dt * 18.0, 0.15, 0.85) + 2.5 * u.scale_factor * u.dt);
            cell.mass = cell.mass - lift;
            if (lift > 0.35 && rand01(seed_base + 15u) < 0.40) {
                let vx = u.blow_gust_dir * (380.0 + rand01(seed_base + 16u) * 260.0);
                let vy = -65.0 - rand01(seed_base + 17u) * 110.0;
                push_spawn(vec2<f32>(world_x, world_y - cell.mass), vec2<f32>(vx, vy), clamp(0.85 + lift * 0.08, 0.8, 1.6), 2u, slot);
            }
        }
    }

    // Cursor drift brushing: swept capsule [prev_cursor_pos, cursor_pos] against vertical column
    let cursor_speed = length(u.cursor_vel);
    let stroke = u.cursor_pos - u.prev_cursor_pos;
    let stroke_len_sq = dot(stroke, stroke);
    // Drag grace: while the primary button is held and the window is moving,
    // the pointer is dragging the window, not sculpting snow.
    let win_speed = length(vec2<f32>(lm.vel_x, lm.vel_y));
    let drag_grace = u.left_down != 0u && win_speed > 40.0 * u.scale_factor;
    if (!drag_grace && u.cursor_radius_px > 1.0 && u.cursor_force > 0.01 && (cursor_speed > 6.0 || stroke_len_sq > 0.5) && cell.mass > 0.20) {
        let col_base = world_y;
        let col_top = col_base - cell.mass;
        let mid_y = clamp(0.5 * (u.prev_cursor_pos.y + u.cursor_pos.y), col_top, col_base);
        let t_seg = select(
            0.0,
            clamp(dot(vec2<f32>(world_x, mid_y) - u.prev_cursor_pos, stroke) / stroke_len_sq, 0.0, 1.0),
            stroke_len_sq > 0.01
        );
        let seg_pt = u.prev_cursor_pos + stroke * t_seg;
        let closest_y = clamp(seg_pt.y, col_top, col_base);
        let dx_c = world_x - seg_pt.x;
        let dy_c = closest_y - seg_pt.y;
        let r_phys = u.cursor_radius_px * u.scale_factor;
        let dist = sqrt(dx_c * dx_c + dy_c * dy_c);
        if (dist < r_phys) {
            let falloff = 1.0 - (dist / r_phys);
            let smooth_bell = falloff * falloff;
            let sweep_boost = clamp(max(cursor_speed * 0.016, sqrt(stroke_len_sq) * 0.45), 0.35, 14.0);
            let knock = min(
                cell.mass,
                smooth_bell * u.cursor_force * sweep_boost * u.dt * 12.0 * u.scale_factor
            );
            if (knock > 0.03) {
                cell.mass = cell.mass - knock;
                if (knock > 0.22 && rand01(seed_base + 18u) < 0.50) {
                    let away_x = select(0.0, dx_c / max(abs(dx_c), 1.0), abs(dx_c) > 0.5);
                    let impulse = clamp(u.cursor_vel * 0.32, vec2<f32>(-380.0, -280.0), vec2<f32>(380.0, 180.0))
                        + vec2<f32>(away_x * 45.0 + (rand01(seed_base + 19u) - 0.5) * 60.0, -65.0 - rand01(seed_base + 20u) * 55.0);
                    push_spawn(vec2<f32>(world_x, closest_y), impulse, clamp(0.85 + knock * 0.14, 0.85, 1.45), 2u, slot);
                }
            }
        }
    }

    // 1D Relaxation + Rounded Corner Bed Avalanche + Wind Advection
    let col_i = i32(col);
    let l1_ok = col > 0u;
    let r1_ok = col + 1u < col_count;
    let l2_ok = col > 1u;
    let r2_ok = col + 2u < col_count;

    let l1_m = sample_in_mass(base_idx, col_i - 1, col_count);
    let r1_m = sample_in_mass(base_idx, col_i + 1, col_count);
    let l2_m = select(l1_m, sample_in_mass(base_idx, col_i - 2, col_count), l2_ok);
    let r2_m = select(r1_m, sample_in_mass(base_idx, col_i + 2, col_count), r2_ok);

    if (l1_ok && r1_ok) {
        let avg_neighbors = (l2_m + 2.0 * l1_m + 2.0 * r1_m + r2_m) / 6.0;
        let relax_rate = clamp(u.dt * 11.0, 0.08, 0.38);
        cell.mass = mix(cell.mass, avg_neighbors, relax_rate);
    }

    // Surface height includes superellipse rounded-corner bed drop (`y` positive downward, so height = -bed_drop + mass)
    let bed_l = select(bed_drop, corner_bed_drop(col - 1u, col_count, col_w, lm.corner_radius_px), l1_ok);
    let bed_r = select(bed_drop, corner_bed_drop(col + 1u, col_count, col_w, lm.corner_radius_px), r1_ok);
    let h_here = base_mass - bed_drop;
    let h_l = l1_m - bed_l;
    let h_r = r1_m - bed_r;

    // Agitation liquefies angle of repose (`repose * 0.35`)
    let agi_liquefy = mix(1.0, 0.35, clamp(lm.agitation, 0.0, 1.0));
    let base_repose = col_w * mix(1.05, 0.35, clamp(u.avalanche_rate * 0.45, 0.0, 0.88));
    let cling_cap = col_w * CLING_SLOPE;
    let repose_thresh = min(base_repose, cling_cap) * agi_liquefy;
    let av_k = min(0.20, 0.18 * clamp(u.avalanche_rate, 0.10, 2.0));

    var delta_m: f32 = 0.0;
    let diff_l = h_here - h_l;
    let diff_r = h_here - h_r;

    if (l1_ok && diff_l > repose_thresh) {
        delta_m = delta_m - (diff_l - repose_thresh) * av_k;
    }
    if (r1_ok && diff_r > repose_thresh) {
        delta_m = delta_m - (diff_r - repose_thresh) * av_k;
    }
    if (l1_ok && (h_l - h_here) > repose_thresh) {
        delta_m = delta_m + (h_l - h_here - repose_thresh) * av_k;
    }
    if (r1_ok && (h_r - h_here) > repose_thresh) {
        delta_m = delta_m + (h_r - h_here - repose_thresh) * av_k;
    }

    // Wind advection + crest erosion
    let gust = select(1.0, 1.0 + u.gustiness * 0.55 * sin(u.time * 0.9 + world_x * 0.005), u.wind_gust_enabled != 0u);
    let wind_x = u.wind_vec.x * gust;
    if (abs(wind_x) > 10.0) {
        let flow = clamp(abs(wind_x) * 0.0045 * u.dt, 0.0, 0.22);
        if (wind_x > 0.0) {
            if (l1_ok) {
                delta_m = delta_m + l1_m * flow;
            }
            if (r1_ok) {
                delta_m = delta_m - base_mass * flow;
            }
        } else {
            if (r1_ok) {
                delta_m = delta_m + r1_m * flow;
            }
            if (l1_ok) {
                delta_m = delta_m - base_mass * flow;
            }
        }
        if (base_mass > 2.0 * u.scale_factor && rand01(seed_base + 21u) < 0.025) {
            let erode = min(base_mass * 0.08, (abs(wind_x) - 10.0) * 0.012 * u.dt * u.scale_factor);
            delta_m = delta_m - erode;
            if (erode > 0.04) {
                push_spawn(vec2<f32>(world_x, world_y - base_mass), vec2<f32>(wind_x * 1.1, -14.0), 0.85, 0u, slot);
            }
        }
    }

    cell.mass = max(0.0, cell.mass + delta_m);

    if (cell.mass > local_max_mass) {
        let over = cell.mass - local_max_mass;
        cell.mass = cell.mass - over * clamp(u.dt * 4.5, 0.05, 0.35);
    }

    // Corner/edge cascade off non-floor ledges
    let is_floor = (lm.flags & LEDGE_FLAG_IS_FLOOR) != 0u;
    if (!is_floor && u.avalanche_rate > 0.02) {
        let edge_dist = min(col, (col_count - 1u) - col);
        if (edge_dist < 4u) {
            let is_edge = edge_dist == 0u;
            let slope_steep = bed_drop > col_w * 0.35;
            let edge_cap = select(
                min(local_max_mass * 0.72, (f32(edge_dist) * 1.45 * col_w) + 1.8 * u.scale_factor),
                min(local_max_mass * 0.16, 1.8 * u.scale_factor),
                is_edge || slope_steep
            );
            if (cell.mass > edge_cap) {
                let spill = (cell.mass - edge_cap) * clamp(u.dt * 8.0 * max(u.avalanche_rate, 0.25), 0.10, 0.55);
                cell.mass = cell.mass - spill;
                if (is_edge && spill > 0.001) {
                    let side_dir = select(1.0, -1.0, col == 0u);
                    let wind_bonus = select(0.0, 0.18, (wind_x > 15.0 && col != 0u) || (wind_x < -15.0 && col == 0u));
                    let spawn_chance = clamp(spill * (10.0 / max(u.scale_factor, 0.5)) + wind_bonus, 0.03, 0.85);
                    if (rand01(seed_base + 22u) < spawn_chance) {
                        push_spawn(
                            vec2<f32>(world_x + side_dir * 3.5 * u.scale_factor, world_y - cell.mass * 0.5),
                            vec2<f32>(
                                side_dir * (36.0 + rand01(seed_base + 23u) * 46.0) + wind_x * 0.35,
                                26.0 + rand01(seed_base + 24u) * 34.0
                            ),
                            0.85 + rand01(seed_base + 25u) * 0.45,
                            2u,
                            slot
                        );
                    }
                }
            }
        }
    }

    // Gentle melting
    let melted = min(cell.mass, u.melt_rate * 0.12 * u.scale_factor * u.dt);
    cell.mass = clamp(cell.mass - melted, 0.0, lm.max_drift_px);
    cell.wetness = clamp(cell.wetness * (1.0 - u.dt * 0.20) + melted * 1.2 + u.accumulation_rate * 0.05 * u.dt, 0.0, 1.0);

    ledge_out[cell_idx] = cell;
}

// ---------------------------------------------------------------------------
// Snowball mass edits (Wave 2 wiring; not used by the existing `main` pipeline).
//
// Interface (must be mirrored by `snowball.rs::GpuSnowballImpulse`):
//   group 0 -> the normal ledge bindings used above (`ledge_metas`, `ledge_out`)
//   group 1 -> binding 0: storage<read> array<SnowballImpulse>
//              binding 1: uniform SnowballImpulseHeader { count, _pad[3] }
//
// Dispatch AFTER `main`: (ceil(MAX_LEDGE_COLS / 64), 256, 1). Each impulse is a
// Gaussian carve/deposit around `world_x` in the target slot. `delta_mass` is in
// physical pixels of drift height; `< 0` scoops a snowball, `> 0` adds snow.
// ---------------------------------------------------------------------------

struct SnowballImpulse {
    slot_idx: u32,
    world_x: f32,
    radius_px: f32,
    delta_mass: f32,
};

struct SnowballImpulseHeader {
    count: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(1) @binding(0) var<storage, read> snowball_impulses: array<SnowballImpulse>;
@group(1) @binding(1) var<uniform> snowball_header: SnowballImpulseHeader;
// 256 words, one per slot: bit (column & 31) set when that column has snow.
@group(1) @binding(2) var<storage, read_write> snow_summary: array<atomic<u32>>;

@compute @workgroup_size(64, 1, 1)
fn cs_apply_snowball_impulses(@builtin(global_invocation_id) gid: vec3<u32>) {
    let col = gid.x;
    let slot = gid.y;
    if (col >= MAX_LEDGE_COLS || slot >= MAX_LEDGE_SLOTS) {
        return;
    }
    let count = min(snowball_header.count, 16u);
    if (count == 0u) {
        return;
    }
    let lm = ledge_metas[slot];
    if ((lm.flags & LEDGE_FLAG_ACTIVE) == 0u) {
        return;
    }
    let col_count = clamp(lm.col_count, 1u, MAX_LEDGE_COLS);
    if (col >= col_count) {
        return;
    }
    let col_w = max(lm.col_width_px, 1.0);
    let world_x = lm.origin_x + lm.offset_x + (f32(col) + 0.5) * col_w;
    var cell = ledge_out[slot * MAX_LEDGE_COLS + col];

    for (var i: u32 = 0u; i < count; i = i + 1u) {
        let imp = snowball_impulses[i];
        if (imp.slot_idx != slot) {
            continue;
        }
        let r = max(imp.radius_px, 1.0);
        let dx = world_x - imp.world_x;
        let g = exp(-(dx * dx) / (2.0 * r * r));
        cell.mass = clamp(cell.mass + imp.delta_mass * g, 0.0, lm.max_drift_px);
    }

    ledge_out[slot * MAX_LEDGE_COLS + col] = cell;
}

// Reduces `ledge_out` into the 256-word presence summary consumed by
// `snowball.rs::LedgeSnowSummary`. Dispatch (1, 256, 1); one workgroup per slot.
@compute @workgroup_size(64, 1, 1)
fn cs_write_snow_summary(@builtin(global_invocation_id) gid: vec3<u32>) {
    let slot = gid.y;
    if (slot >= MAX_LEDGE_SLOTS) {
        return;
    }
    if (gid.x == 0u) {
        atomicStore(&snow_summary[slot], 0u);
    }
    workgroupBarrier();
    let lm = ledge_metas[slot];
    if ((lm.flags & LEDGE_FLAG_ACTIVE) == 0u) {
        return;
    }
    let col_count = clamp(lm.col_count, 1u, MAX_LEDGE_COLS);
    var bits: u32 = 0u;
    var col = gid.x;
    while (col < col_count) {
        if (ledge_out[slot * MAX_LEDGE_COLS + col].mass >= 0.75 * u.scale_factor) {
            bits = bits | (1u << (col & 31u));
        }
        col = col + 64u;
    }
    if (bits != 0u) {
        atomicOr(&snow_summary[slot], bits);
    }
}
