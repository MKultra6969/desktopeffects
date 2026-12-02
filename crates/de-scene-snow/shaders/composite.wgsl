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

const MAX_LEDGE_COLS: u32 = 1024u;
const MASK_IS_SURFACE: u32 = 1u;
const MASK_IS_PANEL: u32 = 4u;
const FLOOR_OWNER_ID: u32 = 0xFFFFFFFFu;
const FLOOR_LEDGE_SLOT: u32 = 255u;
const LEDGE_FLAG_IS_FLOOR: u32 = 16u;
const PARTICLE_IS_SHARD: u32 = 2u;
const PARTICLE_IS_CLUMP: u32 = 4u;
const PARTICLE_IS_DUST: u32 = 8u;

@group(0) @binding(0) var<uniform> u: SimUniforms;
@group(0) @binding(1) var<storage, read> particles: array<Particle>;
@group(0) @binding(2) var<storage, read> mask_grid: array<MaskCell>;
@group(0) @binding(3) var<storage, read> ledge_metas: array<GpuLedgeMeta>;
@group(0) @binding(4) var<storage, read> ledge_grid: array<LedgeCell>;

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

                if (dist_above >= -1.5 * u.scale_factor && dist_above <= drift_h) {
                    let edge_soft = select(
                        1.0,
                        smoothstep(drift_h, max(0.0, drift_h - 2.8 * u.scale_factor), dist_above),
                        u.drift_smoothing >= 2u
                    );
                    let bottom_lip = smoothstep(-1.5 * u.scale_factor, 0.8 * u.scale_factor, dist_above);
                    let crest = clamp(dist_above / max(drift_h, 1.0), 0.0, 1.0);

                    // Wallpaper-harmonized shadow tint at base + crisp snow highlight near crest
                    var shade = mix(u.shadow_tint, vec3<f32>(0.97, 0.99, 1.0), smoothstep(0.0, 0.72, crest));
                    if (u.drift_smoothing >= 3u) {
                        shade = shade + vec3<f32>(0.05, 0.06, 0.08) * pow(crest, 2.4);
                    }

                    // Shimmering crystal sparkles near the sunlit upper half of snowdrifts
                    if (u.sparkles_enabled != 0u && crest > 0.25) {
                        let cell_coord = floor(vec2<f32>(local_x, dist_above) / (2.5 * u.scale_factor));
                        let sp_seed = sparkle_hash(cell_coord + vec2<f32>(f32(slot) * 13.7, 0.0));
                        if (sp_seed > 0.992) {
                            let twinkle = pow(max(0.0, sin(u.time * (2.6 + sp_seed * 4.0) + sp_seed * 62.83)), 28.0);
                            shade = shade + vec3<f32>(0.32, 0.35, 0.42) * twinkle * smoothstep(0.25, 0.85, crest);
                        }
                    }

                    let outline = select(1.0, 0.91, dist_above > drift_h - 1.4 * u.scale_factor);
                    return format_output(shade * outline, edge_soft * bottom_lip * 0.94 * snow_alpha * lm.regrowth_alpha);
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
    let corner = corners[vid];

    let layers = max(f32(u.depth_layers), 1.0);
    let q_depth = floor(p.z_depth * layers) / layers;
    let depth_radius = mix(0.45, 1.45, mix(p.z_depth, q_depth, 0.35));
    let radius_px = u.flake_size_px * p.size * depth_radius * u.scale_factor;

    let world_px = p.pos + corner * radius_px;
    let ndc_x = (world_px.x / max(u.screen_size.x, 1.0)) * 2.0 - 1.0;
    let ndc_y = 1.0 - (world_px.y / max(u.screen_size.y, 1.0)) * 2.0;

    var out: FlakeVsOut;
    out.pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.uv = corner;
    out.z_depth = p.z_depth;
    out.rotation = p.rotation;
    out.style_id = p.style_id;
    out.flags = p.flags;
    out.life = p.life;
    return out;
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

    let r = length(in.uv);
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

    let bokeh_softness = mix(0.45, 0.85, in.z_depth);
    let bokeh_alpha = smoothstep(1.0, 1.0 - bokeh_softness, r);
    let bokeh_glow = exp(-r * r * 3.2) * 0.45 + bokeh_alpha * 0.65;

    let d = snowflake_sdf(rot_uv);
    let crystal_alpha = smoothstep(0.06, -0.04, d) * smoothstep(1.0, 0.75, r);

    let local_mix = clamp(u.style_mix + (in.style_id - 0.5) * 0.15, 0.0, 1.0);
    let alpha_shape = mix(bokeh_glow, crystal_alpha, local_mix);
    let depth_opacity = mix(0.42, 0.92, in.z_depth);
    let color = mix(vec3<f32>(0.88, 0.94, 1.0), vec3<f32>(1.0, 1.0, 1.0), in.z_depth);

    return format_output(color, alpha_shape * depth_opacity * snow_alpha);
}
