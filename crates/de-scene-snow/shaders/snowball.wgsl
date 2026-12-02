// Instanced snowball, burst-dust, and impact-splat pass.

struct SnowballUniforms {
    screen_size: vec2<f32>,
    sprite_count: u32,
    premultiplied: u32,
};

struct SnowballSprite {
    pos: vec2<f32>,
    size: f32,
    alpha: f32,
    kind: u32,
    seed: f32,
    _pad: vec2<f32>,
};

const KIND_BALL: u32 = 0u;
const KIND_DUST: u32 = 1u;
const KIND_SPLAT: u32 = 2u;

@group(0) @binding(0) var<uniform> u: SnowballUniforms;
@group(0) @binding(1) var<storage, read> sprites: array<SnowballSprite>;

fn hash12(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(127.1, 311.7))) * 43758.5453123);
}

fn format_output(rgb: vec3<f32>, alpha: f32) -> vec4<f32> {
    let a = clamp(alpha, 0.0, 1.0);
    if (u.premultiplied != 0u) {
        return vec4<f32>(rgb * a, a);
    }
    return vec4<f32>(rgb, a);
}

struct SnowballVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
    @location(2) seed: f32,
    @location(3) size_px: f32,
    @location(4) @interpolate(flat) kind: u32,
};

@vertex
fn vs_snowball(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> SnowballVsOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
    );

    let s = sprites[iid];
    let corner = corners[vid];
    let world = s.pos + corner * s.size;
    let ndc_x = (world.x / max(u.screen_size.x, 1.0)) * 2.0 - 1.0;
    let ndc_y = 1.0 - (world.y / max(u.screen_size.y, 1.0)) * 2.0;

    var out: SnowballVsOut;
    out.pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.uv = corner;
    out.alpha = s.alpha;
    out.seed = s.seed;
    out.size_px = s.size;
    out.kind = s.kind;
    return out;
}

@fragment
fn fs_snowball(in: SnowballVsOut) -> @location(0) vec4<f32> {
    if (in.alpha <= 0.002) {
        discard;
    }

    let r = length(in.uv);
    if (r > 1.08) {
        discard;
    }

    if (in.kind == KIND_DUST) {
        let a = exp(-r * r * 3.6) * in.alpha * 0.7;
        return format_output(vec3<f32>(0.95, 0.98, 1.0), a);
    }

    if (in.kind == KIND_SPLAT) {
        let flat = vec2<f32>(in.uv.x, in.uv.y * 1.9);
        let rr = length(flat);
        if (rr > 1.0) {
            discard;
        }
        let a = (1.0 - smoothstep(0.55, 1.0, rr)) * in.alpha;
        return format_output(vec3<f32>(0.97, 0.99, 1.0), a);
    }

    // Snowball: jagged silhouette, top-left light, sparse grit.
    let ang = atan2(in.uv.y, in.uv.x);
    let jag = 0.93
        + 0.04 * sin(ang * 7.0 + in.seed * 6.2831)
        + 0.025 * sin(ang * 13.0 - in.seed * 4.1);
    let aa = 2.2 / max(in.size_px, 1.0);
    let edge = smoothstep(aa, -aa, r - jag);

    let grit_cell = floor((in.uv + 1.0) * 13.0);
    let grit = step(0.88, hash12(grit_cell + vec2<f32>(in.seed * 37.0, 0.0)))
        * smoothstep(0.95, 0.55, r);

    let shade = clamp(0.52 - in.uv.y * 0.34 - in.uv.x * 0.20, 0.0, 1.0);
    let color = mix(vec3<f32>(0.72, 0.81, 0.92), vec3<f32>(1.0, 1.0, 1.0), shade);
    return format_output(color * (1.0 - grit * 0.16), edge * in.alpha * (1.0 - grit * 0.22));
}
