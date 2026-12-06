// Desktop wallpaper ice sheet with smooth AA rounded-window cutout SDF,
// 3 crystal optical styles (Crystalline / Frosted / Cracked), crystalline scratch
// boundaries with fresh shavings, Tier 2 Liquid/Frosted Glass backdrop refraction,
// smooth edge-to-center freeze growth, time-of-day tinting, and garland lighting.
//
// Bindings:
//   0: DesktopIceUniforms (80 bytes)
//   1: windows: array<GpuWindowRect> (visible non-wallpaper windows for AA SDF cutout)
//   2: scratch_tex: texture_2d<f32> (Rg8Unorm: R = scratch depth, G = fresh shavings)
//   3: linear_sampler: sampler
//   4: backdrop_sharp_tex: texture_2d<f32> (wallpaper sharp backdrop)
//   5: backdrop_blur_tex: texture_2d<f32> (Dual-Kawase frosted wallpaper backdrop)
//   6: garland_bulbs: array<BulbInstance>

struct DesktopIceUniforms {
    screen_size: vec2<f32>,
    dpi: f32,
    time: f32,
    intensity: f32,
    growth: f32,
    style: u32,
    refraction_strength: f32,
    blur_strength: f32,
    has_backdrop: u32,
    premultiplied: u32,
    time_of_day_tint: f32,
    time_of_day_hour: f32,
    monitor_seed: f32,
    window_count: u32,
    garland_enabled: u32,
    bulb_count: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

struct GpuWindowRect {
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
    owner_id: u32,
    flags: u32,
    slot_idx: u32,
    corner_radius_px: f32,
};

struct BulbInstance {
    anchor_pos: vec2<f32>,
    size: f32,
    angle: f32,
    color: vec3<f32>,
    brightness: f32,
};

@group(0) @binding(0) var<uniform> u: DesktopIceUniforms;
@group(0) @binding(1) var<storage, read> windows: array<GpuWindowRect>;
@group(0) @binding(2) var scratch_tex: texture_2d<f32>;
@group(0) @binding(3) var linear_sampler: sampler;
@group(0) @binding(4) var backdrop_sharp_tex: texture_2d<f32>;
@group(0) @binding(5) var backdrop_blur_tex: texture_2d<f32>;
@group(0) @binding(6) var<storage, read> garland_bulbs: array<BulbInstance>;
@group(1) @binding(0) var ice_material: texture_2d_array<f32>;

struct IceVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) px: vec2<f32>,
    @location(1) uv: vec2<f32>,
};

@vertex
fn vs_ice(@builtin(vertex_index) idx: u32) -> IceVsOut {
    var out: IceVsOut;
    let x = f32((idx & 1u) * 4u) - 1.0;
    let y = f32((idx & 2u) * 2u) - 1.0;
    out.pos = vec4<f32>(x, y, 0.0, 1.0);
    let uv = vec2<f32>((x + 1.0) * 0.5, (1.0 - y) * 0.5);
    out.uv = uv;
    out.px = uv * u.screen_size;
    return out;
}

// ---------------------------------------------------------------------------
// Noise, Ridged Frost FBM, Voronoi Ice Crystals & Soft Sparkle
// ---------------------------------------------------------------------------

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

fn value_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    let a = hash21(i);
    let b = hash21(i + vec2<f32>(1.0, 0.0));
    let c = hash21(i + vec2<f32>(0.0, 1.0));
    let d = hash21(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, s.x), mix(c, d, s.x), s.y);
}

