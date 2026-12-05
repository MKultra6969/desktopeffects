//! macOS self-diagnostics report generator (`--diagnose`).
//!
//! Produces a single plain-text diagnostic report covering build metadata, bundle/App Translocation
//! checks, macOS version (`sw_vers`), GPU adapter, audio output devices, monitors, TCC permissions,
//! window tracking, battery/wallpaper probes, config presence, and recent log tails.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use de_core::config::Config;
use de_core::update::detect_macos_app_bundle;

use crate::macos::permissions::check_permissions;

/// Number of trailing lines captured from each macOS log file in `--diagnose`.
pub const DIAGNOSE_LOG_TAIL_LINES: usize = 60;

/// Resolves the standard macOS user log directory (`~/Library/Logs/DesktopEffects`).
pub fn macos_logs_dir() -> Option<PathBuf> {
    directories::BaseDirs::new()
        .map(|dirs| dirs.home_dir().to_path_buf())
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        })
        .map(|home| home.join("Library").join("Logs").join("DesktopEffects"))
}

/// Returns `true` when `path` appears to be running from macOS App Translocation
/// (`/AppTranslocation/`) or a mounted disk image volume (`/Volumes/`).
pub fn is_app_translocated_path(path: &Path) -> bool {
    let display = path.to_string_lossy();
    display.contains("/AppTranslocation/") || display.starts_with("/Volumes/")
}

/// Returns at most the trailing `max_lines` lines from `content`, joined with `\n`.
pub fn format_log_tail(content: &str, max_lines: usize) -> String {
    if max_lines == 0 {
        return String::new();
    }
    let lines: Vec<&str> = content.lines().collect();
    if lines.len() <= max_lines {
        lines.join("\n")
    } else {
        lines[lines.len() - max_lines..].join("\n")
    }
}

/// Collects and formats a comprehensive plain-text diagnostic report for `--diagnose`.
///
/// Works on macOS (probing AppKit/CoreGraphics/IOKit/ImageIO/TCC) and also produces a clean
/// cross-platform summary on Linux and Windows.
pub fn run_macos_diagnostics(gpu_info: &str, audio_devices: &[String]) -> String {
    let mut out = String::with_capacity(4096);

    let _ = writeln!(out, "=== DesktopEffects Diagnostics ===");
    let _ = writeln!(out, "version: {}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(out, "os: {}", std::env::consts::OS);
    let _ = writeln!(out, "arch: {}", std::env::consts::ARCH);

    match std::env::current_exe() {
        Ok(exe) => {
            let _ = writeln!(out, "current_exe: {}", exe.display());
            match detect_macos_app_bundle(&exe) {
                Some(bundle) => {
                    let _ = writeln!(out, "app_bundle: {}", bundle.display());
                }
                None => {
                    let _ = writeln!(out, "app_bundle: (none — standalone binary)");
                }
            }
            if is_app_translocated_path(&exe) {
                let _ = writeln!(
                    out,
                    "WARNING: executable is running from App Translocation or /Volumes/; move DesktopEffects.app to /Applications and run `xattr -cr /Applications/DesktopEffects.app`"
                );
            }
        }
        Err(err) => {
            let _ = writeln!(out, "current_exe: <error: {err}>");
        }
    }

    for var in [
        "DE_MACOS_WINDOW_LEVEL",
        "DE_MACOS_ALPHA_MODE",
        "DE_MACOS_RENDER_SCALE",
        "DE_MACOS_NO_CLICK_MONITOR",
    ] {
        if let Ok(val) = std::env::var(var) {
            let _ = writeln!(out, "env.{var}: {val}");
        }
    }

    #[cfg(target_os = "macos")]
    append_macos_version_section(&mut out);

    let _ = writeln!(out, "\n=== GPU Adapter ===");
    let trimmed_gpu = gpu_info.trim();
    if trimmed_gpu.is_empty() {
        let _ = writeln!(out, "(not available)");
    } else {
        let _ = writeln!(out, "{trimmed_gpu}");
    }

    let _ = writeln!(out, "\n=== Audio Output Devices ({}) ===", audio_devices.len());
    if audio_devices.is_empty() {
        let _ = writeln!(out, "(none detected)");
    } else {
        for dev in audio_devices {
            let _ = writeln!(out, "  - {dev}");
        }
    }

    #[cfg(target_os = "macos")]
    append_macos_runtime_sections(&mut out);

    #[cfg(not(target_os = "macos"))]
    {
        let perms = check_permissions();
        let _ = writeln!(out, "\n=== macOS Runtime Probes ===");
        let _ = writeln!(
            out,
            "(skipped on {}; accessibility_trusted={}, screen_recording_granted={})",
            std::env::consts::OS,
            perms.accessibility_trusted,
            perms.screen_recording_granted
        );
    }

    append_config_and_logs_section(&mut out);

    out
}

#[cfg(target_os = "macos")]
fn append_macos_version_section(out: &mut String) {
    let _ = writeln!(out, "\n=== macOS Version (sw_vers) ===");
    match std::process::Command::new("sw_vers").output() {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            for line in text.lines() {
                let _ = writeln!(out, "  {line}");
            }
        }
        Ok(output) => {
            let _ = writeln!(out, "  sw_vers exited with status {}", output.status);
        }
        Err(err) => {
            let _ = writeln!(out, "  failed to run sw_vers: {err}");
        }
    }
}

