//! Desktop wallpaper discovery, mtime-cached RGBA8 decoding (Tier 2 Liquid Glass),
//! and lower-quarter shadow-tint sampling for Linux (KDE Plasma, GNOME, `~/.fehbg`, solid color).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use de_core::types::BackdropImage;

pub use crate::windows::backdrop::{
    DEFAULT_SHADOW_TINT, DecodedWallpaper, compute_bottom_quarter_rgb, decode_wallpaper_bytes,
    decode_wallpaper_file, harmonize_shadow_tint, tint_changed,
};

/// Discovered desktop wallpaper source on Linux.
#[derive(Debug, Clone, PartialEq)]
pub enum WallpaperSource {
    ImageFile(PathBuf),
    SolidColor([f32; 3]),
    None,
}

/// Output of a single `WallpaperWatcher::poll_wallpaper` tick.
#[derive(Debug, Clone)]
pub struct WallpaperPollResult {
    /// Emitted when the harmonized lower-quarter shadow tint changed (or on initial sample).
    pub shadow_tint: Option<[f32; 3]>,
    /// Emitted when a wallpaper image was newly discovered or its file mtime changed.
    pub backdrop: Option<BackdropImage>,
    /// Whether a valid decoded wallpaper image is currently active.
    pub has_wallpaper: bool,
}

/// Stateful wallpaper poller with `(PathBuf, Option<SystemTime>)` mtime caching so unchanged
/// wallpaper files are never re-read or re-decoded.
#[derive(Debug, Default)]
pub struct WallpaperWatcher {
    cached_key: Option<(PathBuf, Option<SystemTime>)>,
    last_tint: Option<[f32; 3]>,
    has_wallpaper: bool,
    revision: u64,
}

impl WallpaperWatcher {
    pub fn new() -> Self {
        Self::default()
    }

    /// Discovers the active desktop wallpaper and decodes it only if the path or mtime changed.
    pub fn poll_wallpaper(&mut self) -> WallpaperPollResult {
        let source = discover_wallpaper_source();
        self.poll_source(source)
    }

    /// Processes a pre-discovered `WallpaperSource` (separated for deterministic unit testing).
    pub fn poll_source(&mut self, source: WallpaperSource) -> WallpaperPollResult {
        match source {
            WallpaperSource::ImageFile(path) => {
                let mtime = fs::metadata(&path).ok().and_then(|m| m.modified().ok());
                let key = (path.clone(), mtime);
                if self.cached_key.as_ref() == Some(&key) && self.has_wallpaper {
                    return WallpaperPollResult {
                        shadow_tint: None,
                        backdrop: None,
                        has_wallpaper: true,
                    };
                }

                self.revision = self.revision.saturating_add(1);
                if let Some(decoded) = decode_wallpaper_file(&path, self.revision) {
                    self.cached_key = Some(key);
                    self.has_wallpaper = true;
                    let shadow_tint = if tint_changed(self.last_tint, decoded.shadow_tint) {
                        self.last_tint = Some(decoded.shadow_tint);
                        Some(decoded.shadow_tint)
                    } else {
                        None
                    };
                    return WallpaperPollResult {
                        shadow_tint,
                        backdrop: Some(decoded.image),
                        has_wallpaper: true,
                    };
                }

                // Decode failed: fall back cleanly without crashing.
                self.cached_key = None;
                self.has_wallpaper = false;
                let shadow_tint = if self.last_tint.is_none() {
                    self.last_tint = Some(DEFAULT_SHADOW_TINT);
                    Some(DEFAULT_SHADOW_TINT)
                } else {
                    None
                };
                WallpaperPollResult {
                    shadow_tint,
                    backdrop: None,
                    has_wallpaper: false,
                }
            }
            WallpaperSource::SolidColor(rgb) => {
                self.cached_key = None;
                self.has_wallpaper = false;
                let tint = harmonize_shadow_tint(rgb);
                let shadow_tint = if tint_changed(self.last_tint, tint) {
                    self.last_tint = Some(tint);
                    Some(tint)
                } else {
                    None
                };
                WallpaperPollResult {
                    shadow_tint,
                    backdrop: None,
                    has_wallpaper: false,
                }
            }
            WallpaperSource::None => {
                self.cached_key = None;
                self.has_wallpaper = false;
                let shadow_tint = if self.last_tint.is_none() {
                    self.last_tint = Some(DEFAULT_SHADOW_TINT);
                    Some(DEFAULT_SHADOW_TINT)
                } else {
                    None
                };
                WallpaperPollResult {
                    shadow_tint,
                    backdrop: None,
                    has_wallpaper: false,
                }
            }
        }
    }
}

/// Attempts to sample the lower-quarter tint of the current desktop wallpaper.
/// Falls back to `DEFAULT_SHADOW_TINT` if unavailable or unsupported format.
pub fn sample_wallpaper_shadow_tint() -> [f32; 3] {
    match discover_wallpaper_source() {
        WallpaperSource::ImageFile(path) => decode_wallpaper_file(&path, 1)
            .map(|d| d.shadow_tint)
            .unwrap_or(DEFAULT_SHADOW_TINT),
        WallpaperSource::SolidColor(rgb) => harmonize_shadow_tint(rgb),
        WallpaperSource::None => DEFAULT_SHADOW_TINT,
    }
}

