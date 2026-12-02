// Wet-glass window water rendering (stylized, deliberately no background refraction):
// Pass A (`vs_blob`, `fs_field`): accumulates metaball scalar field (`r`), film trail wetness (`g`)
// and per-blob coverage (`b`) into an offscreen Rgba16Float texture (with additive blending).
// Pass B (`vs_glass_fs`, `fs_glass`): computes surface normal from field gradients, a dark outer
// rim, a light lower crescent, a small specular highlight and a soft drop shadow.

struct GlassUniforms {
    screen_size: vec2<f32>,
    texel_size: vec2<f32>,
    premultiplied: u32,
    opacity: f32,
    _pad0: u32,
    _pad1: u32,
};

struct GpuGlassBlob {
    pos: vec2<f32>,
    radius_px: f32,
    stretch_y: f32,
    strength: f32,
    kind: u32, // 0 = drop/bead/spray, 1 = hanging pear, 2 = wet film
    angle: f32,
    alpha: f32,
};

@group(0) @binding(0) var<uniform> u: GlassUniforms;
@group(0) @binding(1) var<storage, read> blobs: array<GpuGlassBlob>;
@group(0) @binding(2) var field_tex: texture_2d<f32>;
@group(0) @binding(3) var field_sampler: sampler;

struct BlobVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) kind: u32,
    @location(2) alpha: f32,
    @location(3) strength: f32,
};

@vertex
fn vs_blob(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> BlobVsOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
    );

    let b = blobs[iid];
    let c = corners[vid];
    let pad = 2.0;
    let rx = max(b.radius_px * pad, 3.0);
    let ry = max(b.radius_px * b.stretch_y * pad, 3.0);

    let ca = cos(b.angle);
    let sa = sin(b.angle);
    let local = vec2<f32>(c.x * rx, c.y * ry);
    let rot = vec2<f32>(local.x * ca - local.y * sa, local.x * sa + local.y * ca);
    let world_px = b.pos + rot;

    let ndc_x = (world_px.x / max(u.screen_size.x, 1.0)) * 2.0 - 1.0;
    let ndc_y = 1.0 - (world_px.y / max(u.screen_size.y, 1.0)) * 2.0;

    var out: BlobVsOut;
    out.pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.uv = c * pad;
    out.kind = b.kind;
    out.alpha = b.alpha;
    out.strength = b.strength;
    return out;
}

@fragment
fn fs_field(in: BlobVsOut) -> @location(0) vec4<f32> {
    var p = in.uv;
    if (in.kind == 1u) {
        // Pear-shaped hanging drop (narrower neck at top, plumper bottom)
        let neck = mix(1.45, 0.85, clamp(p.y * 0.5 + 0.5, 0.0, 1.0));
        p.x = p.x * neck;
    }

    let r2 = dot(p, p);
    if (r2 >= 4.0) {
        discard;
    }
    let falloff = max(0.0, 1.0 - r2 / 2.25);
    let coverage = falloff * falloff;
    let metaball = coverage * in.strength;

    if (in.kind == 2u) {
        return vec4<f32>(0.0, metaball * 0.35, 0.0, 0.0);
    }
    return vec4<f32>(metaball * 1.15, 0.0, coverage * in.alpha, 0.0);
}

struct FullVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_glass_fs(@builtin(vertex_index) idx: u32) -> FullVsOut {
    var out: FullVsOut;
    let x = f32((idx & 1u) * 4u) - 1.0;
    let y = f32((idx & 2u) * 2u) - 1.0;
    out.pos = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>((x + 1.0) * 0.5, (1.0 - y) * 0.5);
    return out;
}

fn format_glass(rgb: vec3<f32>, alpha: f32) -> vec4<f32> {
    let a = clamp(alpha, 0.0, 1.0);
    if (u.premultiplied != 0u) {
        return vec4<f32>(rgb * a, a);
    }
    return vec4<f32>(rgb, a);
}

@fragment
fn fs_glass(in: FullVsOut) -> @location(0) vec4<f32> {
    let center = textureSample(field_tex, field_sampler, in.uv);
    let f_c = center.r;
    let film = center.g;
    let coverage = clamp(center.b, 0.0, 1.0);

    let step_uv = u.texel_size * 1.25;
    let f_l = textureSample(field_tex, field_sampler, in.uv - vec2<f32>(step_uv.x, 0.0)).r;
    let f_r = textureSample(field_tex, field_sampler, in.uv + vec2<f32>(step_uv.x, 0.0)).r;
    let f_u = textureSample(field_tex, field_sampler, in.uv - vec2<f32>(0.0, step_uv.y)).r;
    let f_d = textureSample(field_tex, field_sampler, in.uv + vec2<f32>(0.0, step_uv.y)).r;
    let shadow = textureSample(field_tex, field_sampler, in.uv - vec2<f32>(0.0, step_uv.y * 2.2));
    let f_shadow = shadow.r;
    let c_shadow = clamp(shadow.b, 0.0, 1.0);

    let thresh = 0.30;
    if (f_c <= thresh) {
        // Soft directional shadow below drops + visible wet-film sheen.
        let under_shadow = smoothstep(thresh, thresh + 0.65, f_shadow) * 0.20 * c_shadow;
        let film_alpha = smoothstep(0.0, 0.015, film) * clamp(film, 0.0, 1.0) * 0.40;
        if (under_shadow > film_alpha) {
            return format_glass(vec3<f32>(0.03, 0.05, 0.09), under_shadow * u.opacity);
        }
        if (film_alpha > 0.006) {
            return format_glass(vec3<f32>(0.78, 0.90, 1.0), film_alpha * u.opacity);
        }
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let grad = vec2<f32>(f_l - f_r, f_u - f_d) * 2.6;
    let n = normalize(vec3<f32>(grad.x, grad.y, 1.05));
    let dome = clamp((f_c - thresh) / 0.80, 0.0, 1.0);

    let light_dir = normalize(vec3<f32>(-0.48, -0.64, 0.60));
    let view_dir = vec3<f32>(0.0, 0.0, 1.0);
    let half_vec = normalize(light_dir + view_dir);

    let edge_zone = 1.0 - smoothstep(0.15, 0.72, dome);
    let spec = pow(max(dot(n, half_vec), 0.0), 120.0);
    let fresnel = pow(1.0 - max(n.z, 0.0), 2.2) * edge_zone;
    // n.y > 0 is the lower half of the droplet (uv.y grows downward).
    let crescent = smoothstep(0.05, 0.52, n.y) * edge_zone;
    // Dark outer rim keeps the droplet readable on white windows.
    let dark_rim = 1.0 - smoothstep(0.0, 0.32, dome);
    let edge_aa = smoothstep(thresh, thresh + 0.07, f_c);

    let rim_tint = vec3<f32>(0.03, 0.06, 0.10);
    let glass_tint = vec3<f32>(0.80, 0.90, 1.0);
    let highlight = vec3<f32>(1.0, 1.0, 1.0);

    let light_w = clamp(crescent * 0.90 + fresnel * 0.70 + spec * 1.60, 0.0, 1.0);
    var rgb = mix(rim_tint, glass_tint, light_w);
    rgb = mix(rgb, highlight, clamp(spec * 1.30 + crescent * 0.35, 0.0, 1.0));

    let body = 0.10 + dark_rim * 0.22 + fresnel * 0.12;
    let glint = crescent * 0.34 + spec * 0.80;
    let alpha = clamp(body + glint, 0.0, 0.95) * coverage * edge_aa * u.opacity;

    return format_glass(rgb, alpha);
}
