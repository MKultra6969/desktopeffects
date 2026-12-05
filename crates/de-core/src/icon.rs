//! Procedural bundled application icon helpers shared across UI windows and system trays.

/// Generates an anti-aliased RGBA8 (`size x size`) winter snowflake emblem icon.
pub fn generate_snowflake_rgba(size: u32) -> Vec<u8> {
    let s = size.max(1);
    let mut out = vec![0u8; (s * s * 4) as usize];
    let center = (s as f32) * 0.5;
    let half = center;
    let corner_r = (s as f32) * 0.22;
    let box_extent = half - (s as f32) * 0.06 - corner_r;

    for y in 0..s {
        for x in 0..s {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let dx = px - center;
            let dy = py - center;

            // Rounded-square winter night gradient badge SDF
            let qx = dx.abs() - box_extent;
            let qy = dy.abs() - box_extent;
            let badge_dist =
                (qx.max(0.0).hypot(qy.max(0.0))) + qx.max(qy).min(0.0) - corner_r;
            let badge_alpha = (0.75 - badge_dist).clamp(0.0, 1.0);
            if badge_alpha <= 0.001 {
                continue;
            }

            let grad_t = ((px + py) / (2.0 * s as f32)).clamp(0.0, 1.0);
            let mut r = 18.0 + 18.0 * grad_t;
            let mut g = 34.0 + 46.0 * grad_t;
            let mut b = 68.0 + 78.0 * grad_t;

            // Subtle inner ice border glow
            if badge_dist > -((s as f32) * 0.055) {
                r += 28.0;
                g += 52.0;
                b += 78.0;
            }

            // 6-pointed symmetric snowflake distance field
            let nx = dx / half;
            let ny = dy / half;
            let dist_origin = nx.hypot(ny);
            let mut flake = 0.0f32;

            if dist_origin < 0.72 {
                let angle = ny.atan2(nx);
                let sector = std::f32::consts::FRAC_PI_3;
                let a = ((angle % sector) + sector) % sector - sector * 0.5;
                let sx = dist_origin * a.cos();
                let sy = dist_origin * a.sin().abs();

                // Main radial arm
                let arm_d = sy.max((sx - 0.64).max(0.0)).max((-sx).max(0.0));
                // V-shaped crystal chevron branch along each arm
                let bx = sx - 0.34;
                let branch_proj = (bx * 0.65 + sy * 0.76).clamp(0.0, 0.24);
                let branch_d = (bx - branch_proj * 0.65).hypot(sy - branch_proj * 0.76);
                let min_d = arm_d.min(branch_d).min((dist_origin - 0.09).max(0.0));

                let thickness = 0.045;
                let aa = (1.6 / s as f32).max(0.02);
                flake = ((thickness - min_d) / aa).clamp(0.0, 1.0);
            }

            r = r * (1.0 - flake) + 238.0 * flake;
            g = g * (1.0 - flake) + 248.0 * flake;
            b = b * (1.0 - flake) + 255.0 * flake;

            let idx = ((y * s + x) * 4) as usize;
            out[idx] = r.round().clamp(0.0, 255.0) as u8;
            out[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
            out[idx + 2] = b.round().clamp(0.0, 255.0) as u8;
            out[idx + 3] = (badge_alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    out
}

/// Generates an anti-aliased monochrome white RGBA8 (`size x size`) snowflake template icon
/// with a transparent background, suited for macOS Menu Bar template icons (`isTemplate = true`).
pub fn generate_snowflake_template_rgba(size: u32) -> Vec<u8> {
    let s = size.max(1);
    let mut out = vec![0u8; (s * s * 4) as usize];
    let center = (s as f32) * 0.5;
    let half = center;

    for y in 0..s {
        for x in 0..s {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let dx = px - center;
            let dy = py - center;

            let nx = dx / half;
            let ny = dy / half;
            let dist_origin = nx.hypot(ny);
            if dist_origin >= 0.88 {
                continue;
            }

            let angle = ny.atan2(nx);
            let sector = std::f32::consts::FRAC_PI_3;
            let a = ((angle % sector) + sector) % sector - sector * 0.5;
            let sx = dist_origin * a.cos();
            let sy = dist_origin * a.sin().abs();

            // Main radial arm extending to ~0.78 for strong legibility at 22pt @2x.
            let arm_d = sy.max((sx - 0.76).max(0.0)).max((-sx).max(0.0));
            // V-shaped crystal chevron branch along each arm.
            let bx = sx - 0.40;
            let branch_proj = (bx * 0.65 + sy * 0.76).clamp(0.0, 0.28);
            let branch_d = (bx - branch_proj * 0.65).hypot(sy - branch_proj * 0.76);
            let min_d = arm_d.min(branch_d).min((dist_origin - 0.11).max(0.0));

            let thickness = 0.062;
            let aa = (1.8 / s as f32).max(0.025);
            let alpha = ((thickness - min_d) / aa).clamp(0.0, 1.0);
            if alpha <= 0.001 {
                continue;
            }

            let idx = ((y * s + x) * 4) as usize;
            out[idx] = 255;
            out[idx + 1] = 255;
            out[idx + 2] = 255;
            out[idx + 3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    out
}

/// Converts RGBA8 pixels into big-endian ARGB32 bytes required by D-Bus `StatusNotifierItem`.
pub fn rgba_to_argb_pixmap(rgba: &[u8]) -> Vec<u8> {
    let mut argb = Vec::with_capacity(rgba.len());
    for px in rgba.as_chunks::<4>().0 {
        argb.push(px[3]);
        argb.push(px[0]);
        argb.push(px[1]);
        argb.push(px[2]);
    }
    argb
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snowflake_icon_has_expected_dimensions_and_argb_order() {
        let rgba = generate_snowflake_rgba(32);
        assert_eq!(rgba.len(), 32 * 32 * 4);
        let center_idx = (16 * 32 + 16) * 4;
        assert!(rgba[center_idx + 3] > 200);
        let argb = rgba_to_argb_pixmap(&rgba);
        assert_eq!(argb.len(), rgba.len());
        assert_eq!(argb[center_idx], rgba[center_idx + 3]);
        assert_eq!(argb[center_idx + 1], rgba[center_idx]);
    }

    #[test]
    fn snowflake_template_icon_is_white_with_transparent_corners() {
        let size = 44u32;
        let rgba = generate_snowflake_template_rgba(size);
        assert_eq!(rgba.len(), (size * size * 4) as usize);
        // Top-left corner must be completely transparent (no background badge).
        assert_eq!(&rgba[0..4], &[0, 0, 0, 0]);
        // Center pixel must be opaque white.
        let center_idx = ((size / 2) * size + (size / 2)) as usize * 4;
        assert_eq!(rgba[center_idx], 255);
        assert_eq!(rgba[center_idx + 1], 255);
        assert_eq!(rgba[center_idx + 2], 255);
        assert!(rgba[center_idx + 3] > 230);
        // Every non-transparent pixel must be pure white (monochrome template).
        for px in rgba.as_chunks::<4>().0 {
            if px[3] > 0 {
                assert_eq!(&px[0..3], &[255, 255, 255]);
            }
        }
    }
}