fn rotate2(p: vec2<f32>) -> vec2<f32> {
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

// Returns vec4(edge_dist, cell_id, facet_grad.x, facet_grad.y).
fn voronoi_ice_crystal(p: vec2<f32>) -> vec4<f32> {
    let n = floor(p);
    let f = fract(p);
    var f1 = 8.0;
    var f2 = 8.0;
    var best_id = 0.5;
    var best_r = vec2<f32>(0.0, 0.0);
    var second_r = vec2<f32>(1.0, 0.0);

    for (var j: i32 = -1; j <= 1; j = j + 1) {
        for (var k: i32 = -1; k <= 1; k = k + 1) {
            let g = vec2<f32>(f32(k), f32(j));
            let id = n + g;
            let o = vec2<f32>(hash21(id), hash21(id + vec2<f32>(37.1, 17.3)));
            let r = g + o - f;
            let d = dot(r, r);
            if (d < f1) {
                f2 = f1;
                second_r = best_r;
                f1 = d;
                best_r = r;
                best_id = hash21(id + vec2<f32>(11.7, 53.9));
            } else if (d < f2) {
                f2 = d;
                second_r = r;
            }
        }
    }

    let d1 = sqrt(f1);
    let d2 = sqrt(f2);
    // Exact Voronoi border distance along the bisector gives razor-sharp cracks.
    let bisector = second_r - best_r;
    let b_len = max(length(bisector), 1e-4);
    let edge_dist = dot(0.5 * (best_r + second_r), bisector / b_len);

    // Combine per-facet crystalline tilt with edge-normal direction.
    let facet_angle = best_id * 6.2831853;
    let facet_tilt = vec2<f32>(cos(facet_angle), sin(facet_angle));
    let edge_dir = bisector / b_len;
    let grad = normalize(mix(facet_tilt, edge_dir, exp(-edge_dist * 6.0)) + vec2<f32>(1e-4, 0.0));
    return vec4<f32>(min(edge_dist, d2 - d1 + 0.05), best_id, grad.x, grad.y);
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

// ---------------------------------------------------------------------------
// Rounded-Window AA SDF, Time-of-Day Tint, Garland Light, Output Formatting
// ---------------------------------------------------------------------------

fn sd_rounded_box(p: vec2<f32>, w: GpuWindowRect) -> f32 {
    let center = 0.5 * vec2<f32>(w.min_x + w.max_x, w.min_y + w.max_y);
    let half_ext = max(0.5 * vec2<f32>(w.max_x - w.min_x, w.max_y - w.min_y), vec2<f32>(0.0));
    let r = min(max(w.corner_radius_px, 0.0), min(half_ext.x, half_ext.y));
    let q = abs(p - center) - (half_ext - vec2<f32>(r));
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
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

fn garland_light_at(px: vec2<f32>, dpi: f32) -> vec3<f32> {
    if (u.garland_enabled == 0u || u.bulb_count == 0u) {
        return vec3<f32>(0.0);
    }
    let reach = 210.0 * dpi;
    if (px.y > reach + 80.0 * dpi) {
        return vec3<f32>(0.0);
    }
    let count = min(u.bulb_count, arrayLength(&garland_bulbs));
    let reach_sq = reach * reach;
    var acc = vec3<f32>(0.0);
    for (var i: u32 = 0u; i < count; i = i + 1u) {
        let b = garland_bulbs[i];
        let d = b.anchor_pos - px;
        let d_sq = dot(d, d);
        if (d_sq < reach_sq) {
            let fall = clamp(1.0 - sqrt(d_sq) / reach, 0.0, 1.0);
            acc += b.color * (fall * fall * b.brightness * 0.28);
        }
    }
    return min(acc, vec3<f32>(0.65));
}

fn format_output_raw(rgb_straight: vec3<f32>, alpha: f32) -> vec4<f32> {
    let a = clamp(alpha, 0.0, 1.0);
    if (u.premultiplied != 0u) {
        return vec4<f32>(rgb_straight * a, a);
    }
    return vec4<f32>(rgb_straight, a);
}

struct IceMaterial {
    @location(0) grain: vec4<f32>,
    @location(1) edges: vec4<f32>,
    @location(2) facets: vec4<f32>,
};

@fragment
fn fs_ice_material(in: IceVsOut) -> IceMaterial {
    let lp = in.px / max(u.dpi, 0.25);
    let seed_off = vec2<f32>(u.monitor_seed * 17.3 + 4.1, u.monitor_seed * 9.7 - 2.3);

    let warp = vec2<f32>(
        fbm3(lp * 0.009 + seed_off) - 0.5,
        fbm3(lp * 0.009 + seed_off + vec2<f32>(21.7, 11.3)) - 0.5,
    );

    let broad = fbm3(lp * 0.0055 + warp * 0.65 + seed_off * 0.4);
    let frost_grain = fbm3(lp * 0.085 + warp * 1.15 + seed_off * 1.9);
    let fine_grain = value_noise(lp * 0.26 + seed_off * 3.1);

    let veins = ridged_frost_fbm(lp * 0.015 + warp * 1.35 + seed_off * 0.8);
    let fine_veins = ridged_frost_fbm(lp * 0.044 + warp * 1.75 + seed_off * 1.4);

    let vor1 = voronoi_ice_crystal(lp * 0.020 + warp * 0.90 + seed_off * 0.5);
    let vor2 = voronoi_ice_crystal(lp * 0.052 + warp * 1.25 + seed_off * 1.1);

    let facet_plate = (0.35 + 0.65 * vor1.y) * (0.55 + 0.45 * vor2.y);
    let facet_grad = normalize(vor1.zw * 0.68 + vor2.zw * 0.32 + vec2<f32>(1e-4, 0.0));

    // Directional facet specular highlight from cool top-left sky light.
    let light_dir = normalize(vec2<f32>(-0.62, -0.78));
    let facet_spec = pow(max(dot(facet_grad, light_dir), 0.0), 5.0) * (0.35 + 0.65 * vor1.y);

    return IceMaterial(
        vec4<f32>(broad, frost_grain, fine_grain, veins),
        vec4<f32>(fine_veins, vor1.x, vor2.x, facet_plate),
        vec4<f32>(facet_grad, facet_spec, 0.0),
    );
}

// ---------------------------------------------------------------------------
// Fragment Shader
// ---------------------------------------------------------------------------

@fragment
fn fs_ice(in: IceVsOut) -> @location(0) vec4<f32> {
    let intensity = clamp(u.intensity, 0.0, 1.0);
    let growth = clamp(u.growth, 0.0, 1.0);
    if (intensity <= 0.002 || growth <= 0.002) {
        discard;
    }

    let dpi = max(u.dpi, 0.25);

    // 1. Smooth AA window cutout SDF (zero stair-stepping along window borders & rounded corners).
    let win_count = min(u.window_count, arrayLength(&windows));
    var min_win_dist = 1e6;
    for (var i: u32 = 0u; i < win_count; i = i + 1u) {
        let d = sd_rounded_box(in.px, windows[i]);
        min_win_dist = min(min_win_dist, d);
    }
    if (min_win_dist <= 0.0) {
        discard;
    }
    let win_aa = smoothstep(0.0, 1.5 * dpi, min_win_dist);
    let win_halo = select(0.0, exp(-min_win_dist / (28.0 * dpi)) * win_aa, win_count > 0u);

    let lp = in.px / dpi;
    let grain = textureSampleLevel(ice_material, linear_sampler, in.uv, 0, 0.0);
    let edges = textureSampleLevel(ice_material, linear_sampler, in.uv, 1, 0.0);
    let facets = textureSampleLevel(ice_material, linear_sampler, in.uv, 2, 0.0);
    let broad = grain.x;
    let frost_grain = grain.y;
    let fine_grain = grain.z;
    let veins = grain.w;
    let fine_veins = edges.x;
    let facet_plate = edges.w;
    let facet_grad = facets.xy;
    let facet_spec = facets.z;

    // 3. Smooth edge-to-center freeze growth progression.
    let norm_pos = in.uv * 2.0 - vec2<f32>(1.0);
    let edge_t = 1.0 - max(abs(norm_pos.x), abs(norm_pos.y));
    let radial_t = clamp(1.0 - length(norm_pos) * 0.72, 0.0, 1.0);
    let inward = mix(edge_t, radial_t, 0.45);
    let growth_noise = clamp(veins * 0.55 + facet_plate * 0.45, 0.0, 1.0);
    let front = growth * 1.48 - inward + (growth_noise - 0.5) * 0.26;
    let growth_mask = smoothstep(0.0, 0.28, front) * smoothstep(0.0, 0.05, growth);
    let growth_rim = exp(-pow((front - 0.10) * 8.5, 2.0)) * smoothstep(0.0, 0.08, growth) * (1.0 - smoothstep(0.92, 1.0, growth));
    if (growth_mask <= 0.002 && growth_rim <= 0.002) {
        discard;
    }

    // Screen-edge frost thickening.
    let edge_dist_log = min(
        min(in.px.x, u.screen_size.x - in.px.x),
        min(in.px.y, u.screen_size.y - in.px.y),
    ) / dpi;
    let screen_edge = 1.0 - smoothstep(0.0, 170.0, edge_dist_log);

    // 4. Scratch map (Rg8Unorm: R = depth, G = fresh crystalline shavings) with facet-modulated edge.
    let dims = textureDimensions(scratch_tex);
    let texel = vec2<f32>(1.0 / f32(max(dims.x, 1u)), 1.0 / f32(max(dims.y, 1u)));
    let scratch_sample = textureSampleLevel(scratch_tex, linear_sampler, in.uv, 0.0);
    let s = scratch_sample.r;
    let fresh_shavings = scratch_sample.g;

    let sx = textureSampleLevel(scratch_tex, linear_sampler, in.uv + vec2<f32>(texel.x, 0.0), 0.0).r
        - textureSampleLevel(scratch_tex, linear_sampler, in.uv - vec2<f32>(texel.x, 0.0), 0.0).r;
    let sy = textureSampleLevel(scratch_tex, linear_sampler, in.uv + vec2<f32>(0.0, texel.y), 0.0).r
        - textureSampleLevel(scratch_tex, linear_sampler, in.uv - vec2<f32>(0.0, texel.y), 0.0).r;
    let scratch_grad = vec2<f32>(sx, sy);

    // Break scratch contour along crystal facets & frost ridges instead of a round brush.
    let crystal_break = (facet_plate - 0.5) * 0.16 + (veins - 0.5) * 0.08;
    let s_mod = clamp(s + crystal_break * smoothstep(0.01, 0.14, s), 0.0, 1.0);
    let intact = 1.0 - smoothstep(0.06, 0.56, s_mod);

    let grad_rim = clamp(length(scratch_grad) * 5.2, 0.0, 1.0)
        * (1.0 - smoothstep(0.08, 0.84, s_mod));
    let shavings_mask = fresh_shavings * (0.58 + 0.42 * fine_grain) * (0.40 + 0.60 * (1.0 - smoothstep(0.45, 0.95, s)));

    // 5. Style-dependent crystal optics (0 = Crystalline, 1 = Frosted, 2 = Cracked).
    var frost_density: f32 = 0.0;
    var crack_highlight: f32 = 0.0;
    var specular_boost: f32 = 0.0;
    var style_blur_weight: f32 = 0.55;
    var style_refract_px: f32 = 12.0;
    var chroma_amount: f32 = 0.0;
    var ice_base_col: vec3<f32> = vec3<f32>(0.74, 0.88, 1.0);
    var ice_bright_col: vec3<f32> = vec3<f32>(0.97, 0.995, 1.0);

    if (u.style == 1u) {
        // Frosted: dense matte icy frost with soft diffusion and strong wallpaper blur.
        let matte = broad * 0.44 + frost_grain * 0.34 + fine_grain * 0.14 + veins * 0.24;
        frost_density = clamp(
            0.34 + matte * 0.46 + screen_edge * 0.18 + win_halo * 0.16,
            0.0,
            1.0,
        );
        crack_highlight = exp(-edges.z * 7.0) * 0.10 + fine_veins * 0.14;
        specular_boost = facet_spec * 0.12;
        style_blur_weight = 0.92;
        style_refract_px = 6.5;
        chroma_amount = 0.0;
        ice_base_col = vec3<f32>(0.80, 0.90, 0.98);
        ice_bright_col = vec3<f32>(0.98, 0.995, 1.0);
    } else if (u.style == 2u) {
        // Cracked: sharp Voronoi fracture ridges with internal refraction and crisp highlights.
        let primary_crack = exp(-edges.y * 16.0);
        let secondary_crack = exp(-edges.z * 18.0) * 0.62;
        let cracks = clamp(primary_crack + secondary_crack, 0.0, 1.0);
        let inner_glint = exp(-edges.y * 32.0) * 0.85 + exp(-edges.z * 30.0) * 0.45;
        frost_density = clamp(
            0.16 + facet_plate * 0.22 + broad * 0.14 + cracks * 0.54 + screen_edge * 0.14 + win_halo * 0.15,
            0.0,
            1.0,
        );
        crack_highlight = clamp(cracks * 0.72 + inner_glint * 0.55, 0.0, 1.35);
        specular_boost = facet_spec * 0.48 + inner_glint * 0.32;
        style_blur_weight = 0.34;
        style_refract_px = 18.5;
        chroma_amount = clamp(cracks * 0.85 + 0.15, 0.0, 1.0);
        ice_base_col = vec3<f32>(0.64, 0.84, 0.99);
        ice_bright_col = vec3<f32>(0.95, 0.99, 1.0);
    } else {
        // Crystalline (default): 2-octave Voronoi facets + domain-warped ridged frost FBM.
        let crystal_ridge = exp(-edges.y * 6.5) * 0.62 + exp(-edges.z * 7.5) * 0.38;
        frost_density = clamp(
            0.22
                + veins * 0.30
                + fine_veins * 0.16
                + facet_plate * 0.22
                + frost_grain * 0.12
                + crystal_ridge * 0.18
                + screen_edge * 0.16
                + win_halo * 0.18,
            0.0,
            1.0,
        );
        crack_highlight = crystal_ridge * 0.52 + fine_veins * 0.22;
        specular_boost = facet_spec * 0.36;
        style_blur_weight = 0.62;
        style_refract_px = 12.5;
        chroma_amount = crystal_ridge * 0.38;
        ice_base_col = vec3<f32>(0.72, 0.88, 1.0);
        ice_bright_col = vec3<f32>(0.97, 0.995, 1.0);
    }

    // 6. Sparkles (stronger in Crystalline/Cracked and along fresh scraped shavings).
    let sparkle_density = select(0.20, 0.11, u.style == 1u);
    let base_sparkle = soft_sparkle(lp, u.monitor_seed * 5.7 + 1.9, 0.16, sparkle_density, 2.3, 0.0);
    let edge_sparkle = soft_sparkle(lp, u.monitor_seed * 11.3 + 7.1, 0.28, 0.32, 3.8, 1.7);
    let sparkle = base_sparkle * intact * (0.45 + 0.55 * frost_density)
        + edge_sparkle * (shavings_mask * 1.15 + grad_rim * 0.45);

    // 7. Lighting: time-of-day tint + garland bulb reflections.
    let tod = time_of_day_color();
    let garland = garland_light_at(in.px, dpi);

    // Procedural ice surface color.
    var ice_col = mix(
        ice_base_col,
        ice_bright_col,
        clamp(facet_plate * 0.42 + veins * 0.36 + fine_grain * 0.14 + screen_edge * 0.18, 0.0, 1.0),
    );
    ice_col += vec3<f32>(0.26, 0.42, 0.58) * (crack_highlight * 0.45);
    ice_col += vec3<f32>(0.94, 0.98, 1.0) * (specular_boost + crack_highlight * 0.32);
    ice_col += vec3<f32>(1.0) * (sparkle * 0.72 + growth_rim * 0.35);
    ice_col += garland * (0.55 + crack_highlight * 0.45 + shavings_mask * 0.60);
    ice_col = clamp(ice_col * tod, vec3<f32>(0.0), vec3<f32>(1.0));

    // Scraped rim / fresh crystal shavings color (crisp bright icy white).
    let rim_col = clamp(
        (vec3<f32>(0.94, 0.98, 1.0) + garland * 0.50 + vec3<f32>(edge_sparkle * 0.45)) * tod,
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );

    // 8. Tier 2 Liquid / Frosted Glass backdrop composition vs Tier 1 procedural fallback.
    let sheet_presence = intact * growth_mask * win_aa;
    let rim_presence = clamp(grad_rim * 0.55 + shavings_mask * 0.85, 0.0, 1.0) * growth_mask * win_aa;

    var final_rgb = ice_col;
    var final_alpha: f32 = 0.0;

    if (u.has_backdrop != 0u) {
        let refract_strength = clamp(u.refraction_strength, 0.0, 1.5);
        let blur_strength = clamp(u.blur_strength, 0.0, 1.0);
        let refract_dir = facet_grad + scratch_grad * 2.2;
        let refract_uv_off = (refract_dir * style_refract_px * refract_strength * dpi)
            / max(u.screen_size, vec2<f32>(1.0));
        let uv_refr = clamp(in.uv + refract_uv_off, vec2<f32>(0.001), vec2<f32>(0.999));

        var sharp_bg = textureSampleLevel(backdrop_sharp_tex, linear_sampler, uv_refr, 0.0).rgb;
        let blur_bg = textureSampleLevel(backdrop_blur_tex, linear_sampler, uv_refr, 0.0).rgb;

        // Subtle chromatic dispersion micro-glint along cracks & crystal facets.
        if (chroma_amount > 0.02 && refract_strength > 0.01) {
            let chroma_off = (facet_grad * (1.8 * dpi * chroma_amount * refract_strength))
                / max(u.screen_size, vec2<f32>(1.0));
            let uv_r = clamp(uv_refr + chroma_off, vec2<f32>(0.001), vec2<f32>(0.999));
            let uv_b = clamp(uv_refr - chroma_off, vec2<f32>(0.001), vec2<f32>(0.999));
            let r_ch = textureSampleLevel(backdrop_sharp_tex, linear_sampler, uv_r, 0.0).r;
            let b_ch = textureSampleLevel(backdrop_sharp_tex, linear_sampler, uv_b, 0.0).b;
            sharp_bg = vec3<f32>(
                mix(sharp_bg.r, r_ch, chroma_amount * 0.65),
                sharp_bg.g,
                mix(sharp_bg.b, b_ch, chroma_amount * 0.65),
            );
        }

        let eff_blur = clamp(
            style_blur_weight * blur_strength * (0.55 + 0.45 * frost_density),
            0.0,
            1.0,
        );
        let glass_bg = mix(sharp_bg, blur_bg, eff_blur);

        // Tint refracted/frosted wallpaper with procedural frost crystals & reflections.
        let frost_veil = clamp(frost_density * (0.28 + 0.36 * intensity), 0.0, 0.78);
        var glass_col = mix(glass_bg * tod, ice_col, frost_veil);
        glass_col += vec3<f32>(0.90, 0.96, 1.0) * (crack_highlight * 0.22 + specular_boost * 0.35 + sparkle * 0.55);
        glass_col += garland * (0.25 + crack_highlight * 0.35);
        glass_col = clamp(glass_col, vec3<f32>(0.0), vec3<f32>(1.0));

        // Alpha drops cleanly to 0 in scratched areas, revealing crisp real wallpaper underneath.
        let sheet_a = clamp(sheet_presence * (0.28 + 0.66 * intensity) * (0.58 + 0.42 * frost_density), 0.0, 0.94);
        let rim_a = clamp(rim_presence * (0.34 + 0.24 * intensity), 0.0, 0.68);
        let growth_a = clamp(growth_rim * win_aa * 0.26 * intensity, 0.0, 0.35);
        final_alpha = clamp(max(sheet_a, growth_a) + rim_a * (1.0 - sheet_a * 0.65), 0.0, 0.96);
        let rim_blend = clamp(rim_a / max(final_alpha, 0.001), 0.0, 1.0);
        final_rgb = mix(glass_col, rim_col, rim_blend * 0.78);
    } else {
        // Tier 1 procedural translucent ice sheet (no backdrop texture available).
        let sheet_a = clamp(sheet_presence * frost_density * (0.24 + 0.54 * intensity), 0.0, 0.78);
        let rim_a = clamp(rim_presence * (0.28 + 0.22 * intensity), 0.0, 0.58);
        let growth_a = clamp(growth_rim * win_aa * 0.24 * intensity, 0.0, 0.30);
        final_alpha = clamp(max(sheet_a, growth_a) + rim_a * (1.0 - sheet_a * 0.70), 0.0, 0.84);
        let rim_blend = clamp(rim_a / max(final_alpha, 0.001), 0.0, 1.0);
        final_rgb = mix(ice_col, rim_col, rim_blend * 0.75);
    }

    if (final_alpha <= 0.002) {
        discard;
    }

    return format_output_raw(final_rgb, final_alpha);
}
