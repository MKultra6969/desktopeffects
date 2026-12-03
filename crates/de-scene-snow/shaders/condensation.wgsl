// Interactive frosted glass condensation overlay.
//
// Bindings:
//   @group(0) @binding(0) uniform CondensationUniforms (64 bytes)
//   @group(0) @binding(1) texture_2d<f32> fog_tex (Rg8Unorm: R = fog, G = moisture)
//   @group(0) @binding(2) sampler linear_sampler
//   @group(0) @binding(3) texture_2d<f32> backdrop_sharp_tex (Rgba8Unorm)
//   @group(0) @binding(4) texture_2d<f32> backdrop_blur_tex (Rgba8Unorm)
//   @group(0) @binding(5) storage<read> windows: array<GpuWindowRect>
//   @group(0) @binding(6) storage<read> garland_bulbs: array<BulbInstance>

struct CondensationUniforms {
    screen_size: vec2<f32>,  // physical px
    dpi: f32,
    time: f32,
    density: f32,
    blur_strength: f32,
    zone_mode: u32,          // 0 = Edges, 1 = Windows, 2 = WallpaperOnly, 3 = Fullscreen
    has_backdrop: u32,
    premultiplied: u32,
    time_of_day_tint: f32,
    time_of_day_hour: f32,
    monitor_seed: f32,
    window_count: u32,
    garland_enabled: u32,
    bulb_count: u32,
    backdrop_is_live: u32,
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

const ZONE_EDGES: u32 = 0u;
const ZONE_WINDOWS: u32 = 1u;
const ZONE_WALLPAPER_ONLY: u32 = 2u;
const ZONE_FULLSCREEN: u32 = 3u;

@group(0) @binding(0) var<uniform> u: CondensationUniforms;
@group(0) @binding(1) var fog_tex: texture_2d<f32>;
@group(0) @binding(2) var linear_sampler: sampler;
@group(0) @binding(3) var backdrop_sharp_tex: texture_2d<f32>;
@group(0) @binding(4) var backdrop_blur_tex: texture_2d<f32>;
@group(0) @binding(5) var<storage, read> windows: array<GpuWindowRect>;
@group(0) @binding(6) var<storage, read> garland_bulbs: array<BulbInstance>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) px: vec2<f32>,
    @location(1) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) idx: u32) -> VsOut {
    var out: VsOut;
    let x = f32((idx & 1u) * 4u) - 1.0;
    let y = f32((idx & 2u) * 2u) - 1.0;
    out.pos = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>((x + 1.0) * 0.5, (1.0 - y) * 0.5);
    out.px = out.uv * u.screen_size;
    return out;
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

fn fbm2(p0: vec2<f32>) -> f32 {
    let n0 = value_noise(p0);
    let p1 = vec2<f32>(0.80 * p0.x - 0.60 * p0.y, 0.60 * p0.x + 0.80 * p0.y) * 2.05 + vec2<f32>(13.7, 7.9);
    let n1 = value_noise(p1);
    return n0 * 0.64 + n1 * 0.36;
}

fn soft_micro_sparkle(coord: vec2<f32>, seed: f32, scale: f32, density: f32, speed: f32) -> f32 {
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
                let center = cell + vec2<f32>(0.18) + h.xy * 0.64;
                let diff = p - center;
                let r2 = dot(diff, diff);
                if (r2 < 0.32) {
                    let r = sqrt(r2);
                    let edge_fade = 1.0 - smoothstep(0.24, 0.56, r);
                    let core = exp(-r2 * 44.0);
                    let halo = exp(-r2 * 14.0);
                    let shape = (core * 0.65 + halo * 0.35) * edge_fade;
                    let phase = h.z * 62.8318 + h.x * 17.3;
                    let rate = speed * mix(0.70, 1.35, h.y);
                    let twinkle = pow(0.5 + 0.5 * sin(u.time * rate + phase), 3.0);
                    acc = max(acc, shape * twinkle);
                }
            }
        }
    }
    return acc;
}

