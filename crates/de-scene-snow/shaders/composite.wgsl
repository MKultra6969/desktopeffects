// Pass 6 (Milestone 4): Final compositing of snow drifts (with Z-order occlusion),
// instanced snowflakes / ice shards, blizzard mist/fog, and time-of-day color tinting.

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
};

struct SnowCell {
    mass: f32,
    wetness: f32,
    owner_id: u32,
    flags: u32,
};

const MASK_IS_SURFACE: u32 = 1u;
const MASK_IS_PANEL: u32 = 4u;
const FLOOR_OWNER_ID: u32 = 0xFFFFFFFFu;
const TOP_EDGE_OWNER_ID: u32 = 0xFFFFFFFEu;
const PARTICLE_IS_SHARD: u32 = 2u;
const PARTICLE_IS_CLUMP: u32 = 4u;

@group(0) @binding(0) var<uniform> u: SimUniforms;
@group(0) @binding(1) var<storage, read> particles: array<Particle>;
@group(0) @binding(2) var<storage, read> mask_grid: array<MaskCell>;
@group(0) @binding(3) var<storage, read> snow_grid: array<SnowCell>;

fn time_of_day_color() -> vec3<f32> {
    if (u.time_of_day_tint <= 0.01) {
        return vec3<f32>(1.0, 1.0, 1.0);
    }
    let h = u.time_of_day_hour;
    var tint = vec3<f32>(1.0, 1.0, 1.0);
    if (h < 5.5 || h >= 21.0) {
        // Cool moonlit night tint
        tint = vec3<f32>(0.76, 0.87, 1.0);
    } else if (h < 8.5) {
        // Dawn warm rose-amber
        let t = smoothstep(5.5, 8.5, h);
        tint = mix(vec3<f32>(1.0, 0.86, 0.78), vec3<f32>(1.0, 1.0, 1.0), t);
    } else if (h >= 17.0 && h < 21.0) {
        // Dusk golden hour -> twilight blue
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

fn sample_cell_mass(ix: i32, sy: u32, expected_owner: u32) -> f32 {
    let cx = u32(clamp(ix, 0, i32(u.grid_size.x - 1u)));
    let c = snow_grid[sy * u.grid_size.x + cx];
    return select(0.0, c.mass, c.owner_id == expected_owner);
}

fn sample_drift_height(fx: f32, sy: u32, expected_owner: u32) -> f32 {
    let gx0 = i32(clamp(floor(fx), 0.0, f32(u.grid_size.x - 1u)));
    let tx = clamp(fx - f32(gx0), 0.0, 1.0);

    if (u.drift_smoothing == 0u) {
        return sample_cell_mass(gx0, sy, expected_owner);
    }

    // 5-tap Gaussian curve per grid column + linear interpolation gives silky smooth snowdrifts at any DPI/grid step
    let s0 = sample_cell_mass(gx0 - 2, sy, expected_owner) * 0.12
        + sample_cell_mass(gx0 - 1, sy, expected_owner) * 0.22
        + sample_cell_mass(gx0, sy, expected_owner) * 0.32
        + sample_cell_mass(gx0 + 1, sy, expected_owner) * 0.22
        + sample_cell_mass(gx0 + 2, sy, expected_owner) * 0.12;

    let gx1 = gx0 + 1;
    let s1 = sample_cell_mass(gx1 - 2, sy, expected_owner) * 0.12
        + sample_cell_mass(gx1 - 1, sy, expected_owner) * 0.22
        + sample_cell_mass(gx1, sy, expected_owner) * 0.32
        + sample_cell_mass(gx1 + 1, sy, expected_owner) * 0.22
        + sample_cell_mass(gx1 + 2, sy, expected_owner) * 0.12;

    return mix(s0, s1, tx);
}

@fragment
fn fs_drifts(in: DriftVsOut) -> @location(0) vec4<f32> {
    let snow_alpha = clamp(u.snow_opacity, 0.0, 1.0);
    if (snow_alpha <= 0.001 || u.max_drift_px <= 0.1 || u.grid_size.x == 0u || u.grid_size.y == 0u) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let gx = u32(clamp(in.px.x / u.cell_px, 0.0, f32(u.grid_size.x - 1u)));
    let gy = u32(clamp(in.px.y / u.cell_px, 0.0, f32(u.grid_size.y - 1u)));
    let here = mask_grid[gy * u.grid_size.x + gx];
    let here_z = (here.flags >> 8u) & 0xFFFFu;

    let max_scan_cells = u32(ceil((u.max_drift_px * u.scale_factor) / u.cell_px)) + 3u;
    let end_y = min(gy + max_scan_cells, u.grid_size.y - 1u);
    let fx = clamp(in.px.x / u.cell_px - 0.5, 0.0, f32(u.grid_size.x - 1u));

    for (var sy: u32 = gy; sy <= end_y; sy = sy + 1u) {
        let idx = sy * u.grid_size.x + gx;
        let m = mask_grid[idx];
        if ((m.flags & MASK_IS_SURFACE) != 0u) {
            let surf_z = (m.flags >> 8u) & 0xFFFFu;
            let is_panel_or_floor = (m.flags & MASK_IS_PANEL) != 0u || m.owner_id == FLOOR_OWNER_ID;
            if (here_z > surf_z && !is_panel_or_floor) {
                return vec4<f32>(0.0, 0.0, 0.0, 0.0);
            }
            let drift_h = sample_drift_height(fx, sy, m.owner_id);
            if (drift_h > 0.35) {
                let surface_top_px = f32(sy) * u.cell_px;
                let dist_above = surface_top_px - in.px.y;
                if (dist_above >= -1.5 * u.scale_factor && dist_above <= drift_h) {
                    let edge_soft = select(
                        1.0,
                        smoothstep(drift_h, max(0.0, drift_h - 2.8 * u.scale_factor), dist_above),
                        u.drift_smoothing >= 2u
                    );
                    let bottom_lip = smoothstep(-1.5 * u.scale_factor, 0.8 * u.scale_factor, dist_above);
                    let crest = clamp(dist_above / max(drift_h, 1.0), 0.0, 1.0);
                    // Cool blue shadow at the base + crisp snow highlight near the top crest
                    var shade = mix(vec3<f32>(0.76, 0.87, 0.98), vec3<f32>(0.97, 0.99, 1.0), smoothstep(0.0, 0.75, crest));
                    if (u.drift_smoothing >= 3u) {
                        shade = shade + vec3<f32>(0.06, 0.07, 0.09) * pow(crest, 2.5);
                    }
                    // Subtle top-contour darkening on bright wallpapers/windows
                    let outline = select(1.0, 0.90, dist_above > drift_h - 1.4 * u.scale_factor);
                    return format_output(shade * outline, edge_soft * bottom_lip * 0.94 * snow_alpha);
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
    if (u.fog_level == 0u || u.fog_intensity <= 0.005) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let drift = vec2<f32>(-u.wind_vec.x * 0.004 * u.time, -u.time * 0.08);
    let p = (in.px / max(u.scale_factor, 0.25)) * 0.0022 + drift;
    var mist = fog_noise(p);
    if (u.fog_level >= 2u) {
        mist = mist * 0.65 + fog_noise(p * 2.3 + vec2<f32>(u.time * 0.15, 0.0)) * 0.35;
    }
    if (u.fog_level >= 3u) {
        mist = mist * 0.78 + fog_noise(p * 4.8 - vec2<f32>(0.0, u.time * 0.25)) * 0.22;
    }

    let v_grad = mix(0.45, 1.0, in.uv.y);
    let alpha = smoothstep(0.25, 0.95, mist) * clamp(u.fog_intensity, 0.0, 1.0) * 0.14 * v_grad;
    return format_output(vec3<f32>(0.88, 0.93, 0.99), alpha);
}

// ---------- Instanced Snowflake & Ice Shard Particle Pass ----------

struct FlakeVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) z_depth: f32,
    @location(2) rotation: f32,
    @location(3) style_id: f32,
    @location(4) @interpolate(flat) flags: u32,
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
    if (snow_alpha <= 0.001) {
        discard;
    }

    let r = length(in.uv);
    if (r > 1.0) {
        discard;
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

    // Shed snow clump from window corner avalanche or cursor sweep
    if ((in.flags & PARTICLE_IS_CLUMP) != 0u) {
        let clump_a = smoothstep(1.0, 0.22, r) * 0.78 + exp(-r * r * 2.6) * 0.25;
        return format_output(vec3<f32>(0.93, 0.97, 1.0), clump_a * 0.92 * snow_alpha);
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
