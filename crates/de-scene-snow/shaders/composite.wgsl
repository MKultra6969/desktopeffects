// Pass 5: Final compositing of 1D window/floor snowdrifts (subpixel continuous tracking,
// rounded corner beds, wallpaper shadow tint, crystal sparkles), instanced snowflakes / jagged clumps /
// dust bursts, blizzard mist/fog, rain mist, and time-of-day color tinting.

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

struct BulbInstance {
    anchor_pos: vec2<f32>,
    size: f32,
    angle: f32,
    color: vec3<f32>,
    brightness: f32,
};

const MAX_LEDGE_COLS: u32 = 1024u;
const MASK_IS_SURFACE: u32 = 1u;
const MASK_IS_PANEL: u32 = 4u;
const FLOOR_OWNER_ID: u32 = 0xFFFFFFFFu;
const FLOOR_LEDGE_SLOT: u32 = 255u;
const LEDGE_FLAG_IS_FLOOR: u32 = 16u;
const PARTICLE_ACTIVE: u32 = 1u;
const PARTICLE_IS_SHARD: u32 = 2u;
const PARTICLE_IS_CLUMP: u32 = 4u;
const PARTICLE_IS_DUST: u32 = 8u;

@group(0) @binding(0) var<uniform> u: SimUniforms;
@group(0) @binding(1) var<storage, read> particles: array<Particle>;
@group(0) @binding(2) var<storage, read> mask_grid: array<MaskCell>;
@group(0) @binding(3) var<storage, read> ledge_metas: array<GpuLedgeMeta>;
@group(0) @binding(4) var<storage, read> ledge_grid: array<LedgeCell>;
@group(0) @binding(5) var<storage, read> garland_bulbs: array<BulbInstance>;

/// Warm light contributed by the nearest garland bulb. Zero when disabled.
fn garland_light_at(px: vec2<f32>) -> vec3<f32> {
    if (u.garland_enabled == 0u || u.bulb_count == 0u) {
        return vec3<f32>(0.0);
    }
    let reach = 170.0 * max(u.scale_factor, 0.25);
    // Only the upper part of the screen is near the wire; coarse sample is enough.
    let count = min(u.bulb_count, arrayLength(&garland_bulbs));
    var best = reach * reach;
    var color = vec3<f32>(0.0);
    var found = false;
    for (var i: u32 = 0u; i < count; i = i + 1u) {
        let b = garland_bulbs[i];
        let d = b.anchor_pos - px;
        let d_sq = dot(d, d);
        if (d_sq < best) {
            best = d_sq;
            color = b.color;
            found = true;
        }
    }
    if (!found) {
        return vec3<f32>(0.0);
    }
    let fall = clamp(1.0 - sqrt(best) / reach, 0.0, 1.0);
    return color * fall * fall * 0.34;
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
        let dusk = vec3<f32>(1.0, 0.85, 0.74);
        let night = vec3<f32>(0.76, 0.87, 1.0);
        tint = mix(dusk, night, t);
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

/// Like `format_output`, but the RGB input is already premultiplied by alpha.
fn format_layered(rgb_premult: vec3<f32>, alpha: f32) -> vec4<f32> {
    let a = clamp(alpha, 0.0, 1.0);
    let tint = time_of_day_color();
    if (u.premultiplied != 0u) {
        return vec4<f32>(rgb_premult * tint, a);
    }
    let straight = select(vec3<f32>(0.0), rgb_premult / max(a, 0.001), a > 0.001);
    return vec4<f32>(straight * tint, a);
}

/// Window-shed shards/clumps/dust carry their source ledge slot in the upper 8 flag bits.
/// Resolve that slot's current Z rank so a restack also hides particles already in flight.
fn occluded_by_higher_window(px: vec2<f32>, particle_flags: u32) -> bool {
    let source_slot = min((particle_flags >> 16u) & 0xFFu, FLOOR_LEDGE_SLOT);
    let source_z = (ledge_metas[source_slot].flags >> 16u) & 0xFFFFu;
    if (source_z == 0u || u.grid_size.x == 0u || u.grid_size.y == 0u) {
        return false;
    }
    let gx = u32(clamp(px.x / u.cell_px, 0.0, f32(u.grid_size.x - 1u)));
    let gy = u32(clamp(px.y / u.cell_px, 0.0, f32(u.grid_size.y - 1u)));
    let cell = mask_grid[gy * u.grid_size.x + gx];
    if (cell.owner_id == FLOOR_OWNER_ID || (cell.flags & MASK_IS_PANEL) != 0u) {
        return false;
    }
    let mask_z = (cell.flags >> 8u) & 0xFFFFu;
    return mask_z > source_z;
}

// ---------- Fullscreen Snow Drift & Blizzard Mist Passes ----------

struct DriftVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) px: vec2<f32>,
    @location(1) uv: vec2<f32>,
};

@vertex
fn vs_drifts(@builtin(vertex_index) idx: u32) -> DriftVsOut {
    var out: DriftVsOut;
    let x = f32((idx & 1u) * 4u) - 1.0;
    let y = f32((idx & 2u) * 2u) - 1.0;
    out.pos = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>((x + 1.0) * 0.5, (1.0 - y) * 0.5);
    out.px = out.uv * u.screen_size;
    return out;
}

