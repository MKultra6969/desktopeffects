// Dual-Kawase blur pyramid shader (SIGGRAPH 2015 "Bandwidth-Efficient Rendering"):
// - `vs_fullscreen`: 3-vertex fullscreen triangle.
// - `fs_kawase_down`: 5-tap energy-preserving downsample pass.
// - `fs_kawase_up`: 8-tap energy-preserving upsample pass.

struct KawaseUniforms {
    texel_size: vec2<f32>,
    offset: f32,
    _pad: f32,
};

@group(0) @binding(0) var<uniform> u: KawaseUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var linear_sampler: sampler;

struct FullVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) idx: u32) -> FullVsOut {
    var out: FullVsOut;
    let x = f32((idx & 1u) * 4u) - 1.0;
    let y = f32((idx & 2u) * 2u) - 1.0;
    out.pos = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>((x + 1.0) * 0.5, (1.0 - y) * 0.5);
    return out;
}

@fragment
fn fs_kawase_down(in: FullVsOut) -> @location(0) vec4<f32> {
    let off = u.texel_size * u.offset;
    var sum = textureSample(src_tex, linear_sampler, in.uv) * 4.0;
    sum += textureSample(src_tex, linear_sampler, in.uv + vec2<f32>(-off.x, -off.y));
    sum += textureSample(src_tex, linear_sampler, in.uv + vec2<f32>( off.x, -off.y));
    sum += textureSample(src_tex, linear_sampler, in.uv + vec2<f32>(-off.x,  off.y));
    sum += textureSample(src_tex, linear_sampler, in.uv + vec2<f32>( off.x,  off.y));
    return sum * 0.125;
}

@fragment
fn fs_kawase_up(in: FullVsOut) -> @location(0) vec4<f32> {
    let off = u.texel_size * u.offset;
    var sum = textureSample(src_tex, linear_sampler, in.uv + vec2<f32>(-off.x * 2.0, 0.0));
    sum += textureSample(src_tex, linear_sampler, in.uv + vec2<f32>( off.x * 2.0, 0.0));
    sum += textureSample(src_tex, linear_sampler, in.uv + vec2<f32>(0.0, -off.y * 2.0));
    sum += textureSample(src_tex, linear_sampler, in.uv + vec2<f32>(0.0,  off.y * 2.0));
    sum += textureSample(src_tex, linear_sampler, in.uv + vec2<f32>(-off.x, -off.y)) * 2.0;
    sum += textureSample(src_tex, linear_sampler, in.uv + vec2<f32>( off.x, -off.y)) * 2.0;
    sum += textureSample(src_tex, linear_sampler, in.uv + vec2<f32>(-off.x,  off.y)) * 2.0;
    sum += textureSample(src_tex, linear_sampler, in.uv + vec2<f32>( off.x,  off.y)) * 2.0;
    return sum * (1.0 / 12.0);
}
