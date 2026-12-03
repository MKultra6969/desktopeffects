// Instanced falling rain streaks, ballistic splashes, heavy falling drops, and edge impact crowns.
//
// `kind` values in `GpuRainStreak`:
//   0 = falling rain streak (thin asymmetric refractive dark flank + bright core + swollen head)
//   1 = ballistic splash droplet (elongated along velocity vector with specular highlight)
//   2 = detached heavy falling drop (teardrop/pear silhouette with Fresnel rim & highlight)
//   3 = impact crown on window top edge or screen floor (expanding oval half-ring)

struct RainUniforms {
    screen_size: vec2<f32>,
    premultiplied: u32,
    time_of_day_tint: f32,
    time_of_day_hour: f32,
    scale_factor: f32,
    _pad: vec2<f32>,
};

struct GpuRainStreak {
    pos: vec2<f32>,
    vel: vec2<f32>,
    length_px: f32,
    thickness_px: f32,
    alpha: f32,
    kind: u32,
};

@group(0) @binding(0) var<uniform> u: RainUniforms;
@group(0) @binding(1) var<storage, read> streaks: array<GpuRainStreak>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
    @location(2) @interpolate(flat) kind: u32,
    @location(3) aux: f32,
};

@vertex
fn vs_rain(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
    );

    let s = streaks[iid];
    let c = corners[vid];
    let dpr = max(u.scale_factor, 0.25);

    var world_px = s.pos;
    var aux = 0.0;

    if (s.kind == 3u) {
        // Screen-aligned expanding oval half-ring anchored on the impact surface.
        let progress = clamp(s.vel.x, 0.0, 1.0);
        let expand = 0.30 + 0.70 * sqrt(progress);
        let rise = 0.45 + 0.55 * sin(progress * 2.55);
        let half_w = max(s.thickness_px * 0.5 * expand, 2.5 * dpr);
        let half_h = max(s.length_px * 0.5 * rise, 1.8 * dpr);
        world_px = s.pos + vec2<f32>(c.x * half_w, (c.y - 1.0) * half_h);
        aux = progress;
    } else {
        let vlen = length(s.vel);
        let fallback_dir = select(vec2<f32>(0.0, 1.0), vec2<f32>(0.0, -1.0), s.kind == 1u);
        let dir = select(fallback_dir, s.vel / vlen, vlen > 1.0);
        let perp = vec2<f32>(-dir.y, dir.x);

        var half_w = max(s.thickness_px * 0.95, 1.25 * dpr);
        var half_l = max(s.length_px * 0.5, 4.0 * dpr);

        if (s.kind == 1u) {
            half_w = max(s.thickness_px * 0.55, 0.9 * dpr);
            half_l = max(s.length_px * 0.5, half_w * 1.15);
            aux = clamp(vlen / (320.0 * dpr), 0.0, 1.0);
        } else if (s.kind == 2u) {
            half_w = max(s.thickness_px * 0.55, 1.8 * dpr);
            half_l = max(s.length_px * 0.55, half_w * 1.35);
            aux = clamp(vlen / (850.0 * dpr), 0.0, 1.0);
        }

        world_px = s.pos + perp * (c.x * half_w) + dir * (c.y * half_l);
    }

    let ndc_x = (world_px.x / max(u.screen_size.x, 1.0)) * 2.0 - 1.0;
    let ndc_y = 1.0 - (world_px.y / max(u.screen_size.y, 1.0)) * 2.0;

    var out: VsOut;
    out.pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.uv = c;
    out.alpha = s.alpha;
    out.kind = s.kind;
    out.aux = aux;
    return out;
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
    return mix(vec3<f32>(1.0, 1.0, 1.0), tint, clamp(u.time_of_day_tint * 0.65, 0.0, 1.0));
}

fn format_output_raw(rgb: vec3<f32>, alpha: f32) -> vec4<f32> {
    let a = clamp(alpha, 0.0, 1.0);
    if (u.premultiplied != 0u) {
        return vec4<f32>(rgb * a, a);
    }
    return vec4<f32>(rgb, a);
}

