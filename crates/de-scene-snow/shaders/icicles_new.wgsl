// Icicle, drop, and debris shaders ported from WinterOverlay (shaders.h
// VS_Icicle/PS_Icicle, VS_Drop/PS_Drop, VS_Debris/PS_Debris).
//
// Bind group 0:
//   binding 0: IciclePassUniforms (uniform)
//   binding 1: array<GpuIcicleInstance> (storage, read)
//   binding 2: array<GpuDropInstance>   (storage, read)
//   binding 3: array<GpuDebrisInstance> (storage, read)
//
// All instance positions/sizes are physical pixels; the CPU converts from
// monitor-local logical pixels with monitor.scale_factor.

struct IciclePassUniforms {
    screen_size: vec2<f32>,
    dpi_scale: f32,
    time: f32,
    opacity: f32,
    garland_enabled: u32,
    premultiplied: u32,
    pad0: u32,
    time_of_day_tint: f32,
    time_of_day_hour: f32,
    pad1: vec2<f32>,
};

struct IcicleInstance {
    x: f32,
    y: f32,
    width: f32,
    length: f32,
    seed: f32,
    shimmer: f32,
    angle: f32,
    pivot_frac: f32,
    light_r: f32,
    light_g: f32,
    light_b: f32,
    light_amt: f32,
    light2_r: f32,
    light2_g: f32,
    light2_b: f32,
    light2_amt: f32,
    broken: f32,
    crack: f32,
    alpha: f32,
    water_run: f32,
};

struct DropInstance {
    x: f32,
    y: f32,
    radius: f32,
    stretch: f32,
    alpha: f32,
    tint_r: f32,
    tint_g: f32,
    tint_b: f32,
};

struct DebrisInstance {
    x: f32,
    y: f32,
    radius: f32,
    rotation: f32,
    alpha: f32,
    kind: f32,
    seed: f32,
    tint: f32,
};

@group(0) @binding(0) var<uniform> pc: IciclePassUniforms;
@group(0) @binding(1) var<storage, read> icicles: array<IcicleInstance>;
@group(0) @binding(2) var<storage, read> drops: array<DropInstance>;
@group(0) @binding(3) var<storage, read> debris: array<DebrisInstance>;

const QUAD_CORNER: array<vec2<f32>, 6> = array<vec2<f32>, 6>(
    vec2<f32>(-1.0, -1.0),
    vec2<f32>( 1.0, -1.0),
    vec2<f32>(-1.0,  1.0),
    vec2<f32>(-1.0,  1.0),
    vec2<f32>( 1.0, -1.0),
    vec2<f32>( 1.0,  1.0),
);

const QUAD_UV: array<vec2<f32>, 6> = array<vec2<f32>, 6>(
    vec2<f32>(0.0, 0.0),
    vec2<f32>(1.0, 0.0),
    vec2<f32>(0.0, 1.0),
    vec2<f32>(0.0, 1.0),
    vec2<f32>(1.0, 0.0),
    vec2<f32>(1.0, 1.0),
);

fn saturate(x: f32) -> f32 {
    return clamp(x, 0.0, 1.0);
}

