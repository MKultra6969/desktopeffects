// Instanced renderer for cohesive falling snow slabs detached from moving/closing windows.
// Matches the exact lighting, shadow_tint, crest specular, sparkles, garland glow,
// time-of-day tint, and foreground window Z-occlusion of `composite.wgsl::fs_drifts`.

struct SimUniforms {
    screen_size: vec2<f32>,
    grid_size: vec2<u32>,
    cell_px: f32,
    scale_factor: f32,
    dt: f32,
    time: f32,
    wind_vec: vec2<f32>,
    gustiness: f32,
    turbulence_octaves: u32,
    active_particles: u32,
    window_count: u32,
    flake_size_px: f32,
    style_mix: f32,
    accumulation_rate: f32,
    max_drift_px: f32,
    avalanche_rate: f32,
    melt_rate: f32,
    depth_layers: u32,
    drift_smoothing: u32,
    premultiplied: u32,
    frame_seed: u32,
    cursor_pos: vec2<f32>,
    cursor_vel: vec2<f32>,
    cursor_radius_px: f32,
    cursor_force: f32,
    window_shake_sensitivity: f32,
    delta_count: u32,
    icicles_enabled: u32,
    icicle_max_len_px: f32,
    icicles_detail: u32,
    frost_enabled: u32,
    frost_density: f32,
    frost_detail: u32,
    fog_intensity: f32,
    fog_level: u32,
    time_of_day_tint: f32,
    time_of_day_hour: f32,
    spawn_capacity: u32,
    wind_gust_enabled: u32,
    prev_cursor_pos: vec2<f32>,
    snow_opacity: f32,
    sparkles_enabled: u32,
    shadow_tint: vec3<f32>,
    blow_gust_active: u32,
    blow_gust_x: f32,
    blow_gust_dir: f32,
    snow_enabled: u32,
    rain_mist_intensity: f32,
    snow_style: u32,
    snow_shape: u32,
    garland_enabled: u32,
    bulb_count: u32,
    click_puff_pos: vec2<f32>,
    click_puff_strength: f32,
    weather_gust: f32,
    corner_frost_growth: f32,
    corner_frost_wide: u32,
    has_melt_map: u32,
    monitor_seed: f32,
    frost_height_px: f32,
    left_down: u32,
};

struct SnowSlab {
    pos: vec2<f32>,
    vel: vec2<f32>,
    half_size: vec2<f32>,
    mass: f32,
    angle: f32,
    ang_vel: f32,
    age: f32,
    seed: f32,
    alpha: f32,
    flags: u32,
    slope: f32,
    wetness: f32,
    _pad0: u32,
};

struct SlabPoolRead {
    alloc_head: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
    slabs: array<SnowSlab, 2048>,
};

struct MaskCell {
    owner_id: u32,
    flags: u32,
    slot_idx: u32,
    _pad0: u32,
};

struct GpuLedgeMeta {
    origin_x: f32,
    origin_y: f32,
    width_px: f32,
    col_width_px: f32,
    offset_x: f32,
    offset_y: f32,
    vel_x: f32,
    vel_y: f32,
    col_count: u32,
    col_shift: i32,
    agitation: f32,
    regrowth_alpha: f32,
    corner_radius_px: f32,
    scrape_cols: u32,
    flags: u32,
    max_drift_px: f32,
};

struct BulbInstance {
    anchor_pos: vec2<f32>,
    size: f32,
    angle: f32,
    color: vec3<f32>,
    brightness: f32,
};

const SLAB_ACTIVE: u32 = 1u;
const MASK_IS_PANEL: u32 = 4u;
const FLOOR_OWNER_ID: u32 = 0xFFFFFFFFu;
const FLOOR_LEDGE_SLOT: u32 = 255u;

@group(0) @binding(0) var<uniform> u: SimUniforms;
@group(0) @binding(1) var<storage, read> slab_pool: SlabPoolRead;
@group(0) @binding(2) var<storage, read> mask_grid: array<MaskCell>;
@group(0) @binding(3) var<storage, read> ledge_metas: array<GpuLedgeMeta>;
@group(0) @binding(4) var<storage, read> garland_bulbs: array<BulbInstance>;

