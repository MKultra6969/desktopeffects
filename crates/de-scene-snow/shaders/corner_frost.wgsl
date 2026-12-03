// Winter overlay: top screen frost ridge + four corner frost patches.
//
// Bindings (both entry-point pairs):
//   @group(0) @binding(0) uniform CornerFrostUniforms
//   @group(0) @binding(1) texture_2d<f32> melt atlas (192x144 R16Float, 4 quadrants)
//   @group(0) @binding(2) sampler (linear, clamp-to-edge)
//
// The atlas is only sampled when `has_melt_map != 0`; a half-texel inset keeps
// bilinear taps from bleeding between the four 96x72 quadrants.

struct CornerFrostUniforms {
    screen_size: vec2<f32>, // physical px
    dpi: f32,
    time: f32,
    frost_height_px: f32,   // top ridge height, physical px
    opacity: f32,
    monitor_seed: f32,
    growth: f32,            // 0..=1.82
    corner_wide: u32,
    has_melt_map: u32,
    premultiplied: u32,
    _pad: u32,
};

@group(0) @binding(0) var<uniform> u: CornerFrostUniforms;
@group(0) @binding(1) var melt_tex: texture_2d<f32>;
@group(0) @binding(2) var melt_sampler: sampler;

const ATLAS_W: f32 = 192.0;
const ATLAS_H: f32 = 144.0;

fn hash11(p0: f32) -> f32 {
    var p = fract(p0 * 0.1031);
    p = p * (p + 33.33);
    p = p * (p + p);
    return fract(p);
}

fn hash21(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

fn hash32(p: vec2<f32>) -> vec3<f32> {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * vec3<f32>(0.1031, 0.1030, 0.0973));
    p3 += dot(p3, p3.yxz + 33.33);
    return fract((p3.xxy + p3.yzz) * p3.zyx);
}

fn soft_sparkle(
    coord: vec2<f32>,
    seed: f32,
    scale: f32,
    density: f32,
    speed: f32,
    extra_phase: f32,
) -> f32 {
    let p = coord * scale;
    let base = floor(p - vec2<f32>(0.5));
    let seed_off = fract(vec2<f32>(seed * 0.371, seed * 0.719)) * 127.0;
    let thresh = 1.0 - density;
    var acc = 0.0;

    for (var dy: i32 = 0; dy <= 1; dy = dy + 1) {
        for (var dx: i32 = 0; dx <= 1; dx = dx + 1) {
            let cell = base + vec2<f32>(f32(dx), f32(dy));
            let h = hash32(cell + seed_off);
            if (h.z > thresh) {
                let center = cell + vec2<f32>(0.15) + h.xy * 0.70;
                let diff = p - center;
                let r2 = dot(diff, diff);
                if (r2 < 0.36) {
                    let r = sqrt(r2);
                    let size_scale = mix(0.72, 1.18, fract(h.z * 37.3));
                    let rn = r / size_scale;
                    let edge_fade = 1.0 - smoothstep(0.28, 0.60, r);
                    let core = exp(-rn * rn * 46.0);
                    let halo = exp(-rn * rn * 13.0);
                    let shape = (core * 0.65 + halo * 0.35) * edge_fade;

                    let phase = h.z * 62.8318 + h.x * 19.3 + extra_phase;
                    let rate = speed * mix(0.75, 1.30, h.y);
                    let twinkle = pow(0.5 + 0.5 * sin(u.time * rate + phase), 4.0);
                    acc = max(acc, shape * twinkle);
                }
            }
        }
    }
    return acc;
}

fn value_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let uv = f * f * (3.0 - 2.0 * f);
    let a = hash21(i);
    let b = hash21(i + vec2<f32>(1.0, 0.0));
    let c = hash21(i + vec2<f32>(0.0, 1.0));
    let d = hash21(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, uv.x), mix(c, d, uv.x), uv.y);
}

fn rotate2(p: vec2<f32>) -> vec2<f32> {
    // HLSL row-major mul(float2x2(0.8,-0.6,0.6,0.8), p).
    return vec2<f32>(0.80 * p.x - 0.60 * p.y, 0.60 * p.x + 0.80 * p.y);
}

fn fbm3(p0: vec2<f32>) -> f32 {
    var p = p0;
    var v = 0.0;
    var amp = 0.5;
    for (var k: i32 = 0; k < 3; k = k + 1) {
        v += amp * value_noise(p);
        p = rotate2(p) * 2.07 + vec2<f32>(17.3, 9.1);
        amp *= 0.5;
    }
    return v;
}

