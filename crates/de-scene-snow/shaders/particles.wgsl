// Pass 3: Falling snowflake, ice-shard & snow-clump compute simulation.
// Consumes spawn ring-buffer events, deposits onto 1D window/floor ledges,
// and bursts falling snow clumps into clouds of dust particles upon impact.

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

struct Particle {
    pos: vec2<f32>,
    vel: vec2<f32>,
    z_depth: f32,
    size: f32,
    rotation: f32,
    spin: f32,
    style_id: f32,
    life: f32,
    flags: u32,
    seed: u32,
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
const FLOOR_LEDGE_SLOT: u32 = 255u;
const BURST_PARTICLE_SLOTS: u32 = 2048u;
const MASK_IS_SURFACE: u32 = 1u;
const PARTICLE_ACTIVE: u32 = 1u;
const PARTICLE_IS_SHARD: u32 = 2u;
const PARTICLE_IS_CLUMP: u32 = 4u;
const PARTICLE_IS_DUST: u32 = 8u;
/// Set after a large flake ricochets once off a drift; cleared on respawn.
const PARTICLE_BOUNCED: u32 = 0x00000100u;
// Upper 8 bits carry the source ledge slot; its current Z rank is read at draw time.
const PARTICLE_SLOT_MASK: u32 = 0x00FF0000u;
const TAU: f32 = 6.2831853;

@group(0) @binding(0) var<uniform> u: SimUniforms;
@group(0) @binding(1) var<storage, read_write> particles: array<Particle>;
@group(0) @binding(2) var<storage, read> mask_grid: array<MaskCell>;
@group(0) @binding(3) var<storage, read> ledge_metas: array<GpuLedgeMeta>;
@group(0) @binding(4) var<storage, read> ledge_grid: array<LedgeCell>;
@group(0) @binding(5) var<storage, read_write> ledge_deposit: array<atomic<u32>>;
@group(0) @binding(6) var<storage, read_write> spawn_ctrl: SpawnCtrl;
@group(0) @binding(7) var<storage, read_write> spawn_ring: array<SpawnParticle>;

fn pcg_hash(input: u32) -> u32 {
    let state = input * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn rand01(seed: ptr<function, u32>) -> f32 {
    *seed = pcg_hash(*seed);
    return f32(*seed & 0x00FFFFFFu) / 16777216.0;
}

fn hash2(p: vec2<f32>) -> f32 {
    let h = dot(p, vec2<f32>(127.1, 311.7));
    return fract(sin(h) * 43758.5453123);
}

fn noise2(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    let a = hash2(i);
    let b = hash2(i + vec2<f32>(1.0, 0.0));
    let c = hash2(i + vec2<f32>(0.0, 1.0));
    let d = hash2(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, s.x), mix(c, d, s.x), s.y);
}

fn curl_turbulence(logical_pos: vec2<f32>, octaves: u32, t: f32) -> vec2<f32> {
    if (octaves == 0u) {
        let phase = logical_pos.y * 0.015 + t * 1.4;
        return vec2<f32>(sin(phase) * 22.0, cos(phase * 0.7) * 6.0);
    }

    var accum = vec2<f32>(0.0, 0.0);
    var freq = 0.0045;
    var amp = 28.0;
    let eps = 1.5;

    for (var o: u32 = 0u; o < octaves; o = o + 1u) {
        let p = logical_pos * freq + vec2<f32>(t * 0.18, -t * 0.12);
        let n_dx = noise2(p + vec2<f32>(eps * freq, 0.0)) - noise2(p - vec2<f32>(eps * freq, 0.0));
        let n_dy = noise2(p + vec2<f32>(0.0, eps * freq)) - noise2(p - vec2<f32>(0.0, eps * freq));
        accum = accum + vec2<f32>(n_dy, -n_dx) * (amp / (2.0 * eps * freq + 0.0001)) * 0.012;
        freq = freq * 2.05;
        amp = amp * 0.52;
    }
    return accum;
}

fn hash12(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(127.1, 311.7))) * 43758.5453123);
}

