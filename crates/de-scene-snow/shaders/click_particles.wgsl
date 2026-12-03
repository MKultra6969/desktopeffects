// Instanced click-burst particles (fireworks / snowflake bursts).
//
// Bindings:
//   group(0) binding(0) — uniform ClickUniforms (32 bytes):
//       screen_size: vec2<f32>  monitor size in PHYSICAL pixels
//       time: f32               seconds
//       opacity: f32            global alpha multiplier
//       premultiplied: u32      non-zero when the swapchain is PreMultiplied
//   group(0) binding(1) — storage, read: array<ClickParticle> (64 bytes each).
//       Layout matches the Rust `GpuClickParticle`:
//       pos 0, prev_pos 8, radius 16, rotation 20, alpha 24, kind 28,
//       color 32, life 44, seed 48, glow 52, tilt_cos 56, extra 60.
//
// Particle kinds:
//   0 comet streak (prev_pos -> pos), 1 eight-ray glitter, 2 flash/ring
//   (fire when extra < 0.5, hex ice otherwise), 3 six-arm snowflake
//   (shape selected by extra: <1/3 Classic, <2/3 Organic, else Geometric),
//   4 diamond dust / frost mist (extra > 0.5 = mist).
//
// Port of WinterOverlay `VS_ClickParticle` / `PS_ClickParticle`.

struct ClickUniforms {
    screen_size: vec2<f32>,
    time: f32,
    opacity: f32,
    premultiplied: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

struct ClickParticle {
    pos: vec2<f32>,
    prev_pos: vec2<f32>,
    radius: f32,
    rotation: f32,
    alpha: f32,
    kind: f32,
    color: vec3<f32>,
    life: f32,
    seed: f32,
    glow: f32,
    tilt_cos: f32,
    extra: f32,
};

@group(0) @binding(0) var<uniform> u: ClickUniforms;
@group(0) @binding(1) var<storage, read> particles: array<ClickParticle>;

const PI: f32 = 3.141592653589793;
const TAU: f32 = 6.283185307179586;

fn quad_corner(vid: u32) -> vec2<f32> {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
    );
    return corners[vid];
}

fn rot2(v: vec2<f32>, angle: f32) -> vec2<f32> {
    let c = cos(angle);
    let s = sin(angle);
    return vec2<f32>(v.x * c - v.y * s, v.x * s + v.y * c);
}