fn saturate3(v: vec3<f32>) -> vec3<f32> {
    return clamp(v, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn pixel_to_ndc(px: vec2<f32>) -> vec2<f32> {
    let ndc = (px / pc.screen_size) * 2.0 - vec2<f32>(1.0);
    return vec2<f32>(ndc.x, -ndc.y);
}

fn hash21(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    p3 += dot(p3, vec3<f32>(p3.y, p3.z, p3.x) + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

fn hash32(p: vec2<f32>) -> vec3<f32> {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * vec3<f32>(0.1031, 0.1030, 0.0973));
    p3 += dot(p3, vec3<f32>(p3.y, p3.x, p3.z) + 33.33);
    return fract(vec3<f32>(p3.x + p3.y, p3.x + p3.z, p3.z + p3.y) * p3.zyx);
}

fn value_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash21(i);
    let b = hash21(i + vec2<f32>(1.0, 0.0));
    let c = hash21(i + vec2<f32>(0.0, 1.0));
    let d = hash21(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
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

    for (var dy: i32 = 0; dy <= 1; dy += 1) {
        for (var dx: i32 = 0; dx <= 1; dx += 1) {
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
                    let twinkle = pow(0.5 + 0.5 * sin(pc.time * rate + phase), 4.0);
                    acc = max(acc, shape * twinkle);
                }
            }
        }
    }
    return acc;
}

// Subtle time-of-day atmospheric tint (aligned with composite.wgsl).
fn time_of_day_color() -> vec3<f32> {
    if (pc.time_of_day_tint <= 0.01) {
        return vec3<f32>(1.0, 1.0, 1.0);
    }
    let h = pc.time_of_day_hour;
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
    return mix(vec3<f32>(1.0, 1.0, 1.0), tint, clamp(pc.time_of_day_tint, 0.0, 1.0));
}

// Straight-alpha source color -> premultiplied or straight output.
fn format_output_raw(rgb_straight: vec3<f32>, alpha: f32, premultiplied: u32) -> vec4<f32> {
    let a = clamp(alpha, 0.0, 1.0);
    if (premultiplied != 0u) {
        return vec4<f32>(rgb_straight * a, a);
    }
    return vec4<f32>(rgb_straight, a);
}

// Premultiplied color produced by the reference layered composite ->
// premultiplied or straight output.
fn format_output_layered(rgb_premul: vec3<f32>, alpha: f32, premultiplied: u32) -> vec4<f32> {
    let a = clamp(alpha, 0.0, 1.0);
    if (premultiplied != 0u) {
        return vec4<f32>(rgb_premul, a);
    }
    let straight = select(vec3<f32>(0.0), rgb_premul / max(a, 0.001), a > 0.001);
    return vec4<f32>(straight, a);
}

struct IcicleVSOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) seed: f32,
    @location(2) shimmer: f32,
    @location(3) light_col: vec3<f32>,
    @location(4) light_amt: f32,
    @location(5) light2_col: vec3<f32>,
    @location(6) light2_amt: f32,
    @location(7) ic_meta: vec4<f32>,
    @location(8) ic_dyn: vec2<f32>,
};