/// Three slow wandering eddies anchored in monitor-local logical space.
fn ambient_eddy_flow(logical_pos: vec2<f32>, t: f32, seed: f32) -> vec2<f32> {
    let lw = u.screen_size.x / max(u.scale_factor, 0.25);
    let lh = u.screen_size.y / max(u.scale_factor, 0.25);
    var acc = vec2<f32>(0.0, 0.0);
    for (var i: u32 = 0u; i < 3u; i = i + 1u) {
        let fi = f32(i);
        let phase = seed * 1.7 + fi * 2.39;
        let bx = hash12(vec2<f32>(seed + fi * 3.1, 1.7));
        let by = hash12(vec2<f32>(seed * 2.3 + fi * 5.7, 8.4));
        let center = vec2<f32>(bx * lw, by * lh)
            + vec2<f32>(sin(t * 0.11 + phase) * 85.0, cos(t * 0.09 + phase * 1.3) * 65.0);
        let radius = 170.0 + 95.0 * sin(t * 0.045 + phase);
        let diff = logical_pos - center;
        let r_sq = dot(diff, diff);
        if (r_sq >= radius * radius || r_sq < 4.0) {
            continue;
        }
        let dist = sqrt(r_sq);
        let core = radius * 0.36;
        let prof = (dist / (r_sq + core * core)) * core * 1.65 * (1.0 - dist / radius);
        let pulse = 0.65 + 0.35 * sin(t * 0.65 + phase);
        let swirl = select(-1.0, 1.0, (i & 1u) == 0u) * (78.0 + 42.0 * fi);
        acc += vec2<f32>(-diff.y, diff.x) / max(dist, 0.001) * swirl * prof * pulse;
    }
    return acc;
}

/// Two trailing vortices derived analytically from the cursor segment. Replaces
/// the reference's short `WakeVortex` list without adding a storage buffer.
fn cursor_wake_flow(logical_pos: vec2<f32>) -> vec2<f32> {
    let scale = max(u.scale_factor, 0.25);
    let cur = u.cursor_pos / scale;
    let prev = u.prev_cursor_pos / scale;
    let vel = u.cursor_vel / scale;
    let speed = length(vel);
    if (speed < 150.0) {
        return vec2<f32>(0.0, 0.0);
    }
    let dir = vel / speed;
    let strength = clamp((speed - 150.0) / (speed + 360.0), 0.0, 1.0);
    var acc = vec2<f32>(0.0, 0.0);
    for (var i: u32 = 0u; i < 2u; i = i + 1u) {
        // All values are logical pixels; `cur`/`prev` were divided by scale.
        let back = select(6.0, 20.0, i == 0u);
        let side = select(-12.0, 12.0, i == 0u);
        let perp = vec2<f32>(-dir.y, dir.x);
        let center = cur - dir * back + perp * side;
        let radius = 52.0 + 26.0 * strength;
        let diff = logical_pos - center;
        let r_sq = dot(diff, diff);
        if (r_sq >= radius * radius || r_sq < 4.0) {
            continue;
        }
        let dist = sqrt(r_sq);
        let core = radius * 0.30;
        let prof = (dist / (r_sq + core * core)) * core * 1.85 * (1.0 - dist / radius);
        let sign = select(-1.0, 1.0, i == 0u);
        let swirl = sign * (140.0 + 90.0 * strength);
        acc += vec2<f32>(-diff.y, diff.x) / max(dist, 0.001) * swirl * prof;
    }
    return acc;
}

