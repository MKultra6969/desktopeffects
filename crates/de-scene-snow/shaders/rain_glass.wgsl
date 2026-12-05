// Liquid Glass droplet & wet-film rendering:
//
// Pass A (`vs_blob`, `fs_field`):
//   Bindings:
//     0: GlassUniforms (uniform)
//     1: blobs: array<GlassBlob> (storage, read)
//     2: mask_grid_field: array<MaskCell> (storage, read)
//   Accumulates into an offscreen Rgba16Float target (additive blending):
//     R: metaball height field h
//     G: wet trail film wetness
//     B: coverage * alpha (weighted alpha numerator)
//     A: coverage (normalization denominator to prevent fade-overlap opacity pops)
//   Per-pixel Z-occlusion discards fragments covered by higher-Z windows in `mask_grid_field`.
//
// Pass B (`vs_fullscreen`, `fs_glass`):
//   Bindings:
//     0: GlassUniforms (uniform)
//     1: field_tex: texture_2d<f32>
//     2: field_sampler: sampler
//     3: backdrop_sharp_tex: texture_2d<f32>
//     4: mask_grid: array<MaskCell> (storage, read)
//     5: garland_bulbs: array<BulbInstance> (storage, read)
//   Computes Sobel 3x3 normals, water refraction (IOR 1.333) with RGB dispersion when a
//   backdrop is active, synthetic hemispherical IBL Liquid Glass fallback on Tier 1 or
//   non-live windows, focused caustic shadow underneath droplets, and glossy wet-film sheen.

struct GlassUniforms {
    screen_size: vec2<f32>,
    texel_size: vec2<f32>,
    premultiplied: u32,
    opacity: f32,
    refraction_strength: f32,
    dispersion: f32,
    caustic_intensity: f32,
    has_backdrop: u32,
    backdrop_is_live: u32,
    time_of_day_tint: f32,
    time_of_day_hour: f32,
    garland_enabled: u32,
    bulb_count: u32,
    grid_size_x: u32,
    grid_size_y: u32,
    cell_px: f32,
    _pad0: vec2<u32>,
    wallpaper_tint: vec3<f32>,
    _pad1: f32,
};

struct GlassBlob {
    pos: vec2<f32>,
    radius_px: f32,
    stretch_y: f32,
    strength: f32,
    kind: u32, // low 8 bits: 0 = drop/bead/spray, 1 = hanging pear, 2 = wet film; high 16 bits: z_rank
    angle: f32,
    alpha: f32,
};

struct MaskCell {
    owner_id: u32,
    flags: u32,
    slot_idx: u32,
    _pad0: u32,
};

struct BulbInstance {
    anchor_pos: vec2<f32>,
    size: f32,
    angle: f32,
    color: vec3<f32>,
    brightness: f32,
};

const FLOOR_OWNER_ID: u32 = 0xFFFFFFFFu;
const TOP_EDGE_OWNER_ID: u32 = 0xFFFFFFFEu;

// Shared uniform binding
@group(0) @binding(0) var<uniform> u: GlassUniforms;

// Pass A bindings (`vs_blob` + `fs_field`)
@group(0) @binding(1) var<storage, read> blobs: array<GlassBlob>;
@group(0) @binding(2) var<storage, read> mask_grid_field: array<MaskCell>;

// Pass B bindings (`vs_fullscreen` + `fs_glass`)
@group(0) @binding(1) var field_tex: texture_2d<f32>;
@group(0) @binding(2) var field_sampler: sampler;
@group(0) @binding(3) var backdrop_sharp_tex: texture_2d<f32>;
@group(0) @binding(4) var<storage, read> mask_grid: array<MaskCell>;
@group(0) @binding(5) var<storage, read> garland_bulbs: array<BulbInstance>;

fn mask_cell_index(px: vec2<f32>, grid_len: u32) -> i32 {
    if (u.grid_size_x == 0u || u.grid_size_y == 0u || u.cell_px <= 0.0 || grid_len == 0u) {
        return -1;
    }
    let gx = clamp(i32(floor(px.x / u.cell_px)), 0, i32(u.grid_size_x) - 1);
    let gy = clamp(i32(floor(px.y / u.cell_px)), 0, i32(u.grid_size_y) - 1);
    let idx = u32(gy) * u.grid_size_x + u32(gx);
    if (idx >= grid_len) {
        return -1;
    }
    return i32(idx);
}

