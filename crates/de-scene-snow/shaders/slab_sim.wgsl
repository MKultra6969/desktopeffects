// Pass 2b: Cohesive Falling Snow-Slab Physics Simulation.
// Simulates detached window snowdrift slabs falling cleanly under gravity with air drag,
// subtle tumbling, Z-aware swept collision against window tops and the screen floor,
// and full mass-conserving deposition back into `ledge_deposit`.
// Completely isolated from `particles[]` / `spawn_ring` so ambient falling snowflakes
// are never stolen or lost.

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

struct MaskCell {
    owner_id: u32,
    flags: u32,
    slot_idx: u32,
    _pad0: u32,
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

struct SnowSlab {
    pos: vec2<f32>,
    vel: vec2<f32>,
    half_size: vec2<f32>,
    mass: f32,
    angle: f32,
    ang_vel: f32,
    age: f32,
    seed: f32,
    alpha: f32,
    flags: u32,
    slope: f32,
    wetness: f32,
    _pad0: u32,
};

struct SlabPool {
    alloc_head: atomic<u32>,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
    slabs: array<SnowSlab, 2048>,
};

const MAX_SNOW_SLABS: u32 = 2048u;
const MAX_LEDGE_COLS: u32 = 1024u;
const FLOOR_LEDGE_SLOT: u32 = 255u;
const FLOOR_OWNER_ID: u32 = 0xFFFFFFFFu;
const MASK_IS_SURFACE: u32 = 1u;
const MASK_IS_PANEL: u32 = 4u;
const SLAB_ACTIVE: u32 = 1u;

@group(0) @binding(0) var<uniform> u: SimUniforms;
@group(0) @binding(1) var<storage, read_write> slab_pool: SlabPool;
@group(0) @binding(2) var<storage, read> mask_grid: array<MaskCell>;
@group(0) @binding(3) var<storage, read> ledge_metas: array<GpuLedgeMeta>;
@group(0) @binding(4) var<storage, read_write> ledge_deposit: array<atomic<u32>>;

/// Deposits a landed slab's conserved snow mass (`physical px²`) smoothly across the target ledge.
fn deposit_slab_to_ledge(target_slot: u32, pos_x: f32, half_w_px: f32, mass_area_px2: f32, scale: f32) {
    if (target_slot >= 256u || mass_area_px2 <= 0.01) {
        return;
    }
    let lm = ledge_metas[target_slot];
    let col_count = clamp(lm.col_count, 1u, MAX_LEDGE_COLS);
    let col_w = max(lm.col_width_px, 1.0);
    let local_x = pos_x - lm.origin_x - lm.offset_x;
    let center_col = clamp(i32(floor(local_x / col_w)), 0, i32(col_count) - 1);

    let retention = 0.92;
    let total_height_px = clamp((mass_area_px2 * retention) / col_w, 0.25, lm.max_drift_px * 32.0);
    let r_cols = clamp(i32(ceil((half_w_px * 1.25) / col_w)), 2, 24);

    var weight_sum: f32 = 0.0;
    for (var dx: i32 = -r_cols; dx <= r_cols; dx = dx + 1) {
        let nx = center_col + dx;
        if (nx >= 0 && nx < i32(col_count)) {
            let t = f32(dx) / f32(r_cols + 1);
            let w = max(0.0, 1.0 - t * t);
            weight_sum = weight_sum + w * w;
        }
    }
    if (weight_sum <= 1e-4) {
        return;
    }

    // Matches `ledge_sim.wgsl`: `gain = (deposited_units / 1000.0) * 1.85 * scale_factor`.
    let units_per_px = 1000.0 / (1.85 * max(scale, 0.25));
    let base_idx = target_slot * MAX_LEDGE_COLS;
    for (var dx: i32 = -r_cols; dx <= r_cols; dx = dx + 1) {
        let nx = center_col + dx;
        if (nx >= 0 && nx < i32(col_count)) {
            let t = f32(dx) / f32(r_cols + 1);
            let w = max(0.0, 1.0 - t * t);
            let h_add = total_height_px * ((w * w) / weight_sum);
            let units = u32(clamp(round(h_add * units_per_px), 1.0, 1000000.0));
            atomicAdd(&ledge_deposit[base_idx + u32(nx)], units);
        }
    }
}

fn effective_source_z(flags: u32) -> u32 {
    let source_slot = min((flags >> 8u) & 0xFFu, FLOOR_LEDGE_SLOT);
    let live_z = (ledge_metas[source_slot].flags >> 16u) & 0xFFFFu;
    if (live_z != 0u) {
        return live_z;
    }
    return (flags >> 16u) & 0xFFFFu;
}

@compute @workgroup_size(64, 1, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let idx = gid.x;
    if (idx >= MAX_SNOW_SLABS) {
        return;
    }

    var s = slab_pool.slabs[idx];
    if ((s.flags & SLAB_ACTIVE) == 0u) {
        return;
    }
    if (u.snow_enabled == 0u || u.screen_size.x <= 1.0 || u.screen_size.y <= 1.0) {
        s.flags = 0u;
        slab_pool.slabs[idx] = s;
        return;
    }

    let dt = clamp(u.dt, 0.0, 0.05);
    if (dt <= 0.0) {
        return;
    }

    let scale = max(u.scale_factor, 0.25);
    let source_slot = (s.flags >> 8u) & 0xFFu;
    let src_z = effective_source_z(s.flags);

    // Real gravity + thickness-dependent terminal velocity + gentle wind drift.
    let thickness_t = clamp(s.half_size.y / (12.0 * scale), 0.0, 1.0);
    let terminal_vy = mix(380.0, 640.0, thickness_t) * scale;
    s.vel.y = min(s.vel.y + 960.0 * scale * dt, terminal_vy);

    let wind_target_x = u.wind_vec.x * scale * 0.42;
    s.vel.x = mix(s.vel.x, wind_target_x, clamp(dt * 0.75, 0.0, 0.30));

    // Gentle aerodynamic tumble & sway as the slab falls.
    s.ang_vel = s.ang_vel * (1.0 - min(dt * 0.55, 0.14))
        + sin(s.seed * 19.3 + s.age * 4.2) * 0.55 * dt;
    s.angle = s.angle + s.ang_vel * dt;

    // Blow-away wind gust wave sweeps falling slabs off screen too.
    if (u.blow_gust_active != 0u) {
        let dist_front = abs(s.pos.x - u.blow_gust_x);
        let front_w = 240.0 * scale;
        if (dist_front < front_w) {
            let strength = 1.0 - dist_front / front_w;
            s.vel.x = s.vel.x + u.blow_gust_dir * 720.0 * scale * strength * dt;
            s.vel.y = s.vel.y - 120.0 * scale * strength * dt;
            s.ang_vel = s.ang_vel + u.blow_gust_dir * 3.5 * strength * dt;
        }
    }

    let prev_pos = s.pos;
    s.pos = s.pos + s.vel * dt;
    s.age = s.age + dt;

    // Cull slabs swept far outside horizontal monitor bounds or expired by safety cap.
    let h_margin = s.half_size.x + 64.0 * scale;
    if (s.pos.x < -h_margin || s.pos.x > u.screen_size.x + h_margin || s.age > 10.0) {
        s.flags = 0u;
        slab_pool.slabs[idx] = s;
        return;
    }

    // Swept collision with window top surfaces and screen floor.
    let rot_drop = abs(sin(s.angle)) * s.half_size.x * 0.40 + abs(cos(s.angle)) * s.half_size.y * 0.65;
    let prev_bot_y = prev_pos.y + rot_drop;
    let cur_bot_y = s.pos.y + rot_drop;

    if (s.vel.y > 0.0 && cur_bot_y >= 0.0 && u.grid_size.x > 0u && u.grid_size.y > 0u) {
        let gy_start = u32(clamp(floor(min(prev_bot_y, cur_bot_y) / u.cell_px), 0.0, f32(u.grid_size.y - 1u)));
        let gy_end = u32(clamp(floor(cur_bot_y / u.cell_px), 0.0, f32(u.grid_size.y - 1u)));
        let max_steps = min(gy_end, gy_start + 32u);

        let probe_offsets = array<f32, 3>(0.0, -s.half_size.x * 0.45, s.half_size.x * 0.45);

        for (var gy: u32 = gy_start; gy <= max_steps; gy = gy + 1u) {
            for (var p_i: u32 = 0u; p_i < 3u; p_i = p_i + 1u) {
                let probe_x = s.pos.x + probe_offsets[p_i];
                if (probe_x < 0.0 || probe_x >= u.screen_size.x) {
                    continue;
                }
                let gx = u32(clamp(floor(probe_x / u.cell_px), 0.0, f32(u.grid_size.x - 1u)));
                let mask = mask_grid[gy * u.grid_size.x + gx];
                if ((mask.flags & MASK_IS_SURFACE) == 0u) {
                    continue;
                }

                let target_slot = min(mask.slot_idx, FLOOR_LEDGE_SLOT);
                let is_same_window = (target_slot == source_slot) && (source_slot < FLOOR_LEDGE_SLOT);
                if (is_same_window) {
                    let src_lm = ledge_metas[target_slot];
                    let src_speed = length(vec2<f32>(src_lm.vel_x, src_lm.vel_y));
                    if (s.age < 0.30 || src_speed > 60.0 * scale) {
                        continue;
                    }
                }

                let is_floor_or_panel = (mask.flags & MASK_IS_PANEL) != 0u
                    || mask.owner_id == FLOOR_OWNER_ID
                    || target_slot == FLOOR_LEDGE_SLOT;
                let mask_z = (mask.flags >> 8u) & 0xFFFFu;
                // A slab falling behind a strictly higher foreground window passes behind it.
                if (src_z != 0u && !is_floor_or_panel && mask_z > src_z) {
                    continue;
                }

                // Landed! Deposit full conserved mass onto target window/floor ledge.
                deposit_slab_to_ledge(target_slot, s.pos.x, s.half_size.x, s.mass, scale);
                s.flags = 0u;
                slab_pool.slabs[idx] = s;
                return;
            }
        }
    }

    // Guaranteed floor catch: falling snow NEVER vanishes through the bottom edge of the screen.
    if (cur_bot_y >= u.screen_size.y - 2.0 * scale && s.vel.y > 0.0) {
        let hit_x = clamp(s.pos.x, 1.0, u.screen_size.x - 1.0);
        deposit_slab_to_ledge(FLOOR_LEDGE_SLOT, hit_x, s.half_size.x, s.mass, scale);
        s.flags = 0u;
        slab_pool.slabs[idx] = s;
        return;
    }

    slab_pool.slabs[idx] = s;
}