fn sd_rounded_rect(p: vec2<f32>, w: GpuWindowRect) -> f32 {
    let half_size = max(vec2<f32>(w.max_x - w.min_x, w.max_y - w.min_y) * 0.5, vec2<f32>(0.5));
    let center = vec2<f32>(w.min_x + w.max_x, w.min_y + w.max_y) * 0.5;
    let r = clamp(w.corner_radius_px, 0.0, min(half_size.x, half_size.y));
    let q = abs(p - center) - (half_size - vec2<f32>(r));
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn min_window_sdf(px: vec2<f32>) -> f32 {
    let count = min(u.window_count, arrayLength(&windows));
    var min_d = 1e6;
    for (var i: u32 = 0u; i < count; i = i + 1u) {
        let w = windows[i];
        // Exclude shell panels / desktop windows (flags bit 0 == is_panel).
        if ((w.flags & 1u) != 0u) {
            continue;
        }
        let d = sd_rounded_rect(px, w);
        min_d = min(min_d, d);
    }
    return min_d;
}

fn time_of_day_color() -> vec3<f32> {
    if (u.time_of_day_tint <= 0.01) {
        return vec3<f32>(1.0, 1.0, 1.0);
    }
    let h = u.time_of_day_hour;
    var tint = vec3<f32>(1.0, 1.0, 1.0);
    if (h < 5.5 || h >= 21.0) {
        tint = vec3<f32>(0.80, 0.89, 1.0);
    } else if (h < 8.5) {
        let t = smoothstep(5.5, 8.5, h);
        tint = mix(vec3<f32>(1.0, 0.88, 0.80), vec3<f32>(1.0, 1.0, 1.0), t);
    } else if (h >= 17.0 && h < 21.0) {
        let t = smoothstep(17.0, 21.0, h);
        let dusk = vec3<f32>(1.0, 0.87, 0.77);
        let night = vec3<f32>(0.80, 0.89, 1.0);
        tint = mix(dusk, night, t);
    }
    return mix(vec3<f32>(1.0, 1.0, 1.0), tint, clamp(u.time_of_day_tint, 0.0, 1.0));
}

fn garland_light_at(px: vec2<f32>) -> vec3<f32> {
    if (u.garland_enabled == 0u || u.bulb_count == 0u) {
        return vec3<f32>(0.0);
    }
    let dpi = max(u.dpi, 0.5);
    let reach = 210.0 * dpi;
    if (px.y > reach + 90.0 * dpi) {
        return vec3<f32>(0.0);
    }
    let count = min(u.bulb_count, arrayLength(&garland_bulbs));
    let reach_sq = reach * reach;
    var acc = vec3<f32>(0.0);
    var weight_sum = 0.0;
    for (var i: u32 = 0u; i < count; i = i + 1u) {
        let b = garland_bulbs[i];
        let d = b.anchor_pos - px;
        let d_sq = dot(d, d);
        if (d_sq < reach_sq) {
            let fall = clamp(1.0 - sqrt(d_sq) / reach, 0.0, 1.0);
            let w = fall * fall * clamp(b.brightness, 0.0, 1.2);
            acc += b.color * w;
            weight_sum += w;
        }
    }
    if (weight_sum <= 0.002) {
        return vec3<f32>(0.0);
    }
    let norm = acc / max(weight_sum, 1.0);
    return norm * clamp(weight_sum, 0.0, 1.0) * 0.42;
}

fn format_output_raw(rgb_straight: vec3<f32>, alpha: f32) -> vec4<f32> {
    let a = clamp(alpha, 0.0, 1.0);
    if (u.premultiplied != 0u) {
        return vec4<f32>(rgb_straight * a, a);
    }
    return vec4<f32>(rgb_straight, a);
}

@fragment
fn fs_condensation(in: VsOut) -> @location(0) vec4<f32> {
    if (u.density <= 0.002) {
        discard;
    }

    let dpi = max(u.dpi, 0.5);
    let uv = clamp(in.uv, vec2<f32>(0.0), vec2<f32>(1.0));
    let lp = in.px / dpi;
    let seed_off = vec2<f32>(u.monitor_seed * 17.3, u.monitor_seed * 31.7);

    // Sample CPU condensation map: R = fog density, G = pushed-aside moisture.
    let fm = textureSampleLevel(fog_tex, linear_sampler, uv, 0.0).rg;
    let fog = fm.x;
    let moisture = fm.y;
    if (fog <= 0.002 && moisture <= 0.004) {
        discard;
    }

    // Evaluate smooth AA window SDF only when needed for zoning or Tier 2 wallpaper backdrop masking.
    let need_window_sdf = (u.zone_mode == ZONE_WINDOWS) ||
        (u.zone_mode == ZONE_WALLPAPER_ONLY) ||
        (u.has_backdrop != 0u && u.backdrop_is_live == 0u);
    var inside_windows = 0.0;
    var outside_windows = 1.0;
    if (need_window_sdf) {
        let min_d = min_window_sdf(in.px);
        let aa = max(1.25 * dpi, 1.0);
        inside_windows = 1.0 - smoothstep(-aa, aa, min_d);
        outside_windows = smoothstep(-aa, aa, min_d);
    }

    // Anti-aliased zone mask.
    var zone_mask = 1.0;
    if (u.zone_mode == ZONE_EDGES) {
        let d_edge = abs(uv - vec2<f32>(0.5)) * 2.0;
        let edge_reach = max(d_edge.x, d_edge.y) * 0.56 + length(d_edge) * 0.44 * 0.72;
        let edge_noise = (fbm2(lp * 0.0075 + seed_off) - 0.5) * 0.18;
        zone_mask = smoothstep(0.36, 0.92, edge_reach + edge_noise);
    } else if (u.zone_mode == ZONE_WINDOWS) {
        zone_mask = inside_windows;
    } else if (u.zone_mode == ZONE_WALLPAPER_ONLY) {
        zone_mask = outside_windows;
    } else {
        zone_mask = 1.0;
    }

    if (zone_mask <= 0.003) {
        discard;
    }

    // Finite-difference fog gradient for glossy wet-rim meniscus along wiped trails.
    let tex_dims = vec2<f32>(textureDimensions(fog_tex));
    let step_uv = 1.35 / max(tex_dims, vec2<f32>(1.0));
    let fog_l = textureSampleLevel(fog_tex, linear_sampler, clamp(uv - vec2<f32>(step_uv.x, 0.0), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).x;
    let fog_r = textureSampleLevel(fog_tex, linear_sampler, clamp(uv + vec2<f32>(step_uv.x, 0.0), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).x;
    let fog_u = textureSampleLevel(fog_tex, linear_sampler, clamp(uv - vec2<f32>(0.0, step_uv.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).x;
    let fog_d = textureSampleLevel(fog_tex, linear_sampler, clamp(uv + vec2<f32>(0.0, step_uv.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).x;
    let grad = vec2<f32>(fog_r - fog_l, fog_d - fog_u);
    let grad_mag = length(grad);
    let rim_normal = select(vec2<f32>(0.0, 1.0), normalize(grad), grad_mag > 0.004);

    // 2-layer high-frequency micro-droplet texture + coarse breath mottling + subtle micro-sparkles.
    let micro1 = value_noise(lp * 0.44 + seed_off * 1.3);
    let micro2 = value_noise(lp * 1.18 + seed_off * 2.7 + vec2<f32>(micro1 * 1.1, -micro1 * 0.9));
    let cloud = fbm2(lp * 0.026 + seed_off * 0.4);
    let droplet_grain = micro1 * 0.52 + micro2 * 0.48;
    let micro_sparkle = soft_micro_sparkle(lp, u.monitor_seed + 4.1, 0.24, 0.14, 1.4);

    let fog_eff = clamp(fog * zone_mask * (0.86 + 0.16 * cloud + 0.08 * droplet_grain), 0.0, 1.0);
    let edge_slope = smoothstep(0.035, 0.26, grad_mag) * (1.0 - smoothstep(0.68, 0.96, fog));
    let wet_rim = clamp((moisture * 0.88 + edge_slope * 0.62) * zone_mask, 0.0, 1.0);

    if (fog_eff <= 0.003 && wet_rim <= 0.005) {
        discard;
    }

    // Glossy specular catch on the wet meniscus rim.
    let spec_top = pow(max(dot(rim_normal, vec2<f32>(-0.45, -0.89)), 0.0), 3.0);
    let spec_bot = pow(max(dot(rim_normal, vec2<f32>(0.25, 0.97)), 0.0), 4.0) * 0.55;
    let wet_spec = (spec_top + spec_bot) * wet_rim;

    let tod = time_of_day_color();
    let g_light = garland_light_at(in.px);

    // Tier 1 fallback: delicate semi-transparent frosted haze (capped alpha keeps window text legible).
    let haze_base = mix(
        vec3<f32>(0.78, 0.86, 0.93),
        vec3<f32>(0.94, 0.975, 1.0),
        droplet_grain * 0.60 + cloud * 0.40,
    ) * tod;
    let rim_col = clamp(
        vec3<f32>(0.90, 0.96, 1.0) * tod + g_light * 0.70 + vec3<f32>(wet_spec * 0.38),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
    let t1_haze_col = clamp(
        haze_base + g_light * (0.28 * fog_eff) + vec3<f32>(0.96, 0.99, 1.0) * (micro_sparkle * 0.26 * fog_eff),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
    let t1_haze_a = clamp(fog_eff * (0.20 + 0.14 * clamp(u.density, 0.0, 1.0)), 0.0, 0.34);
    let t1_rim_a = clamp(wet_rim * 0.24 + wet_spec * 0.22, 0.0, 0.30);
    let t1_alpha = clamp(t1_haze_a + t1_rim_a * (1.0 - t1_haze_a), 0.0, 0.42);
    let rim_blend_t1 = clamp(t1_rim_a / max(t1_alpha, 0.001), 0.0, 1.0);
    let t1_rgb = mix(t1_haze_col, rim_col, rim_blend_t1);

    // Tier 2 (Wallpaper outside windows) & Tier 3 (LiveScreen everywhere): real frosted backdrop blur.
    var backdrop_weight = 0.0;
    if (u.has_backdrop != 0u) {
        backdrop_weight = select(outside_windows, 1.0, u.backdrop_is_live != 0u);
    }

    var final_rgb = t1_rgb;
    var final_alpha = t1_alpha;

    if (backdrop_weight > 0.004) {
        let jitter_px = (vec2<f32>(micro1 - 0.5, micro2 - 0.5) * 2.2 * fog_eff + rim_normal * wet_rim * 2.6) * dpi;
        let refract_uv = clamp(uv + jitter_px / max(u.screen_size, vec2<f32>(1.0)), vec2<f32>(0.0), vec2<f32>(1.0));
        let bg_sharp = textureSampleLevel(backdrop_sharp_tex, linear_sampler, refract_uv, 0.0).rgb;
        let bg_blur = textureSampleLevel(backdrop_blur_tex, linear_sampler, refract_uv, 0.0).rgb;

        let blur_mix = smoothstep(0.03, 0.72, fog_eff) * clamp(u.blur_strength, 0.15, 1.0);
        var frosted_bg = mix(bg_sharp, bg_blur, blur_mix);

        let milky = vec3<f32>(0.88, 0.935, 0.98) * tod;
        let scatter = clamp(fog_eff * (0.22 + 0.16 * droplet_grain), 0.0, 0.42);
        frosted_bg = mix(frosted_bg, milky, scatter);
        frosted_bg += g_light * (0.30 * fog_eff + 0.58 * wet_rim);
        frosted_bg += vec3<f32>(0.96, 0.99, 1.0) * (micro_sparkle * 0.22 * fog_eff + wet_spec * 0.42);
        frosted_bg = clamp(frosted_bg, vec3<f32>(0.0), vec3<f32>(1.0));

        let bd_alpha = clamp(smoothstep(0.02, 0.52, fog_eff) * 0.92 + wet_rim * 0.36, 0.0, 0.95);
        final_rgb = mix(t1_rgb, frosted_bg, backdrop_weight);
        final_alpha = mix(t1_alpha, bd_alpha, backdrop_weight);
    }

    if (final_alpha <= 0.002) {
        discard;
    }
    return format_output_raw(final_rgb, final_alpha);
}