fn sample_ledge_col(slot: u32, col_i: i32, col_count: u32) -> f32 {
    if (col_i < 0 || col_i >= i32(col_count)) {
        return 0.0;
    }
    return ledge_grid[slot * MAX_LEDGE_COLS + u32(col_i)].mass;
}

fn sample_ledge_height(fx: f32, slot: u32, col_count: u32) -> f32 {
    if (fx < -0.5 || fx > f32(col_count) - 0.5) {
        return 0.0;
    }
    let gx0 = i32(floor(fx));
    let tx = clamp(fx - f32(gx0), 0.0, 1.0);

    if (u.drift_smoothing == 0u) {
        return sample_ledge_col(slot, gx0, col_count);
    }

    let s0 = sample_ledge_col(slot, gx0 - 2, col_count) * 0.12
        + sample_ledge_col(slot, gx0 - 1, col_count) * 0.22
        + sample_ledge_col(slot, gx0, col_count) * 0.32
        + sample_ledge_col(slot, gx0 + 1, col_count) * 0.22
        + sample_ledge_col(slot, gx0 + 2, col_count) * 0.12;

    let gx1 = gx0 + 1;
    let s1 = sample_ledge_col(slot, gx1 - 2, col_count) * 0.12
        + sample_ledge_col(slot, gx1 - 1, col_count) * 0.22
        + sample_ledge_col(slot, gx1, col_count) * 0.32
        + sample_ledge_col(slot, gx1 + 1, col_count) * 0.22
        + sample_ledge_col(slot, gx1 + 2, col_count) * 0.12;

    return mix(s0, s1, tx);
}

fn corner_bed_drop_px(local_x: f32, width_px: f32, r: f32) -> f32 {
    if (r <= 0.5) {
        return 0.0;
    }
    let dist_edge = min(local_x, width_px - local_x);
    if (dist_edge < 0.0 || dist_edge >= r) {
        return 0.0;
    }
    let dx = r - dist_edge;
    let y = sqrt(max(0.0, r * r - dx * dx));
    return max(0.0, r - y);
}

fn sparkle_hash(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(127.1, 311.7))) * 43758.5453);
}

