// Pass 2 & 3 (Milestone 4): Snow drift advection with moving windows, shake/close burst spawning,
// avalanche edge overflow, wind drift erosion, cursor brushing, and melting (wetness).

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
    _pad_u1: u32,
};

struct GpuWindowDelta {
    owner_id: u32,
    dx_cells: i32,
    dy_cells: i32,
    flags: u32,
    dx_px: f32,
    dy_px: f32,
    shake_intensity: f32,
    _pad0: u32,
};

struct MaskCell {
    owner_id: u32,
    flags: u32,
};

struct SnowCell {
    mass: f32,
    wetness: f32,
    owner_id: u32,
    flags: u32,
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

const MASK_IS_SURFACE: u32 = 1u;
const DELTA_REMOVED: u32 = 1u;

@group(0) @binding(0) var<uniform> u: SimUniforms;
@group(0) @binding(1) var<storage, read> mask_grid: array<MaskCell>;
@group(0) @binding(2) var<storage, read> snow_in: array<SnowCell>;
@group(0) @binding(3) var<storage, read_write> snow_out: array<SnowCell>;
@group(0) @binding(4) var<storage, read_write> deposit_grid: array<atomic<u32>>;
@group(0) @binding(5) var<storage, read> deltas: array<GpuWindowDelta>;
@group(0) @binding(6) var<storage, read_write> spawn_ctrl: SpawnCtrl;
@group(0) @binding(7) var<storage, read_write> spawn_ring: array<SpawnParticle>;

fn hash_u32(x: u32) -> u32 {
    var s = x * 747796405u + 2891336453u;
    s = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
    return (s >> 22u) ^ s;
}

fn rand01(seed: u32) -> f32 {
    return f32(hash_u32(seed) & 0x00FFFFFFu) / 16777216.0;
}

fn find_delta(owner_id: u32) -> GpuWindowDelta {
    for (var i: u32 = 0u; i < u.delta_count; i = i + 1u) {
        if (deltas[i].owner_id == owner_id) {
            return deltas[i];
        }
    }
    return GpuWindowDelta(owner_id, 0, 0, 0u, 0.0, 0.0, 0.0, 0u);
}

fn push_spawn(pos: vec2<f32>, vel: vec2<f32>, size: f32, flags: u32) {
    if (u.spawn_capacity == 0u) {
        return;
    }
    let w = atomicLoad(&spawn_ctrl.write_head);
    let r = atomicLoad(&spawn_ctrl.read_head);
    if (w - r >= u.spawn_capacity) {
        return;
    }
    let slot = atomicAdd(&spawn_ctrl.write_head, 1u) % u.spawn_capacity;
    spawn_ring[slot] = SpawnParticle(pos, vel, size, flags, 0u, 0u);
}

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= u.grid_size.x || gid.y >= u.grid_size.y) {
        return;
    }

    let idx = gid.y * u.grid_size.x + gid.x;
    let deposited_units = atomicExchange(&deposit_grid[idx], 0u);
    let mask = mask_grid[idx];
    let max_mass = u.max_drift_px * u.scale_factor;
    let cell_center = vec2<f32>(
        (f32(gid.x) + 0.5) * u.cell_px,
        (f32(gid.y) + 0.5) * u.cell_px
    );
    let seed_base = idx ^ u.frame_seed;

    // Step A: Advect snow from previous frame if the owning window moved smoothly.
    var cell = snow_in[idx];
    if (mask.owner_id != 0u && u.delta_count > 0u) {
        let d = find_delta(mask.owner_id);
        if (d.dx_cells != 0 || d.dy_cells != 0) {
            let src_x = i32(gid.x) - d.dx_cells;
            let src_y = i32(gid.y) - d.dy_cells;
            if (src_x >= 0 && src_x < i32(u.grid_size.x) && src_y >= 0 && src_y < i32(u.grid_size.y)) {
                let src_idx = u32(src_y) * u.grid_size.x + u32(src_x);
                let src_cell = snow_in[src_idx];
                if (src_cell.owner_id == mask.owner_id) {
                    cell = src_cell;
                } else {
                    cell = SnowCell(0.0, 0.0, mask.owner_id, 0u);
                }
            } else {
                cell = SnowCell(0.0, 0.0, mask.owner_id, 0u);
            }
        }
    }

    // Check if previous cell at this position belonged to a closed/minimized window (not moved, truly gone)
    let old_here = snow_in[idx];
    if (old_here.owner_id != 0u && old_here.owner_id != mask.owner_id && old_here.mass > 1.2) {
        let old_d = find_delta(old_here.owner_id);
        if ((old_d.flags & DELTA_REMOVED) != 0u && rand01(seed_base) < 0.35) {
            let vx = (rand01(seed_base + 1u) - 0.5) * 90.0;
            let vy = 20.0 + rand01(seed_base + 2u) * 45.0;
            push_spawn(cell_center, vec2<f32>(vx, vy), clamp(old_here.mass / (6.0 * u.scale_factor), 0.7, 1.5), 0u);
        }
    }

    if ((mask.flags & MASK_IS_SURFACE) != 0u) {
        if (cell.owner_id != 0u && cell.owner_id != mask.owner_id) {
            cell.mass = 0.0;
            cell.wetness = 0.0;
        }
        cell.owner_id = mask.owner_id;

        // Organic snowbank capacity profile prevents flat rectangular stripes while keeping curves smooth
        let lx = cell_center.x / max(u.scale_factor, 0.25);
        let phase_seed = f32(mask.owner_id & 0xFFFFu) * 0.0173;
        let wind_shift = u.time * clamp(u.wind_vec.x * 0.004, -0.8, 0.8);
        let dune_wave = 0.50
            + 0.27 * sin(lx * 0.024 + phase_seed + wind_shift)
            + 0.15 * sin(lx * 0.057 - phase_seed * 1.7 + wind_shift * 1.2)
            + 0.08 * cos(lx * 0.110 - phase_seed * 0.6);
        let local_max_mass = max_mass * clamp(0.38 + 0.62 * dune_wave, 0.34, 1.0);

        // Add newly landed flakes
        let base_mass = cell.mass;
        let gain = (f32(deposited_units) / 1000.0) * 1.8 * u.scale_factor;
        cell.mass = base_mass + gain;

        // Shake shedding when window accelerates/shakes sharply
        let d = find_delta(mask.owner_id);
        if (d.shake_intensity > 1.0 && cell.mass > 1.0) {
            let shed_frac = clamp((d.shake_intensity - 1.0) * 0.45, 0.08, 0.75);
            let shed = cell.mass * shed_frac;
            cell.mass = cell.mass - shed;
            if (shed > 0.6 && rand01(seed_base + 3u) < 0.45) {
                let vx = d.dx_px * 12.0 + (rand01(seed_base + 4u) - 0.5) * 110.0;
                let vy = d.dy_px * 8.0 + 30.0;
                push_spawn(cell_center, vec2<f32>(vx, vy), 1.1, 2u);
            }
        }

        // Cursor drift brushing: swept capsule [prev_cursor_pos, cursor_pos] against vertical column [col_top, col_base]
        let cursor_speed = length(u.cursor_vel);
        let stroke = u.cursor_pos - u.prev_cursor_pos;
        let stroke_len_sq = dot(stroke, stroke);
        if (u.cursor_radius_px > 1.0 && u.cursor_force > 0.01 && (cursor_speed > 6.0 || stroke_len_sq > 0.5) && cell.mass > 0.25) {
            let col_base = f32(gid.y) * u.cell_px;
            let col_top = col_base - cell.mass;
            let mid_y = clamp(0.5 * (u.prev_cursor_pos.y + u.cursor_pos.y), col_top, col_base);
            let t_seg = select(
                0.0,
                clamp(dot(vec2<f32>(cell_center.x, mid_y) - u.prev_cursor_pos, stroke) / stroke_len_sq, 0.0, 1.0),
                stroke_len_sq > 0.01
            );
            let seg_pt = u.prev_cursor_pos + stroke * t_seg;
            let closest_y = clamp(seg_pt.y, col_top, col_base);
            let dx_c = cell_center.x - seg_pt.x;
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
                    if (knock > 0.22 && rand01(seed_base + 5u) < 0.55) {
                        let away_x = select(0.0, dx_c / max(abs(dx_c), 1.0), abs(dx_c) > 0.5);
                        let impulse = clamp(u.cursor_vel * 0.32, vec2<f32>(-380.0, -280.0), vec2<f32>(380.0, 180.0))
                            + vec2<f32>(away_x * 45.0 + (rand01(seed_base + 6u) - 0.5) * 60.0, -65.0 - rand01(seed_base + 9u) * 55.0);
                        push_spawn(vec2<f32>(cell_center.x, closest_y), impulse, clamp(0.85 + knock * 0.14, 0.85, 1.45), 2u);
                    }
                }
            }
        }

        // Step B: Cellular automaton — symmetric Jacobi relaxation + stable avalanche + wind advection + edge spilling
        let l1_ok = gid.x > 0u && snow_in[idx - 1u].owner_id == mask.owner_id;
        let r1_ok = gid.x + 1u < u.grid_size.x && snow_in[idx + 1u].owner_id == mask.owner_id;
        let l2_ok = l1_ok && gid.x > 1u && snow_in[idx - 2u].owner_id == mask.owner_id;
        let r2_ok = r1_ok && gid.x + 2u < u.grid_size.x && snow_in[idx + 2u].owner_id == mask.owner_id;
        let l3_ok = l2_ok && gid.x > 2u && snow_in[idx - 3u].owner_id == mask.owner_id;
        let r3_ok = r2_ok && gid.x + 3u < u.grid_size.x && snow_in[idx + 3u].owner_id == mask.owner_id;
        let l4_ok = l3_ok && gid.x > 3u && snow_in[idx - 4u].owner_id == mask.owner_id;
        let r4_ok = r3_ok && gid.x + 4u < u.grid_size.x && snow_in[idx + 4u].owner_id == mask.owner_id;

        let l1_m = select(0.0, snow_in[idx - 1u].mass, l1_ok);
        let r1_m = select(0.0, snow_in[idx + 1u].mass, r1_ok);
        let l2_m = select(l1_m, snow_in[idx - 2u].mass, l2_ok);
        let r2_m = select(r1_m, snow_in[idx + 2u].mass, r2_ok);

        // Smooth Laplacian relaxation eliminates spiky columns on high-res 1x1 / 2x2 grids
        if (l1_ok && r1_ok) {
            let avg_neighbors = (l2_m + 2.0 * l1_m + 2.0 * r1_m + r2_m) / 6.0;
            let relax_rate = clamp(u.dt * 10.0, 0.06, 0.36);
            cell.mass = mix(cell.mass, avg_neighbors, relax_rate);
        }

        // Angle-of-repose avalanche (av_k <= 0.20 keeps 1D stencil strictly free of checkerboard oscillations)
        let repose_thresh = u.cell_px * mix(0.90, 0.28, clamp(u.avalanche_rate * 0.45, 0.0, 0.88));
        let av_k = min(0.20, 0.18 * clamp(u.avalanche_rate, 0.10, 2.0));
        let diff_l = base_mass - l1_m;
        let diff_r = base_mass - r1_m;
        var delta_m: f32 = 0.0;

        if (l1_ok && diff_l > repose_thresh) {
            delta_m = delta_m - (diff_l - repose_thresh) * av_k;
        }
        if (r1_ok && diff_r > repose_thresh) {
            delta_m = delta_m - (diff_r - repose_thresh) * av_k;
        }
        if (l1_ok && (l1_m - base_mass) > repose_thresh) {
            delta_m = delta_m + (l1_m - base_mass - repose_thresh) * av_k;
        }
        if (r1_ok && (r1_m - base_mass) > repose_thresh) {
            delta_m = delta_m + (r1_m - base_mass - repose_thresh) * av_k;
        }

        // Wind advection transfers snow laterally toward the downwind window edge
        let gust = select(1.0, 1.0 + u.gustiness * 0.55 * sin(u.time * 0.9 + cell_center.x * 0.005), u.wind_gust_enabled != 0u);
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
            if (base_mass > 2.0 * u.scale_factor && rand01(seed_base + 7u) < 0.025) {
                let erode = min(base_mass * 0.08, (abs(wind_x) - 10.0) * 0.012 * u.dt * u.scale_factor);
                delta_m = delta_m - erode;
                if (erode > 0.04) {
                    push_spawn(vec2<f32>(cell_center.x, cell_center.y - base_mass), vec2<f32>(wind_x * 1.1, -14.0), 0.85, 0u);
                }
            }
        }

        cell.mass = max(0.0, cell.mass + delta_m);

        // Excess above organic dune height relaxes smoothly outward rather than slicing into a flat bar
        if (cell.mass > local_max_mass) {
            let over = cell.mass - local_max_mass;
            cell.mass = cell.mass - over * clamp(u.dt * 4.5, 0.05, 0.35);
        }

        // Edge avalanche overflow: smooth 4-cell shoulder + steady-state corner clump cascading
        let is_edge = !l1_ok || !r1_ok;
        var edge_steps: u32 = 4u;
        if (!l1_ok || !r1_ok) {
            edge_steps = 0u;
        } else if (!l2_ok || !r2_ok) {
            edge_steps = 1u;
        } else if (!l3_ok || !r3_ok) {
            edge_steps = 2u;
        } else if (!l4_ok || !r4_ok) {
            edge_steps = 3u;
        }

        if (edge_steps < 4u && u.avalanche_rate > 0.02) {
            let edge_cap = select(
                min(local_max_mass * 0.72, (f32(edge_steps) * 1.45 * u.cell_px) + 1.8 * u.scale_factor),
                min(local_max_mass * 0.16, 1.8 * u.scale_factor),
                is_edge
            );
            if (cell.mass > edge_cap) {
                let spill = (cell.mass - edge_cap) * clamp(u.dt * 8.0 * max(u.avalanche_rate, 0.25), 0.10, 0.55);
                cell.mass = cell.mass - spill;
                if (is_edge && spill > 0.001) {
                    let side_dir = select(1.0, -1.0, !l1_ok);
                    let wind_bonus = select(0.0, 0.18, (wind_x > 15.0 && !r1_ok) || (wind_x < -15.0 && !l1_ok));
                    let spawn_chance = clamp(spill * (10.0 / max(u.scale_factor, 0.5)) + wind_bonus, 0.03, 0.85);
                    if (rand01(seed_base + 8u) < spawn_chance) {
                        push_spawn(
                            vec2<f32>(cell_center.x + side_dir * 3.5 * u.scale_factor, cell_center.y - cell.mass * 0.5),
                            vec2<f32>(
                                side_dir * (36.0 + rand01(seed_base + 10u) * 46.0) + wind_x * 0.35,
                                26.0 + rand01(seed_base + 11u) * 34.0
                            ),
                            0.85 + rand01(seed_base + 12u) * 0.45,
                            2u
                        );
                    }
                }
            }
        }

        // Gentle melting slowly shrinks mass and raises wetness (which feeds icicles)
        let melted = min(cell.mass, u.melt_rate * 0.12 * u.scale_factor * u.dt);
        cell.mass = clamp(cell.mass - melted, 0.0, max_mass);
        cell.wetness = clamp(cell.wetness * (1.0 - u.dt * 0.20) + melted * 1.2 + u.accumulation_rate * 0.05 * u.dt, 0.0, 1.0);
    } else if (mask.owner_id != 0u && mask.owner_id == cell.owner_id) {
        // Occluded under an overlapping window: keep snow preserved until uncovered.
    } else {
        cell.mass = 0.0;
        cell.wetness = 0.0;
        cell.owner_id = 0u;
    }

    snow_out[idx] = cell;
}