fn is_real_window_owner(owner_id: u32) -> bool {
    return owner_id != 0u && owner_id != FLOOR_OWNER_ID && owner_id != TOP_EDGE_OWNER_ID;
}

// ---------------------------------------------------------------------------
// Pass A: Offscreen Metaball & Wet-Film Field Accumulation
// ---------------------------------------------------------------------------

struct BlobVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) kind: u32,
    @location(2) alpha: f32,
    @location(3) strength: f32,
    @location(4) world_px: vec2<f32>,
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
    out.world_px = world_px;
    return out;
}

@fragment
fn fs_field(in: BlobVsOut) -> @location(0) vec4<f32> {
    let kind_low = in.kind & 0xFFu;
    let z_rank = in.kind >> 16u;

    // Per-pixel occlusion against higher-Z windows so lower-window metaballs never bleed over them.
    if (z_rank > 0u && z_rank < 0xFFFFu) {
        let cell_idx = mask_cell_index(in.world_px, arrayLength(&mask_grid_field));
        if (cell_idx >= 0) {
            let cell = mask_grid_field[u32(cell_idx)];
            let cell_z = (cell.flags >> 8u) & 0xFFFFu;
            if (is_real_window_owner(cell.owner_id) && cell_z > z_rank) {
                discard;
            }
        }
    }

    var p = in.uv;
    if (kind_low == 1u) {
        // Pear-shaped hanging drop (narrower neck at top, plumper bottom).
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

    if (kind_low == 2u) {
        // Wet trail film contributes only to channel G.
        return vec4<f32>(0.0, metaball * 0.42, 0.0, 0.0);
    }
    // R: height field, G: film, B: coverage * alpha, A: coverage weight for normalization.
    return vec4<f32>(metaball * 1.15, 0.0, coverage * in.alpha, coverage);
}

// ---------------------------------------------------------------------------
// Pass B: Liquid Glass Optical Shading & Caustics
// ---------------------------------------------------------------------------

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
    return mix(vec3<f32>(1.0, 1.0, 1.0), tint, clamp(u.time_of_day_tint, 0.0, 1.0));
}

struct GarlandSample {
    color: vec3<f32>,
    dir: vec2<f32>,
    intensity: f32,
};

fn sample_garland_light(px: vec2<f32>) -> GarlandSample {
    var result = GarlandSample(vec3<f32>(0.0), vec2<f32>(0.0, -1.0), 0.0);
    if (u.garland_enabled == 0u || u.bulb_count == 0u) {
        return result;
    }
    let count = min(u.bulb_count, arrayLength(&garland_bulbs));
    let scale_est = max(u.screen_size.y / 1080.0, 0.65);
    let reach = 220.0 * scale_est;
    let reach_sq = reach * reach;
    var best_score = 0.0;
    var accum_col = vec3<f32>(0.0);
    var accum_w = 0.0;

    for (var i: u32 = 0u; i < count; i = i + 1u) {
        let b = garland_bulbs[i];
        let d = b.anchor_pos - px;
        let d_sq = dot(d, d);
        if (d_sq < reach_sq) {
            let dist = sqrt(d_sq);
            let fall = clamp(1.0 - dist / reach, 0.0, 1.0);
            let w = fall * fall * clamp(b.brightness, 0.15, 1.5);
            accum_col += b.color * w;
            accum_w += w;
            if (w > best_score) {
                best_score = w;
                result.dir = d / max(dist, 1.0);
            }
        }
    }

    if (accum_w > 0.001) {
        result.color = accum_col / accum_w;
        result.intensity = clamp(accum_w * 0.55, 0.0, 1.0);
    }
    return result;
}

fn format_output_raw(rgb: vec3<f32>, alpha: f32) -> vec4<f32> {
    let a = clamp(alpha, 0.0, 1.0);
    if (u.premultiplied != 0u) {
        return vec4<f32>(rgb * a, a);
    }
    return vec4<f32>(rgb, a);
}