/// Backwards-compatible alias for `sample_wallpaper_shadow_tint`.
pub fn detect_wallpaper_tint() -> [f32; 3] {
    sample_wallpaper_shadow_tint()
}

/// Discovers the current Linux desktop wallpaper file or solid color across KDE, GNOME, and `~/.fehbg`.
pub fn discover_wallpaper_source() -> WallpaperSource {
    let mut fallback_color: Option<[f32; 3]> = None;

    match discover_kde_wallpaper() {
        WallpaperSource::ImageFile(p) => return WallpaperSource::ImageFile(p),
        WallpaperSource::SolidColor(c) => fallback_color = Some(c),
        WallpaperSource::None => {}
    }

    match discover_gnome_wallpaper() {
        WallpaperSource::ImageFile(p) => return WallpaperSource::ImageFile(p),
        WallpaperSource::SolidColor(c) => {
            if fallback_color.is_none() {
                fallback_color = Some(c);
            }
        }
        WallpaperSource::None => {}
    }

    if let Some(p) = discover_fehbg_wallpaper() {
        return WallpaperSource::ImageFile(p);
    }

    match fallback_color {
        Some(c) => WallpaperSource::SolidColor(c),
        None => WallpaperSource::None,
    }
}

fn discover_kde_wallpaper() -> WallpaperSource {
    let Some(config_home) = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    else {
        return WallpaperSource::None;
    };
    let appletsrc = config_home.join("plasma-org.kde.plasma.desktop-appletsrc");
    let Ok(text) = fs::read_to_string(appletsrc) else {
        return WallpaperSource::None;
    };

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
            let trimmed = val.trim();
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

    if let Some(raw_path) = image_candidate
        && let Some(decoded_path) = decode_file_uri(&raw_path)
        && let Some(resolved) = resolve_kde_image_path(&decoded_path)
    {
        return WallpaperSource::ImageFile(resolved);
    }

    if let Some(col_str) = color_candidate
        && let Some(rgb) = parse_rgb_string(&col_str)
    {
        return WallpaperSource::SolidColor(rgb);
    }

    WallpaperSource::None
}

fn is_supported_wallpaper_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("png")
                || ext.eq_ignore_ascii_case("jpg")
                || ext.eq_ignore_ascii_case("jpeg")
                || ext.eq_ignore_ascii_case("webp")
        })
}

fn pick_largest_image_in_dir(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut best: Option<(u64, PathBuf)> = None;
    for entry in entries.flatten() {
        let p = entry.path();
        if is_supported_wallpaper_ext(&p)
            && let Ok(meta) = p.metadata()
            && meta.is_file()
        {
            let len = meta.len();
            if best.as_ref().is_none_or(|(b, _)| len > *b) {
                best = Some((len, p));
            }
        }
    }
    best.map(|(_, p)| p)
}

fn resolve_kde_image_path(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_path_buf());
    }
    if path.is_dir() {
        // KDE wallpaper packages store PNG/JPEG/WebP variants inside `contents/images/`.
        if let Some(p) = pick_largest_image_in_dir(&path.join("contents/images")) {
            return Some(p);
        }
        if let Some(p) = pick_largest_image_in_dir(&path.join("contents/images_dark")) {
            return Some(p);
        }
    }
    None
}

fn query_gsettings_background(key: &str) -> Option<String> {
    let out = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.background", key])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

fn discover_gnome_wallpaper() -> WallpaperSource {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    if !desktop.to_ascii_lowercase().contains("gnome") {
        return WallpaperSource::None;
    }

    let scheme = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default();

    let keys: &[&str] = if scheme.contains("prefer-dark") {
        &["picture-uri-dark", "picture-uri"]
    } else {
        &["picture-uri", "picture-uri-dark"]
    };

    for key in keys {
        if let Some(raw) = query_gsettings_background(key)
            && let Some(path) = decode_file_uri(&raw)
            && path.is_file()
        {
            return WallpaperSource::ImageFile(path);
        }
    }

    if let Some(raw) = query_gsettings_background("primary-color")
        && let Some(rgb) = parse_rgb_string(raw.trim().trim_matches('\''))
    {
        return WallpaperSource::SolidColor(rgb);
    }

    WallpaperSource::None
}

fn discover_fehbg_wallpaper() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let fehbg = home.join(".fehbg");
    let text = fs::read_to_string(fehbg).ok()?;
    let path = parse_fehbg_path(&text)?;
    path.is_file().then_some(path)
}

/// Extracts the wallpaper file path from a `~/.fehbg` shell script generated by `feh`.
pub fn parse_fehbg_path(contents: &str) -> Option<PathBuf> {
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let tokens = split_shell_tokens(line);
        if tokens.first().is_none_or(|t| !t.ends_with("feh")) {
            continue;
        }
        for tok in tokens.iter().skip(1).rev() {
            if !tok.starts_with('-') && !tok.is_empty() {
                return Some(PathBuf::from(tok));
            }
        }
    }
    None
}

