// Garland pass: soft bulb glow, wire with snow cap, and bulb body.
//
// All input positions are physical monitor-local pixels (the CPU sim multiplies
// logical geometry by the monitor scale before emitting instances).

struct GarlandUniforms {
    screen_size: vec2<f32>,
    dpi_scale: f32,
    opacity: f32,
    monitor_seed: f32,
    premultiplied: u32,
    pad0: u32,
    pad1: u32,
};

struct WireVertex {
    pos: vec2<f32>,
    normal: vec2<f32>,
    thickness: f32,
    snow_amt: f32,
    u_coord: f32,
    pad: f32,
};

struct BulbInstance {
    anchor_pos: vec2<f32>,
    size: f32,
    angle: f32,
    color: vec3<f32>,
    brightness: f32,
};

@group(0) @binding(0) var<uniform> u: GarlandUniforms;
@group(0) @binding(1) var<storage, read> wire: array<WireVertex>;
@group(0) @binding(2) var<storage, read> bulbs: array<BulbInstance>;

fn quad_corner(vid: u32) -> vec2<f32> {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
    );
    return corners[vid];
}

fn pixel_to_ndc(px: vec2<f32>) -> vec2<f32> {
    let ndc = (px / max(u.screen_size, vec2<f32>(1.0))) * 2.0 - 1.0;
    return vec2<f32>(ndc.x, -ndc.y);
}

// Straight-alpha color output, premultiplied only when the swapchain mode needs it.
fn format_output_raw(rgb_straight: vec3<f32>, alpha: f32, premultiplied: u32) -> vec4<f32> {
    let a = clamp(alpha, 0.0, 1.0);
    if (premultiplied != 0u) {
        return vec4<f32>(rgb_straight * a, a);
    }
    return vec4<f32>(rgb_straight, a);
}

// Already-composited premultiplied layers: divide back out for straight-alpha targets.
fn format_output_premultiplied(rgb_premul: vec3<f32>, alpha: f32, premultiplied: u32) -> vec4<f32> {
    let a = clamp(alpha, 0.0, 1.0);
    if (premultiplied != 0u) {
        return vec4<f32>(rgb_premul, a);
    }
    let straight = select(vec3<f32>(0.0), rgb_premul / max(a, 0.001), a > 0.001);
    return vec4<f32>(straight, a);
}

// ---------------------------------------------------------------------------
// Bulb glow (drawn beneath the wire)
// ---------------------------------------------------------------------------

struct BulbVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec3<f32>,
    @location(2) brightness: f32,
    @location(3) size_px: f32,
};

@vertex
fn vs_bulb_glow(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> BulbVsOut {
    let b = bulbs[iid];
    let c = quad_corner(vid);
    let dir = vec2<f32>(sin(b.angle), cos(b.angle));
    let center = b.anchor_pos + dir * (b.size * 1.15);
    let glow_radius = b.size * (3.8 + 2.6 * b.brightness);
    let world = center + c * glow_radius;

    var out: BulbVsOut;
    out.pos = vec4<f32>(pixel_to_ndc(world), 0.0, 1.0);
    out.uv = c;
    out.color = b.color;
    out.brightness = b.brightness;
    out.size_px = b.size;
    return out;
}

@fragment
fn fs_bulb_glow(in: BulbVsOut) -> @location(0) vec4<f32> {
    let r = length(in.uv);
    if (r > 1.0 || in.brightness <= 0.01) {
        discard;
    }

    let inner_halo = exp(-r * r * 7.2);
    let outer_halo = exp(-r * r * 2.5) * (1.0 - smoothstep(0.60, 1.0, r));

    let intensity = (inner_halo * 0.48 + outer_halo * 0.17) * in.brightness;
    let glow_col = mix(in.color, vec3<f32>(1.0, 0.97, 0.90), inner_halo * 0.45);
    let alpha = saturate(intensity * u.opacity);
    return format_output_raw(glow_col, alpha, u.premultiplied);
}

// ---------------------------------------------------------------------------
// Wire (segment per instance: WireVertex[iid] -> WireVertex[iid + 1])
// ---------------------------------------------------------------------------

struct WireVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) dist: f32,
    @location(1) thickness: f32,
    @location(2) snow_amt: f32,
    @location(3) u_coord: f32,
};