@fragment
fn fs_drifts(in: DriftVsOut) -> @location(0) vec4<f32> {
    let snow_alpha = clamp(u.snow_opacity, 0.0, 1.0);
    if (u.snow_enabled == 0u || snow_alpha <= 0.001 || u.max_drift_px <= 0.1 || u.grid_size.x == 0u || u.grid_size.y == 0u) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let gx = u32(clamp(in.px.x / u.cell_px, 0.0, f32(u.grid_size.x - 1u)));
    let gy = u32(clamp(in.px.y / u.cell_px, 0.0, f32(u.grid_size.y - 1u)));
    let here = mask_grid[gy * u.grid_size.x + gx];
    let here_z = (here.flags >> 8u) & 0xFFFFu;

    let max_scan_cells = u32(ceil((u.max_drift_px * u.scale_factor) / u.cell_px)) + 5u;
    let end_y = min(gy + max_scan_cells, u.grid_size.y - 1u);

    for (var sy: u32 = gy; sy <= end_y; sy = sy + 1u) {
        let idx = sy * u.grid_size.x + gx;
        let m = mask_grid[idx];
        if ((m.flags & MASK_IS_SURFACE) != 0u) {
            let surf_z = (m.flags >> 8u) & 0xFFFFu;
            let is_panel_or_floor = (m.flags & MASK_IS_PANEL) != 0u || m.owner_id == FLOOR_OWNER_ID;
            if (here_z > surf_z && !is_panel_or_floor) {
                return vec4<f32>(0.0, 0.0, 0.0, 0.0);
            }

            let slot = min(m.slot_idx, FLOOR_LEDGE_SLOT);
            let lm = ledge_metas[slot];
            let col_count = clamp(lm.col_count, 1u, 1024u);
            let col_w = max(lm.col_width_px, 1.0);
            let local_x = in.px.x - lm.origin_x - lm.offset_x;
            let fx = local_x / col_w - 0.5;
            let drift_h = sample_ledge_height(fx, slot, col_count) * lm.regrowth_alpha;

            if (drift_h > 0.35) {
                let is_floor = (lm.flags & LEDGE_FLAG_IS_FLOOR) != 0u;
                let bed_drop = select(corner_bed_drop_px(in.px.x - lm.origin_x, lm.width_px, lm.corner_radius_px), 0.0, is_floor);
                let surface_top_px = select(lm.origin_y - lm.offset_y + bed_drop, f32(sy) * u.cell_px, is_floor);
                let dist_above = surface_top_px - in.px.y;

                // Festoon / overhang lip: a wavy snow fringe hanging just below
                // the ledge base, plus the soft shadow it casts on the frame.
                let sc = u.scale_factor;
                let lx_log = local_x / max(sc, 0.25);
                let overhang = select(2.5, 4.2, !is_floor) * sc;
                let presence = smoothstep(0.18 * sc, 3.0 * sc, drift_h);
                let scallop = 0.50 + 0.50 * sin(lx_log * 0.14 + f32(slot) * 4.3);
                let drape_wave = 0.62 + 0.38 * (scallop * 0.72 + 0.28 * cos(lx_log * 0.31 + f32(slot) * 9.7));
                let lip = overhang * presence
                    * mix(0.18, 1.0, smoothstep(1.6 * sc, 6.0 * sc, drift_h)) * drape_wave;
                let bot_edge = -lip;
                let shadow_depth = 3.8 * sc;

                if (dist_above >= bot_edge - shadow_depth && dist_above <= drift_h) {
                    let body = select(0.0, 1.0, dist_above >= bot_edge);
                    let edge_soft = select(
                        1.0,
                        smoothstep(drift_h, max(0.0, drift_h - 2.8 * sc), dist_above),
                        u.drift_smoothing >= 2u
                    );
                    let bottom_lip = smoothstep(bot_edge, 0.8 * sc, dist_above);
                    let crest = clamp(dist_above / max(drift_h, 1.0), 0.0, 1.0);

                    // Wallpaper-harmonized shadow tint at base + crisp snow highlight near crest
                    var shade = mix(u.shadow_tint, vec3<f32>(0.97, 0.99, 1.0), smoothstep(0.0, 0.72, crest));
                    if (u.drift_smoothing >= 3u) {
                        shade = shade + vec3<f32>(0.05, 0.06, 0.08) * pow(crest, 2.4);
                    }

                    // Shimmering crystal sparkles near the sunlit upper half of snowdrifts
                    if (u.sparkles_enabled != 0u && crest > 0.25) {
                        let cell_coord = floor(vec2<f32>(local_x, dist_above) / (2.5 * sc));
                        let sp_seed = sparkle_hash(cell_coord + vec2<f32>(f32(slot) * 13.7, 0.0));
                        if (sp_seed > 0.992) {
                            let twinkle = pow(max(0.0, sin(u.time * (2.6 + sp_seed * 4.0) + sp_seed * 62.83)), 28.0);
                            shade = shade + vec3<f32>(0.32, 0.35, 0.42) * twinkle * smoothstep(0.25, 0.85, crest);
                        }
                    }

                    // Shadowed underside of the hanging lip.
                    let lip_t = clamp(-dist_above / max(lip, 0.001), 0.0, 1.0) * body;
                    shade = mix(shade, vec3<f32>(0.30, 0.38, 0.52), lip_t * 0.52);
                    let outline = select(1.0, 0.91, dist_above > drift_h - 1.4 * sc);
                    let body_a = edge_soft * bottom_lip * 0.94 * snow_alpha * lm.regrowth_alpha * body;

                    let sd = bot_edge - dist_above;
                    let shadow_mask = smoothstep(-1.0 * sc, 0.6 * sc, sd)
                        * (1.0 - smoothstep(0.0, shadow_depth, sd)) * presence;
                    let shadow_a = shadow_mask * 0.24 * snow_alpha * lm.regrowth_alpha * (1.0 - body);
                    shade = clamp(shade + garland_light_at(in.px), vec3<f32>(0.0), vec3<f32>(1.0));

                    let rgb = shade * outline * body_a
                        + vec3<f32>(0.10, 0.18, 0.32) * shadow_a * (1.0 - body_a);
                    return format_layered(rgb, body_a + shadow_a);
                }
            }
            break;
        }
        let m_z = (m.flags >> 8u) & 0xFFFFu;
        if (sy > gy && m.owner_id != here.owner_id && m_z > here_z && (m.flags & MASK_IS_PANEL) == 0u) {
            break;
        }
    }

    return vec4<f32>(0.0, 0.0, 0.0, 0.0);
}

fn fog_hash(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(127.1, 311.7))) * 43758.5453);
}

fn fog_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(fog_hash(i), fog_hash(i + vec2<f32>(1.0, 0.0)), s.x),
        mix(fog_hash(i + vec2<f32>(0.0, 1.0)), fog_hash(i + vec2<f32>(1.0, 1.0)), s.x),
        s.y
    );
}

@fragment
fn fs_atmosphere(in: DriftVsOut) -> @location(0) vec4<f32> {
    let snow_fog = select(0.0, clamp(u.fog_intensity, 0.0, 1.0), u.snow_enabled != 0u && u.fog_level > 0u);
    let rain_fog = clamp(u.rain_mist_intensity, 0.0, 1.0);
    let total_fog = max(snow_fog, rain_fog * 0.75);
    if (total_fog <= 0.005) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let drift = vec2<f32>(-u.wind_vec.x * 0.004 * u.time, -u.time * 0.08);
    let p = (in.px / max(u.scale_factor, 0.25)) * 0.0022 + drift;
    var mist = fog_noise(p);
    if (u.fog_level >= 2u || rain_fog > 0.05) {
        mist = mist * 0.65 + fog_noise(p * 2.3 + vec2<f32>(u.time * 0.15, 0.0)) * 0.35;
    }
    if (u.fog_level >= 3u) {
        mist = mist * 0.78 + fog_noise(p * 4.8 - vec2<f32>(0.0, u.time * 0.25)) * 0.22;
    }

    let v_grad = mix(0.42, 1.0, in.uv.y);
    let alpha = smoothstep(0.25, 0.95, mist) * total_fog * 0.14 * v_grad;
    let tint = mix(vec3<f32>(0.88, 0.93, 0.99), vec3<f32>(0.76, 0.84, 0.92), rain_fog / max(total_fog, 0.01));
    return format_output(tint, alpha);
}

