// Pass 1: Rasterize Z-ordered visible WindowRects (with rounded corners) into MaskCell grid.
// Determines topmost owner_id, slot_idx, top surfaces (for snow accumulation), and bottom edges (for icicles).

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

struct GpuWindowRect {
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
    owner_id: u32,
    flags: u32,
    slot_idx: u32,
    corner_radius_px: f32,
};

struct MaskCell {
    owner_id: u32,
    flags: u32,
    slot_idx: u32,
    _pad0: u32,
};

const MASK_IS_SURFACE: u32 = 1u;
const MASK_IS_BOTTOM_EDGE: u32 = 2u;
const MASK_IS_PANEL: u32 = 4u;
const MASK_IS_TOP_BEZEL: u32 = 8u;
const FLOOR_OWNER_ID: u32 = 0xFFFFFFFFu;
const TOP_EDGE_OWNER_ID: u32 = 0xFFFFFFFEu;
const FLOOR_LEDGE_SLOT: u32 = 255u;

@group(0) @binding(0) var<uniform> u: SimUniforms;
@group(0) @binding(1) var<storage, read> windows: array<GpuWindowRect>;
@group(0) @binding(2) var<storage, read_write> mask_grid: array<MaskCell>;

struct WindowHit {
    owner_id: u32,
    flags: u32,
    z_rank: u32,
    slot_idx: u32,
};

fn point_in_rounded_rect(px: f32, py: f32, w: GpuWindowRect) -> bool {
    if (px < w.min_x || px >= w.max_x || py < w.min_y || py >= w.max_y) {
        return false;
    }
    let r = w.corner_radius_px;
    if (r <= 0.5) {
        return true;
    }
    let inner_min_x = w.min_x + r;
    let inner_max_x = w.max_x - r;
    let inner_min_y = w.min_y + r;
    let inner_max_y = w.max_y - r;
    var cx: f32 = px;
    var cy: f32 = py;
    var in_corner = false;
    if (px < inner_min_x && py < inner_min_y) {
        cx = inner_min_x;
        cy = inner_min_y;
        in_corner = true;
    } else if (px > inner_max_x && py < inner_min_y) {
        cx = inner_max_x;
        cy = inner_min_y;
        in_corner = true;
    } else if (px < inner_min_x && py > inner_max_y) {
        cx = inner_min_x;
        cy = inner_max_y;
        in_corner = true;
    } else if (px > inner_max_x && py > inner_max_y) {
        cx = inner_max_x;
        cy = inner_max_y;
        in_corner = true;
    }
    if (!in_corner) {
        return true;
    }
    let dx = px - cx;
    let dy = py - cy;
    return (dx * dx + dy * dy) <= (r * r);
}

fn find_window_at(px: f32, py: f32) -> WindowHit {
    if (u.window_count == 0u) {
        return WindowHit(0u, 0u, 0u, FLOOR_LEDGE_SLOT);
    }
    var i: u32 = u.window_count;
    loop {
        if (i == 0u) {
            break;
        }
        i = i - 1u;
        let w = windows[i];
        if (point_in_rounded_rect(px, py, w)) {
            return WindowHit(w.owner_id, w.flags, i + 1u, w.slot_idx);
        }
    }
    return WindowHit(0u, 0u, 0u, FLOOR_LEDGE_SLOT);
}

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= u.grid_size.x || gid.y >= u.grid_size.y) {
        return;
    }

    let px = (f32(gid.x) + 0.5) * u.cell_px;
    let py = (f32(gid.y) + 0.5) * u.cell_px;

    let hit = find_window_at(px, py);
    var owner_here = hit.owner_id;
    var slot_here = hit.slot_idx;
    var flags: u32 = 0u;

    if (owner_here != 0u) {
        let is_panel = (hit.flags & 1u) != 0u;
        if (is_panel) {
            flags = flags | MASK_IS_PANEL;
        }
        flags = flags | ((hit.z_rank & 0xFFFFu) << 8u);

        let above = find_window_at(px, py - u.cell_px);
        if (gid.y > 0u && (above.z_rank < hit.z_rank || (is_panel && above.owner_id != owner_here))) {
            flags = flags | MASK_IS_SURFACE;
        }
        let below = find_window_at(px, py + u.cell_px);
        if (gid.y + 1u < u.grid_size.y && below.z_rank < hit.z_rank) {
            flags = flags | MASK_IS_BOTTOM_EDGE;
        }
        if (gid.y == 0u && (hit.flags & 2u) == 0u) {
            flags = flags | MASK_IS_TOP_BEZEL;
        }
    } else if (gid.y == 0u) {
        owner_here = TOP_EDGE_OWNER_ID;
        slot_here = FLOOR_LEDGE_SLOT;
        flags = flags | MASK_IS_BOTTOM_EDGE | MASK_IS_TOP_BEZEL;
    } else if (gid.y + 1u == u.grid_size.y) {
        owner_here = FLOOR_OWNER_ID;
        slot_here = FLOOR_LEDGE_SLOT;
        flags = flags | MASK_IS_SURFACE | MASK_IS_PANEL | (0xFFFFu << 8u);
    }

    let idx = gid.y * u.grid_size.x + gid.x;
    mask_grid[idx] = MaskCell(owner_here, flags, slot_here, 0u);
}