@vertex
fn vs_icicle(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> IcicleVSOut {
    let ic = icicles[iid];
    let uv = QUAD_UV[vid];
    let alive_anim = select(0.012, 0.002, ic.broken > 0.5);
    let length_anim = ic.length * (1.0 + alive_anim * sin(pc.time * 0.55 + ic.seed * 11.0));
    let width_anim = ic.width * (1.0 + alive_anim * 0.8 * sin(pc.time * 0.47 + ic.seed * 7.3));
    let half_span = width_anim * 0.92;
    let local_pt = vec2<f32>(
        (uv.x * 2.0 - 1.0) * half_span,
        (uv.y - ic.pivot_frac) * length_anim,
    );
    let sn = sin(ic.angle);
    let cs = cos(ic.angle);
    let world_px = vec2<f32>(ic.x, ic.y) + vec2<f32>(
        local_pt.x * cs + local_pt.y * sn,
        -local_pt.x * sn + local_pt.y * cs,
    );

    var o: IcicleVSOut;
    o.pos = vec4<f32>(pixel_to_ndc(world_px), 0.0, 1.0);
    o.uv = uv;
    o.seed = ic.seed;
    o.shimmer = ic.shimmer;
    o.light_col = vec3<f32>(ic.light_r, ic.light_g, ic.light_b);
    o.light_amt = ic.light_amt;
    o.light2_col = vec3<f32>(ic.light2_r, ic.light2_g, ic.light2_b);
    o.light2_amt = ic.light2_amt;
    o.ic_meta = vec4<f32>(width_anim, ic.broken, ic.crack, ic.alpha);
    o.ic_dyn = vec2<f32>(ic.angle, ic.water_run);
    return o;
}

@fragment
fn fs_icicle(i: IcicleVSOut) -> @location(0) vec4<f32> {
    let t = i.uv.y;
    let nx = (i.uv.x * 2.0 - 1.0) * 1.84;
    let px_width = i.ic_meta.x;
    let broken = i.ic_meta.y;
    let crack = i.ic_meta.z;
    let inst_alpha = i.ic_meta.w;
    let ic_angle = i.ic_dyn.x;
    let water_run = i.ic_dyn.y;

    let is_stub = select(0.0, 1.0, broken > 1.5);
    let is_detached = select(0.0, 1.0, broken > 0.5 && broken < 1.5);

    let center_x = (0.068 * sin(t * 5.8 + i.seed * 19.3 + pc.time * 0.28)
        + 0.032 * cos(t * 11.7 + i.seed * 7.1 + pc.time * 0.19)) * pow(t, 0.85);

    let flare = exp(-t * 11.5) * 0.48 * (1.0 - is_detached * 0.92);

    let taper_exp = mix(0.70, 0.86, fract(i.seed * 1.73));
    let base_taper = pow(saturate(1.0 - t), taper_exp) * 0.78;
    let bulge_t = mix(0.26, 0.56, fract(i.seed * 3.1));
    let bulge = 1.0 + 0.07 * exp(-pow((t - bulge_t) * 5.5, 2.0));

    let rel_x = nx - center_x;
    let ring_freq1 = mix(16.0, 25.0, fract(i.seed * 2.31));
    let ring_freq2 = mix(33.0, 46.0, fract(i.seed * 5.17));
    let rings_l = 1.0
        + 0.11 * sin(t * ring_freq1 + i.seed * 6.283 + pc.time * 0.35) * (1.0 - t * 0.55)
        + 0.055 * sin(t * ring_freq2 + i.seed * 14.1 + pc.time * 0.22) * (1.0 - t * 0.35);
    let rings_r = 1.0
        + 0.10 * sin(t * (ring_freq1 * 0.92) + i.seed * 9.42 + 0.7 + pc.time * 0.31) * (1.0 - t * 0.55)
        + 0.055 * cos(t * (ring_freq2 * 1.05) + i.seed * 11.3 + pc.time * 0.26) * (1.0 - t * 0.35);

    let rings = select(rings_r, rings_l, rel_x < 0.0);
    var hw = (base_taper * bulge + flare) * rings;
    let tip_round = 1.0 - smoothstep(0.925, 1.0, t);
    hw *= tip_round;

    let dist = abs(rel_x) - hw;
    let aa = max(fwidth(dist), 1.35 / max(px_width, 5.0));
    var mask = 1.0 - smoothstep(-aa * 0.55, aa * 1.25, dist);

    var snap_bevel = 0.0;
    if (is_detached > 0.5) {
        let snap_line = 0.042 + 0.042 * sin(nx * 5.6 + i.seed * 17.3)
            + 0.022 * cos(nx * 12.1 + i.seed * 4.1);
        let top_dist = t - snap_line;
        let top_aa = max(fwidth(t), 0.016);
        mask *= smoothstep(-top_aa, top_aa, top_dist);
        snap_bevel = exp(-pow((top_dist - 0.014) * 38.0, 2.0)) * 0.75;
    } else if (is_stub > 0.5) {
        let stub_line = 0.72 + 0.14 * sin(nx * 5.8 + i.seed * 13.1)
            + 0.08 * cos(nx * 11.4 + i.seed * 6.7);
        let bot_dist = stub_line - t;
        let bot_aa = max(fwidth(t), 0.025);
        mask *= smoothstep(-bot_aa, bot_aa, bot_dist);
        snap_bevel = exp(-pow((bot_dist - 0.03) * 26.0, 2.0)) * 0.85;
    }

    if (mask <= 0.002 || inst_alpha <= 0.002) {
        discard;
    }

    let coord_u = clamp(rel_x / max(hw, 0.015), -1.0, 1.0);
    let nz = sqrt(saturate(1.0 - coord_u * coord_u));
    let ripple_slope = 0.16 * cos(t * ring_freq1 + i.seed * 6.283);
    let facet_jitter = (value_noise(vec2<f32>(coord_u * 4.0 + i.seed * 3.0, t * 9.0)) - 0.5) * 0.14;
    let n = normalize(vec3<f32>(coord_u + facet_jitter, ripple_slope, nz));

    let fresnel = pow(1.0 - nz, 2.1);
    let l = normalize(vec3<f32>(-0.54 + ic_angle * 0.85, -0.32, 0.78));
    let h = normalize(l + vec3<f32>(0.0, 0.0, 1.0));
    let spec_sharp = pow(saturate(dot(n, h)), 38.0);
    let spec_broad = pow(saturate(dot(n, h)), 10.0) * 0.24;

    let left_refract = exp(-pow((coord_u + 0.62) * 4.4, 2.0)) * (1.0 - t * 0.30) * 0.68;
    let right_refract = exp(-pow((coord_u - 0.72) * 5.2, 2.0)) * (1.0 - t * 0.35) * 0.54;
    let caustic_x = -0.14 + 0.12 * sin(t * 9.5 + i.seed * 8.3 + ic_angle * 2.5);
    let inner_caustic = exp(-pow((coord_u - caustic_x) * 5.6, 2.0)) * (1.0 - t * 0.25) * 0.42;

    let bub_uv = vec2<f32>(coord_u * 3.8 + i.seed * 7.3, t * 15.5 + i.seed * 19.1);
    let bub_cell = floor(bub_uv);
    let bub_f = fract(bub_uv) - vec2<f32>(0.5);
    let bub_rand = hash21(bub_cell + vec2<f32>(i.seed * 11.0, i.seed * 3.7));
    let bub_off = vec2<f32>(hash21(bub_cell + vec2<f32>(13.7)) - 0.5,
        hash21(bub_cell + vec2<f32>(29.3)) - 0.5) * 0.55;
    let bd = (bub_f - bub_off) * vec2<f32>(2.3, 1.05);
    let bub_radius = mix(0.16, 0.36, fract(bub_rand * 17.3));
    let bub_mask = select(0.0,
        1.0 - smoothstep(bub_radius * 0.45, bub_radius, length(bd)),
        bub_rand > 0.56);
    let core_bubble_zone = smoothstep(0.62, 0.10, abs(coord_u))
        * smoothstep(0.90, 0.12, t) * (1.0 - is_detached * 0.25);
    let bubbles = bub_mask * core_bubble_zone * 0.55;

    let frost_top = exp(-t * 4.6) * (1.0 - is_detached * 0.70);
    let micro_frost = value_noise(vec2<f32>(
        coord_u * 5.0 + i.seed * 5.0 + pc.time * 0.035,
        t * 12.0 + pc.time * 0.02,
    )) * frost_top;

    let sparkle = soft_sparkle(vec2<f32>(coord_u * 1.6, t * 4.8),
        i.seed + 7.1, 1.0, 0.28, 2.2, ic_angle * 6.0)
        * (0.4 + 0.6 * fresnel);

    var water_bead = 0.0;
    var wet_trail = 0.0;
    if (water_run > 0.01 && is_stub < 0.5 && is_detached < 0.5) {
        let d_run = t - water_run;
        water_bead = exp(-pow(d_run * 15.0, 2.0))
            * smoothstep(0.85, 0.15, abs(coord_u - 0.08 * sin(t * 7.0 + i.seed)));
        wet_trail = smoothstep(water_run + 0.03, water_run - 0.24, t)
            * smoothstep(0.0, 0.15, t)
            * select(0.0, 1.0, t <= water_run + 0.02) * 0.22;
    }

    var crack_line = 0.0;
    if (crack > 0.01) {
        let crack_curve = 0.11 + 0.028 * sin(nx * 7.5 + i.seed * 9.0);
        crack_line = exp(-pow((t - crack_curve) * 48.0, 2.0))
            * smoothstep(0.0, 0.35, 1.0 - abs(coord_u)) * crack;
    }

    let outer_contour = smoothstep(0.76, 1.0, abs(coord_u)) * 0.32;

    let clear_core = mix(vec3<f32>(0.78, 0.91, 1.0), vec3<f32>(0.52, 0.78, 0.96),
        saturate(t * 0.85 + 0.15));
    var col = clear_core;
    col = mix(col, vec3<f32>(0.95, 0.985, 1.0),
        saturate(frost_top * 0.68 + micro_frost * 0.28 + bubbles * 0.72));
    col = mix(col, vec3<f32>(0.38, 0.62, 0.84), outer_contour);

    let prism_tint = vec3<f32>(
        1.0 + 0.14 * sin(t * 14.0 + i.seed),
        1.0,
        1.0 + 0.16 * cos(t * 14.0 + i.seed),
    );

    col += vec3<f32>(0.88, 0.96, 1.0)
        * (left_refract * 0.56 + right_refract * 0.45 + inner_caustic * 0.42
            + spec_broad + wet_trail);
    col += prism_tint * (spec_sharp * 0.95 + sparkle * 0.65 + water_bead * 0.88
        + snap_bevel + crack_line * 0.92);

    if (pc.garland_enabled > 0u) {
        let vertical_fade = exp(-t * 0.65);
        if (i.light_amt > 0.01) {
            let left_mask = (smoothstep(0.25, -0.95, coord_u) * 0.75
                + fresnel * 0.55 + inner_caustic * 0.65 + bubbles * 0.35)
                * vertical_fade;
            col += i.light_col * (i.light_amt * left_mask * 0.72);
        }
        if (i.light2_amt > 0.01) {
            let right_mask = (smoothstep(-0.25, 0.95, coord_u) * 0.75
                + fresnel * 0.50 + inner_caustic * 0.45) * vertical_fade;
            col += i.light2_col * (i.light2_amt * right_mask * 0.68);
        }
    }

    let tod = mix(vec3<f32>(1.0), time_of_day_color(), 0.72);
    col = saturate3(col * tod);
    let optical_density = saturate(
        frost_top * 0.78
            + fresnel * 0.72
            + bubbles * 0.52
            + spec_sharp * 0.80
            + left_refract * 0.38
            + right_refract * 0.34
            + water_bead * 0.55
            + snap_bevel * 0.55
            + crack_line * 0.55,
    );
    let alpha = mix(0.38, 0.92, optical_density) * mask * inst_alpha * pc.opacity;
    return format_output_layered(col * alpha, alpha, pc.premultiplied);
}

struct DropVSOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
    @location(2) tint: vec3<f32>,
    @location(3) radius: f32,
};