/// Airflow deflection around a window's left/right top corner, plus a wake
/// push when the window itself moves fast. Uses only mask + ledge meta data.
fn window_edge_flow(px: vec2<f32>) -> vec2<f32> {
    if (u.grid_size.x == 0u || u.grid_size.y == 0u) {
        return vec2<f32>(0.0, 0.0);
    }
    let scale = max(u.scale_factor, 0.25);
    let gx = i32(clamp(px.x / u.cell_px, 0.0, f32(u.grid_size.x - 1u)));
    let gy = i32(clamp(px.y / u.cell_px, 0.0, f32(u.grid_size.y - 1u)));
    var acc = vec2<f32>(0.0, 0.0);
    var found = false;
    for (var dy: i32 = 0; dy <= 1; dy = dy + 1) {
        if (found) { break; }
        let sy = gy + dy;
        if (sy < 0 || sy >= i32(u.grid_size.y)) { continue; }
        for (var k: i32 = -4; k <= 4; k = k + 1) {
            let sx = gx + k;
            if (sx < 0 || sx >= i32(u.grid_size.x)) { continue; }
            let cell = mask_grid[u32(sy) * u.grid_size.x + u32(sx)];
            if ((cell.flags & MASK_IS_SURFACE) == 0u) { continue; }
            let slot = min(cell.slot_idx, 254u);
            let lm = ledge_metas[slot];
            let origin_x = lm.origin_x + lm.offset_x;
            let top_y = lm.origin_y - lm.offset_y;
            if (px.y < top_y - 40.0 * scale || px.y > top_y + 14.0 * scale) { continue; }
            let d_left = px.x - origin_x;
            let d_right = px.x - (origin_x + lm.width_px);
            let band = 30.0 * scale;
            if (abs(d_left) < band) {
                let u01 = 1.0 - abs(d_left) / band;
                let inward = select(-1.0, 1.0, d_left < 0.0);
                acc += vec2<f32>(inward * 34.0, -22.0) * u01 * u01;
            } else if (abs(d_right) < band) {
                let u01 = 1.0 - abs(d_right) / band;
                let inward = select(-1.0, 1.0, d_right > 0.0);
                acc += vec2<f32>(inward * 34.0, -22.0) * u01 * u01;
            }
            let win_vel = vec2<f32>(lm.vel_x, lm.vel_y) / scale;
            let win_speed = length(win_vel);
            if (win_speed > 150.0 && px.x >= origin_x - 32.0 * scale && px.x <= origin_x + lm.width_px + 32.0 * scale) {
                let vert = 1.0 - clamp(abs(px.y - (top_y + 18.0 * scale)) / (40.0 * scale), 0.0, 1.0);
                let edge_norm = clamp((px.x - (origin_x + lm.width_px * 0.5)) / max(lm.width_px * 0.5, 40.0 * scale), -1.0, 1.0);
                acc += vec2<f32>(
                    clamp(win_vel.x * 0.24 + edge_norm * (-win_vel.y) * 0.16, -220.0, 220.0),
                    clamp(win_vel.y * 0.17, -180.0, 140.0)
                ) * vert * vert;
            }
            found = true;
            break;
        }
    }
    return acc;
}

/// Radial impulse after a click/firework (`click_puff_pos` is physical px).
fn click_puff_flow(px: vec2<f32>) -> vec2<f32> {
    let strength = clamp(u.click_puff_strength, 0.0, 1.0);
    if (strength <= 0.002) {
        return vec2<f32>(0.0, 0.0);
    }
    let radius = 115.0 * max(u.scale_factor, 0.25);
    let diff = px - u.click_puff_pos;
    let r_sq = dot(diff, diff);
    if (r_sq >= radius * radius || r_sq < 1.0) {
        return vec2<f32>(0.0, 0.0);
    }
    let dist = sqrt(r_sq);
    let falloff = 1.0 - dist / radius;
    return diff / max(dist, 0.001) * (620.0 * strength * falloff * falloff);
}

fn try_claim_spawn(ticket_out: ptr<function, u32>) -> bool {
    if (u.spawn_capacity == 0u) {
        return false;
    }
    let w = atomicLoad(&spawn_ctrl.write_head);
    loop {
        let r = atomicLoad(&spawn_ctrl.read_head);
        if (r >= w) {
            return false;
        }
        let res = atomicCompareExchangeWeak(&spawn_ctrl.read_head, r, r + 1u);
        if (res.exchanged) {
            *ticket_out = r;
            return true;
        }
    }
    return false;
}