fn garland_light_at(px: vec2<f32>) -> vec3<f32> {
    if (u.garland_enabled == 0u || u.bulb_count == 0u) {
        return vec3<f32>(0.0);
    }
    let reach = 170.0 * max(u.scale_factor, 0.25);
    let count = min(u.bulb_count, arrayLength(&garland_bulbs));
    var best = reach * reach;
    var color = vec3<f32>(0.0);
    var found = false;
    for (var i: u32 = 0u; i < count; i = i + 1u) {
        let b = garland_bulbs[i];
        let d = b.anchor_pos - px;
        let d_sq = dot(d, d);
        if (d_sq < best) {
            best = d_sq;
            color = b.color;
            found = true;
        }
    }
    if (!found) {
        return vec3<f32>(0.0);
    }
    let fall = clamp(1.0 - sqrt(best) / reach, 0.0, 1.0);
    return color * fall * fall * 0.34;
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

fn format_layered(rgb_premult: vec3<f32>, alpha: f32) -> vec4<f32> {
    let a = clamp(alpha, 0.0, 1.0);
    let tint = time_of_day_color();
    if (u.premultiplied != 0u) {
        return vec4<f32>(rgb_premult * tint, a);
    }
    let straight = select(vec3<f32>(0.0), rgb_premult / max(a, 0.001), a > 0.001);
    return vec4<f32>(straight * tint, a);
}

fn occluded_by_higher_window(px: vec2<f32>, slab_flags: u32) -> bool {
    let source_slot = min((slab_flags >> 8u) & 0xFFu, FLOOR_LEDGE_SLOT);
    let live_z = (ledge_metas[source_slot].flags >> 16u) & 0xFFFFu;
    let source_z = select((slab_flags >> 16u) & 0xFFFFu, live_z, live_z != 0u);
    if (source_z == 0u || u.grid_size.x == 0u || u.grid_size.y == 0u) {
        return false;
    }
    let gx = u32(clamp(px.x / u.cell_px, 0.0, f32(u.grid_size.x - 1u)));
    let gy = u32(clamp(px.y / u.cell_px, 0.0, f32(u.grid_size.y - 1u)));
    let cell = mask_grid[gy * u.grid_size.x + gx];
    if (cell.owner_id == FLOOR_OWNER_ID || (cell.flags & MASK_IS_PANEL) != 0u) {
        return false;
    }
    let mask_z = (cell.flags >> 8u) & 0xFFFFu;
    return mask_z > source_z;
}

fn sparkle_hash(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(127.1, 311.7))) * 43758.5453);
}

struct SlabVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local_px: vec2<f32>,
    @location(1) world_px: vec2<f32>,
    @location(2) @interpolate(flat) half_size: vec2<f32>,
    @location(3) @interpolate(flat) params: vec4<f32>, // (angle, slope, seed, alpha)
    @location(4) @interpolate(flat) flags: u32,
};

@vertex
fn vs_slabs(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> SlabVsOut {
    var out: SlabVsOut;
    let s = slab_pool.slabs[iid];
    if ((s.flags & SLAB_ACTIVE) == 0u || u.snow_enabled == 0u || u.snow_opacity <= 0.001) {
        out.pos = vec4<f32>(2.0, 2.0, 0.0, 1.0);
        out.local_px = vec2<f32>(0.0);
        out.world_px = vec2<f32>(0.0);
        out.half_size = vec2<f32>(1.0);
        out.params = vec4<f32>(0.0);
        out.flags = 0u;
        return out;
    }

    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
    );
    let corner = corners[vid];
    let sc = max(u.scale_factor, 0.25);
    let pad = 4.5 * sc;
    let ext = s.half_size + vec2<f32>(pad, pad);
    let local_px = corner * ext;

    let c = cos(s.angle);
    let sn = sin(s.angle);
    let rot_px = vec2<f32>(local_px.x * c - local_px.y * sn, local_px.x * sn + local_px.y * c);
    let world_px = s.pos + rot_px;

    let ndc_x = (world_px.x / max(u.screen_size.x, 1.0)) * 2.0 - 1.0;
    let ndc_y = 1.0 - (world_px.y / max(u.screen_size.y, 1.0)) * 2.0;

    out.pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.local_px = local_px;
    out.world_px = world_px;
    out.half_size = max(s.half_size, vec2<f32>(1.5, 1.5));
    out.params = vec4<f32>(s.angle, s.slope, s.seed, s.alpha);
    out.flags = s.flags;
    return out;
}