// ---------- Instanced Snowflake, Ice Shard, Jagged Clump & Burst Dust Pass ----------

struct FlakeVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) z_depth: f32,
    @location(2) rotation: f32,
    @location(3) style_id: f32,
    @location(4) @interpolate(flat) flags: u32,
    @location(5) life: f32,
    @location(6) tilt_cos: f32,
    @location(7) half_seg: f32,
    @location(8) radius_px: f32,
};

@vertex
fn vs_flakes(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> FlakeVsOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
    );

    let p = particles[iid];
    if ((p.flags & PARTICLE_ACTIVE) == 0u) {
        var empty: FlakeVsOut;
        empty.pos = vec4<f32>(2.0, 2.0, 0.0, 1.0);
        return empty;
    }
    let corner = corners[vid];
    let is_plain = (p.flags & (PARTICLE_IS_SHARD | PARTICLE_IS_CLUMP | PARTICLE_IS_DUST)) == 0u;

    let layers = max(f32(u.depth_layers), 1.0);
    let q_depth = floor(p.z_depth * layers) / layers;
    let depth_radius = mix(0.45, 1.45, mix(p.z_depth, q_depth, 0.35));
    let radius_px = u.flake_size_px * p.size * depth_radius * u.scale_factor;

    let mode = i32(u.snow_style);
    let shape_idx = i32(u.snow_shape);
    let tilt_cos = select(1.0, cos(p.life), is_plain);
    let short_style = (p.style_id < 0.92);

    // Speed streaks: only in Snowstorm style or during strong weather gusts.
    let logical_speed = length(p.vel);
    let streaking = is_plain
        && mode != 2
        && logical_speed * u.scale_factor > 260.0
        && (mode == 1 || u.weather_gust > 0.35);

    var world_px: vec2<f32>;
    var local_uv: vec2<f32>;
    var half_seg: f32 = 0.0;

    if (streaking) {
        let speed_px = max(logical_speed * u.scale_factor, 1.0);
        let dir = p.vel / max(logical_speed, 1.0);
        let perp = vec2<f32>(-dir.y, dir.x);
        let half_len = min(speed_px * 0.00022, radius_px * 1.55 + 6.5 * u.scale_factor);
        let extent_x = radius_px + half_len;
        world_px = p.pos + dir * (corner.x * extent_x) + perp * (corner.y * radius_px);
        local_uv = vec2<f32>(corner.x * (extent_x / max(radius_px, 0.75)), corner.y);
        half_seg = half_len / max(radius_px, 0.75);
    } else {
        var min_squash: f32 = 0.36;
        if (mode == 1 && short_style) {
            min_squash = 0.62;
        } else if (mode == 0 && shape_idx != 0 && p.style_id >= 0.14) {
            min_squash = 0.56;
        }
        let squash_y = mix(select(1.0, min_squash, is_plain), 1.0, abs(tilt_cos));
        let squashed = vec2<f32>(corner.x, corner.y * squash_y);
        let c = cos(p.rotation);
        let s = sin(p.rotation);
        let rot_corner = vec2<f32>(squashed.x * c - squashed.y * s, squashed.x * s + squashed.y * c);
        world_px = p.pos + rot_corner * radius_px;
        local_uv = corner;
    }

    let ndc_x = (world_px.x / max(u.screen_size.x, 1.0)) * 2.0 - 1.0;
    let ndc_y = 1.0 - (world_px.y / max(u.screen_size.y, 1.0)) * 2.0;

    var out: FlakeVsOut;
    out.pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.uv = local_uv;
    out.z_depth = p.z_depth;
    out.rotation = p.rotation;
    out.style_id = p.style_id;
    out.flags = p.flags;
    out.life = p.life;
    out.tilt_cos = tilt_cos;
    out.half_seg = half_seg;
    out.radius_px = radius_px;
    return out;
}

fn sd_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / max(dot(ba, ba), 1e-6), 0.0, 1.0);
    return length(pa - ba * h);
}

fn sd_tapered_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>, ra: f32, rb: f32) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / max(dot(ba, ba), 1e-6), 0.0, 1.0);
    return length(pa - ba * h) - mix(ra, rb, h);
}

fn smin_poly(a: f32, b: f32, k: f32) -> f32 {
    let h = clamp(0.5 + 0.5 * (b - a) / max(k, 1e-5), 0.0, 1.0);
    return mix(b, a, h) - k * h * (1.0 - h);
}

fn sd_snow_shape_classic(p: vec2<f32>, var_seed: f32) -> f32 {
    let r = length(p);
    let angle = atan2(p.y, p.x);
    let sector = 1.04719755;
    let a = abs(fract(angle / sector + 0.5) * sector - sector * 0.5);
    let q = vec2<f32>(cos(a), sin(a)) * r;

    let arm_w = mix(0.056, 0.024, clamp(q.x, 0.0, 1.0));
    var d = sd_segment(q, vec2<f32>(0.0, 0.0), vec2<f32>(0.86, 0.0)) - arm_w;

    let b1_len = mix(0.24, 0.31, fract(var_seed * 3.7));
    let b1a = vec2<f32>(0.30, 0.0);
    let b1b = b1a + vec2<f32>(0.5, 0.8660254) * b1_len;
    d = min(d, sd_segment(q, b1a, b1b) - 0.034);

    let b2_len = mix(0.17, 0.23, fract(var_seed * 7.1));
    let b2a = vec2<f32>(0.54, 0.0);
    let b2b = b2a + vec2<f32>(0.5, 0.8660254) * b2_len;
    d = min(d, sd_segment(q, b2a, b2b) - 0.028);

    if (var_seed > 0.30) {
        let b3a = vec2<f32>(0.73, 0.0);
        let b3b = b3a + vec2<f32>(0.5, 0.8660254) * 0.11;
        d = min(d, sd_segment(q, b3a, b3b) - 0.022);
    }

    let hex_r = 0.21;
    let d_hex = select(q.x - hex_r * 0.86, abs(q.x - hex_r) - 0.031, var_seed > 0.40);
    return min(d, d_hex);
}