fn ridged_frost_fbm(p0: vec2<f32>) -> f32 {
    var p = p0;
    var sum = 0.0;
    var amp = 0.52;
    for (var k: i32 = 0; k < 4; k = k + 1) {
        let n = value_noise(p);
        let ridge = 1.0 - abs(n * 2.0 - 1.0);
        sum += amp * (ridge * ridge);
        p = rotate2(p) * 2.08 + vec2<f32>(13.7, 29.1);
        amp *= 0.48;
    }
    return sum;
}

// Returns (distance to cell edge, cell id).
fn voronoi_ice_crystal(p: vec2<f32>) -> vec2<f32> {
    let n = floor(p);
    let f = fract(p);
    var f1 = 8.0;
    var f2 = 8.0;
    var best_id = 0.5;

    for (var j: i32 = -1; j <= 1; j = j + 1) {
        for (var k: i32 = -1; k <= 1; k = k + 1) {
            let g = vec2<f32>(f32(k), f32(j));
            let id = n + g;
            let o = vec2<f32>(hash21(id), hash21(id + vec2<f32>(37.1, 17.3)));
            let r = g + o - f;
            let d = dot(r, r);
            if (d < f1) {
                f2 = f1;
                f1 = d;
                best_id = hash21(id + vec2<f32>(11.7, 53.9));
            } else if (d < f2) {
                f2 = d;
            }
        }
    }
    return vec2<f32>(sqrt(f2) - sqrt(f1), best_id);
}

fn format_output_raw(rgb_straight: vec3<f32>, alpha: f32) -> vec4<f32> {
    let a = clamp(alpha, 0.0, 1.0);
    if (u.premultiplied != 0u) {
        return vec4<f32>(rgb_straight * a, a);
    }
    return vec4<f32>(rgb_straight, a);
}

fn format_output_layered(out_rgb: vec3<f32>, out_a: f32) -> vec4<f32> {
    if (u.premultiplied != 0u) {
        // `out_rgb` is already premultiplied by the layer compositing.
        return vec4<f32>(out_rgb, out_a);
    }
    let straight = select(vec3<f32>(0.0), out_rgb / out_a, out_a > 0.001);
    return vec4<f32>(straight, out_a);
}

fn patch_size() -> vec2<f32> {
    let base = min(vec2<f32>(310.0, 230.0) * u.dpi, u.screen_size * 0.28);
    let wide = min(vec2<f32>(560.0, 410.0) * u.dpi, u.screen_size * 0.44);
    if (u.corner_wide != 0u) {
        return wide;
    }
    return base;
}

fn pixel_to_ndc(px: vec2<f32>) -> vec2<f32> {
    let ndc = (px / max(u.screen_size, vec2<f32>(1.0))) * 2.0 - 1.0;
    return vec2<f32>(ndc.x, -ndc.y);
}

// ---------------------------------------------------------------------------
// Top frost ridge: `VS_Frost` / `PS_Frost`
// ---------------------------------------------------------------------------

struct TopFrostVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) px: vec2<f32>,
};

@vertex
fn vs_top_frost(@builtin(vertex_index) vid: u32) -> TopFrostVsOut {
    var quad_uv = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
    );
    let uv = quad_uv[vid];
    let px = vec2<f32>(uv.x * u.screen_size.x, uv.y * u.frost_height_px);

    var out: TopFrostVsOut;
    out.pos = vec4<f32>(pixel_to_ndc(px), 0.0, 1.0);
    out.px = px;
    return out;
}

@fragment
fn fs_top_frost(in: TopFrostVsOut) -> @location(0) vec4<f32> {
    let x = in.px.x / max(u.dpi, 0.5);
    let y = in.px.y;

    let wave =
        0.48 +
        0.21 * sin(x * 0.021 + u.monitor_seed * 5.1) +
        0.14 * sin(x * 0.059 + u.monitor_seed * 11.7) +
        0.09 * sin(x * 0.145 + u.monitor_seed * 2.3) +
        0.07 * cos(x * 0.285 + u.monitor_seed * 8.9);

    let ridge_h = u.frost_height_px * clamp(wave * 0.80, 0.20, 0.96);
    let dist = y - ridge_h;
    let aa = max(fwidth(dist), 1.0);
    let mask = 1.0 - smoothstep(-aa * 0.6, aa * 1.6, dist);
    if (mask <= 0.002) {
        discard;
    }

    let ny = clamp(y / max(ridge_h, 1.0), 0.0, 1.0);

    let ly = y / max(u.dpi, 0.5);
    let grain_p = vec2<f32>(x * 0.30, ly * 0.30);
    let grain = value_noise(grain_p + u.monitor_seed * 13.0);
    let sparkle = soft_sparkle(vec2<f32>(x, ly), u.monitor_seed + 3.7, 0.18, 0.24, 2.7, 0.0);

    let top_snow = vec3<f32>(0.96, 0.985, 1.0);
    let mid_frost = vec3<f32>(0.84, 0.93, 1.0);
    let ice_under = vec3<f32>(0.58, 0.80, 0.97);
    var col = mix(top_snow, mid_frost, smoothstep(0.0, 0.55, ny));
    col = mix(col, ice_under, smoothstep(0.50, 1.0, ny));
    col = mix(col, col * 1.06, grain * 0.35);
    col = clamp(col + vec3<f32>(0.96, 0.99, 1.0) * (sparkle * 0.30), vec3<f32>(0.0), vec3<f32>(1.0));

    let edge_highlight = exp(-pow((ny - 0.90) * 11.0, 2.0)) * 0.28;
    col = clamp(col + vec3<f32>(edge_highlight), vec3<f32>(0.0), vec3<f32>(1.0));

    let alpha = mask * mix(0.90, 0.64, ny) * u.opacity;
    return format_output_raw(col, alpha);
}

