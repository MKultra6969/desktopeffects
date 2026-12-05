// GPU anti-feedback clean-backdrop filter for live screen capture streams that include our own
// overlay (e.g. KDE Plasma < 6.6 without `excludeFromCapture`, GNOME Wayland, or when the user
// keeps the overlay visible in screenshots).
//
// Pass 1 (`vs_clean`, `fs_overlay_hold`) -> `R8Unorm`:
//   Dilates the previous frame's droplet height/film field (`rain_field_tex`) and optional
//   condensation map (`condensation_tex`) and applies a ~310 ms temporal hold to bridge
//   PipeWire capture latency so recently visited droplet pixels are never re-ingested.
//
// Pass 2 (`vs_clean`, `fs_clean_backdrop`) -> `Rgba8Unorm`:
//   Copies crisp live pixels wherever `hold < 0.05`, and preserves clean pre-droplet pixels
//   underneath droplets/condensation (with clean-ring initialization on startup and gentle
//   large-scene-shift rescue if windows change underneath a stationary droplet).

struct CleanUniforms {
    texel_size: vec2<f32>,
    dt_decay: f32,
    has_rain_field: u32,
    has_condensation: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(0) @binding(0) var<uniform> u: CleanUniforms;
@group(0) @binding(1) var linear_sampler: sampler;
@group(0) @binding(2) var tex_a: texture_2d<f32>;
@group(0) @binding(3) var tex_b: texture_2d<f32>;
@group(0) @binding(4) var tex_c: texture_2d<f32>;

struct CleanVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_clean(@builtin(vertex_index) idx: u32) -> CleanVsOut {
    var out: CleanVsOut;
    let x = f32((idx & 1u) * 4u) - 1.0;
    let y = f32((idx & 2u) * 2u) - 1.0;
    out.pos = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>((x + 1.0) * 0.5, (1.0 - y) * 0.5);
    return out;
}

// Pass 1: tex_a = prev_hold_tex, tex_b = rain_field_tex, tex_c = condensation_tex
@fragment
fn fs_overlay_hold(in: CleanVsOut) -> @location(0) vec4<f32> {
    let uv = clamp(in.uv, vec2<f32>(0.0), vec2<f32>(1.0));
    let prev_hold = textureSampleLevel(tex_a, linear_sampler, uv, 0.0).r;
    let decayed = max(0.0, prev_hold - u.dt_decay);

    var mask = 0.0;
    if (u.has_rain_field != 0u) {
        // Dilate rain field by ~5-10 backdrop texels (~10-20 screen px) to cover droplet body,
        // projected caustic shadow, and 1-2 frames of sliding motion latency.
        let r1 = u.texel_size * 4.5;
        let r2 = u.texel_size * 9.0;

        let c0 = textureSampleLevel(tex_b, linear_sampler, uv, 0.0).rg;
        let c1 = textureSampleLevel(tex_b, linear_sampler, clamp(uv + vec2<f32>(r1.x, 0.0), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rg;
        let c2 = textureSampleLevel(tex_b, linear_sampler, clamp(uv - vec2<f32>(r1.x, 0.0), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rg;
        let c3 = textureSampleLevel(tex_b, linear_sampler, clamp(uv + vec2<f32>(0.0, r1.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rg;
        let c4 = textureSampleLevel(tex_b, linear_sampler, clamp(uv - vec2<f32>(0.0, r1.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rg;

        let d1 = textureSampleLevel(tex_b, linear_sampler, clamp(uv + vec2<f32>(r2.x, r2.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rg;
        let d2 = textureSampleLevel(tex_b, linear_sampler, clamp(uv + vec2<f32>(-r2.x, r2.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rg;
        let d3 = textureSampleLevel(tex_b, linear_sampler, clamp(uv + vec2<f32>(r2.x, -r2.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rg;
        let d4 = textureSampleLevel(tex_b, linear_sampler, clamp(uv + vec2<f32>(-r2.x, -r2.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rg;

        let max_drop = max(
            max(max(c0.r, c1.r), max(c2.r, c3.r)),
            max(max(c4.r, d1.r), max(max(d2.r, d3.r), d4.r)),
        );
        let max_film = max(
            max(max(c0.g, c1.g), max(c2.g, c3.g)),
            max(c4.g, max(max(d1.g, d2.g), max(d3.g, d4.g))),
        );
        if (max_drop > 0.14 || max_film > 0.035) {
            mask = 1.0;
        }
    }

    if (u.has_condensation != 0u) {
        let fog = textureSampleLevel(tex_c, linear_sampler, uv, 0.0).r;
        if (fog > 0.10) {
            mask = 1.0;
        }
    }

    return vec4<f32>(max(mask, decayed), 0.0, 0.0, 1.0);
}

// Pass 2: tex_a = raw_live_tex, tex_b = prev_clean_tex, tex_c = hold_tex
@fragment
fn fs_clean_backdrop(in: CleanVsOut) -> @location(0) vec4<f32> {
    let uv = clamp(in.uv, vec2<f32>(0.0), vec2<f32>(1.0));
    let raw = textureSampleLevel(tex_a, linear_sampler, uv, 0.0).rgb;
    let prev = textureSampleLevel(tex_b, linear_sampler, uv, 0.0);
    let hold = textureSampleLevel(tex_c, linear_sampler, uv, 0.0).r;

    if (hold < 0.05) {
        return vec4<f32>(raw, 1.0);
    }

    // Pixel is currently covered by a droplet/condensation (or within PipeWire capture latency).
    // Sample clean surrounding pixels in two rings for startup fill and large scene-shift rescue.
    var ring_sum = vec3<f32>(0.0);
    var ring_w = 0.0;

    let dirs = array<vec2<f32>, 8>(
        vec2<f32>( 1.0,  0.0),
        vec2<f32>(-1.0,  0.0),
        vec2<f32>( 0.0,  1.0),
        vec2<f32>( 0.0, -1.0),
        vec2<f32>( 0.7071,  0.7071),
        vec2<f32>(-0.7071,  0.7071),
        vec2<f32>( 0.7071, -0.7071),
        vec2<f32>(-0.7071, -0.7071),
    );

    for (var i: u32 = 0u; i < 8u; i = i + 1u) {
        let uv1 = clamp(uv + dirs[i] * u.texel_size * 16.0, vec2<f32>(0.002), vec2<f32>(0.998));
        let h1 = textureSampleLevel(tex_c, linear_sampler, uv1, 0.0).r;
        if (h1 < 0.05) {
            ring_sum += textureSampleLevel(tex_a, linear_sampler, uv1, 0.0).rgb;
            ring_w += 1.0;
        } else {
            let uv2 = clamp(uv + dirs[i] * u.texel_size * 32.0, vec2<f32>(0.002), vec2<f32>(0.998));
            let h2 = textureSampleLevel(tex_c, linear_sampler, uv2, 0.0).r;
            if (h2 < 0.05) {
                ring_sum += textureSampleLevel(tex_a, linear_sampler, uv2, 0.0).rgb * 0.75;
                ring_w += 0.75;
            }
        }
    }

    let has_ring = ring_w > 0.01;
    let ring_col = select(raw, ring_sum / max(ring_w, 0.001), has_ring);

    if (prev.a < 0.25) {
        if (has_ring) {
            return vec4<f32>(ring_col, 0.85);
        }
        return vec4<f32>(raw, 0.0);
    }

    var out_col = prev.rgb;
    if (has_ring) {
        // Gently adapt if the underlying window changed drastically (e.g. dark terminal -> white browser).
        let diff = length(ring_col - prev.rgb);
        let rescue = smoothstep(0.32, 0.75, diff) * 0.14;
        out_col = mix(prev.rgb, ring_col, rescue);
    }
    return vec4<f32>(out_col, 1.0);
}