#[cfg(target_os = "macos")]
fn append_macos_runtime_sections(out: &mut String) {
    use std::collections::HashMap;

    use objc2::MainThreadMarker;
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::NSApplication;

    use crate::macos::backdrop::{decode_wallpaper_imageio, query_primary_wallpaper_path};
    use crate::macos::monitors::enumerate_monitors;
    use crate::macos::session::query_on_battery;
    use crate::macos::tracking::{build_window_rects, enumerate_raw_windows};

    autoreleasepool(|_| {
        let (monitors, wallpaper_path) = if let Some(mtm) = MainThreadMarker::new() {
            let _app = NSApplication::sharedApplication(mtm);
            let (primary_height, monitors) = enumerate_monitors(mtm);
            let _ = writeln!(
                out,
                "\n=== Monitors ({}, primary_height={primary_height:.1}) ===",
                monitors.len()
            );
            for m in &monitors {
                let _ = writeln!(
                    out,
                    "  - id={} name={:?} scale={:.2}x refresh={:.1}Hz cocoa={:?} quartz={:?} work={:?} physical={}x{}@({},{})",
                    m.monitor.id,
                    m.monitor.name,
                    m.monitor.scale_factor,
                    m.monitor.refresh_hz,
                    m.cocoa_frame,
                    m.quartz_bounds,
                    m.quartz_work_bounds,
                    m.monitor.width,
                    m.monitor.height,
                    m.monitor.x,
                    m.monitor.y,
                );
            }
            let wp = query_primary_wallpaper_path(mtm);
            (monitors, wp)
        } else {
            let _ = writeln!(out, "\n=== Monitors ===");
            let _ = writeln!(out, "  unavailable (not running on the main thread)");
            (Vec::new(), None)
        };

        let perms = check_permissions();
        let _ = writeln!(out, "\n=== Permissions (TCC) ===");
        let _ = writeln!(
            out,
            "  accessibility_trusted: {}",
            perms.accessibility_trusted
        );
        let _ = writeln!(
            out,
            "  screen_recording_granted: {}",
            perms.screen_recording_granted
        );

        let mut pid_cache = HashMap::new();
        let raw_windows = enumerate_raw_windows(&mut pid_cache);
        let current_pid = std::process::id() as i32;
        let tracked = build_window_rects(&raw_windows, current_pid, &monitors);
        let missing_owner = raw_windows.iter().filter(|w| w.owner_name.is_none()).count();
        let pid_fallback_resolved = raw_windows
            .iter()
            .filter(|w| w.owner_name.is_none() && w.resolved_app_name.is_some())
            .count();

        let _ = writeln!(out, "\n=== Window Tracking ===");
        let _ = writeln!(
            out,
            "  raw_windows={} tracked_windows={} owner_name_missing={} pid_fallback_resolved={}",
            raw_windows.len(),
            tracked.len(),
            missing_owner,
            pid_fallback_resolved
        );
        for w in tracked.iter().take(5) {
            let _ = writeln!(
                out,
                "  - id={} z={} class={:?} rect=({},{},{}x{}) fullscreen={} maximized={}",
                w.id,
                w.z_order,
                w.app_class,
                w.x,
                w.y,
                w.width,
                w.height,
                w.is_fullscreen,
                w.is_maximized,
            );
        }

        let _ = writeln!(out, "\n=== Power & Wallpaper ===");
        match query_on_battery() {
            Some(true) => {
                let _ = writeln!(out, "  power_source: battery/UPS");
            }
            Some(false) => {
                let _ = writeln!(out, "  power_source: AC power");
            }
            None => {
                let _ = writeln!(out, "  power_source: unavailable (desktop Mac / no battery)");
            }
        }
        match wallpaper_path {
            Some(path) => {
                let _ = writeln!(out, "  wallpaper_path: {}", path.display());
                match decode_wallpaper_imageio(&path, 1) {
                    Some(decoded) => {
                        let _ = writeln!(
                            out,
                            "  wallpaper_imageio: ok ({}x{}, tint=[{:.3}, {:.3}, {:.3}])",
                            decoded.image.width,
                            decoded.image.height,
                            decoded.shadow_tint[0],
                            decoded.shadow_tint[1],
                            decoded.shadow_tint[2],
                        );
                    }
                    None => {
                        let _ = writeln!(out, "  wallpaper_imageio: failed or unsupported format");
                    }
                }
            }
            None => {
                let _ = writeln!(
                    out,
                    "  wallpaper_path: (none or unsupported dynamic/video wallpaper)"
                );
            }
        }
    });
}