fn format_output_layered(rgb_premul: vec3<f32>, alpha: f32) -> vec4<f32> {
    let a = clamp(alpha, 0.0, 1.0);
    if (u.premultiplied != 0u) {
        return vec4<f32>(rgb_premul, a);
    }
    let straight = select(vec3<f32>(0.0), rgb_premul / max(a, 0.001), a > 0.001);
    return vec4<f32>(straight, a);
}

@fragment
fn fs_glass(in: FullVsOut) -> @location(0) vec4<f32> {
    let center = textureSampleLevel(field_tex, field_sampler, in.uv, 0.0);
    let f_c = center.r;
    let film = center.g;
    let eff_alpha = clamp(center.b / max(center.a, 0.001), 0.0, 1.0);

    let light_dir = normalize(vec3<f32>(-0.42, -0.68, 0.60));
    let shadow_uv = clamp(
        in.uv + light_dir.xy * u.texel_size * 3.0,
        vec2<f32>(0.0),
        vec2<f32>(1.0),
    );
    let shadow_s = textureSampleLevel(field_tex, field_sampler, shadow_uv, 0.0);
    let f_sh = shadow_s.r;
    let a_sh = clamp(shadow_s.b / max(shadow_s.a, 0.001), 0.0, 1.0);

    let thresh = 0.28;
    let frag_px = in.uv * u.screen_size;
    let tod = time_of_day_color();
    let caustic_gain = clamp(u.caustic_intensity, 0.0, 1.0);

    // Early out for completely dry, unshadowed pixels.
    if (f_c <= thresh && f_sh <= thresh && film <= 0.004) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let garland = sample_garland_light(frag_px);

    // Outside droplet body: render caustic shadow under droplet + glossy wet film trail.
    if (f_c <= thresh) {
        let shadow_mask = smoothstep(thresh, thresh + 0.55, f_sh) * a_sh;
        let caustic_spot = pow(smoothstep(thresh + 0.14, thresh + 0.90, f_sh), 2.1)
            * a_sh * caustic_gain;

        // Soft dark shadow rim around a focused bright caustic interior spot.
        let shadow_alpha = shadow_mask * (1.0 - caustic_spot * 0.68) * 0.28;
        let shadow_rgb = vec3<f32>(0.02, 0.04, 0.09);

        let caustic_alpha = caustic_spot * 0.46;
        let caustic_rgb = clamp(vec3<f32>(0.93, 0.98, 1.0) * tod + garland.color * garland.intensity * 0.50, vec3<f32>(0.0), vec3<f32>(1.0));

        // Glossy wet-film trail with subtle environment & garland reflection.
        let film_alpha = smoothstep(0.0, 0.016, film) * clamp(film, 0.0, 1.0) * 0.40;
        let env_base = mix(vec3<f32>(0.76, 0.88, 1.0), clamp(u.wallpaper_tint * 0.55 + vec3<f32>(0.45), vec3<f32>(0.0), vec3<f32>(1.0)), 0.35);
        let film_rgb = clamp(env_base * tod + garland.color * garland.intensity * 0.55, vec3<f32>(0.0), vec3<f32>(1.0));

        // Premultiplied over-compositing of shadow -> caustic -> wet film.
        var out_rgb = shadow_rgb * shadow_alpha;
        var out_a = shadow_alpha;

        out_rgb = caustic_rgb * caustic_alpha + out_rgb * (1.0 - caustic_alpha);
        out_a = caustic_alpha + out_a * (1.0 - caustic_alpha);

        out_rgb = film_rgb * film_alpha + out_rgb * (1.0 - film_alpha);
        out_a = film_alpha + out_a * (1.0 - film_alpha);

        let final_a = clamp(out_a * u.opacity, 0.0, 1.0);
        let final_premul = out_rgb * u.opacity;
        if (final_a <= 0.002) {
            return vec4<f32>(0.0, 0.0, 0.0, 0.0);
        }
        return format_output_layered(final_premul, final_a);
    }

    // Sobel 3x3 gradient on height field `field_tex.r` for smooth normals even at half-res.
    let s = u.texel_size * 1.15;
    let f_tl = textureSampleLevel(field_tex, field_sampler, in.uv + vec2<f32>(-s.x, -s.y), 0.0).r;
    let f_t  = textureSampleLevel(field_tex, field_sampler, in.uv + vec2<f32>( 0.0, -s.y), 0.0).r;
    let f_tr = textureSampleLevel(field_tex, field_sampler, in.uv + vec2<f32>( s.x, -s.y), 0.0).r;
    let f_l  = textureSampleLevel(field_tex, field_sampler, in.uv + vec2<f32>(-s.x,  0.0), 0.0).r;
    let f_r  = textureSampleLevel(field_tex, field_sampler, in.uv + vec2<f32>( s.x,  0.0), 0.0).r;
    let f_bl = textureSampleLevel(field_tex, field_sampler, in.uv + vec2<f32>(-s.x,  s.y), 0.0).r;
    let f_b  = textureSampleLevel(field_tex, field_sampler, in.uv + vec2<f32>( 0.0,  s.y), 0.0).r;
    let f_br = textureSampleLevel(field_tex, field_sampler, in.uv + vec2<f32>( s.x,  s.y), 0.0).r;

    let gx = (f_tl + 2.0 * f_l + f_bl) - (f_tr + 2.0 * f_r + f_br);
    let gy = (f_tl + 2.0 * f_t + f_tr) - (f_bl + 2.0 * f_b + f_br);
    let grad = vec2<f32>(gx, gy) * 0.72;
    let n = normalize(vec3<f32>(grad.x, grad.y, 1.0));

    let dome = clamp((f_c - thresh) / 0.82, 0.0, 1.0);
    let edge_aa = smoothstep(thresh, thresh + 0.065, f_c);
    let edge_zone = 1.0 - smoothstep(0.14, 0.72, dome);

    // Physical water refraction (IOR 1.333).
    let view_in = vec3<f32>(0.0, 0.0, -1.0);
    let view_dir = vec3<f32>(0.0, 0.0, 1.0);
    let refract_vec = refract(view_in, n, 1.0 / 1.333);

    // Fresnel (Schlick for water F0 = 0.02) + grazing TIR silhouette rim.
    let ndotv = clamp(n.z, 0.0, 1.0);
    let fresnel = (0.02 + 0.98 * pow(1.0 - ndotv, 3.6)) * (0.35 + 0.65 * edge_zone);
    let dark_rim = (1.0 - smoothstep(0.0, 0.28, dome)) * (1.0 - smoothstep(0.55, 0.95, ndotv));

    // Dual specular highlights: crisp primary top-left + softer secondary internal bounce.
    let half_primary = normalize(light_dir + view_dir);
    let spec_primary = pow(max(dot(n, half_primary), 0.0), 136.0);

    let light_secondary = normalize(vec3<f32>(0.36, 0.62, 0.70));
    let half_secondary = normalize(light_secondary + view_dir);
    let spec_secondary = pow(max(dot(n, half_secondary), 0.0), 38.0) * 0.42;

    // Inverted-lens crescent concentrated along the lower slope (n.y > 0 as uv.y grows downward).
    let crescent = smoothstep(0.06, 0.54, n.y) * (0.45 + 0.55 * edge_zone);
    let upper_shade = smoothstep(-0.04, -0.58, n.y) * (0.40 + 0.60 * edge_zone);

    // Subtle prismatic edge fringe scaled by dispersion.
    let disp_param = clamp(u.dispersion, 0.0, 1.0);
    let prism_side = clamp(n.x * 1.45, -1.0, 1.0);
    let prism_warm = max(prism_side, 0.0) * vec3<f32>(1.0, 0.42, 0.14);
    let prism_cool = max(-prism_side, 0.0) * vec3<f32>(0.14, 0.62, 1.0);
    let prism_tint = (prism_warm + prism_cool) * disp_param * (fresnel * 0.65 + crescent * 0.30);

    // Directional garland reflection inside droplet.
    let g_light_dir = normalize(vec3<f32>(garland.dir.x, garland.dir.y, 0.55));
    let g_half = normalize(g_light_dir + view_dir);
    let g_spec = pow(max(dot(n, g_half), 0.0), 42.0) * garland.intensity;
    let g_glow = (fresnel * 0.45 + crescent * 0.35 + g_spec * 0.85) * garland.color * garland.intensity;

    // Determine whether we can sample the real backdrop texture at this pixel.
    var is_on_window = false;
    if (u.has_backdrop != 0u && u.backdrop_is_live == 0u) {
        let cell_idx = mask_cell_index(frag_px, arrayLength(&mask_grid));
        if (cell_idx >= 0) {
            is_on_window = is_real_window_owner(mask_grid[u32(cell_idx)].owner_id);
        }
    }
    let can_use_backdrop = (u.has_backdrop != 0u) && ((u.backdrop_is_live != 0u) || !is_on_window);

    let spec_col = vec3<f32>(1.0, 1.0, 1.0) * mix(vec3<f32>(1.0), tod, 0.35);

    if (can_use_backdrop) {
        // Real Liquid Glass refraction with RGB chromatic dispersion.
        let aspect = u.screen_size.x / max(u.screen_size.y, 1.0);
        let disp_vec = vec2<f32>(refract_vec.x / max(aspect, 0.5), refract_vec.y)
            * clamp(u.refraction_strength, 0.0, 1.5)
            * (0.024 + 0.016 * dome);
        let chrom = disp_param * 0.12;

        let uv_r = clamp(in.uv + disp_vec * (1.0 + chrom), vec2<f32>(0.001), vec2<f32>(0.999));
        let uv_g = clamp(in.uv + disp_vec, vec2<f32>(0.001), vec2<f32>(0.999));
        let uv_b = clamp(in.uv + disp_vec * (1.0 - chrom), vec2<f32>(0.001), vec2<f32>(0.999));

        let refr_r = textureSampleLevel(backdrop_sharp_tex, field_sampler, uv_r, 0.0).r;
        let refr_g = textureSampleLevel(backdrop_sharp_tex, field_sampler, uv_g, 0.0).g;
        let refr_b = textureSampleLevel(backdrop_sharp_tex, field_sampler, uv_b, 0.0).b;
        var col = vec3<f32>(refr_r, refr_g, refr_b);

        // Internal lens contrast: subtle upper darkening + focused lower caustic brightening.
        col *= 1.0 - upper_shade * 0.16;
        col += vec3<f32>(0.90, 0.96, 1.0) * tod * crescent * (0.14 + 0.18 * caustic_gain);

        // Dark TIR rim for silhouette definition on bright backgrounds.
        col = mix(col, vec3<f32>(0.04, 0.07, 0.12), dark_rim * 0.52);

        // Fresnel grazing reflection, prismatic fringe, garland bounce, and dual speculars.
        let sky_refl = mix(vec3<f32>(0.78, 0.90, 1.0), clamp(u.wallpaper_tint + vec3<f32>(0.25), vec3<f32>(0.0), vec3<f32>(1.0)), 0.30) * tod;
        col = mix(col, sky_refl, fresnel * 0.42);
        col += prism_tint * 0.45 + g_glow * 0.65;
        col += spec_col * (spec_primary * 1.15 + spec_secondary * 0.55);
        col = clamp(col, vec3<f32>(0.0), vec3<f32>(1.0));

        let alpha = clamp(0.86 + dark_rim * 0.12 + spec_primary * 0.14, 0.0, 0.98)
            * eff_alpha * edge_aa * u.opacity;
        return format_output_raw(col, alpha);
    }

    // Tier 1 / Over-Window Physical Liquid Glass:
    // Without live window capture, we cannot read underlying window pixels directly, so we
    // synthesize crisp convex water-lens optics (IOR 1.333): a clear center that keeps window
    // text legible, a dark grazing TIR meniscus, darkened upper internal dome, a bright focused
    // lower caustic lens arc, soft spherical ambient reflection, prismatic RGB dispersion, and
    // dual specular highlights that read convincingly on both light and dark windows.
    let refract_gain = clamp(u.refraction_strength, 0.0, 1.5);
    let wp = clamp(u.wallpaper_tint, vec3<f32>(0.08), vec3<f32>(0.96));

    // Soft spherical environment reflection: when a wallpaper backdrop exists, average two wide
    // refracted/reflected taps so droplets over windows catch living ambient hues on their
    // Fresnel rim & caustic arc without revealing sharp wallpaper details through windows.
    var env_ambient = wp;
    if (u.has_backdrop != 0u) {
        let refl_uv_a = clamp(in.uv + refract_vec.xy * 0.16, vec2<f32>(0.01), vec2<f32>(0.99));
        let refl_uv_b = clamp(in.uv - refract_vec.xy * 0.12 + vec2<f32>(0.0, -0.08), vec2<f32>(0.01), vec2<f32>(0.99));
        let tap_a = textureSampleLevel(backdrop_sharp_tex, field_sampler, refl_uv_a, 0.0).rgb;
        let tap_b = textureSampleLevel(backdrop_sharp_tex, field_sampler, refl_uv_b, 0.0).rgb;
        env_ambient = mix(wp, 0.5 * (tap_a + tap_b), 0.55);
    }

    let sky_ibl = clamp(
        mix(vec3<f32>(0.84, 0.93, 1.0), env_ambient * 0.62 + vec3<f32>(0.46), 0.42) * tod,
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
    let ground_ibl = clamp(
        mix(vec3<f32>(0.04, 0.08, 0.15), env_ambient * 0.30, 0.40) * tod,
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );

    // Inverted convex-lens mapping: upper dome bends rays downward (dark internal meniscus),
    // lower slope focuses upper ambient light into a luminous internal caustic crescent.
    let ibl_t = clamp(0.46 - refract_vec.y * (1.45 + 0.65 * refract_gain), 0.0, 1.0);
    let lens_caustic = pow(smoothstep(0.04, 0.66, -refract_vec.y), 1.55)
        * (0.42 + 0.58 * edge_zone)
        * (0.65 + 0.35 * refract_gain);
    let upper_meniscus = upper_shade * (0.62 + 0.38 * refract_gain);

    var rgb = mix(ground_ibl, sky_ibl, smoothstep(0.12, 0.86, ibl_t));

    // Crisp dark TIR outer silhouette + upper internal lens shading (pops cleanly on white windows).
    let rim_tint = vec3<f32>(0.02, 0.05, 0.10);
    rgb = mix(rgb, rim_tint, clamp(dark_rim * 0.86 + upper_meniscus * 0.44, 0.0, 0.88));

    // Luminous focused lower caustic crescent + Fresnel grazing reflection.
    let caustic_col = clamp(
        mix(vec3<f32>(0.90, 0.97, 1.0), env_ambient * 0.35 + vec3<f32>(0.72), 0.30) * tod,
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
    let caustic_focus = clamp(
        crescent * (0.72 + 0.40 * caustic_gain) + lens_caustic * (0.58 + 0.42 * caustic_gain),
        0.0,
        1.25,
    );
    let light_w = clamp(caustic_focus * 0.82 + fresnel * 0.68 + spec_secondary * 0.85, 0.0, 1.0);
    rgb = mix(rgb, caustic_col, light_w * 0.84);

    // Prismatic RGB dispersion along curved lens edges + garland reflection + dual specular glints.
    let disp_boost = prism_tint * (0.72 + 0.48 * refract_gain);
    rgb += disp_boost + g_glow * 0.80;
    rgb = mix(rgb, spec_col, clamp(spec_primary * 1.35 + spec_secondary * 0.48, 0.0, 1.0));
    rgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));

    // Clear center (keeps window text crisp) with high-contrast volumetric glass rim & caustics.
    let prism_alpha = clamp((disp_boost.r + disp_boost.g + disp_boost.b) * 0.24, 0.0, 0.26);
    let body = 0.13
        + dark_rim * (0.44 + 0.10 * refract_gain)
        + upper_meniscus * 0.24
        + fresnel * 0.34
        + prism_alpha;
    let glint = caustic_focus * (0.38 + 0.18 * caustic_gain)
        + spec_primary * 0.92
        + spec_secondary * 0.42
        + garland.intensity * 0.14;
    let alpha = clamp(body + glint, 0.0, 0.97) * eff_alpha * edge_aa * u.opacity;

    return format_output_raw(rgb, alpha);
}
