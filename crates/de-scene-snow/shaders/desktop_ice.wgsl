// Ice sheet over wallpaper only, with a CPU scratch map.
//
// Bindings:
//   0: SimUniforms
//   1: MaskCell grid (window coverage; wallpaper cells have owner 0/floor/top)
//   2: R8Unorm scratch texture (0 = intact ice, 1 = scratched clean)
//   3: scratch sampler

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

const FLOOR_OWNER_ID: u32 = 0xFFFFFFFFu;
const TOP_EDGE_OWNER_ID: u32 = 0xFFFFFFFEu;

@group(0) @binding(0) var<uniform> u: SimUniforms;
@group(0) @binding(1) var<storage, read> mask_grid: array<MaskCell>;
@group(0) @binding(2) var scratch_tex: texture_2d<f32>;
@group(0) @binding(3) var scratch_sampler: sampler;

struct IceVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) px: vec2<f32>,
};

@vertex
fn vs_ice(@builtin(vertex_index) idx: u32) -> IceVsOut {
    var out: IceVsOut;
    let x = f32((idx & 1u) * 4u) - 1.0;
    let y = f32((idx & 2u) * 2u) - 1.0;
    out.pos = vec4<f32>(x, y, 0.0, 1.0);
    let uv = vec2<f32>((x + 1.0) * 0.5, (1.0 - y) * 0.5);
    out.px = uv * u.screen_size;
    return out;
}

fn hash21(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    p3 += dot(p3, vec3<f32>(p3.y, p3.z, p3.x) + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

fn noise2(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    let a = hash21(i);
    let b = hash21(i + vec2<f32>(1.0, 0.0));
    let c = hash21(i + vec2<f32>(0.0, 1.0));
    let d = hash21(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, s.x), mix(c, d, s.x), s.y);
}

fn fbm(p: vec2<f32>) -> f32 {
    var value = 0.0;
    var amp = 0.5;
    var q = p;
    for (var i: u32 = 0u; i < 3u; i = i + 1u) {
        value += noise2(q) * amp;
        q = q * 2.03 + vec2<f32>(17.1, 9.7);
        amp *= 0.5;
    }
    return value;
}

@fragment
fn fs_ice(in: IceVsOut) -> @location(0) vec4<f32> {
    if (u.grid_size.x == 0u || u.grid_size.y == 0u) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let gx = u32(clamp(in.px.x / u.cell_px, 0.0, f32(u.grid_size.x - 1u)));
    let gy = u32(clamp(in.px.y / u.cell_px, 0.0, f32(u.grid_size.y - 1u)));
    let cell = mask_grid[gy * u.grid_size.x + gx];
    if (cell.owner_id != 0u
        && cell.owner_id != FLOOR_OWNER_ID
        && cell.owner_id != TOP_EDGE_OWNER_ID)
    {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let scale = max(u.scale_factor, 0.25);
    let logical = in.px / scale;
    let seed = u.monitor_seed;
    let broad = fbm(logical * 0.006 + vec2<f32>(seed * 17.3, seed * 9.1));
    let medium = fbm(logical * 0.018 + vec2<f32>(-seed * 7.7, seed * 13.1));
    let fine = noise2(logical * 0.055 + vec2<f32>(seed * 3.3, -seed * 5.9));
    let ridge = 1.0 - abs(2.0 * fbm(logical * 0.011 + vec2<f32>(seed * 11.0, seed * 4.0)) - 1.0);
    let vein = pow(clamp(ridge, 0.0, 1.0), 18.0);
    let crystal = smoothstep(0.48, 0.76, medium);

    let edge_dist = min(
        min(in.px.x, u.screen_size.x - in.px.x),
        min(in.px.y, u.screen_size.y - in.px.y),
    ) / scale;
    let edge = 1.0 - smoothstep(0.0, 150.0, edge_dist);

    let sparkle_cell = floor(logical / 19.0);
    let sparkle_seed = hash21(sparkle_cell);
    let sparkle = select(
        0.0,
        pow(0.5 + 0.5 * sin(u.time * 2.6 + sparkle_seed * 62.83), 12.0),
        sparkle_seed > 0.985,
    );

    let scratch_uv = in.px / u.screen_size;
    let dims = textureDimensions(scratch_tex);
    let texel = vec2<f32>(1.0 / f32(max(dims.x, 1u)), 1.0 / f32(max(dims.y, 1u)));
    let s = textureSampleLevel(scratch_tex, scratch_sampler, scratch_uv, 0.0).r;
    let sx = textureSampleLevel(scratch_tex, scratch_sampler, scratch_uv + vec2<f32>(texel.x, 0.0), 0.0).r
        - textureSampleLevel(scratch_tex, scratch_sampler, scratch_uv - vec2<f32>(texel.x, 0.0), 0.0).r;
    let sy = textureSampleLevel(scratch_tex, scratch_sampler, scratch_uv + vec2<f32>(0.0, texel.y), 0.0).r
        - textureSampleLevel(scratch_tex, scratch_sampler, scratch_uv - vec2<f32>(0.0, texel.y), 0.0).r;

    let intact = 1.0 - smoothstep(0.02, 0.55, s);
    let rim = clamp(length(vec2<f32>(sx, sy)) * 5.0, 0.0, 1.0)
        * (1.0 - smoothstep(0.0, 0.85, s));

    let frost = 0.16 + 0.20 * broad + 0.10 * medium + 0.10 * crystal
        + 0.15 * vein + 0.10 * edge + 0.06 * sparkle;
    let alpha = frost * intact * 0.72;
    let rim_alpha = rim * (1.0 - intact) * 0.30;
    let a = clamp(alpha + rim_alpha, 0.0, 0.82);
    if (a <= 0.002) {
        discard;
    }

    var col = mix(
        vec3<f32>(0.72, 0.86, 1.0),
        vec3<f32>(0.98, 0.995, 1.0),
        clamp(broad * 0.70 + crystal * 0.40 + fine * 0.18 + sparkle, 0.0, 1.0),
    );
    col += vec3<f32>(0.35, 0.50, 0.65) * vein;
    col += vec3<f32>(1.0) * (sparkle * 0.70 + rim * 0.45);
    col = clamp(col, vec3<f32>(0.0), vec3<f32>(1.0));

    if (u.premultiplied != 0u) {
        return vec4<f32>(col * a, a);
    }
    return vec4<f32>(col, a);
}