fn sd_snow_shape_organic(p: vec2<f32>) -> f32 {
    let r = length(p);
    let angle = atan2(p.x, -p.y);
    let sector = 1.04719755;
    let a = abs(fract(angle / sector + 0.5) * sector - sector * 0.5);
    let q = vec2<f32>(cos(a), sin(a)) * r;

    let d_hub = r - 0.158;
    let d_arm = sd_tapered_segment(q, vec2<f32>(0.0, 0.0), vec2<f32>(0.835, 0.0), 0.051, 0.030);
    let d_tine = sd_tapered_segment(q, vec2<f32>(0.490, 0.024), vec2<f32>(0.630, 0.248), 0.058, 0.024);
    var d = smin_poly(d_hub, d_arm, 0.120);
    d = smin_poly(d, d_tine, 0.145);
    return d;
}

fn sd_snow_shape_geometric(p: vec2<f32>) -> f32 {
    let v = vec2<f32>(0.3746066, -0.9271839);
    let stroke_r = 0.075;
    let spoke_len = 0.735;
    let br_start = 0.315;
    let br_len = 0.540;
    let sub_off = 0.315;
    let sub_len = 0.305;
    let det_start = 0.298;
    let det_len = 0.752;

    let rot_cs = array<vec2<f32>, 3>(
        vec2<f32>(1.0, 0.0),
        vec2<f32>(-0.5, 0.8660254),
        vec2<f32>(-0.5, -0.8660254),
    );

    var d = 1e6;
    for (var k: i32 = 0; k < 3; k = k + 1) {
        let c = rot_cs[k].x;
        let s = rot_cs[k].y;
        let q = vec2<f32>(p.x * c + p.y * s, -p.x * s + p.y * c);
        d = min(d, sd_segment(q, vec2<f32>(0.0, 0.0), vec2<f32>(spoke_len, 0.0)));
        let b0 = vec2<f32>(br_start, 0.0);
        let b1 = b0 + v * br_len;
        d = min(d, sd_segment(q, b0, b1));
        let s0 = b0 + v * sub_off;
        let s1 = s0 + vec2<f32>(sub_len, 0.0);
        d = min(d, sd_segment(q, s0, s1));
        d = min(d, sd_segment(q, v * det_start, v * det_len));
    }
    return d - stroke_r;
}

fn snow_shape_sdf(p: vec2<f32>, shape_idx: i32, var_seed: f32) -> f32 {
    if (shape_idx == 1) {
        return sd_snow_shape_organic(p);
    }
    if (shape_idx == 2) {
        return sd_snow_shape_geometric(p);
    }
    return sd_snow_shape_classic(p, var_seed);
}

fn flake_plate_sdf(q: vec2<f32>, r: f32, aa: f32) -> vec2<f32> {
    let hex_edge = q.x - 0.68;
    let tip_nub = sd_segment(q, vec2<f32>(0.50, 0.0), vec2<f32>(0.86, 0.0))
        - mix(0.11, 0.04, clamp((q.x - 0.50) * 2.8, 0.0, 1.0));
    let d_outer = min(hex_edge, tip_nub);
    let plate = 1.0 - smoothstep(-aa * 0.7, aa * 1.4, d_outer);

    let d_rib = sd_segment(q, vec2<f32>(0.0, 0.0), vec2<f32>(0.84, 0.0)) - 0.036;
    let d_ring1 = abs(q.x - 0.34) - 0.032;
    let d_ring2 = abs(q.x - 0.60) - 0.030;
    let d_vein = min(d_rib, min(d_ring1, d_ring2));
    let vein = 1.0 - smoothstep(-aa * 0.6, aa * 1.3, d_vein);

    let fill = plate * (0.48 + 0.28 * smoothstep(0.15, 0.72, r));
    let shape = clamp(max(fill, vein * plate * 0.98) + exp(-r * r * 5.0) * 0.16, 0.0, 1.0);
    let rim = clamp(0.55 * (1.0 - vein) + r * 0.35, 0.0, 1.0);
    return vec2<f32>(shape, rim);
}

fn snowflake_sdf(p: vec2<f32>) -> f32 {
    let r = length(p);
    let a = atan2(p.y, p.x);
    let sector = 1.04719755;
    let ma = abs((a - sector * floor(a / sector + 0.5)));
    let rp = vec2<f32>(cos(ma), sin(ma)) * r;

    let arm = max(abs(rp.y) - 0.065, rp.x - 0.85);
    let b1 = max(abs(rp.y - (rp.x - 0.32) * 0.72) - 0.045, rp.x - 0.65);
    let b2 = max(abs(rp.y - (rp.x - 0.56) * 0.72) - 0.04, rp.x - 0.78);
    let core = r - 0.16;
    return min(min(arm, core), min(b1, b2));
}