@vertex
fn vs_wire(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> WireVsOut {
    let v0 = wire[iid];
    let v1 = wire[iid + 1u];
    let c = quad_corner(vid);

    var v_pos = v1.pos;
    var v_nrm = v1.normal;
    var v_thick = v1.thickness;
    var v_snow = v1.snow_amt;
    var v_u = v1.u_coord;
    if (c.x < 0.0) {
        v_pos = v0.pos;
        v_nrm = v0.normal;
        v_thick = v0.thickness;
        v_snow = v0.snow_amt;
        v_u = v0.u_coord;
    }

    let half_w = v_thick * 0.5;
    let pad_down = half_w + 3.8 * u.dpi_scale;
    let pad_up = half_w + 5.8 * u.dpi_scale;
    let signed_offset = select(c.y * pad_down, c.y * pad_up, c.y < 0.0);
    let world = v_pos + v_nrm * signed_offset;

    var out: WireVsOut;
    out.pos = vec4<f32>(pixel_to_ndc(world), 0.0, 1.0);
    out.dist = signed_offset;
    out.thickness = v_thick;
    out.snow_amt = v_snow;
    out.u_coord = v_u;
    return out;
}

@fragment
fn fs_wire(in: WireVsOut) -> @location(0) vec4<f32> {
    let half_w = in.thickness * 0.5;
    let d = abs(in.dist);
    let aa = max(fwidth(in.dist), 0.75);

    let d_shadow = abs(in.dist - 1.35 * u.dpi_scale);
    let shadow_a = (1.0 - smoothstep(half_w * 0.5, half_w + 2.3 * u.dpi_scale, d_shadow)) * 0.28;

    let wire_a = 1.0 - smoothstep(half_w - aa * 0.7, half_w + aa * 0.9, d);

    let y_rel = clamp(in.dist / max(half_w, 0.5), -1.0, 1.0);
    let top_spec = exp(-pow((y_rel + 0.42) * 3.0, 2.0)) * 0.34;
    let wire_col = vec3<f32>(0.10, 0.16, 0.13) + vec3<f32>(0.30, 0.36, 0.34) * top_spec;

    var snow_a = 0.0;
    var snow_col = vec3<f32>(0.96, 0.985, 1.0);
    if (in.snow_amt > 0.03) {
        let lump = 0.55
            + 0.28 * sin(in.u_coord * 0.16 + u.monitor_seed * 4.1)
            + 0.17 * cos(in.u_coord * 0.43 + u.monitor_seed * 9.7);
        let snow_h = in.snow_amt * lump * 3.6 * u.dpi_scale;
        if (snow_h > 0.35 * u.dpi_scale) {
            let top_y = -half_w - snow_h;
            let bot_y = -half_w * 0.10;
            let s_top = smoothstep(top_y - aa * 0.9, top_y + aa * 0.9, in.dist);
            let s_bot = 1.0 - smoothstep(bot_y - aa * 0.8, bot_y + aa * 0.9, in.dist);
            let ny = saturate((in.dist - top_y) / max(bot_y - top_y, 0.5));
            snow_col = mix(vec3<f32>(1.0), vec3<f32>(0.76, 0.88, 0.98), ny * 0.75);
            snow_a = s_top * s_bot * saturate(in.snow_amt * 1.15) * 0.92 * u.opacity;
        }
    }

    let s_a = shadow_a * u.opacity;
    let w_a = wire_a * 0.97 * u.opacity;
    let shadow_premul = vec3<f32>(0.02, 0.03, 0.05) * s_a;
    let wire_premul = wire_col * w_a;

    let base_rgb = wire_premul + shadow_premul * (1.0 - w_a);
    let base_a = w_a + s_a * (1.0 - w_a);

    let out_rgb = snow_col * snow_a + base_rgb * (1.0 - snow_a);
    let out_a = snow_a + base_a * (1.0 - snow_a);
    if (out_a <= 0.002) {
        discard;
    }

    return format_output_premultiplied(out_rgb, out_a, u.premultiplied);
}

// ---------------------------------------------------------------------------
// Bulb body (socket + glass envelope + filament)
// ---------------------------------------------------------------------------

@vertex
fn vs_bulb_body(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> BulbVsOut {
    let b = bulbs[iid];
    let c = quad_corner(vid);

    let local_pt = vec2<f32>(c.x * b.size * 0.95, (c.y * 1.15 + 0.95) * b.size);
    let sn = sin(b.angle);
    let cs = cos(b.angle);
    let world = b.anchor_pos
        + vec2<f32>(local_pt.x * cs + local_pt.y * sn, -local_pt.x * sn + local_pt.y * cs);

    var out: BulbVsOut;
    out.pos = vec4<f32>(pixel_to_ndc(world), 0.0, 1.0);
    out.uv = vec2<f32>(c.x * 0.95, c.y * 1.15 + 0.95);
    out.color = b.color;
    out.brightness = b.brightness;
    out.size_px = b.size;
    return out;
}

@fragment
fn fs_bulb_body(in: BulbVsOut) -> @location(0) vec4<f32> {
    let p = in.uv;
    let aa = max(fwidth(p.x), 1.1 / max(in.size_px, 4.0));

    let sp = p - vec2<f32>(0.0, 0.20);
    let sb = vec2<f32>(0.28, 0.25);
    let sd = abs(sp) - sb;
    let d_socket = length(max(sd, vec2<f32>(0.0))) + min(max(sd.x, sd.y), 0.0) - 0.06;
    let socket_mask = 1.0 - smoothstep(-aa, aa, d_socket);

    let by = (p.y - 1.16) / 0.72;
    let bulb_radius = mix(0.28, 0.56, smoothstep(-1.05, 0.20, by))
        * mix(1.0, 0.82, smoothstep(0.35, 1.0, by));
    let bp = vec2<f32>(p.x / max(bulb_radius, 0.08), by);
    let d_bulb = (length(bp) - 1.0) * bulb_radius * 0.82;
    let bulb_mask = 1.0 - smoothstep(-aa, aa, d_bulb);

    if (socket_mask <= 0.002 && bulb_mask <= 0.002) {
        discard;
    }

    let s_spec = exp(-pow((sp.x + 0.11) * 8.0, 2.0)) * 0.35;
    var socket_col = vec3<f32>(0.11, 0.17, 0.14) + vec3<f32>(0.32, 0.38, 0.36) * s_spec;
    socket_col += in.color * (smoothstep(0.18, 0.45, p.y) * in.brightness * 0.22);
    socket_col = saturate(socket_col);

    let r_norm = saturate(length(bp));
    let lit = 0.20 + 0.80 * in.brightness;

    let fil_dist = (p - vec2<f32>(0.0, 1.12)) * vec2<f32>(1.4, 0.9);
    let filament = exp(-dot(fil_dist, fil_dist) * 7.5) * in.brightness;

    let spec_pos = p - vec2<f32>(-0.18, 0.98);
    let glass_spec = exp(-dot(spec_pos * vec2<f32>(2.6, 1.4), spec_pos * vec2<f32>(2.6, 1.4)) * 5.0);

    let dim_glass = in.color * 0.38 + vec3<f32>(0.08, 0.09, 0.11);
    let lit_glass = mix(
        in.color * 0.92,
        mix(in.color, vec3<f32>(1.0, 0.98, 0.92), 0.72),
        1.0 - r_norm * 0.75,
    );
    var bulb_col = mix(dim_glass, lit_glass, lit);
    bulb_col = mix(bulb_col, vec3<f32>(1.0, 0.99, 0.95), saturate(filament * 0.92));
    bulb_col += vec3<f32>(1.0, 1.0, 1.0) * glass_spec * (0.50 + 0.35 * in.brightness);

    let rim_dark = smoothstep(0.75, 1.0, r_norm) * (1.0 - in.brightness * 0.55);
    bulb_col *= 1.0 - rim_dark * 0.32;
    bulb_col = saturate(bulb_col);

    let b_a = bulb_mask * mix(0.78, 0.98, lit) * u.opacity;
    let s_a = socket_mask * 0.98 * u.opacity;

    let out_rgb = socket_col * s_a + bulb_col * b_a * (1.0 - s_a);
    let out_a = s_a + b_a * (1.0 - s_a);
    return format_output_premultiplied(out_rgb, out_a, u.premultiplied);
}