fn append_config_and_logs_section(out: &mut String) {
    let _ = writeln!(out, "\n=== Config & Logs ===");
    match Config::default_config_path() {
        Ok(path) => {
            if let Ok(meta) = fs::metadata(&path) {
                let _ = writeln!(
                    out,
                    "  config_path: {} (exists, {} bytes)",
                    path.display(),
                    meta.len()
                );
            } else {
                let _ = writeln!(out, "  config_path: {} (not created yet)", path.display());
            }
        }
        Err(err) => {
            let _ = writeln!(out, "  config_path: <error: {err}>");
        }
    }

    if let Some(log_dir) = macos_logs_dir() {
        let _ = writeln!(out, "  macos_logs_dir: {}", log_dir.display());
        for filename in ["desktopeffects.log", "crash.log"] {
            let log_path = log_dir.join(filename);
            match fs::read_to_string(&log_path) {
                Ok(content) => {
                    let tail = format_log_tail(&content, DIAGNOSE_LOG_TAIL_LINES);
                    let _ = writeln!(
                        out,
                        "\n--- {filename} (last {DIAGNOSE_LOG_TAIL_LINES} lines) ---"
                    );
                    if tail.is_empty() {
                        let _ = writeln!(out, "(empty)");
                    } else {
                        let _ = writeln!(out, "{tail}");
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    let _ = writeln!(out, "  {filename}: (not present)");
                }
                Err(err) => {
                    let _ = writeln!(out, "  {filename}: <read error: {err}>");
                }
            }
        }
    } else {
        let _ = writeln!(out, "  macos_logs_dir: <home directory unavailable>");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_translocated_and_volumes_paths_are_detected() {
        assert!(is_app_translocated_path(Path::new(
            "/private/var/folders/ab/cd/T/AppTranslocation/1234-5678/d/DesktopEffects.app/Contents/MacOS/desktopeffects"
        )));
        assert!(is_app_translocated_path(Path::new(
            "/Volumes/DesktopEffects/DesktopEffects.app/Contents/MacOS/desktopeffects"
        )));
        assert!(!is_app_translocated_path(Path::new(
            "/Applications/DesktopEffects.app/Contents/MacOS/desktopeffects"
        )));
        assert!(!is_app_translocated_path(Path::new(
            "/Users/alice/Applications/DesktopEffects.app/Contents/MacOS/desktopeffects"
        )));
    }

    #[test]
    fn format_log_tail_limits_lines_and_handles_edge_cases() {
        assert_eq!(format_log_tail("", 60), "");
        assert_eq!(format_log_tail("a\nb\nc", 0), "");
        assert_eq!(format_log_tail("a\nb\nc", 5), "a\nb\nc");
        assert_eq!(format_log_tail("a\nb\nc", 3), "a\nb\nc");
        assert_eq!(format_log_tail("a\nb\nc\nd\ne", 2), "d\ne");
        assert_eq!(format_log_tail("line1\nline2\nline3\n", 2), "line2\nline3");
    }

    #[test]
    fn run_macos_diagnostics_includes_expected_sections() {
        let report = run_macos_diagnostics(
            "adapter: Apple M2 Pro (backend=Metal)",
            &["MacBook Pro Speakers".to_string()],
        );
        assert!(report.contains("=== DesktopEffects Diagnostics ==="));
        assert!(report.contains(env!("CARGO_PKG_VERSION")));
        assert!(report.contains("=== GPU Adapter ==="));
        assert!(report.contains("Apple M2 Pro"));
        assert!(report.contains("=== Audio Output Devices (1) ==="));
        assert!(report.contains("MacBook Pro Speakers"));
        assert!(report.contains("=== Config & Logs ==="));
    }
}