@fragment
fn fs_rain(in: VsOut) -> @location(0) vec4<f32> {
    let tod = time_of_day_color();

    // Kind 3: short expanding oval half-ring impact crown on window/floor edge.
    if (in.kind == 3u) {
        let cx = in.uv.x;
        let cy = (1.0 - in.uv.y) * 0.5;
        let rad = length(vec2<f32>(cx, cy));
        if (rad > 1.0 || cy <= 0.0) {
            discard;
        }
        let ring_r = mix(0.42, 0.88, in.aux);
        let ring_w = mix(0.22, 0.10, in.aux);
        let ring = exp(-pow((rad - ring_r) / max(ring_w, 0.04), 2.0));
        let angle = atan2(cy, cx);
        let spikes = 0.78 + 0.22 * sin(angle * 7.0);
        let above_edge = smoothstep(0.0, 0.12, cy);
        let inside = 1.0 - smoothstep(0.90, 1.0, rad);
        let crown_a = ring * spikes * above_edge * inside * in.alpha;
        if (crown_a <= 0.002) {
            discard;
        }
        let rgb = mix(vec3<f32>(0.68, 0.84, 1.0), vec3<f32>(0.98, 0.995, 1.0), ring) * tod;
        return format_output_raw(rgb, crown_a);
    }

    // Kind 2: detached heavy FallingDrop (pear/teardrop silhouette with Fresnel rim & highlight).
    if (in.kind == 2u) {
        let t = clamp(in.uv.y * 0.5 + 0.5, 0.0, 1.0);
        let neck = mix(2.25, 0.88, smoothstep(0.0, 0.82, t));
        let p = vec2<f32>(in.uv.x * neck, (in.uv.y - 0.12) / 0.88);
        let r = length(p);
        if (r >= 1.0) {
            discard;
        }

        let z = sqrt(max(1.0 - r * r, 0.0));
        let n = normalize(vec3<f32>(p.x, p.y, z * 1.15));
        let fresnel = pow(1.0 - max(n.z, 0.0), 2.4);
        let edge_aa = 1.0 - smoothstep(0.86, 1.0, r);
        let dark_rim = smoothstep(0.58, 0.94, r);

        let light_dir = normalize(vec3<f32>(-0.45, -0.55, 0.70));
        let half_v = normalize(light_dir + vec3<f32>(0.0, 0.0, 1.0));
        let spec = pow(max(dot(n, half_v), 0.0), 64.0);
        let crescent = smoothstep(0.10, 0.65, n.y) * smoothstep(0.25, 0.85, r);

        let light_w = clamp(crescent * 0.85 + fresnel * 0.62 + spec * 1.40, 0.0, 1.0);
        var rgb = mix(vec3<f32>(0.06, 0.11, 0.19), vec3<f32>(0.78, 0.90, 1.0), light_w);
        rgb = mix(rgb, vec3<f32>(1.0, 1.0, 1.0), clamp(spec * 1.25 + crescent * 0.30, 0.0, 1.0)) * tod;

        let alpha = clamp(
            (0.18 + dark_rim * 0.28 + fresnel * 0.32 + crescent * 0.35 + spec * 0.75)
                * edge_aa
                * in.alpha,
            0.0,
            0.95,
        );
        if (alpha <= 0.002) {
            discard;
        }
        return format_output_raw(rgb, alpha);
    }

    // Kind 1: ballistic splash droplet elongated along velocity vector with bright specular highlight.
    if (in.kind == 1u) {
        let along = in.uv.y * 0.5 + 0.5;
        let width_scale = mix(1.45, 0.88, smoothstep(0.0, 0.85, along));
        let p = vec2<f32>(in.uv.x * width_scale, in.uv.y);
        let r = length(p);
        if (r > 1.0) {
            discard;
        }
        let body = 1.0 - smoothstep(0.22, 1.0, r);
        let spec_d = length((in.uv - vec2<f32>(-0.14, 0.24)) * vec2<f32>(2.4, 1.8));
        let spec = exp(-spec_d * spec_d * 2.6);
        let rim = smoothstep(0.56, 0.92, r) * (1.0 - smoothstep(0.92, 1.0, r));

        let bright = mix(
            vec3<f32>(0.58, 0.74, 0.95),
            vec3<f32>(0.97, 0.99, 1.0),
            clamp(body * 0.62 + spec * 0.90, 0.0, 1.0),
        ) * tod;
        let rgb = mix(bright, vec3<f32>(0.07, 0.13, 0.22) * tod, rim * 0.32);
        let alpha = clamp((body * 0.84 + spec * 0.42 + rim * 0.12) * in.alpha, 0.0, 1.0);
        if (alpha <= 0.002) {
            discard;
        }
        return format_output_raw(rgb, alpha);
    }

    // Kind 0: falling rain streak — thin asymmetric dark refractive flank (alpha <= 0.14 for light
    // window readability without muddy rods on black) + bright thin core + swollen bright head droplet.
    let along = in.uv.y * 0.5 + 0.5; // 0 = trailing tail, 1 = leading head
    let tail = smoothstep(0.0, 0.52, along);
    let head_cap = 1.0 - smoothstep(0.93, 1.0, along);
    let longitudinal = tail * head_cap;

    let head_t = (along - 0.88) / 0.08;
    let head_bulb = exp(-head_t * head_t * 1.45); // peaks in 0.80..0.96
    let core_radius = mix(0.28, 0.50, head_bulb);

    let core_dist = abs(in.uv.x - 0.08);
    let core = (1.0 - smoothstep(core_radius * 0.35, core_radius, core_dist)) * longitudinal;
    let soft_halo = (1.0 - smoothstep(core_radius, core_radius + 0.34, core_dist)) * longitudinal * 0.22;
    let bright_a = clamp((core * (0.88 + 0.45 * head_bulb) + soft_halo) * in.alpha, 0.0, 1.0);

    // Thin asymmetric dark refractive flank on the -x side, strictly capped at <= 0.14 alpha.
    let flank_dist = abs(in.uv.x + 0.32);
    let flank_mask = (1.0 - smoothstep(0.04, 0.30, flank_dist)) * smoothstep(0.18, 0.72, along) * head_cap;
    let dark_a = min(flank_mask * (0.12 + 0.04 * head_bulb) * clamp(in.alpha * 3.0, 0.25, 1.0), 0.14);

    let out_a = bright_a + dark_a * (1.0 - bright_a);
    if (out_a <= 0.002) {
        discard;
    }

    let bright_rgb = mix(
        vec3<f32>(0.62, 0.77, 0.96),
        vec3<f32>(0.96, 0.99, 1.0),
        clamp(smoothstep(0.25, 0.92, along) + head_bulb * 0.40, 0.0, 1.0),
    ) * tod;
    let dark_rgb = vec3<f32>(0.05, 0.09, 0.16) * tod;
    let out_rgb = (bright_rgb * bright_a + dark_rgb * dark_a * (1.0 - bright_a)) / max(out_a, 0.0001);

    return format_output_raw(out_rgb, out_a);
}
