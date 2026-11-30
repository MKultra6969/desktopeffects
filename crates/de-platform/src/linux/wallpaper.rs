//! Lightweight desktop wallpaper shadow-tint sampler (every ~15 seconds).
//!
//! Reads the active KDE Plasma or GNOME wallpaper path/color and averages the bottom quarter
//! of PNG images (or solid color configs) to produce a subtle `[r, g, b]` shadow tint for
//! snowdrifts so they harmonize with the user's desktop background.

use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DEFAULT_SHADOW_TINT: [f32; 3] = [0.76, 0.87, 0.98];

/// Attempts to sample the lower-quarter tint of the current desktop wallpaper.
/// Falls back to `DEFAULT_SHADOW_TINT` if unavailable or unsupported format.
pub fn sample_wallpaper_shadow_tint() -> [f32; 3] {
    if let Some(tint) = sample_kde_wallpaper_tint() {
        return tint;
    }
    if let Some(tint) = sample_gnome_wallpaper_tint() {
        return tint;
    }
    DEFAULT_SHADOW_TINT
}

fn sample_kde_wallpaper_tint() -> Option<[f32; 3]> {
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    let appletsrc = config_home.join("plasma-org.kde.plasma.desktop-appletsrc");
    let text = fs::read_to_string(appletsrc).ok()?;

    let mut image_candidate: Option<String> = None;
    let mut color_candidate: Option<String> = None;
    let mut in_wallpaper_section = false;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_wallpaper_section = line.contains("[Wallpaper]");
            continue;
        }
        if !in_wallpaper_section {
            continue;
        }
        if let Some(val) = line.strip_prefix("Image=") {
            let trimmed = val.trim().trim_start_matches("file://");
            if !trimmed.is_empty() {
                image_candidate = Some(trimmed.to_string());
            }
        } else if let Some(val) = line.strip_prefix("Color=") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                color_candidate = Some(trimmed.to_string());
            }
        }
    }

    if let Some(path_str) = image_candidate {
        let path = resolve_kde_image_path(Path::new(&path_str));
        if let Some(p) = path
            && let Some(rgb) = sample_png_bottom_quarter(&p)
        {
            return Some(harmonize_shadow_tint(rgb));
        }
    }

    if let Some(col_str) = color_candidate
        && let Some(rgb) = parse_rgb_string(&col_str)
    {
        return Some(harmonize_shadow_tint(rgb));
    }

    None
}

fn resolve_kde_image_path(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_path_buf());
    }
    if path.is_dir() {
        // KDE wallpaper packages place images inside `contents/images/`.
        let images_dir = path.join("contents/images");
        if let Ok(entries) = fs::read_dir(&images_dir) {
            let mut best: Option<(u64, PathBuf)> = None;
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
                    && let Ok(meta) = p.metadata()
                {
                    let len = meta.len();
                    if best.as_ref().is_none_or(|(b, _)| len > *b) {
                        best = Some((len, p));
                    }
                }
            }
            if let Some((_, p)) = best {
                return Some(p);
            }
        }
    }
    None
}

fn sample_gnome_wallpaper_tint() -> Option<[f32; 3]> {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    if !desktop.to_ascii_lowercase().contains("gnome") {
        return None;
    }

    let scheme = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default();
    let key = if scheme.contains("prefer-dark") {
        "picture-uri-dark"
    } else {
        "picture-uri"
    };

    if let Ok(out) = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.background", key])
        .output()
        && out.status.success()
        && let Ok(raw) = String::from_utf8(out.stdout)
    {
        let trimmed = raw.trim().trim_matches('\'').trim_start_matches("file://");
        if !trimmed.is_empty()
            && let Some(rgb) = sample_png_bottom_quarter(Path::new(trimmed))
        {
            return Some(harmonize_shadow_tint(rgb));
        }
    }

    if let Ok(out) = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.background", "primary-color"])
        .output()
        && out.status.success()
        && let Ok(raw) = String::from_utf8(out.stdout)
        && let Some(rgb) = parse_rgb_string(raw.trim().trim_matches('\''))
    {
        return Some(harmonize_shadow_tint(rgb));
    }

    None
}