@vertex
fn vs_drop(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> DropVSOut {
    let d = drops[iid];
    let c = QUAD_CORNER[vid];
    let sz = vec2<f32>(d.radius * 1.15, d.radius * d.stretch);
    var o: DropVSOut;
    o.pos = vec4<f32>(pixel_to_ndc(vec2<f32>(d.x, d.y) + c * sz), 0.0, 1.0);
    o.uv = c;
    o.alpha = d.alpha;
    o.tint = vec3<f32>(d.tint_r, d.tint_g, d.tint_b);
    o.radius = d.radius;
    return o;
}

@fragment
fn fs_drop(i: DropVSOut) -> @location(0) vec4<f32> {
    let p = i.uv;
    let y_norm = saturate((p.y + 1.0) * 0.5);
    let pinch = mix(2.15, 0.92, pow(y_norm, 0.65));
    let q = vec2<f32>(p.x * pinch, p.y);
    let r = length(q);

    let edge_r = 0.88;
    let aa = max(fwidth(r), 1.0 / max(i.radius, 2.0));
    let mask = 1.0 - smoothstep(edge_r - aa, edge_r + aa, r);
    if (mask <= 0.002) {
        discard;
    }

    // Spherical/teardrop surface normal for Liquid Glass refraction optics.
    let rn = saturate(r / edge_r);
    let nz = sqrt(saturate(1.0 - rn * rn));
    let n = normalize(vec3<f32>(q.x / edge_r, q.y / edge_r, max(nz, 0.08)));
    let fresnel = pow(1.0 - nz, 2.2);

    // Inverted lens shading: slightly deeper upper interior + thin dark TIR outline
    // so melting drops stay crisply legible even over pure white windows.
    let dark_outline = smoothstep(0.68, 0.94, rn) * (1.0 - smoothstep(0.95, 1.02, rn));
    let upper_lens_shade = smoothstep(0.32, -0.68, n.y) * smoothstep(0.14, 0.86, rn) * 0.44;

    // Expressive inverted lower caustic crescent (light focused at droplet belly).
    let crescent_arc = smoothstep(0.08, 0.62, n.y)
        * smoothstep(0.28, 0.74, rn)
        * (1.0 - smoothstep(0.84, 0.99, rn));
    let crescent_focus = exp(-dot(p - vec2<f32>(0.06, 0.46), p - vec2<f32>(0.06, 0.46)) * 7.5);
    let bottom_caustic = saturate(crescent_arc * 0.92 + crescent_focus * 0.58);

    // Dual specular highlights: crisp upper-left primary + softer lower-right internal bounce.
    let light_primary = normalize(vec3<f32>(-0.48, -0.58, 0.66));
    let half_primary = normalize(light_primary + vec3<f32>(0.0, 0.0, 1.0));
    let spec_pinpoint = exp(-dot(q - vec2<f32>(-0.24, -0.06), q - vec2<f32>(-0.24, -0.06)) * 30.0);
    let spec_primary = saturate(pow(saturate(dot(n, half_primary)), 72.0) * 1.10 + spec_pinpoint * 0.88);

    let light_secondary = normalize(vec3<f32>(0.42, 0.56, 0.71));
    let half_secondary = normalize(light_secondary + vec3<f32>(0.0, 0.0, 1.0));
    let spec_secondary = pow(saturate(dot(n, half_secondary)), 30.0)
        * 0.52
        * smoothstep(0.16, 0.68, rn);

    // Subtle prismatic chromatic fringe along grazing refractive rim & caustic.
    let prism_axis = n.x * 0.85 + n.y * 0.35;
    let prism_w = smoothstep(0.48, 0.92, rn) * (0.32 + 0.68 * saturate(bottom_caustic + spec_primary));
    let prism_fringe = vec3<f32>(
        saturate(prism_axis),
        0.14 * (1.0 - abs(prism_axis)),
        saturate(-prism_axis),
    ) * prism_w * 0.24;

    let tod = mix(vec3<f32>(1.0), time_of_day_color(), 0.78);
    let rim_dark = vec3<f32>(0.05, 0.11, 0.19) * tod;
    let glass_core = mix(
        vec3<f32>(0.68, 0.86, 1.0),
        vec3<f32>(0.42, 0.66, 0.88),
        upper_lens_shade,
    ) * tod;
    let caustic_col = vec3<f32>(0.94, 0.99, 1.0) * mix(vec3<f32>(1.0), tod, 0.55);

    var col = mix(glass_core, caustic_col, saturate(bottom_caustic * 0.88 + fresnel * 0.36));
    let outline_strength = dark_outline * (0.74 - bottom_caustic * 0.38);
    col = mix(col, rim_dark, saturate(outline_strength));
    col += i.tint * (0.32 + bottom_caustic * 0.52 + fresnel * 0.22);
    col += prism_fringe;
    col += vec3<f32>(1.0) * (spec_primary * 0.98 + spec_secondary * 0.65);
    col = saturate3(col);

    let body_alpha = 0.26 + dark_outline * 0.48 + upper_lens_shade * 0.18 + fresnel * 0.22;
    let light_alpha = bottom_caustic * 0.44 + spec_primary * 0.62 + spec_secondary * 0.24;
    let alpha = mask * saturate(body_alpha + light_alpha) * i.alpha * pc.opacity;
    return format_output_layered(col * alpha, alpha, pc.premultiplied);
}

struct DebrisVSOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
    @location(2) kind: f32,
    @location(3) seed: f32,
    @location(4) tint: f32,
    @location(5) rotation: f32,
    @location(6) radius: f32,
};

