// Instanced snowball, burst-dust, and impact-splat pass.
//
// Wave 2 hook: garland lighting needs `garland_bulbs` data, which is not part of
// `SnowballUniforms`/the snowball bind group yet. When the garland buffer is
// available, add a fragment storage binding and tint the ball/splat with the
// nearest bulb colour here (keep 32-byte `SnowballSprite` untouched).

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
    rotation: f32,
    stretch: f32,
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

fn rotate2(p: vec2<f32>, angle: f32) -> vec2<f32> {
    let c = cos(angle);
    let s = sin(angle);
    return vec2<f32>(p.x * c - p.y * s, p.x * s + p.y * c);
}

struct SnowballVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
    @location(2) seed: f32,
    @location(3) size_px: f32,
    @location(4) @interpolate(flat) kind: u32,
    @location(5) stretch: f32,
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
    // Speed stretch along local X; keep area roughly constant so it reads as
    // motion blur rather than a bigger ball.
    let stretch = clamp(s.stretch, 1.0, 1.65);
    let local = vec2<f32>(corner.x * stretch, corner.y / sqrt(stretch));
    let spin = select(vec2<f32>(0.0, 0.0), rotate2(local, s.rotation), s.kind == KIND_BALL);
    let world = s.pos + spin * s.size;
    let ndc_x = (world.x / max(u.screen_size.x, 1.0)) * 2.0 - 1.0;
    let ndc_y = 1.0 - (world.y / max(u.screen_size.y, 1.0)) * 2.0;

    var out: SnowballVsOut;
    out.pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.uv = corner;
    out.alpha = s.alpha;
    out.seed = s.seed;
    out.size_px = s.size;
    out.kind = s.kind;
    out.stretch = stretch;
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
        // Irregular powder splash instead of a perfect ellipse.
        let ang = atan2(in.uv.y, in.uv.x);
        let lobes = 0.86 + 0.08 * sin(ang * 7.0 + in.seed * 12.0)
            + 0.05 * sin(ang * 13.0 - in.seed * 7.0);
        let flat = vec2<f32>(in.uv.x, in.uv.y * 1.9);
        let rr = length(flat) / lobes;
        if (rr > 1.0) {
            discard;
        }
        let a = (1.0 - smoothstep(0.55, 1.0, rr)) * in.alpha;
        return format_output(vec3<f32>(0.97, 0.99, 1.0), a);
    }

    // Snowball: torn fluffy silhouette, volumetric top-left light, denser
    // crystalline grit near the shaded limb.
    let ang = atan2(in.uv.y, in.uv.x);
    let jag = 0.93
        + 0.040 * sin(ang * 7.0 + in.seed * 6.2831)
        + 0.028 * sin(ang * 11.0 - in.seed * 4.1)
        + 0.018 * sin(ang * 17.0 + in.seed * 9.7);
    let aa = 2.2 / max(in.size_px, 1.0);
    let edge = smoothstep(aa, -aa, r - jag);

    let fine = hash12(floor((in.uv + 1.0) * 22.0) + vec2<f32>(in.seed * 53.0, 0.0));
    let coarse = hash12(floor((in.uv + 1.0) * 9.0) + vec2<f32>(in.seed * 17.0, 3.0));
    let grit = smoothstep(0.84, 0.99, fine * 0.6 + coarse * 0.4)
        * smoothstep(0.96, 0.5, r);

    let shade = clamp(0.56 - in.uv.y * 0.36 - in.uv.x * 0.22, 0.0, 1.0);
    let core = mix(vec3<f32>(0.70, 0.80, 0.92), vec3<f32>(1.0, 1.0, 1.0), shade);
    // Thin cool rim and a cool-blue inner shadow at the lower-right limb.
    let rim = smoothstep(0.72, 1.0, r) * 0.22;
    let limb = smoothstep(0.35, 1.0, dot(normalize(in.uv + vec2<f32>(0.001)), normalize(vec2<f32>(0.6, 0.8))))
        * 0.16;
    var color = mix(core, vec3<f32>(0.55, 0.72, 0.88), rim + limb);
    let facet = pow(max(0.0, abs(dot(in.uv, vec2<f32>(0.62, -0.78))) - 0.28), 1.5)
        * smoothstep(0.9, 0.2, r);
    color = color + vec3<f32>(0.10, 0.12, 0.14) * facet * (0.4 + 0.6 * coarse);
    return format_output(color * (1.0 - grit * 0.14), edge * in.alpha * (1.0 - grit * 0.20));
}