/// Decodes a PNG and averages its lower quarter into `[r, g, b]` in `0.0..=1.0`.
pub fn sample_png_bottom_quarter(path: &Path) -> Option<[f32; 3]> {
    let ext = path.extension()?.to_str()?;
    if !ext.eq_ignore_ascii_case("png") {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info().clone();
    let buf_size = reader.output_buffer_size()?;
    // Guard against absurdly huge files in memory.
    if buf_size > 64 * 1024 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; buf_size];
    let frame = reader.next_frame(&mut buf).ok()?;
    let bytes = &buf[..frame.buffer_size()];
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w == 0 || h == 0 {
        return None;
    }

    let channels = match info.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Indexed => return None,
    };

    let y_start = (h * 3) / 4;
    let step_x = (w / 64).max(1);
    let step_y = ((h - y_start) / 16).max(1);
    let stride = w * channels;

    let mut sum = [0.0f64; 3];
    let mut count = 0u64;

    for y in (y_start..h).step_by(step_y) {
        let row = &bytes[y * stride..(y + 1) * stride];
        for x in (0..w).step_by(step_x) {
            let idx = x * channels;
            let (r, g, b) = match channels {
                1 => {
                    let v = row[idx] as f64 / 255.0;
                    (v, v, v)
                }
                2 => {
                    let v = row[idx] as f64 / 255.0;
                    (v, v, v)
                }
                3 | 4 => (
                    row[idx] as f64 / 255.0,
                    row[idx + 1] as f64 / 255.0,
                    row[idx + 2] as f64 / 255.0,
                ),
                _ => continue,
            };
            sum[0] += r;
            sum[1] += g;
            sum[2] += b;
            count += 1;
        }
    }

    if count == 0 {
        return None;
    }

    Some([
        (sum[0] / count as f64) as f32,
        (sum[1] / count as f64) as f32,
        (sum[2] / count as f64) as f32,
    ])
}

/// Parses `#RRGGBB` or `R,G,B` (0..255) into `[r, g, b]` in `0.0..=1.0`.
pub fn parse_rgb_string(raw: &str) -> Option<[f32; 3]> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix('#')
        && hex.len() == 6
    {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()? as f32 / 255.0;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()? as f32 / 255.0;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()? as f32 / 255.0;
        return Some([r, g, b]);
    }
    let parts: Vec<&str> = s.split(',').collect();
    if parts.len() == 3 {
        let r = parts[0].trim().parse::<u8>().ok()? as f32 / 255.0;
        let g = parts[1].trim().parse::<u8>().ok()? as f32 / 255.0;
        let b = parts[2].trim().parse::<u8>().ok()? as f32 / 255.0;
        return Some([r, g, b]);
    }
    None
}

/// Blends the raw wallpaper sample with snow's natural cool ice shadow so drifts stay bright
/// and crisp while subtly harmonizing with the wallpaper hue.
pub fn harmonize_shadow_tint(sample: [f32; 3]) -> [f32; 3] {
    let lum = 0.2126 * sample[0] + 0.7152 * sample[1] + 0.0722 * sample[2];
    let lift = if lum < 0.45 { 0.45 - lum } else { 0.0 };
    [
        (DEFAULT_SHADOW_TINT[0] * 0.62 + (sample[0] + lift * 0.55) * 0.38).clamp(0.52, 0.96),
        (DEFAULT_SHADOW_TINT[1] * 0.62 + (sample[1] + lift * 0.60) * 0.38).clamp(0.58, 0.98),
        (DEFAULT_SHADOW_TINT[2] * 0.62 + (sample[2] + lift * 0.65) * 0.38).clamp(0.68, 1.00),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_and_csv_colors_and_harmonizes() {
        assert_eq!(parse_rgb_string("#ff0080").map(|c| (c[0] * 255.0).round() as u8), Some(255));
        assert_eq!(parse_rgb_string("30, 60, 120").map(|c| (c[2] * 255.0).round() as u8), Some(120));
        let tint = harmonize_shadow_tint([0.1, 0.1, 0.2]);
        assert!(tint[0] >= 0.52 && tint[2] >= 0.68);
    }
}