// ---------------------------------------------------------------------------
// Corner patches: `VS_CornerFrost` / `PS_CornerFrost`
// ---------------------------------------------------------------------------

struct CornerFrostVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) px: vec2<f32>,
    @location(1) local_norm: vec2<f32>,
    @location(2) @interpolate(flat) corner_id: u32,
};

@vertex
fn vs_corner_frost(@builtin(vertex_index) vid: u32) -> CornerFrostVsOut {
    var quad_uv = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
    );
    let corner_idx = vid / 6u;
    let quad_vert = vid % 6u;
    let uv = quad_uv[quad_vert];
    let patch_px = patch_size();

    var px: vec2<f32>;
    if (corner_idx == 0u) {
        px = vec2<f32>(uv.x * patch_px.x, uv.y * patch_px.y);
    } else if (corner_idx == 1u) {
        px = vec2<f32>(u.screen_size.x - uv.x * patch_px.x, uv.y * patch_px.y);
    } else if (corner_idx == 2u) {
        px = vec2<f32>(uv.x * patch_px.x, u.screen_size.y - uv.y * patch_px.y);
    } else {
        px = vec2<f32>(u.screen_size.x - uv.x * patch_px.x, u.screen_size.y - uv.y * patch_px.y);
    }

    var out: CornerFrostVsOut;
    out.pos = vec4<f32>(pixel_to_ndc(px), 0.0, 1.0);
    out.px = px;
    out.local_norm = uv;
    out.corner_id = corner_idx;
    return out;
}