fn pixel_to_ndc(px: vec2<f32>) -> vec2<f32> {
    let ndc = (px / max(u.screen_size, vec2<f32>(1.0, 1.0))) * 2.0 - vec2<f32>(1.0, 1.0);
    return vec2<f32>(ndc.x, -ndc.y);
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

// Six-fold angular fold: local coordinates of the nearest of the six arms.
fn fold_six(p: vec2<f32>) -> vec2<f32> {
    let r = length(p);
    let angle = atan2(p.y, p.x);
    let sector = PI / 3.0;
    let a = abs(fract(angle / sector + 0.5) * sector - sector * 0.5);
    return vec2<f32>(cos(a), sin(a)) * r;
}

fn sd_snow_classic(p: vec2<f32>, var_seed: f32) -> f32 {
    let q = fold_six(p);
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

fn sd_snow_organic(p: vec2<f32>) -> f32 {
    let r = length(p);
    let angle = atan2(p.x, -p.y);
    let sector = PI / 3.0;
    let a = abs(fract(angle / sector + 0.5) * sector - sector * 0.5);
    let q = vec2<f32>(cos(a), sin(a)) * r;

    let d_hub = r - 0.158;
    let d_arm = sd_tapered_segment(q, vec2<f32>(0.0, 0.0), vec2<f32>(0.835, 0.0), 0.051, 0.030);
    let d_tine = sd_tapered_segment(q, vec2<f32>(0.490, 0.024), vec2<f32>(0.630, 0.248), 0.058, 0.024);

    var d = smin_poly(d_hub, d_arm, 0.120);
    d = smin_poly(d, d_tine, 0.145);
    return d;
}

fn sd_snow_geometric(p: vec2<f32>) -> f32 {
    let v = vec2<f32>(0.3746066, -0.9271839);
    let stroke_r = 0.075;
    let spoke_len = 0.735;
    let br_start = 0.315;
    let br_len = 0.540;
    let sub_off = 0.315;
    let sub_len = 0.305;
    let det_start = 0.298;
    let det_len = 0.752;

    var rot_cs = array<vec2<f32>, 3>(
        vec2<f32>( 1.0,  0.0),
        vec2<f32>(-0.5,  0.8660254),
        vec2<f32>(-0.5, -0.8660254),
    );

    var d = 1e6;
    for (var k = 0u; k < 3u; k = k + 1u) {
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

fn sd_snow_shape(p: vec2<f32>, shape_idx: u32, var_seed: f32) -> f32 {
    if (shape_idx == 1u) {
        return sd_snow_organic(p);
    }
    if (shape_idx == 2u) {
        return sd_snow_geometric(p);
    }
    return sd_snow_classic(p, var_seed);
}

// kinds are alpha-premultiplied; the uniform decides the swapchain encoding.
fn format_output(rgb: vec3<f32>, alpha: f32) -> vec4<f32> {
    let a = clamp(alpha, 0.0, 1.0);
    if (u.premultiplied != 0u) {
        return vec4<f32>(rgb, a);
    }
    let straight = select(vec3<f32>(0.0, 0.0, 0.0), rgb / max(a, 0.001), a > 0.001);
    return vec4<f32>(straight, a);
}

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
    @location(2) @interpolate(flat) kind: u32,
    @location(3) color: vec3<f32>,
    @location(4) life: f32,
    @location(5) seed: f32,
    @location(6) glow: f32,
    @location(7) tilt_cos: f32,
    @location(8) extra: f32,
    @location(9) half_seg: f32,
    @location(10) radius: f32,
};

@vertex
fn vs_click_particle(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> VsOut {
    let p = particles[iid];
    let c = quad_corner(vid);
    let kind = u32(p.kind + 0.5);

    var world: vec2<f32>;
    var uv: vec2<f32>;
    var half_seg = 0.0;
    var out_radius = max(p.radius, 1.25);

    if (kind == 0u) {
        let delta = p.pos - p.prev_pos;
        let seg_len = length(delta);
        var dir = vec2<f32>(1.0, 0.0);
        if (seg_len > 0.25) {
            dir = delta / seg_len;
        }
        let perp = vec2<f32>(-dir.y, dir.x);
        let mid = 0.5 * (p.pos + p.prev_pos);

        let glow_r = max(p.radius * 3.1, 3.0);
        let h_seg = min(seg_len * 0.5, 90.0);
        let extent_x = h_seg + glow_r;

        world = mid + dir * (c.x * extent_x) + perp * (c.y * glow_r);
        uv = vec2<f32>(c.x * (extent_x / glow_r), c.y);
        half_seg = h_seg / glow_r;
        out_radius = glow_r;
    } else if (kind == 3u) {
        let squash_y = mix(0.38, 1.0, abs(p.tilt_cos));
        let squashed = vec2<f32>(c.x, c.y * squash_y);
        world = p.pos + rot2(squashed, p.rotation) * out_radius;
        uv = c;
    } else {
        var pad = 1.0;
        if (kind == 2u) {
            pad = 1.18;
        }
        world = p.pos + rot2(c, p.rotation) * (out_radius * pad);
        uv = c;
        out_radius = out_radius * pad;
    }

    var out: VsOut;
    out.clip = vec4<f32>(pixel_to_ndc(world), 0.0, 1.0);
    out.uv = uv;
    out.alpha = p.alpha;
    out.kind = kind;
    out.color = p.color;
    out.life = p.life;
    out.seed = p.seed;
    out.glow = p.glow;
    out.tilt_cos = p.tilt_cos;
    out.extra = p.extra;
    out.half_seg = half_seg;
    out.radius = out_radius;
    return out;
}

@fragment
fn fs_click_particle(in: VsOut) -> @location(0) vec4<f32> {
    if (in.alpha <= 0.002) {
        discard;
    }

    // Kind 0: firework comet with incandescent head and tapered trail.
    if (in.kind == 0u) {
        let p = in.uv;
        let head_pos = vec2<f32>(in.half_seg, 0.0);
        let tail_pos = vec2<f32>(-in.half_seg, 0.0);

        let d_head = length(p - head_pos);
        var d_seg = d_head;
        if (in.half_seg > 0.01) {
            d_seg = sd_segment(p, tail_pos, head_pos);
        }
        if (d_seg > 1.0) {
            discard;
        }

        var t_along = 1.0;
        if (in.half_seg > 0.01) {
            t_along = clamp((p.x + in.half_seg) / max(2.0 * in.half_seg, 0.001), 0.0, 1.0);
        }

        let trail_w = mix(0.08, 0.29, pow(t_along, 0.65));
        let d_trail = d_seg / max(trail_w, 0.055);

        let head_core = exp(-d_head * d_head * 26.0);
        let head_halo = exp(-d_head * d_head * 4.5) * (1.0 - smoothstep(0.46, 1.0, d_head));

        let spark_grain = 0.76 + 0.24 * sin(p.x * 16.0 - u.time * 34.0 + in.seed * 6.28);
        let tail_profile = pow(t_along, 0.88) * (1.0 - smoothstep(0.58, 1.0, d_seg));
        let tail_core = exp(-d_trail * d_trail * 3.0) * tail_profile * spark_grain;
        let tail_halo = exp(-d_seg * d_seg * 5.2) * pow(t_along, 0.70)
            * (1.0 - smoothstep(0.42, 1.0, d_seg));

        let hot_mix = mix(0.86, 0.40, smoothstep(0.0, 0.68, in.life));
        let core_col = mix(
            in.color,
            vec3<f32>(1.0, 0.99, 0.94),
            clamp(head_core * hot_mix + tail_core * 0.44, 0.0, 1.0),
        );
        let halo_col = mix(in.color, vec3<f32>(1.0, 0.96, 0.86), head_core * 0.26);
        let rim_col = clamp(in.color * 0.60 + vec3<f32>(0.04, 0.02, 0.05), vec3<f32>(0.0), vec3<f32>(1.0));

        let core_a = clamp((head_core * 0.98 + tail_core * 0.86) * in.alpha * u.opacity, 0.0, 1.0);
        let halo_a = clamp(
            (head_halo * 0.50 + tail_halo * 0.40) * in.alpha * min(in.glow, 1.25) * u.opacity,
            0.0,
            1.0,
        );
        let rim_a = clamp(
            exp(-d_seg * d_seg * 11.0) * pow(t_along, 0.55) * 0.28 * in.alpha * u.opacity,
            0.0,
            1.0,
        );

        let bg_rgb = halo_col * halo_a + rim_col * rim_a * (1.0 - halo_a);
        let bg_a = halo_a + rim_a * (1.0 - halo_a);
        let out_rgb = core_col * core_a + bg_rgb * (1.0 - core_a);
        let out_a = core_a + bg_a * (1.0 - core_a);
        if (out_a <= 0.002) {
            discard;
        }
        return format_output(out_rgb, out_a);
    }

    // Kind 1: twinkling eight-ray star glitter / secondary crackle pop.
    if (in.kind == 1u) {
        let p = in.uv;
        let r = length(p);
        if (r > 1.0) {
            discard;
        }

        let edge_fade = 1.0 - smoothstep(0.65, 1.0, r);
        let core = exp(-r * r * 14.0);
        let star_h = exp(-abs(p.y) * 11.5) * exp(-abs(p.x) * 2.9);
        let star_v = exp(-abs(p.x) * 11.5) * exp(-abs(p.y) * 2.9);
        let d1 = (p.x + p.y) * 0.70710678;
        let d2 = (p.x - p.y) * 0.70710678;
        let diag = (exp(-abs(d1) * 14.5) * exp(-abs(d2) * 4.6)
            + exp(-abs(d2) * 14.5) * exp(-abs(d1) * 4.6)) * 0.52;

        let star_mask = clamp((core * 0.96 + (star_h + star_v + diag) * 0.74) * edge_fade, 0.0, 1.0);
        let halo_mask = exp(-r * r * 3.6) * edge_fade;

        let core_col = mix(in.color, vec3<f32>(1.0, 0.99, 0.95), clamp(core * 0.85 + 0.25, 0.0, 1.0));
        let halo_col = in.color;

        let core_a = clamp(star_mask * in.alpha * u.opacity, 0.0, 1.0);
        let halo_a = clamp(halo_mask * 0.48 * in.alpha * u.opacity, 0.0, 1.0);

        let out_rgb = core_col * core_a + halo_col * halo_a * (1.0 - core_a);
        let out_a = core_a + halo_a * (1.0 - core_a);
        if (out_a <= 0.002) {
            discard;
        }
        return format_output(out_rgb, out_a);
    }

    // Kind 2: click impact flash + expanding ring (fire or hex ice).
    if (in.kind == 2u) {
        let p = in.uv;
        let r = length(p);
        if (r > 1.0) {
            discard;
        }
        let ang = atan2(p.y, p.x);

        if (in.extra < 0.5) {
            let flash_life = pow(1.0 - clamp(in.life * 2.5, 0.0, 1.0), 2.0);
            let center_flash = exp(-r * r * 6.5) * flash_life * 0.68;
            let ring_w = mix(0.09, 0.032, in.life);
            let d_ring = abs(r - 0.74) / max(ring_w, 0.025);
            let ring = exp(-d_ring * d_ring * 3.4) * (1.0 - smoothstep(0.84, 1.0, r));
            let beads = pow(0.5 + 0.5 * cos(ang * 14.0 + in.seed * TAU), 6.0)
                * exp(-d_ring * d_ring * 5.0);

            let flash_col = mix(in.color, vec3<f32>(1.0, 0.98, 0.92), 0.74);
            let ring_col = mix(in.color, vec3<f32>(1.0, 0.97, 0.90), beads * 0.65);

            let f_a = clamp(center_flash * in.alpha * u.opacity, 0.0, 1.0);
            let r_a = clamp((ring * 0.24 + beads * 0.36) * in.alpha * u.opacity, 0.0, 1.0);

            let out_rgb = flash_col * f_a + ring_col * r_a * (1.0 - f_a);
            let out_a = f_a + r_a * (1.0 - f_a);
            if (out_a <= 0.002) {
                discard;
            }
            return format_output(out_rgb, out_a);
        }

        let mist_life = pow(1.0 - clamp(in.life * 2.1, 0.0, 1.0), 1.8);
        let center_mist = exp(-r * r * 5.2) * mist_life * 0.24;
        let ring_w = mix(0.075, 0.030, in.life);
        let d_ring = abs(r - 0.76) / max(ring_w, 0.022);
        let facets = 0.58 + 0.42 * pow(abs(cos(ang * 3.0)), 4.0);
        let ring = exp(-d_ring * d_ring * 3.8) * facets * (1.0 - smoothstep(0.86, 1.0, r));
        let rim_outline = exp(-d_ring * d_ring * 2.0) * 0.16 * (1.0 - smoothstep(0.84, 1.0, r));

        let frost_col = mix(vec3<f32>(0.76, 0.93, 1.0), vec3<f32>(1.0, 1.0, 1.0), facets * 0.62);
        let rim_col = vec3<f32>(0.40, 0.64, 0.88);

        let main_a = clamp((center_mist + ring * 0.34) * in.alpha * u.opacity, 0.0, 1.0);
        let rim_a = clamp(rim_outline * in.alpha * u.opacity, 0.0, 1.0);

        let out_rgb = frost_col * main_a + rim_col * rim_a * (1.0 - main_a);
        let out_a = main_a + rim_a * (1.0 - main_a);
        if (out_a <= 0.002) {
            discard;
        }
        return format_output(out_rgb, out_a);
    }

    // Kind 3: six-arm snowflake crystal with tilt squash and facet glint.
    if (in.kind == 3u) {
        let r = length(in.uv);
        if (r > 1.0) {
            discard;
        }

        let aa = max(fwidth(r), 1.05 / max(in.radius, 2.0));
        let facet_g = (abs(in.tilt_cos) - 0.56) * 11.0;
        let facet_catch = exp(-facet_g * facet_g);
        let glint_pulse = pow(0.5 + 0.5 * sin(u.time * 3.8 + in.seed * TAU), 4.0);
        let diamond_glint = facet_catch * (0.45 + 0.55 * glint_pulse);

        // extra selects the crystal archetype; seed varies the branch lengths.
        let shape_idx = u32(clamp(in.extra, 0.0, 0.999) * 3.0);
        let d = sd_snow_shape(in.uv, shape_idx, in.seed);

        let crystal = 1.0 - smoothstep(-aa * 0.65, aa * 1.25, d);
        let soft_halo = exp(-r * r * 4.8) * 0.18;
        let shape = clamp(crystal + soft_halo, 0.0, 1.0);
        let rim_shade = clamp(smoothstep(-aa * 1.5, aa * 1.5, d) * 0.68 + r * 0.32, 0.0, 1.0);
        let edge_contour = (1.0 - smoothstep(0.0, aa * 3.8, d))
            * smoothstep(-aa * 0.8, aa * 1.5, d) * 0.55;
        let shadow_shape = max(edge_contour, smoothstep(1.0, 0.20, r) * 0.24);
        let spec_boost = diamond_glint * crystal * 0.68;

        let core_col = vec3<f32>(1.0, 1.0, 1.0);
        let edge_col = vec3<f32>(0.68, 0.86, 1.0);
        let rim_shadow_col = vec3<f32>(0.30, 0.54, 0.80);

        var col = mix(core_col, edge_col, rim_shade * 0.66);
        col = clamp(col + in.color * (0.52 + 0.22 * rim_shade), vec3<f32>(0.0), vec3<f32>(1.0));
        col = clamp(col + vec3<f32>(1.0, 1.0, 1.0) * spec_boost, vec3<f32>(0.0), vec3<f32>(1.0));

        let main_a = clamp(shape * in.alpha * (0.94 + spec_boost * 0.32) * u.opacity, 0.0, 1.0);
        let rim_a = clamp(shadow_shape * in.alpha * u.opacity, 0.0, 1.0);

        let out_rgb = col * main_a + rim_shadow_col * rim_a * (1.0 - main_a);
        let out_a = main_a + rim_a * (1.0 - main_a);
        if (out_a <= 0.002) {
            discard;
        }
        return format_output(out_rgb, out_a);
    }

    // Kind 4: diamond dust sparkle or soft glacial mist puff.
    let p = in.uv;
    let r = length(p);
    if (r > 1.0) {
        discard;
    }

    if (in.extra > 0.5) {
        let puff = exp(-r * r * 3.4) * (1.0 - smoothstep(0.35, 1.0, r));
        let a = clamp(puff * in.alpha * u.opacity, 0.0, 1.0);
        if (a <= 0.002) {
            discard;
        }
        let col = mix(vec3<f32>(0.96, 0.99, 1.0), vec3<f32>(0.72, 0.88, 1.0), r * 0.65);
        return format_output(col * a, a);
    }

    let flash = pow(0.5 + 0.5 * sin(u.time * 11.0 + in.seed * 9.7), 4.0);
    let core = exp(-r * r * 11.0);
    let star_x = exp(-abs(p.y) * 13.0) * exp(-abs(p.x) * 3.4);
    let star_y = exp(-abs(p.x) * 13.0) * exp(-abs(p.y) * 3.4);
    let edge_fade = 1.0 - smoothstep(0.65, 1.0, r);
    let shape = clamp((core * 0.92 + (star_x + star_y) * (0.40 + 0.70 * flash)) * edge_fade, 0.0, 1.0);
    let rim = (1.0 - smoothstep(0.30, 1.0, r)) * 0.22;

    let col = mix(vec3<f32>(0.84, 0.95, 1.0), vec3<f32>(1.0, 1.0, 1.0), clamp(core + flash * 0.5, 0.0, 1.0));
    let rim_col = vec3<f32>(0.42, 0.64, 0.86);

    let main_a = clamp(shape * in.alpha * u.opacity, 0.0, 1.0);
    let rim_a = clamp(rim * in.alpha * u.opacity, 0.0, 1.0);
    let out_rgb = col * main_a + rim_col * rim_a * (1.0 - main_a);
    let out_a = main_a + rim_a * (1.0 - main_a);
    if (out_a <= 0.002) {
        discard;
    }
    return format_output(out_rgb, out_a);
}