@fragment
fn fs_flakes(in: FlakeVsOut) -> @location(0) vec4<f32> {
    let snow_alpha = clamp(u.snow_opacity, 0.0, 1.0);
    if (u.snow_enabled == 0u || snow_alpha <= 0.001) {
        discard;
    }

    var r = length(in.uv);
    if (in.half_seg > 0.001) {
        r = sd_segment(in.uv, vec2<f32>(-in.half_seg, 0.0), vec2<f32>(in.half_seg, 0.0));
    }
    if (r > 1.0) {
        discard;
    }

    if ((in.flags & (PARTICLE_IS_SHARD | PARTICLE_IS_CLUMP | PARTICLE_IS_DUST)) != 0u
        && occluded_by_higher_window(in.pos.xy, in.flags)) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let c = cos(in.rotation);
    let s = sin(in.rotation);
    let rot_uv = vec2<f32>(in.uv.x * c - in.uv.y * s, in.uv.x * s + in.uv.y * c);

    // Falling ice shard from a broken icicle
    if ((in.flags & PARTICLE_IS_SHARD) != 0u) {
        let shard_d = max(abs(rot_uv.x) * 2.6, abs(rot_uv.y)) - 0.82;
        let shard_a = smoothstep(0.08, -0.05, shard_d);
        return format_output(vec3<f32>(0.80, 0.93, 1.0), shard_a * 0.85 * snow_alpha);
    }

    // Burst dust cloud particle from clump collision
    if ((in.flags & PARTICLE_IS_DUST) != 0u) {
        let fade = 1.0 - smoothstep(0.25, 0.85, in.life);
        let dust_a = exp(-r * r * 3.8) * 0.65 * fade;
        return format_output(vec3<f32>(0.95, 0.98, 1.0), dust_a * snow_alpha);
    }

    // Shed snow clump with jagged noisy contour
    if ((in.flags & PARTICLE_IS_CLUMP) != 0u) {
        let ang = atan2(rot_uv.y, rot_uv.x);
        let ph = in.style_id * 6.2831;
        let jagged = 0.72
            + 0.16 * sin(ang * 5.0 + ph)
            + 0.10 * cos(ang * 9.0 - ph * 1.7)
            + 0.06 * sin(ang * 13.0 + ph * 0.5);
        let d = r - jagged;
        let clump_a = smoothstep(0.10, -0.14, d);
        let shade = mix(u.shadow_tint, vec3<f32>(0.98, 0.99, 1.0), clamp(0.5 - rot_uv.y * 0.45, 0.0, 1.0));
        return format_output(shade, clump_a * 0.93 * snow_alpha);
    }

    // ---- Normal flake: three styles x three shapes ----
    let mode = i32(u.snow_style);
    let shape_idx = i32(u.snow_shape);
    let crispness = clamp(u.style_mix, 0.0, 1.0);
    let aa = max(0.02, 1.05 / max(in.radius_px, 1.8)) * mix(1.8, 0.70, crispness);
    let phase = in.style_id * 6.2831853;
    let twinkle = 0.88 + 0.12 * sin(u.time * 3.2 + phase);
    let depth_op = mix(0.42, 0.92, in.z_depth);
    let facet = exp(-pow((abs(in.tilt_cos) - 0.56) * 12.0, 2.0));
    // Wave 2 hook: add `garland_bulbs` here and tint `col` near the top band.
    // No storage binding exists in the current composite bind group.

    if (mode == 2) {
        // MinimalDots: crisp dot with a soft cool rim.
        let dot_mask = 1.0 - smoothstep(0.82 - aa, 0.82 + aa * 0.9, r);
        let rim_contour = (1.0 - smoothstep(0.76, 1.0, r)) * smoothstep(0.55, 0.88, r) * 0.34;
        if (dot_mask <= 0.002 && rim_contour <= 0.002) {
            discard;
        }
        let dot_twinkle = 0.92 + 0.08 * sin(u.time * 2.2 + phase);
        let core_col = mix(vec3<f32>(0.95, 0.98, 1.0), vec3<f32>(1.0, 1.0, 1.0), in.z_depth);
        let rim_col = vec3<f32>(0.42, 0.58, 0.76);
        let main_a = clamp(dot_mask * dot_twinkle * depth_op * snow_alpha, 0.0, 1.0);
        let rim_a = clamp(rim_contour * depth_op * snow_alpha, 0.0, 1.0);
        let out_rgb = core_col * main_a + rim_col * rim_a * (1.0 - main_a);
        let out_a = main_a + rim_a * (1.0 - main_a);
        return format_layered(out_rgb, out_a);
    }

    var shape: f32 = 0.0;
    var rim_shade: f32 = 0.0;
    var shadow_shape: f32 = 0.0;
    var spec_boost: f32 = 0.0;
    var core_col = vec3<f32>(1.0, 1.0, 1.0);
    var edge_col = vec3<f32>(0.78, 0.90, 1.0);
    var rim_col = vec3<f32>(0.46, 0.64, 0.82);

    if (mode == 1) {
        // Snowstorm: soft bokeh, fluffy clusters, then dense star plates.
        if (in.style_id < mix(0.34, 0.16, crispness)) {
            let soft_edge = 1.0 - smoothstep(0.42 - aa, 0.96, r);
            let core = exp(-r * r * 4.8);
            let flash = pow(0.5 + 0.5 * sin(u.time * 4.4 + phase * 3.1), 6.0)
                * select(0.0, 1.0, in.style_id >= 0.18);
            shape = clamp(core * 0.78 + soft_edge * 0.48 + flash * exp(-r * r * 9.0) * 0.35, 0.0, 1.0);
            rim_shade = smoothstep(0.22, 0.88, r);
            shadow_shape = (1.0 - smoothstep(0.38, 1.0, r)) * 0.22;
            spec_boost = flash * 0.42;
        } else if (in.style_id < mix(0.92, 0.58, crispness)) {
            let is_cluster = in.style_id >= 0.78;
            let s1 = in.style_id * 23.7;
            let s2 = in.style_id * 41.3;
            let spread = select(0.22, 0.25, is_cluster);
            let o1 = vec2<f32>(cos(s1), sin(s1)) * spread;
            let o2 = vec2<f32>(cos(s1 + 1.65), sin(s1 + 1.65)) * (spread * 0.92);
            let o3 = vec2<f32>(cos(s2 + 3.40), sin(s2 + 3.40)) * (spread * 0.84);
            let o4 = vec2<f32>(cos(s2 + 5.05), sin(s2 + 5.05)) * (spread * 0.74);
            let d1 = length(in.uv - o1) / select(0.62, 0.66, is_cluster);
            let d2 = length(in.uv - o2) / select(0.57, 0.60, is_cluster);
            let d3 = length(in.uv - o3) / select(0.52, 0.56, is_cluster);
            let d4 = length(in.uv - o4) / select(0.48, 0.52, is_cluster);
            let p1 = exp(-d1 * d1 * 2.9) * (1.0 - smoothstep(0.52, 1.0, d1));
            let p2 = exp(-d2 * d2 * 3.1) * (1.0 - smoothstep(0.52, 1.0, d2));
            let p3 = exp(-d3 * d3 * 3.3) * (1.0 - smoothstep(0.52, 1.0, d3));
            let p4 = exp(-d4 * d4 * 3.4) * (1.0 - smoothstep(0.52, 1.0, d4));
            let center_core = exp(-r * r * select(4.2, 3.4, is_cluster)) * (1.0 - smoothstep(0.45, 1.0, r));
            let outer_fluff = select(0.0, exp(-r * r * 2.2) * (1.0 - smoothstep(0.30, 1.0, r)) * 0.24, is_cluster);
            let env = 1.0 - smoothstep(0.76, 1.0, r);
            shape = clamp((p1 * 0.50 + p2 * 0.44 + p3 * 0.38 + p4 * 0.32 + center_core * 0.50) * env + outer_fluff, 0.0, 1.0);
            rim_shade = clamp(smoothstep(0.22, 0.88, r) * 0.72 + clamp((in.uv.y + 0.55) * 0.55, 0.0, 1.0) * 0.28, 0.0, 1.0);
            shadow_shape = (1.0 - smoothstep(0.32, 1.0, r)) * select(0.24, 0.18, is_cluster);
            spec_boost = exp(-pow((abs(in.tilt_cos) - 0.72) * 10.0, 2.0)) * 0.16;
        } else {
            let d = sd_snow_shape_classic(in.uv, in.style_id);
            let crystal = 1.0 - smoothstep(-aa * 0.65, aa * 1.25, d);
            let halo = exp(-r * r * 4.4) * (1.0 - smoothstep(0.45, 1.0, r)) * 0.26;
            shape = clamp(crystal + halo, 0.0, 1.0);
            rim_shade = clamp(smoothstep(-aa * 1.4, aa * 1.4, d) * 0.60 + r * 0.35, 0.0, 1.0);
            shadow_shape = (1.0 - smoothstep(0.25, 1.0, r)) * 0.18;
            spec_boost = facet * crystal * 0.58;
        }
        core_col = vec3<f32>(1.0, 1.0, 1.0);
        edge_col = vec3<f32>(0.78, 0.90, 1.0);
        rim_col = vec3<f32>(0.46, 0.64, 0.82);
    } else {
        // Classic: sparks, optional organic/geometric shapes, clusters, plates,
        // ornamental dendrites.
        if (in.style_id < 0.14) {
            let core = exp(-r * r * 10.5);
            let star_x = exp(-abs(in.uv.y) * 14.0) * exp(-abs(in.uv.x) * 3.4);
            let star_y = exp(-abs(in.uv.x) * 14.0) * exp(-abs(in.uv.y) * 3.4);
            let flash = pow(0.5 + 0.5 * sin(u.time * 4.8 + phase * 3.7), 6.0);
            let sparkle_star = (star_x + star_y) * (0.28 + 0.85 * flash) * (1.0 - smoothstep(0.65, 1.0, r));
            shape = clamp(core * 0.92 + sparkle_star * 0.72, 0.0, 1.0);
            rim_shade = smoothstep(0.25, 0.90, r);
            shadow_shape = smoothstep(1.0, 0.35, r) * 0.22;
            spec_boost = flash * 0.55;
        } else if (shape_idx != 0) {
            let d = snow_shape_sdf(in.uv, shape_idx, in.style_id);
            let crystal = 1.0 - smoothstep(-aa * 0.65, aa * 1.25, d);
            let edge_contour = (1.0 - smoothstep(0.0, aa * 3.2 + 0.042, d))
                * smoothstep(-aa * 0.7, aa * 1.15, d) * 0.44;
            if (crystal <= 0.002 && edge_contour <= 0.002) {
                discard;
            }
            let inner_depth = clamp(-d / 0.11, 0.0, 1.0);
            shape = crystal;
            rim_shade = clamp((1.0 - inner_depth) * 0.52 + r * 0.28, 0.0, 1.0);
            shadow_shape = edge_contour;
            spec_boost = facet * crystal * 0.50;
        } else if (in.style_id < mix(0.38, 0.24, crispness) || in.radius_px < 4.4) {
            let s1 = in.style_id * 19.3;
            let s2 = in.style_id * 37.1;
            let o1 = vec2<f32>(cos(s1), sin(s1)) * 0.22;
            let o2 = vec2<f32>(cos(s1 + 2.15), sin(s1 + 2.15)) * 0.20;
            let o3 = vec2<f32>(cos(s2 + 4.30), sin(s2 + 4.30)) * 0.16;
            let d1 = length(in.uv - o1) / 0.68;
            let d2 = length(in.uv - o2) / 0.62;
            let d3 = length(in.uv - o3) / 0.56;
            let p1 = exp(-d1 * d1 * 3.1) * (1.0 - smoothstep(0.55, 1.0, d1));
            let p2 = exp(-d2 * d2 * 3.3) * (1.0 - smoothstep(0.55, 1.0, d2));
            let p3 = exp(-d3 * d3 * 3.5) * (1.0 - smoothstep(0.55, 1.0, d3));
            let center_soft = exp(-r * r * 4.5) * (1.0 - smoothstep(0.45, 1.0, r));
            shape = clamp((p1 * 0.55 + p2 * 0.48 + p3 * 0.42 + center_soft * 0.52) * (1.0 - smoothstep(0.76, 1.0, r)), 0.0, 1.0);
            rim_shade = smoothstep(0.20, 0.90, r);
            shadow_shape = smoothstep(1.0, 0.32, r) * 0.20;
            spec_boost = facet * 0.18;
        } else if (in.style_id < mix(0.62, 0.40, crispness)) {
            let angle = atan2(in.uv.y, in.uv.x);
            let sector = 1.04719755;
            let a = abs(fract(angle / sector + 0.5) * sector - sector * 0.5);
            let q = vec2<f32>(cos(a), sin(a)) * r;
            let plate = flake_plate_sdf(q, r, aa);
            shape = plate.x;
            rim_shade = plate.y;
            shadow_shape = smoothstep(1.0, 0.25, r) * 0.18;
            let d_rib = sd_segment(q, vec2<f32>(0.0, 0.0), vec2<f32>(0.84, 0.0)) - 0.036;
            spec_boost = facet * (0.35 + 0.50 * (1.0 - smoothstep(-aa * 0.6, aa * 1.3, d_rib)));
        } else {
            let d = sd_snow_shape_classic(in.uv, in.style_id);
            let crystal = 1.0 - smoothstep(-aa * 0.6, aa * 1.35, d);
            let halo = exp(-r * r * 5.2) * 0.18;
            shape = clamp(crystal + halo, 0.0, 1.0);
            rim_shade = clamp(smoothstep(-aa * 1.5, aa * 1.5, d) * 0.68 + r * 0.32, 0.0, 1.0);
            shadow_shape = smoothstep(1.0, 0.20, r) * 0.15;
            spec_boost = facet * crystal * 0.65;
        }
        core_col = vec3<f32>(1.0, 1.0, 1.0);
        edge_col = vec3<f32>(0.72, 0.88, 1.0);
        rim_col = vec3<f32>(0.42, 0.60, 0.80);
    }

    let soft_halo = exp(-r * r * 3.2) * (1.0 - smoothstep(0.30, 1.0, r))
        * (1.0 - crispness) * 0.30;
    shape = clamp(shape + soft_halo, 0.0, 1.0);
    if (shape <= 0.002 && shadow_shape <= 0.002) {
        discard;
    }

    var col = mix(core_col, edge_col, rim_shade * 0.68);
    col = clamp(col + vec3<f32>(1.0, 1.0, 1.0) * spec_boost, vec3<f32>(0.0), vec3<f32>(1.0));
    // Garland bulbs tint flakes near the top of the screen.
    col = clamp(col + garland_light_at(in.pos.xy), vec3<f32>(0.0), vec3<f32>(1.0));

    let main_a = clamp(shape * (twinkle + spec_boost * 0.35) * depth_op * snow_alpha, 0.0, 1.0);
    let rim_a = clamp(shadow_shape * depth_op * snow_alpha, 0.0, 1.0);
    let out_rgb = col * main_a + rim_col * rim_a * (1.0 - main_a);
    let out_a = main_a + rim_a * (1.0 - main_a);
    return format_layered(out_rgb, out_a);
}