@fragment
fn fs_slabs(in: SlabVsOut) -> @location(0) vec4<f32> {
    let snow_alpha = clamp(u.snow_opacity, 0.0, 1.0) * clamp(in.params.w, 0.0, 1.0);
    if (u.snow_enabled == 0u || snow_alpha <= 0.001) {
        discard;
    }

    if (occluded_by_higher_window(in.world_px, in.flags)) {
        discard;
    }

    let sc = max(u.scale_factor, 0.25);
    let hs = in.half_size;
    let angle = in.params.x;
    let slope = in.params.y;
    let ph = in.params.z * 6.2831853;

    // Normalized coordinates relative to the slab's half-size (`y < 0` is top crest).
    let uv = in.local_px / hs;
    let ux = clamp(uv.x, -1.2, 1.2);

    // Organic snow-chunk silhouette:
    // - Domed snowy crest on top matching the detached drift's local slope + soft billows.
    // - Slightly flatter fractured underside where it sat on the window edge.
    // - Irregular broken snow edges on left and right.
    let dome_arch = 1.0 - 0.34 * ux * ux;
    let top_billow = 0.13 * sin(ux * 3.1 + ph) + 0.07 * cos(ux * 6.3 - ph * 1.4);
    let top_edge_uv = -(dome_arch + top_billow + slope * ux * 0.32);

    let bot_wave = 0.09 * sin(ux * 4.7 + ph * 2.1) + 0.05 * cos(ux * 9.1 - ph * 0.8);
    let bot_edge_uv = 0.86 - 0.14 * ux * ux + bot_wave;

    let side_jag = 0.09 * sin(uv.y * 4.4 + ph * 1.7) + 0.05 * cos(uv.y * 8.3 - ph * 0.6);
    let half_w_uv = 1.0 + side_jag - 0.10 * max(0.0, -uv.y);

    // Signed distance in physical pixels to the organic snow slab contour.
    let dx_px = (abs(uv.x) - half_w_uv) * hs.x;
    let dy_top_px = (top_edge_uv - uv.y) * hs.y;
    let dy_bot_px = (uv.y - bot_edge_uv) * hs.y;
    let dy_px = max(dy_top_px, dy_bot_px);

    let corner_r = clamp(min(hs.x, hs.y) * 0.42, 1.5 * sc, 7.5 * sc);
    let q = vec2<f32>(dx_px, dy_px) + vec2<f32>(corner_r, corner_r);
    let d_px = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - corner_r;

    let aa = max(1.15 * sc, 0.9);
    if (d_px > aa * 2.8) {
        discard;
    }

    let body_mask = 1.0 - smoothstep(-aa * 0.55, aa * 0.85, d_px);

    // World-up shading so sunlit top & cool shadowed underside stay physically grounded as it tumbles.
    let c = cos(angle);
    let sn = sin(angle);
    let world_local_y = in.local_px.x * sn + in.local_px.y * c;
    let height_span = max(hs.y * 1.85, 2.0);
    let world_crest = clamp(0.5 - world_local_y / height_span, 0.0, 1.0);
    let local_crest = clamp((bot_edge_uv - uv.y) / max(bot_edge_uv - top_edge_uv, 0.25), 0.0, 1.0);
    let crest = mix(world_crest, local_crest, 0.35);

    var shade = mix(u.shadow_tint, vec3<f32>(0.97, 0.99, 1.0), smoothstep(0.0, 0.72, crest));
    if (u.drift_smoothing >= 3u) {
        shade = shade + vec3<f32>(0.05, 0.06, 0.08) * pow(crest, 2.4);
    }

    // Subtle cool shading on the broken underside.
    let under_t = smoothstep(0.32, 0.0, crest);
    shade = mix(shade, vec3<f32>(0.42, 0.52, 0.66), under_t * 0.28);

    // Shimmering crystal sparkles matching window snowdrifts.
    if (u.sparkles_enabled != 0u && crest > 0.30) {
        let cell_coord = floor(in.local_px / (2.6 * sc));
        let sp_seed = sparkle_hash(cell_coord + vec2<f32>(in.params.z * 37.3, 0.0));
        if (sp_seed > 0.988) {
            let twinkle = pow(max(0.0, sin(u.time * (2.8 + sp_seed * 4.0) + sp_seed * 62.83)), 24.0);
            shade = shade + vec3<f32>(0.32, 0.35, 0.42) * twinkle * smoothstep(0.30, 0.85, crest);
        }
    }

    // Soft crisp outer rim for readability on bright and dark windows alike (no dark
    // drop-shadow halo that could cause double-rim artifacts when slabs travel side-by-side).
    let rim_mask = smoothstep(-2.0 * sc, -0.2 * sc, d_px);
    let outline = mix(1.0, 0.94, rim_mask);
    shade = clamp(shade + garland_light_at(in.world_px), vec3<f32>(0.0), vec3<f32>(1.0));

    let body_a = body_mask * 0.95 * snow_alpha;
    return format_layered(shade * outline * body_a, body_a);
}
