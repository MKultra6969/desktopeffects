// Instanced rain streaks & ballistic splash droplets.
// Slim bright head with a transparent tail; no wide dark sheath, so rain reads as water
// instead of glowing rods on dark desktops.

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

    // thickness_px is the full stroke width; keep it at roughly 1-2 physical pixels.
    let half_w = max(s.thickness_px * 0.5, 0.55);
    let half_l = select(s.length_px * 0.5, max(s.thickness_px * 0.5, 0.8), s.kind == 1u);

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
        let core = 1.0 - smoothstep(0.0, 0.85, r);
        let rgb = mix(vec3<f32>(0.58, 0.72, 0.92), vec3<f32>(0.92, 0.97, 1.0), core);
        return format_rain(rgb, core * in.alpha);
    }

    let ax = abs(in.uv.x);
    let along = in.uv.y * 0.5 + 0.5; // 0 = tail, 1 = leading head
    let tail = smoothstep(0.0, 0.55, along);
    let head = 1.0 - smoothstep(0.88, 1.0, along);
    let shape = tail * head;
    let core = (1.0 - smoothstep(0.15, 0.55, ax)) * shape;
    let soft = (1.0 - smoothstep(0.55, 1.0, ax)) * shape * 0.30;
    let total_a = core + soft;
    if (total_a <= 0.002) {
        discard;
    }

    let rgb = mix(vec3<f32>(0.58, 0.72, 0.94), vec3<f32>(0.92, 0.97, 1.0), smoothstep(0.25, 0.95, along));
    return format_rain(rgb, total_a * in.alpha);
}