@fragment
fn fs_corner_frost(in: CornerFrostVsOut) -> @location(0) vec4<f32> {
    if (u.growth <= 0.005) {
        discard;
    }

    let c_uv = in.local_norm;
    let q_dist = length(c_uv * vec2<f32>(1.0, 1.06)) + min(c_uv.x, c_uv.y) * 0.42;
    if (q_dist > 1.04) {
        discard;
    }

    let base_patch = min(vec2<f32>(310.0, 230.0) * u.dpi, u.screen_size * 0.28);
    let patch_px = patch_size();

    let corner_px = c_uv * patch_px;
    let b_uv = corner_px / max(base_patch, vec2<f32>(1.0));
    let d_corner = length(b_uv * vec2<f32>(1.0, 1.06)) + min(b_uv.x, b_uv.y) * 0.42;

    let seed_off = vec2<f32>(
        hash11(f32(in.corner_id) * 13.7 + u.monitor_seed * 3.1) * 90.0,
        hash11(f32(in.corner_id) * 27.3 + u.monitor_seed * 7.7) * 90.0,
    );
    let lp = corner_px / max(u.dpi, 0.5);

    let rad = max(length(lp), 1.0);
    let rad_dir = lp / rad;
    let warp = vec2<f32>(
        fbm3(lp * 0.024 + seed_off) - 0.5,
        fbm3(lp * 0.024 + seed_off + vec2<f32>(19.4, 7.2)) - 0.5,
    );
    let fern_coord = lp * 0.030 - rad_dir * 1.15 + warp * 1.35 + seed_off;

    let veins = ridged_frost_fbm(fern_coord);
    let fine_veins = ridged_frost_fbm(lp * 0.074 + warp * 1.85 + seed_off * 1.7);
    let frost_grain = fbm3(lp * 0.16 + warp * 1.4 + seed_off * 2.3);

    let vor1 = voronoi_ice_crystal(lp * 0.056 + warp * 1.05 + seed_off * 0.6);
    let vor2 = voronoi_ice_crystal(lp * 0.125 + warp * 1.35 + seed_off);
    let crystal_ridge = exp(-vor1.x * 5.8) * 0.62 + exp(-vor2.x * 6.5) * 0.38;
    let facet_plate = (0.35 + 0.65 * vor1.y) * (0.55 + 0.45 * vor2.y);

    let frost_tex = clamp(
        veins * 0.46 + fine_veins * 0.28 + facet_plate * 0.28 + frost_grain * 0.18 +
            crystal_ridge * 0.18,
        0.0,
        1.0,
    );

    let max_reach = 0.16 + 0.70 * u.growth;
    let raw_env = (max_reach - d_corner) * 1.46;
    let capped_env = select(raw_env, 0.98 + (raw_env - 0.98) * 0.22, raw_env > 0.98);
    let quad_taper = smoothstep(0.86, 1.02, q_dist) * 1.15;
    let raw_frost = capped_env + (frost_tex - 0.54) * 0.92 - quad_taper;

    var melt: f32 = 0.0;
    if (u.has_melt_map != 0u) {
        let cid = in.corner_id;
        let qx = select(0.0, 0.5, (cid & 1u) != 0u);
        let qy = select(0.0, 0.5, (cid & 2u) != 0u);
        let half_tex = vec2<f32>(0.5 / ATLAS_W, 0.5 / ATLAS_H);
        let q_size = vec2<f32>(0.5, 0.5) - half_tex * 2.0;
        let melt_uv = vec2<f32>(qx, qy) + half_tex + clamp(c_uv, vec2<f32>(0.0), vec2<f32>(1.0)) * q_size;
        melt = textureSampleLevel(melt_tex, melt_sampler, melt_uv, 0.0).x;
    }

    let melt_power = melt * (1.76 + (1.0 - veins) * 0.38);
    let melted_frost = raw_frost - melt_power;

    let melt_soft = smoothstep(0.0, 0.45, melt);
    let local_melt_frac = clamp(melt_power / max(raw_frost, 0.22), 0.0, 1.0);
    let thaw_fade = (1.0 - local_melt_frac * 0.58) *
        (1.0 - 0.36 * smoothstep(0.0, 0.88, local_melt_frac));

    let wet_rim = exp(-pow((melted_frost - 0.06) * 5.2, 2.0)) *
        smoothstep(0.06, 0.38, melt) *
        smoothstep(0.02, 0.16, raw_frost) *
        smoothstep(0.98, 0.14, q_dist);

    if (melted_frost <= 0.0 && wet_rim <= 0.004) {
        discard;
    }

    let fade_lo = mix(0.01, 0.0, melt_soft);
    let fade_top = mix(0.24, 0.48, melt_soft);
    let edge_fade = smoothstep(fade_lo, fade_top, melted_frost);
    let sheet_fill = edge_fade * (0.36 + 0.64 * facet_plate) * (0.45 + 0.55 * frost_grain) *
        mix(1.0, 0.72, smoothstep(0.0, 0.65, local_melt_frac));
    let plume_structure = edge_fade *
        smoothstep(0.28, 0.84, veins * 0.65 + fine_veins * 0.45);
    let crystal_highlights = edge_fade * crystal_ridge *
        (0.38 + 0.62 * smoothstep(0.08, 0.45, melted_frost));
    let apex_frost = smoothstep(0.20, 0.80, melted_frost) *
        smoothstep(0.62, 0.0, d_corner) * 0.42;
    let frost_mask = clamp(
        sheet_fill * 0.48 + plume_structure * 0.40 + crystal_highlights * 0.32 + apex_frost,
        0.0,
        1.0,
    ) * thaw_fade;

    let sparkle = soft_sparkle(lp, f32(in.corner_id) * 17.3 + u.monitor_seed * 5.7, 0.20, 0.22, 2.4, 0.0) *
        smoothstep(0.04, 0.30, melted_frost) *
        thaw_fade;

    let glacial_tint = vec3<f32>(0.75, 0.90, 1.0);
    let frost_white = vec3<f32>(0.97, 0.995, 1.0);
    var col = mix(
        glacial_tint,
        frost_white,
        clamp(facet_plate * 0.55 + fine_veins * 0.45 + apex_frost * 0.45, 0.0, 1.0),
    );
    col = clamp(
        col + vec3<f32>(1.0) * (sparkle * 0.80 + crystal_highlights * 0.24 + wet_rim * 0.32),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );

    let outer_contour = smoothstep(0.26, 0.02, melted_frost) * 0.26 * (1.0 - melt_soft * 0.70);
    col = mix(col, vec3<f32>(0.54, 0.76, 0.94), outer_contour);

    let frost_a = clamp(frost_mask * 0.54 * u.opacity, 0.0, 1.0);
    let wet_a = clamp(wet_rim * 0.24 * u.opacity, 0.0, 1.0);
    let out_a = clamp(frost_a + wet_a * (1.0 - frost_a), 0.0, 1.0);
    if (out_a <= 0.002) {
        discard;
    }

    let out_rgb = col * frost_a + vec3<f32>(0.90, 0.97, 1.0) * wet_a * (1.0 - frost_a);
    return format_output_layered(out_rgb, out_a);
}
