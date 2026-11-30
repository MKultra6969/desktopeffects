// Instanced rain streaks & ballistic splash droplets.
// Uses two-layer dark sheath + bright core shading so rain stays readable on both
// white documents and dark terminals.

struct RainUniforms {
    screen_size: vec2<f32>,
    premultiplied: u32,
    _pad0: u32,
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

    let vlen = length(s.vel);
    let dir = select(vec2<f32>(0.0, 1.0), s.vel / vlen, vlen > 1.0);
    let perp = vec2<f32>(-dir.y, dir.x);

    let half_w = max(s.thickness_px * 1.65, 1.6);
    let half_l = select(s.length_px * 0.5, max(s.thickness_px * 1.65, 2.0), s.kind == 1u);

    let world_px = s.pos + perp * (c.x * half_w) + dir * (c.y * half_l);
    let ndc_x = (world_px.x / max(u.screen_size.x, 1.0)) * 2.0 - 1.0;
    let ndc_y = 1.0 - (world_px.y / max(u.screen_size.y, 1.0)) * 2.0;

    var out: VsOut;
    out.pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.uv = c;
    out.alpha = s.alpha;
    out.kind = s.kind;
    return out;
}

fn format_rain(rgb: vec3<f32>, alpha: f32) -> vec4<f32> {
    let a = clamp(alpha, 0.0, 1.0);
    if (u.premultiplied != 0u) {
        return vec4<f32>(rgb * a, a);
    }
    return vec4<f32>(rgb, a);
}

@fragment
fn fs_rain(in: VsOut) -> @location(0) vec4<f32> {
    if (in.kind == 1u) {
        let r = length(in.uv);
        if (r > 1.0) {
            discard;
        }
        let sheath = smoothstep(1.0, 0.45, r) * 0.35;
        let core = smoothstep(0.65, 0.0, r);
        let rgb = mix(vec3<f32>(0.12, 0.16, 0.22), vec3<f32>(0.88, 0.94, 1.0), core);
        return format_rain(rgb, max(sheath, core * 0.82) * in.alpha);
    }

    // Two-layer sheath + head-brightened core along streak
    let ax = abs(in.uv.x);
    let along = in.uv.y * 0.5 + 0.5; // 0 = tail, 1 = leading head
    let tip_fade = smoothstep(0.0, 0.35, along) * smoothstep(1.0, 0.86, along);
    if (tip_fade <= 0.002) {
        discard;
    }

    let sheath = smoothstep(1.0, 0.38, ax) * tip_fade * 0.32;
    let core_w = mix(0.28, 0.55, along);
    let core = smoothstep(core_w, 0.0, ax) * tip_fade * mix(0.35, 1.0, along);

    let sheath_col = vec3<f32>(0.10, 0.14, 0.20);
    let core_col = vec3<f32>(0.86, 0.93, 1.0);
    let total_a = clamp(sheath + core * 0.78, 0.0, 1.0);
    let rgb = mix(sheath_col, core_col, clamp(core / max(total_a, 0.01), 0.0, 1.0));
    return format_rain(rgb, total_a * in.alpha);
}