@vertex
fn vs_debris(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> DebrisVSOut {
    let d = debris[iid];
    let corner = QUAD_CORNER[vid];
    let c = cos(d.rotation);
    let s = sin(d.rotation);
    let rot_corner = vec2<f32>(
        corner.x * c - corner.y * s,
        corner.x * s + corner.y * c,
    );
    var o: DebrisVSOut;
    o.pos = vec4<f32>(pixel_to_ndc(vec2<f32>(d.x, d.y) + rot_corner * d.radius), 0.0, 1.0);
    o.uv = corner;
    o.alpha = d.alpha;
    o.kind = d.kind;
    o.seed = d.seed;
    o.tint = d.tint;
    o.rotation = d.rotation;
    o.radius = d.radius;
    return o;
}

@fragment
fn fs_debris(i: DebrisVSOut) -> @location(0) vec4<f32> {
    let p = i.uv;
    let aa = max(fwidth(p.x), 1.15 / max(i.radius, 2.0));
    let tod = mix(vec3<f32>(1.0), time_of_day_color(), 0.65);

    if (i.kind > 1.5) {
        let r = length(p);
        if (r > 1.0) {
            discard;
        }
        let mask = 1.0 - smoothstep(0.75 - aa, 0.92, r);
        let nz = sqrt(saturate(1.0 - r * r));
        let spec = exp(-dot(p - vec2<f32>(-0.26, -0.26), p - vec2<f32>(-0.26, -0.26)) * 16.0);
        let col = saturate3(mix(vec3<f32>(0.72, 0.90, 1.0), vec3<f32>(1.0),
            saturate(pow(1.0 - nz, 1.8) * 0.65 + spec)) * tod);
        let a = saturate(mask * (0.58 + 0.36 * spec) * i.alpha * pc.opacity);
        return format_output_layered(col * a, a, pc.premultiplied);
    }

    if (i.kind < 0.5) {
        let r0 = length(p);
        if (r0 > 1.0) {
            discard;
        }
        // Classic snow style; style_soft is kept as a hook for future uniforms.
        let style_soft = 0.0;
        let mistiness = saturate(i.tint + style_soft * 0.55);

        if (mistiness > 0.62) {
            let mist = exp(-r0 * r0 * mix(3.4, 2.4, mistiness))
                * (1.0 - smoothstep(0.32, 1.0, r0));
            if (mist <= 0.002) {
                discard;
            }
            let a_mist = saturate(mist * mix(0.56, 0.38, mistiness) * i.alpha * pc.opacity);
            let mist_col = saturate3(mix(vec3<f32>(0.98, 0.995, 1.0), vec3<f32>(0.76, 0.89, 1.0),
                r0 * 0.65) * tod);
            return format_output_layered(mist_col * a_mist, a_mist, pc.premultiplied);
        }

        let a_ang = atan2(p.y, p.x);
        let lump = 0.78 + 0.12 * sin(a_ang * 3.0 + i.seed * 9.0)
            + 0.07 * cos(a_ang * 5.0 + i.seed * 4.3);
        let rn = r0 / max(lump, 0.55);
        let soft_body = 1.0 - smoothstep(mix(0.38, 0.14, mistiness), 1.0, rn);
        let core = exp(-rn * rn * mix(4.0, 2.5, mistiness));
        let mask = saturate(soft_body * 0.62 + core * 0.50);
        let halo = (1.0 - smoothstep(0.38, 1.0, r0)) * mix(0.18, 0.10, mistiness);
        if (mask <= 0.002 && halo <= 0.002) {
            discard;
        }

        let shade = saturate((p.y + 0.6) * 0.55);
        let col = saturate3(mix(vec3<f32>(1.0), vec3<f32>(0.80, 0.90, 0.99), shade * 0.65) * tod);
        let density = mix(0.84, 0.54, mistiness);
        let main_a = saturate(mask * density * i.alpha * pc.opacity);
        let rim_a = saturate(halo * i.alpha * pc.opacity);

        let rim_col = vec3<f32>(0.48, 0.66, 0.84) * tod;
        let out_rgb = col * main_a + rim_col * rim_a * (1.0 - main_a);
        let out_a = main_a + rim_a * (1.0 - main_a);
        return format_output_layered(out_rgb, out_a, pc.premultiplied);
    }

    let aspect = mix(0.34, 0.68, fract(i.seed * 3.7));
    let skew = mix(-0.24, 0.24, fract(i.seed * 7.3));
    let q = vec2<f32>((p.x + p.y * skew) / aspect, p.y);
    let tip_pull = select(0.88, mix(1.15, 1.45, fract(i.seed * 2.1)), q.y < 0.0);
    let d = abs(q.x) * 0.80 + abs(q.y) * tip_pull - 0.86;
    let mask = 1.0 - smoothstep(-aa * 0.65, aa * 1.1, d);
    if (mask <= 0.002) {
        discard;
    }

    let edge_dist = saturate(-d * 1.4);
    let fresnel = pow(1.0 - edge_dist, 1.8);
    let facet_a = select(0.0, 1.0, q.x - q.y * 0.35 >= 0.0);
    let facet_b = select(0.0, 1.0, q.y + q.x * 0.25 >= 0.0);
    let glint = pow(abs(sin(i.rotation * 2.4 + i.seed * 5.0)), 4.0)
        * (0.40 + 0.60 * facet_a);

    let base_ice = mix(vec3<f32>(0.62, 0.85, 1.0), vec3<f32>(0.95, 0.99, 1.0),
        facet_a * 0.38 + facet_b * 0.16 + fresnel * 0.42);
    var col = saturate3(base_ice + vec3<f32>(1.0) * (glint * 0.98 + i.tint * 0.22));
    col = mix(col, vec3<f32>(0.38, 0.64, 0.88),
        smoothstep(0.68, 1.0, 1.0 - edge_dist) * 0.38);
    col = saturate3(col * tod);

    let alpha = saturate(mask * mix(0.48, 0.96, saturate(fresnel + glint))
        * i.alpha * pc.opacity);
    return format_output_layered(col * alpha, alpha, pc.premultiplied);
}