fn push_burst_particle(pos: vec2<f32>, vel: vec2<f32>, size: f32, flags: u32) {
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

fn map_spawn_flags(sp_flags: u32) -> u32 {
    let slot_bits = sp_flags & PARTICLE_SLOT_MASK;
    if ((sp_flags & 1u) != 0u) {
        return slot_bits | PARTICLE_ACTIVE | PARTICLE_IS_SHARD;
    }
    if ((sp_flags & 2u) != 0u) {
        return slot_bits | PARTICLE_ACTIVE | PARTICLE_IS_CLUMP;
    }
    if ((sp_flags & 4u) != 0u) {
        return slot_bits | PARTICLE_ACTIVE | PARTICLE_IS_DUST;
    }
    return slot_bits | PARTICLE_ACTIVE;
}

fn respawn_ambient_flake(p: ptr<function, Particle>, rng: ptr<function, u32>) {
    let rx = rand01(rng);
    let ry = rand01(rng);
    let rz = rand01(rng);
    let rs = rand01(rng);
    let rr = rand01(rng);

    (*p).pos = vec2<f32>(mix(-16.0, u.screen_size.x + 16.0, rx), -ry * 36.0 * u.scale_factor);
    (*p).z_depth = rz;
    (*p).size = mix(0.55, 1.45, rs);
    (*p).rotation = rr * 6.2831853;
    (*p).spin = (rand01(rng) - 0.5) * 2.4;
    (*p).style_id = rand01(rng);
    // Plain flakes reuse `life` as the 3D tilt angle (see main()); debris uses age.
    (*p).life = rand01(rng) * TAU;
    (*p).flags = PARTICLE_ACTIVE;
    (*p).vel = vec2<f32>(0.0, mix(42.0, 128.0, rz));
}

fn try_fill_burst_slot(p: ptr<function, Particle>, rng: ptr<function, u32>) -> bool {
    var ticket: u32 = 0u;
    if (try_claim_spawn(&ticket)) {
        let sp = spawn_ring[ticket % u.spawn_capacity];
        (*p).pos = sp.pos;
        (*p).vel = sp.vel;
        (*p).z_depth = mix(0.65, 1.0, rand01(rng));
        (*p).size = sp.size;
        (*p).rotation = rand01(rng) * 6.2831853;
        (*p).spin = (rand01(rng) - 0.5) * 4.5;
        (*p).style_id = rand01(rng);
        (*p).life = 0.0;
        (*p).flags = map_spawn_flags(sp.flags);
        return true;
    }
    return false;
}

fn finish_particle(p: ptr<function, Particle>, rng: ptr<function, u32>, is_burst_slot: bool) {
    if (is_burst_slot) {
        if (!try_fill_burst_slot(p, rng)) {
            (*p).flags = 0u;
        }
    } else {
        respawn_ambient_flake(p, rng);
    }
}

fn spawn_clump_impact_burst(pos: vec2<f32>, rng: ptr<function, u32>, scale: f32, slot_bits: u32) {
    let count = 3u + (pcg_hash(*rng) % 3u);
    for (var i: u32 = 0u; i < count; i = i + 1u) {
        let ang = -0.15 - rand01(rng) * 2.84;
        let spd = (45.0 + rand01(rng) * 115.0) * scale;
        let vel = vec2<f32>(cos(ang) * spd, sin(ang) * spd - 18.0);
        let sz = mix(0.42, 0.72, rand01(rng));
        push_burst_particle(pos - vec2<f32>(0.0, 2.0 * scale), vel, sz, slot_bits | 4u);
    }
}

fn deposit_to_ledge(slot: u32, pos_x: f32, p_size: f32, accum_rate: f32, scale: f32) {
    if (slot >= 256u) {
        return;
    }
    let lm = ledge_metas[slot];
    let col_count = clamp(lm.col_count, 1u, MAX_LEDGE_COLS);
    let col_w = max(lm.col_width_px, 1.0);
    let local_x = pos_x - lm.origin_x - lm.offset_x;
    let center_col = i32(floor(local_x / col_w));
    if (center_col < 0 || center_col >= i32(col_count)) {
        return;
    }

    let total_units = clamp(p_size * 1750.0 * accum_rate, 380.0, 4400.0);
    let radius = 2;
    var weight_sum: f32 = 0.0;
    for (var dx: i32 = -radius; dx <= radius; dx = dx + 1) {
        let t = f32(dx) / f32(radius + 1);
        weight_sum = weight_sum + max(0.0, 1.0 - t * t);
    }
    let norm = total_units / max(weight_sum, 1.0);
    let base_idx = slot * MAX_LEDGE_COLS;
    for (var dx: i32 = -radius; dx <= radius; dx = dx + 1) {
        let nx = center_col + dx;
        if (nx >= 0 && nx < i32(col_count)) {
            let t = f32(dx) / f32(radius + 1);
            let w = max(0.0, 1.0 - t * t);
            let units = u32(max(1.0, norm * w));
            atomicAdd(&ledge_deposit[base_idx + u32(nx)], units);
        }
    }
}

@compute @workgroup_size(64, 1, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let idx = gid.x;
    if (idx >= BURST_PARTICLE_SLOTS + u.active_particles) {
        return;
    }

    let is_burst_slot = idx < BURST_PARTICLE_SLOTS;
    var p = particles[idx];
    var rng = p.seed ^ u.frame_seed ^ (idx * 1664525u + 1013904223u);

    if (u.screen_size.x <= 1.0 || u.screen_size.y <= 1.0) {
        return;
    }

    if (is_burst_slot) {
        // Dedicated burst/brush/dust/shard pool (`0..2048`): claims `spawn_ring` IMMEDIATELY
        // with zero throttle and zero backlog, while ambient snowflakes are never touched.
        if ((p.flags & PARTICLE_ACTIVE) == 0u) {
            if (try_fill_burst_slot(&p, &rng)) {
                p.seed = rng;
                particles[idx] = p;
            }
            return;
        }
    } else if ((p.flags & PARTICLE_ACTIVE) == 0u) {
        respawn_ambient_flake(&p, &rng);
        p.pos.y = rand01(&rng) * u.screen_size.y;
        p.seed = rng;
        particles[idx] = p;
        return;
    }

    let dt = u.dt;
    if (dt <= 0.0) {
        return;
    }

    let is_shard = (p.flags & PARTICLE_IS_SHARD) != 0u;
    let is_clump = (p.flags & PARTICLE_IS_CLUMP) != 0u;
    let is_dust = (p.flags & PARTICLE_IS_DUST) != 0u;
    let is_plain = !is_shard && !is_clump && !is_dust;

    // Recycle aging dust (or old clumps under heavy backlog) inside the burst pool
    // immediately so `spawn_ring` NEVER accumulates a laggy FIFO queue behind the cursor.
    if (is_burst_slot) {
        let w_head = atomicLoad(&spawn_ctrl.write_head);
        let r_head = atomicLoad(&spawn_ctrl.read_head);
        let backlog = w_head - r_head;
        let can_recycle = (is_dust && p.life > 0.25)
            || (backlog > 128u && is_clump && p.life > 0.65);
        if (w_head > r_head && can_recycle && try_fill_burst_slot(&p, &rng)) {
            p.seed = rng;
            particles[idx] = p;
            return;
        }
    }

    let logical_pos = p.pos / max(u.scale_factor, 0.25);
    var tilt_boost: f32 = 0.0;

    if (is_shard) {
        p.vel.y = min(p.vel.y + 420.0 * dt, 520.0);
        p.vel.x = p.vel.x * (1.0 - min(dt * 1.2, 0.2));
    } else if (is_clump) {
        p.vel.y = min(p.vel.y + 290.0 * dt, 380.0);
        p.vel.x = p.vel.x * (1.0 - min(dt * 1.35, 0.25)) + u.wind_vec.x * 0.28 * dt;
    } else if (is_dust) {
        p.vel.y = mix(p.vel.y, 75.0 + u.wind_vec.y * 0.2, clamp(dt * 3.0, 0.0, 1.0));
        p.vel.x = mix(p.vel.x, u.wind_vec.x * 0.9, clamp(dt * 2.5, 0.0, 1.0));
    } else {
        // Live weather: one gust scalar drives wind, fall speed and turbulence.
        let wg = clamp(u.weather_gust, 0.0, 1.0);
        let gust_scale = 1.0 + 0.68 * wg;
        let fall_scale = 1.0 + 0.20 * wg;
        let turb_scale = 1.0 + 0.55 * wg;
        let depth_speed = mix(0.48, 1.25, p.z_depth);
        let base_fall = mix(46.0, 132.0, p.z_depth);
        let gust = select(1.0, 1.0 + u.gustiness * 0.45 * sin(u.time * 0.85 + logical_pos.y * 0.004), u.wind_gust_enabled != 0u);
        let turb = curl_turbulence(logical_pos, u.turbulence_octaves, u.time);

        let eddy = ambient_eddy_flow(logical_pos, u.time, u.monitor_seed);
        let wake = cursor_wake_flow(logical_pos);
        let edge = window_edge_flow(p.pos);
        let puff = click_puff_flow(p.pos);
        let flow = eddy + wake + edge + puff;
        tilt_boost = clamp(length(wake) * 0.010 + length(eddy) * 0.006 + wg * 0.4, 0.0, 1.5);

        let target_vel = vec2<f32>(
            u.wind_vec.x * gust * gust_scale * depth_speed + turb.x * turb_scale + flow.x,
            base_fall * fall_scale + u.wind_vec.y * 0.25 + turb.y * turb_scale + flow.y
        );
        p.vel = mix(p.vel, target_vel, clamp(dt * 4.5, 0.0, 1.0));
    }

    // Blow-away wind gust wave accelerates airborne particles across the screen
    if (u.blow_gust_active != 0u) {
        let dist_front = abs(p.pos.x - u.blow_gust_x);
        let front_w = 240.0 * u.scale_factor;
        if (dist_front < front_w) {
            let strength = 1.0 - dist_front / front_w;
            p.vel.x = p.vel.x + u.blow_gust_dir * 650.0 * strength * dt;
            p.vel.y = p.vel.y - 90.0 * strength * dt;
        }
    }

    // Cursor vortex repulsion + mouse velocity wake
    if (u.cursor_radius_px > 1.0 && u.cursor_force > 0.01) {
        let r_phys = u.cursor_radius_px * u.scale_factor;
        let diff = p.pos - u.cursor_pos;
        let dist_sq = dot(diff, diff);
        if (dist_sq < r_phys * r_phys && dist_sq > 0.25) {
            let dist = sqrt(dist_sq);
            let falloff = 1.0 - dist / r_phys;
            let radial = diff / dist;
            let tangent = vec2<f32>(-radial.y, radial.x);
            let speed_boost = clamp(length(u.cursor_vel) * 0.0025, 0.35, 3.5);
            let impulse = (radial * 165.0 + tangent * 120.0) * falloff * u.cursor_force * speed_boost
                + u.cursor_vel * (0.28 * falloff * u.cursor_force);
            p.vel = p.vel + impulse * dt * 8.0;
        }
    }

    let prev_y = p.pos.y;
    p.pos = p.pos + p.vel * u.scale_factor * dt;
    p.rotation = p.rotation + p.spin * dt;
    if (is_plain) {
        let tilt_dir = select(-1.0, 1.0, (p.seed & 0x100u) != 0u);
        let seed01 = f32(p.seed & 0xFFu) / 255.0;
        let tilt_rate = tilt_dir * mix(0.55, 2.10, seed01) * (1.0 + 0.85 * tilt_boost);
        p.life = fract(p.life / TAU + tilt_rate * dt / TAU) * TAU;
    } else {
        p.life = p.life + dt;
    }

    // Dust fades out smoothly after burst
    if (is_dust && p.life > 0.85) {
        finish_particle(&p, &rng, is_burst_slot);
        p.seed = rng;
        particles[idx] = p;
        return;
    }

    // Horizontal wraparound across screen edges
    if (p.pos.x < -16.0) {
        p.pos.x = p.pos.x + u.screen_size.x + 32.0;
    } else if (p.pos.x > u.screen_size.x + 16.0) {
        p.pos.x = p.pos.x - (u.screen_size.x + 32.0);
    }

    // Swept surface collision & deposition into 1D ledge buffer (plus clump impact burst!)
    let can_collide = !is_shard && !is_dust && (!is_clump || p.life > 0.16);
    if (can_collide && p.pos.y >= 0.0 && p.pos.y < u.screen_size.y && p.vel.y > 0.0 && u.grid_size.x > 0u && u.grid_size.y > 0u) {
        let gx = u32(clamp(p.pos.x / u.cell_px, 0.0, f32(u.grid_size.x - 1u)));
        let gy_start = u32(clamp(min(prev_y, p.pos.y) / u.cell_px, 0.0, f32(u.grid_size.y - 1u)));
        let gy_end = u32(clamp(p.pos.y / u.cell_px, 0.0, f32(u.grid_size.y - 1u)));
        let max_steps = min(gy_end, gy_start + 8u);

        for (var gy: u32 = gy_start; gy <= max_steps; gy = gy + 1u) {
            let cell_idx = gy * u.grid_size.x + gx;
            let mask = mask_grid[cell_idx];

            if ((mask.flags & MASK_IS_SURFACE) != 0u && (is_clump || p.z_depth > 0.15)) {
                if (is_clump) {
                    spawn_clump_impact_burst(p.pos, &rng, u.scale_factor, p.flags & PARTICLE_SLOT_MASK);
                    if (u.accumulation_rate > 0.001) {
                        deposit_to_ledge(mask.slot_idx, p.pos.x, p.size * 1.15, u.accumulation_rate, u.scale_factor);
                    }
                    finish_particle(&p, &rng, is_burst_slot);
                    p.seed = rng;
                    particles[idx] = p;
                    return;
                }

                if (u.accumulation_rate > 0.001) {
                    let slot = min(mask.slot_idx, FLOOR_LEDGE_SLOT);
                    let lm = ledge_metas[slot];
                    let col_count = clamp(lm.col_count, 1u, MAX_LEDGE_COLS);
                    let col_w = max(lm.col_width_px, 1.0);
                    let col = clamp(i32(floor((p.pos.x - lm.origin_x - lm.offset_x) / col_w)), 0, i32(col_count) - 1);
                    let cur_mass = ledge_grid[slot * MAX_LEDGE_COLS + u32(col)].mass;
                    let max_phys_drift = u.max_drift_px * u.scale_factor;
                    let stick_prob = clamp(0.68 * u.accumulation_rate, 0.08, 0.96);

                    // Large flakes ricochet once off a windy drift instead of
                    // sticking, shedding a single dust puff back into the ring.
                    let windy = u.weather_gust > 0.12 || abs(u.wind_vec.x) > 30.0;
                    let bounce_speed = length(p.vel) > 110.0 * u.scale_factor;
                    if (p.size > 1.02 && windy && bounce_speed
                        && (p.flags & PARTICLE_BOUNCED) == 0u
                        && rand01(&rng) < 0.34) {
                        deposit_to_ledge(slot, p.pos.x, p.size * 0.35, u.accumulation_rate * 0.35, u.scale_factor);
                        p.pos.y = f32(gy) * u.cell_px - 2.0 * u.scale_factor;
                        p.vel.y = -max(38.0, abs(p.vel.y) * 0.34);
                        p.vel.x = p.vel.x * 0.82 + u.wind_vec.x * 0.18;
                        p.flags = p.flags | PARTICLE_BOUNCED;
                        push_burst_particle(
                            vec2<f32>(p.pos.x, p.pos.y - u.scale_factor),
                            vec2<f32>(-p.vel.x * 0.10, -22.0),
                            0.55,
                            (p.flags & PARTICLE_SLOT_MASK) | 4u
                        );
                        p.seed = rng;
                        particles[idx] = p;
                        return;
                    }

                    if (cur_mass < max_phys_drift && rand01(&rng) < stick_prob) {
                        deposit_to_ledge(slot, p.pos.x, p.size, u.accumulation_rate, u.scale_factor);
                        finish_particle(&p, &rng, is_burst_slot);
                        p.seed = rng;
                        particles[idx] = p;
                        return;
                    }
                }
            }
        }
    }

    if (p.pos.y >= u.screen_size.y + 12.0 || (is_burst_slot && p.life > 8.0)) {
        if (is_clump && p.life > 0.12) {
            if (u.accumulation_rate > 0.001) {
                deposit_to_ledge(FLOOR_LEDGE_SLOT, p.pos.x, p.size * 1.15, u.accumulation_rate, u.scale_factor);
            }
            spawn_clump_impact_burst(vec2<f32>(p.pos.x, u.screen_size.y - 2.0), &rng, u.scale_factor, p.flags & PARTICLE_SLOT_MASK);
        }
        finish_particle(&p, &rng, is_burst_slot);
    }

    p.seed = rng;
    particles[idx] = p;
}