fn split_shell_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;

    while let Some(c) = chars.next() {
        match c {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '\\' if !in_single => {
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

/// Decodes a `file://` URI (with `%XX` percent-encoding) or a plain filesystem path into `PathBuf`.
pub fn decode_file_uri(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim().trim_matches(|c| c == '\'' || c == '"').trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(rest) = trimmed.strip_prefix("file://") {
        let path_part = rest.strip_prefix("localhost").unwrap_or(rest);
        let decoded = percent_decode(path_part);
        if decoded.is_empty() {
            None
        } else {
            Some(PathBuf::from(decoded))
        }
    } else {
        Some(PathBuf::from(trimmed))
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decodes a PNG/JPEG/WebP image and averages its lower quarter into `[r, g, b]` in `0.0..=1.0`.
pub fn sample_png_bottom_quarter(path: &Path) -> Option<[f32; 3]> {
    let decoded = decode_wallpaper_file(path, 1)?;
    compute_bottom_quarter_rgb(decoded.image.width, decoded.image.height, &decoded.image.rgba8)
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

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, RgbaImage};

    #[test]
    fn parses_hex_and_csv_colors_and_harmonizes() {
        assert_eq!(
            parse_rgb_string("#ff0080").map(|c| (c[0] * 255.0).round() as u8),
            Some(255)
        );
        assert_eq!(
            parse_rgb_string("30, 60, 120").map(|c| (c[2] * 255.0).round() as u8),
            Some(120)
        );
        let tint = harmonize_shadow_tint([0.1, 0.1, 0.2]);
        assert!(tint[0] >= 0.52 && tint[2] >= 0.68);
    }

    #[test]
    fn percent_decodes_file_uris_with_spaces_and_unicode() {
        assert_eq!(
            decode_file_uri("'file:///home/user/My%20Wallpapers/snow%201.jpg'"),
            Some(PathBuf::from("/home/user/My Wallpapers/snow 1.jpg"))
        );
        assert_eq!(
            decode_file_uri("file://localhost/tmp/%D1%81%D0%BD%D0%B5%D0%B3.webp"),
            Some(PathBuf::from("/tmp/снег.webp"))
        );
        // Plain filesystem path without file:// keeps literal percent characters intact.
        assert_eq!(
            decode_file_uri("/home/user/100%snow.png"),
            Some(PathBuf::from("/home/user/100%snow.png"))
        );
        assert_eq!(decode_file_uri("   "), None);
    }

    #[test]
    fn parses_fehbg_wallpaper_paths() {
        let fehbg = "#!/bin/sh\nfeh --no-fehbg --bg-fill '/home/user/My Wallpapers/winter 01.jpg'\n";
        assert_eq!(
            parse_fehbg_path(fehbg),
            Some(PathBuf::from("/home/user/My Wallpapers/winter 01.jpg"))
        );
    }

    #[test]
    fn watcher_caches_unchanged_file_by_mtime_and_reloads_on_change() {
        let dir = std::env::temp_dir().join(format!(
            "de_wp_watcher_test_{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        let file_a = dir.join("wall_a.png");
        let file_b = dir.join("wall_b.jpg");

        let img_a = RgbaImage::from_pixel(64, 64, Rgba([40, 80, 200, 255]));
        img_a.save_with_format(&file_a, ImageFormat::Png).unwrap();

        let img_b = RgbaImage::from_pixel(64, 64, Rgba([220, 120, 40, 255]));
        image::DynamicImage::ImageRgba8(img_b)
            .to_rgb8()
            .save_with_format(&file_b, ImageFormat::Jpeg)
            .unwrap();

        let mut watcher = WallpaperWatcher::new();

        // First poll decodes and returns revision 1.
        let r1 = watcher.poll_source(WallpaperSource::ImageFile(file_a.clone()));
        assert!(r1.has_wallpaper);
        assert!(r1.shadow_tint.is_some());
        let b1 = r1.backdrop.expect("first poll should decode wallpaper");
        assert_eq!(b1.revision, 1);
        assert_eq!((b1.width, b1.height), (64, 64));

        // Second poll of same file with unchanged mtime hits cache (0 decodes).
        let r2 = watcher.poll_source(WallpaperSource::ImageFile(file_a.clone()));
        assert!(r2.has_wallpaper);
        assert!(r2.backdrop.is_none());
        assert!(r2.shadow_tint.is_none());

        // Switching to a new wallpaper file decodes and increments revision monotonically.
        let r3 = watcher.poll_source(WallpaperSource::ImageFile(file_b.clone()));
        assert!(r3.has_wallpaper);
        let b3 = r3.backdrop.expect("new wallpaper should decode");
        assert_eq!(b3.revision, 2);
        assert!(r3.shadow_tint.is_some());

        let _ = fs::remove_dir_all(&dir);
    }
}
