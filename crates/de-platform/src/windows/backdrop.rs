//! Shared cross-platform wallpaper decoding, downscaling, anti-feedback-loop capture policy,
//! and Windows Tier 2 (wallpaper) + Tier 3 (opt-in GDI live capture) backdrop services.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use de_core::types::{BackdropImage, BackdropStatus};
use image::imageops::FilterType;
use image::{ImageReader, Limits, RgbaImage};

/// Fallback cool-ice shadow tint used when no desktop wallpaper can be sampled.
pub const DEFAULT_SHADOW_TINT: [f32; 3] = [0.76, 0.87, 0.98];

/// Maximum decoded wallpaper width uploaded for Tier 2 Liquid Glass refraction/blur.
pub const MAX_WALLPAPER_WIDTH: u32 = 1280;
/// Maximum decoded wallpaper height uploaded for Tier 2 Liquid Glass refraction/blur.
pub const MAX_WALLPAPER_HEIGHT: u32 = 720;

/// Maximum live-captured backdrop width for Tier 3 Liquid Glass.
pub const MAX_LIVE_WIDTH: u32 = 960;
/// Maximum live-captured backdrop height for Tier 3 Liquid Glass.
pub const MAX_LIVE_HEIGHT: u32 = 540;

/// Safety cap on raw wallpaper file size before loading into memory (64 MiB).
pub const MAX_WALLPAPER_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Safety cap on decoded image allocations (256 MiB).
const MAX_DECODE_ALLOC_BYTES: u64 = 256 * 1024 * 1024;

/// Decoded wallpaper image paired with its harmonized lower-quarter snow shadow tint.
#[derive(Debug, Clone)]
pub struct DecodedWallpaper {
    pub image: BackdropImage,
    pub shadow_tint: [f32; 3],
}

/// Result of evaluating whether opt-in Tier 3 live screen capture is safe to activate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveCapturePolicyDecision {
    pub can_run_live_capture: bool,
    pub status: BackdropStatus,
}

/// Evaluates the unified anti-feedback-loop policy before starting live screen capture.
///
/// Live capture is **never** permitted when `show_in_screenshots == true` (which would capture
/// the overlay itself and create an infinite feedback loop) or when the platform backend cannot
/// guarantee per-window capture exclusion.
pub fn evaluate_live_capture_policy(
    requested: bool,
    show_in_screenshots: bool,
    backend_supports_exclusion: bool,
    has_wallpaper: bool,
    unsupported_reason: &str,
) -> LiveCapturePolicyDecision {
    if !requested {
        let status = if has_wallpaper {
            BackdropStatus::WallpaperActive
        } else {
            BackdropStatus::ProceduralOnly
        };
        return LiveCapturePolicyDecision {
            can_run_live_capture: false,
            status,
        };
    }

    if show_in_screenshots {
        let reason = "Hide overlay from screenshots to enable Live screen".to_string();
        let status = if has_wallpaper {
            BackdropStatus::FallbackToWallpaper(reason)
        } else {
            BackdropStatus::FallbackToProcedural(reason)
        };
        return LiveCapturePolicyDecision {
            can_run_live_capture: false,
            status,
        };
    }

    if !backend_supports_exclusion {
        let reason = if unsupported_reason.is_empty() {
            "Compositor cannot guarantee overlay exclusion from live screen capture".to_string()
        } else {
            unsupported_reason.to_string()
        };
        let status = if has_wallpaper {
            BackdropStatus::FallbackToWallpaper(reason)
        } else {
            BackdropStatus::FallbackToProcedural(reason)
        };
        return LiveCapturePolicyDecision {
            can_run_live_capture: false,
            status,
        };
    }

    LiveCapturePolicyDecision {
        can_run_live_capture: true,
        status: BackdropStatus::LiveCaptureActive,
    }
}

/// Computes aspect-preserving target dimensions fitting inside `(max_w, max_h)`.
/// Keeps original dimensions when the image is already within bounds.
pub fn fit_dimensions(width: u32, height: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if width == 0 || height == 0 || max_w == 0 || max_h == 0 {
        return (0, 0);
    }
    if width <= max_w && height <= max_h {
        return (width, height);
    }
    let scale = (f64::from(max_w) / f64::from(width)).min(f64::from(max_h) / f64::from(height));
    let tw = ((f64::from(width) * scale).round() as u32).clamp(1, max_w);
    let th = ((f64::from(height) * scale).round() as u32).clamp(1, max_h);
    (tw, th)
}

/// Decodes a PNG, JPEG, or WebP wallpaper buffer into an RGBA8 `BackdropImage`
/// (smoothly downscaled with triangle filtering to at most `1280x720`, preserving aspect ratio)
/// and computes its harmonized lower-quarter `shadow_tint` from the same RGBA8 buffer.
pub fn decode_wallpaper_bytes(bytes: &[u8], revision: u64) -> Option<DecodedWallpaper> {
    if bytes.is_empty() || (bytes.len() as u64) > MAX_WALLPAPER_FILE_BYTES {
        return None;
    }

    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    reader.limits(limits);

    let decoded = reader.decode().ok()?;
    let src_w = decoded.width();
    let src_h = decoded.height();
    if src_w == 0 || src_h == 0 {
        return None;
    }

    let (target_w, target_h) = fit_dimensions(src_w, src_h, MAX_WALLPAPER_WIDTH, MAX_WALLPAPER_HEIGHT);
    let rgba: RgbaImage = if target_w == src_w && target_h == src_h {
        decoded.to_rgba8()
    } else {
        let src_rgba = decoded.to_rgba8();
        image::imageops::resize(&src_rgba, target_w, target_h, FilterType::Triangle)
    };

    let width = rgba.width();
    let height = rgba.height();
    let raw_rgb = compute_bottom_quarter_rgb(width, height, rgba.as_raw())?;
    let shadow_tint = harmonize_shadow_tint(raw_rgb);

    Some(DecodedWallpaper {
        image: BackdropImage {
            width,
            height,
            rgba8: Arc::from(rgba.into_raw()),
            revision,
            is_live: false,
        },
        shadow_tint,
    })
}

/// Reads a wallpaper file from disk (bounded by `MAX_WALLPAPER_FILE_BYTES`) and decodes it.
pub fn decode_wallpaper_file(path: &Path, revision: u64) -> Option<DecodedWallpaper> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_WALLPAPER_FILE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    decode_wallpaper_bytes(&bytes, revision)
}

/// Averages the lower quarter of an RGBA8 image into raw linear-ish `[r, g, b]` in `0.0..=1.0`.
pub fn compute_bottom_quarter_rgb(width: u32, height: u32, rgba8: &[u8]) -> Option<[f32; 3]> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || rgba8.len() < w.checked_mul(h)?.checked_mul(4)? {
        return None;
    }

    let y_start = (h * 3) / 4;
    let step_x = (w / 64).max(1);
    let step_y = ((h - y_start) / 16).max(1);
    let stride = w * 4;

    let mut sum = [0.0f64; 3];
    let mut count = 0u64;

    for y in (y_start..h).step_by(step_y) {
        let row = &rgba8[y * stride..(y + 1) * stride];
        for x in (0..w).step_by(step_x) {
            let idx = x * 4;
            sum[0] += f64::from(row[idx]) / 255.0;
            sum[1] += f64::from(row[idx + 1]) / 255.0;
            sum[2] += f64::from(row[idx + 2]) / 255.0;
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

/// Converts BGRA8 pixel data (from Win32 GDI `GetDIBits`) in-place into opaque RGBA8.
pub fn bgra_to_rgba_opaque(pixels: &mut [u8]) {
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        px[3] = 255;
    }
}

/// Downscales an RGBA8 buffer to fit within `(max_w, max_h)` using triangle filtering.
pub fn downscale_rgba8_to_fit(
    width: u32,
    height: u32,
    rgba8: Vec<u8>,
    max_w: u32,
    max_h: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    let (target_w, target_h) = fit_dimensions(width, height, max_w, max_h);
    if target_w == 0 || target_h == 0 {
        return None;
    }
    let img = RgbaImage::from_raw(width, height, rgba8)?;
    if target_w == width && target_h == height {
        return Some((width, height, img.into_raw()));
    }
    let resized = image::imageops::resize(&img, target_w, target_h, FilterType::Triangle);
    Some((resized.width(), resized.height(), resized.into_raw()))
}

/// Decodes a NUL-terminated UTF-16 Windows path buffer (e.g. from `SystemParametersInfoW`).
pub fn decode_utf16_path(buf: &[u16]) -> Option<PathBuf> {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    if len == 0 {
        return None;
    }
    let raw = String::from_utf16_lossy(&buf[..len]);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

/// Returns `true` when two `[r, g, b]` tint values differ noticeably (`> 0.01` on any channel).
pub fn tint_changed(prev: Option<[f32; 3]>, next: [f32; 3]) -> bool {
    prev.is_none_or(|p| {
        (p[0] - next[0]).abs() > 0.01
            || (p[1] - next[1]).abs() > 0.01
            || (p[2] - next[2]).abs() > 0.01
    })
}

#[cfg(target_os = "windows")]
mod win32_backdrop {
    use std::ffi::c_void;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, SystemTime};

    use de_core::types::{BackdropImage, BackdropStatus, MonitorInfo};
    use windows::Win32::Graphics::Gdi::{
        BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SRCCOPY, SelectObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };

    use super::{
        DEFAULT_SHADOW_TINT, MAX_LIVE_HEIGHT, MAX_LIVE_WIDTH, bgra_to_rgba_opaque,
        decode_utf16_path, decode_wallpaper_file, downscale_rgba8_to_fit,
        evaluate_live_capture_policy, tint_changed,
    };
    use crate::OverlayEvent;

    const WALLPAPER_POLL_INTERVAL: Duration = Duration::from_secs(15);

    enum WallpaperMsg {
        Tint([f32; 3]),
        Image(BackdropImage),
        Availability(bool),
    }

    /// Reads the active Windows desktop wallpaper path via `SystemParametersInfoW(SPI_GETDESKWALLPAPER)`.
    pub fn query_windows_wallpaper_path() -> Option<PathBuf> {
        let mut buf = vec![0u16; 4096];
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETDESKWALLPAPER,
                buf.len() as u32,
                Some(buf.as_mut_ptr() as *mut c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
            .is_ok()
        };
        if !ok {
            return None;
        }
        decode_utf16_path(&buf)
    }

    enum CaptureMsg {
        Frame {
            monitor_id: u64,
            image: BackdropImage,
        },
    }

    /// Background GDI live screen capture thread for Windows monitors (strictly gated by
    /// `WDA_EXCLUDEFROMCAPTURE` + anti-feedback-loop policy).
    pub struct WindowsBackdropCapture {
        stop_flag: Arc<AtomicBool>,
        paused_flag: Arc<AtomicBool>,
        fps_atomic: Arc<AtomicU32>,
        monitors: Arc<Mutex<Vec<MonitorInfo>>>,
        worker: Option<JoinHandle<()>>,
        rx: mpsc::Receiver<CaptureMsg>,
        tx: mpsc::Sender<CaptureMsg>,
    }

    impl WindowsBackdropCapture {
        pub fn new(monitors: Vec<MonitorInfo>, paused_flag: Arc<AtomicBool>) -> Self {
            let (tx, rx) = mpsc::channel();
            Self {
                stop_flag: Arc::new(AtomicBool::new(false)),
                paused_flag,
                fps_atomic: Arc::new(AtomicU32::new(20)),
                monitors: Arc::new(Mutex::new(monitors)),
                worker: None,
                rx,
                tx,
            }
        }

        pub fn set_monitors(&self, monitors: Vec<MonitorInfo>) {
            if let Ok(mut guard) = self.monitors.lock() {
                *guard = monitors;
            }
        }

        pub fn start(&mut self, fps: u32) {
            let clamped_fps = fps.clamp(5, 60);
            self.fps_atomic.store(clamped_fps, Ordering::Relaxed);
            if self.worker.is_some() {
                return;
            }

            self.stop_flag.store(false, Ordering::SeqCst);
            let stop_flag = Arc::clone(&self.stop_flag);
            let paused_flag = Arc::clone(&self.paused_flag);
            let fps_atomic = Arc::clone(&self.fps_atomic);
            let monitors = Arc::clone(&self.monitors);
            let tx = self.tx.clone();

            let handle = thread::Builder::new()
                .name("de-win-live-backdrop".to_string())
                .spawn(move || {
                    let mut revision = 0u64;
                    while !stop_flag.load(Ordering::Relaxed) {
                        let fps = fps_atomic.load(Ordering::Relaxed).clamp(5, 60);
                        let frame_interval = Duration::from_millis(u64::from(1000 / fps));

                        if paused_flag.load(Ordering::Relaxed) {
                            thread::sleep(Duration::from_millis(120));
                            continue;
                        }

                        let snapshot = monitors
                            .lock()
                            .map(|g| g.clone())
                            .unwrap_or_default();

                        for mon in &snapshot {
                            if stop_flag.load(Ordering::Relaxed) {
                                break;
                            }
                            if let Some((w, h, rgba8)) = capture_monitor_gdi(mon) {
                                revision = revision.saturating_add(1);
                                let image = BackdropImage {
                                    width: w,
                                    height: h,
                                    rgba8: Arc::from(rgba8),
                                    revision,
                                    is_live: true,
                                };
                                if tx
                                    .send(CaptureMsg::Frame {
                                        monitor_id: mon.id,
                                        image,
                                    })
                                    .is_err()
                                {
                                    return;
                                }
                            }
                        }

                        // Sleep in small increments so disable/drop stops promptly.
                        let mut slept = Duration::ZERO;
                        while slept < frame_interval && !stop_flag.load(Ordering::Relaxed) {
                            let step = (frame_interval - slept).min(Duration::from_millis(25));
                            thread::sleep(step);
                            slept += step;
                        }
                    }
                })
                .ok();

            self.worker = handle;
        }

        pub fn stop(&mut self) {
            self.stop_flag.store(true, Ordering::SeqCst);
            if let Some(handle) = self.worker.take() {
                let _ = handle.join();
            }
            // Drain any stale frames produced while stopping.
            while self.rx.try_recv().is_ok() {}
        }

        pub fn drain_events(&self, events: &mut Vec<OverlayEvent>) {
            while let Ok(msg) = self.rx.try_recv() {
                match msg {
                    CaptureMsg::Frame { monitor_id, image } => {
                        events.push(OverlayEvent::LiveBackdropUpdated { monitor_id, image });
                    }
                }
            }
        }
    }

    impl Drop for WindowsBackdropCapture {
        fn drop(&mut self) {
            self.stop();
        }
    }

    /// Captures a single monitor rectangle via Win32 GDI `BitBlt` and downscales to `<= 960x540` RGBA8.
    fn capture_monitor_gdi(mon: &MonitorInfo) -> Option<(u32, u32, Vec<u8>)> {
        let w = i32::try_from(mon.width).ok()?;
        let h = i32::try_from(mon.height).ok()?;
        if w <= 0 || h <= 0 {
            return None;
        }
        let byte_len = (mon.width as usize)
            .checked_mul(mon.height as usize)?
            .checked_mul(4)?;

        unsafe {
            let hdc_screen = GetDC(None);
            if hdc_screen.is_invalid() {
                return None;
            }
            let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
            if hdc_mem.is_invalid() {
                let _ = ReleaseDC(None, hdc_screen);
                return None;
            }
            let hbm = CreateCompatibleBitmap(hdc_screen, w, h);
            if hbm.is_invalid() {
                let _ = DeleteDC(hdc_mem);
                let _ = ReleaseDC(None, hdc_screen);
                return None;
            }

            let old_obj = SelectObject(hdc_mem, hbm.into());
            let blt_ok =
                BitBlt(hdc_mem, 0, 0, w, h, Some(hdc_screen), mon.x, mon.y, SRCCOPY).is_ok();

            let pixels = if blt_ok {
                let mut bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w,
                        biHeight: -h, // top-down DIB
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: 0, // BI_RGB
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut buf = vec![0u8; byte_len];
                let copied = GetDIBits(
                    hdc_mem,
                    hbm,
                    0,
                    mon.height,
                    Some(buf.as_mut_ptr() as *mut c_void),
                    &mut bmi,
                    DIB_RGB_COLORS,
                );
                if copied > 0 { Some(buf) } else { None }
            } else {
                None
            };

            let _ = SelectObject(hdc_mem, old_obj);
            let _ = DeleteObject(hbm.into());
            let _ = DeleteDC(hdc_mem);
            let _ = ReleaseDC(None, hdc_screen);

            let mut buf = pixels?;
            bgra_to_rgba_opaque(&mut buf);
            downscale_rgba8_to_fit(
                mon.width,
                mon.height,
                buf,
                MAX_LIVE_WIDTH,
                MAX_LIVE_HEIGHT,
            )
        }
    }

    /// Coordinates Windows Tier 2 wallpaper watching and Tier 3 opt-in live capture.
    pub struct WindowsBackdropManager {
        wallpaper_stop: Arc<AtomicBool>,
        wallpaper_rx: mpsc::Receiver<WallpaperMsg>,
        live_capture: WindowsBackdropCapture,
        paused_flag: Arc<AtomicBool>,
        requested_live: bool,
        live_fps: u32,
        show_in_screenshots: bool,
        exclusion_supported: bool,
        has_wallpaper: bool,
        wallpaper_initialized: bool,
        last_status: Option<BackdropStatus>,
        pending_events: Vec<OverlayEvent>,
    }

    impl WindowsBackdropManager {
        pub fn start(monitors: Vec<MonitorInfo>, exclusion_supported: bool) -> Self {
            let wallpaper_stop = Arc::new(AtomicBool::new(false));
            let (wp_tx, wallpaper_rx) = mpsc::channel();
            spawn_windows_wallpaper_watcher(Arc::clone(&wallpaper_stop), wp_tx);

            let paused_flag = Arc::new(AtomicBool::new(false));
            let live_capture = WindowsBackdropCapture::new(monitors, Arc::clone(&paused_flag));

            Self {
                wallpaper_stop,
                wallpaper_rx,
                live_capture,
                paused_flag,
                requested_live: false,
                live_fps: 20,
                show_in_screenshots: false,
                exclusion_supported,
                has_wallpaper: false,
                wallpaper_initialized: false,
                last_status: None,
                pending_events: Vec::new(),
            }
        }

        pub fn set_paused(&self, paused: bool) {
            self.paused_flag.store(paused, Ordering::Relaxed);
        }

        pub fn set_monitors(&self, monitors: Vec<MonitorInfo>) {
            self.live_capture.set_monitors(monitors);
        }

        pub fn set_exclusion_state(&mut self, show_in_screenshots: bool, exclusion_supported: bool) {
            self.show_in_screenshots = show_in_screenshots;
            self.exclusion_supported = exclusion_supported;
            self.reconcile_policy();
        }

        pub fn set_live_capture(&mut self, enabled: bool, fps: u32, show_in_screenshots: bool) {
            self.requested_live = enabled;
            self.live_fps = fps.clamp(5, 60);
            self.show_in_screenshots = show_in_screenshots;
            self.reconcile_policy();
        }

        pub fn drain_events(&mut self, events: &mut Vec<OverlayEvent>) {
            let mut availability_changed = false;
            while let Ok(msg) = self.wallpaper_rx.try_recv() {
                match msg {
                    WallpaperMsg::Tint(tint) => {
                        events.push(OverlayEvent::WallpaperTintUpdated(tint));
                    }
                    WallpaperMsg::Image(img) => {
                        self.has_wallpaper = true;
                        self.wallpaper_initialized = true;
                        availability_changed = true;
                        events.push(OverlayEvent::WallpaperImageUpdated(img));
                    }
                    WallpaperMsg::Availability(avail) => {
                        if self.has_wallpaper != avail || !self.wallpaper_initialized {
                            self.has_wallpaper = avail;
                            self.wallpaper_initialized = true;
                            availability_changed = true;
                        }
                    }
                }
            }

            if availability_changed {
                self.reconcile_policy();
            }

            events.append(&mut self.pending_events);
            self.live_capture.drain_events(events);
        }

        fn reconcile_policy(&mut self) {
            let decision = evaluate_live_capture_policy(
                self.requested_live,
                self.show_in_screenshots,
                self.exclusion_supported,
                self.has_wallpaper,
                "Windows SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) failed",
            );

            if decision.can_run_live_capture {
                self.live_capture.start(self.live_fps);
            } else {
                self.live_capture.stop();
            }

            if (self.wallpaper_initialized || self.requested_live)
                && self.last_status.as_ref() != Some(&decision.status)
            {
                self.last_status = Some(decision.status.clone());
                self.pending_events
                    .push(OverlayEvent::BackdropStatusChanged(decision.status));
            }
        }
    }

    impl Drop for WindowsBackdropManager {
        fn drop(&mut self) {
            self.wallpaper_stop.store(true, Ordering::SeqCst);
            self.live_capture.stop();
        }
    }

    fn spawn_windows_wallpaper_watcher(stop: Arc<AtomicBool>, tx: mpsc::Sender<WallpaperMsg>) {
        let _ = thread::Builder::new()
            .name("de-win-wallpaper".to_string())
            .spawn(move || {
                let mut cached_key: Option<(PathBuf, Option<SystemTime>)> = None;
                let mut last_tint: Option<[f32; 3]> = None;
                let mut has_wallpaper = false;
                let mut revision = 0u64;

                while !stop.load(Ordering::Relaxed) {
                    if let Some(path) = query_windows_wallpaper_path() {
                        let mtime = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
                        let key = (path.clone(), mtime);
                        if cached_key.as_ref() != Some(&key) || !has_wallpaper {
                            revision = revision.saturating_add(1);
                            if let Some(decoded) = decode_wallpaper_file(&path, revision) {
                                cached_key = Some(key);
                                has_wallpaper = true;
                                if tint_changed(last_tint, decoded.shadow_tint) {
                                    last_tint = Some(decoded.shadow_tint);
                                    if tx.send(WallpaperMsg::Tint(decoded.shadow_tint)).is_err() {
                                        break;
                                    }
                                }
                                if tx.send(WallpaperMsg::Image(decoded.image)).is_err() {
                                    break;
                                }
                            } else {
                                cached_key = None;
                                has_wallpaper = false;
                                if last_tint.is_none() {
                                    last_tint = Some(DEFAULT_SHADOW_TINT);
                                    if tx.send(WallpaperMsg::Tint(DEFAULT_SHADOW_TINT)).is_err() {
                                        break;
                                    }
                                }
                                if tx.send(WallpaperMsg::Availability(false)).is_err() {
                                    break;
                                }
                            }
                        }
                    } else {
                        cached_key = None;
                        has_wallpaper = false;
                        if last_tint.is_none() {
                            last_tint = Some(DEFAULT_SHADOW_TINT);
                            if tx.send(WallpaperMsg::Tint(DEFAULT_SHADOW_TINT)).is_err() {
                                break;
                            }
                        }
                        if tx.send(WallpaperMsg::Availability(false)).is_err() {
                            break;
                        }
                    }

                    let mut slept = Duration::ZERO;
                    while slept < WALLPAPER_POLL_INTERVAL && !stop.load(Ordering::Relaxed) {
                        let step = (WALLPAPER_POLL_INTERVAL - slept).min(Duration::from_millis(250));
                        thread::sleep(step);
                        slept += step;
                    }
                }
            });
    }
}

#[cfg(target_os = "windows")]
pub use win32_backdrop::{
    WindowsBackdropCapture, WindowsBackdropManager, query_windows_wallpaper_path,
};

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba};

    fn make_synthetic_image(w: u32, h: u32) -> RgbaImage {
        let mut img = RgbaImage::new(w, h);
        for y in 0..h {
            let is_bottom = y >= (h * 3) / 4;
            for x in 0..w {
                let px = if is_bottom {
                    Rgba([220, 80, 40, 255])
                } else {
                    Rgba([20, 40, 220, 255])
                };
                img.put_pixel(x, y, px);
            }
        }
        img
    }

    fn encode_image(img: &RgbaImage, fmt: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let dyn_img = match fmt {
            ImageFormat::Jpeg => image::DynamicImage::ImageRgba8(img.clone()).to_rgb8().into(),
            _ => image::DynamicImage::ImageRgba8(img.clone()),
        };
        dyn_img.write_to(&mut out, fmt).expect("encode synthetic image");
        out.into_inner()
    }

    #[test]
    fn decodes_synthetic_png_and_downscales_to_1280x720_with_bottom_tint() {
        let img = make_synthetic_image(1920, 1080);
        let png_bytes = encode_image(&img, ImageFormat::Png);

        let decoded = decode_wallpaper_bytes(&png_bytes, 7).expect("PNG decode should succeed");
        assert_eq!(decoded.image.width, 1280);
        assert_eq!(decoded.image.height, 720);
        assert_eq!(decoded.image.rgba8.len(), 1280 * 720 * 4);
        assert_eq!(decoded.image.revision, 7);
        assert!(!decoded.image.is_live);

        // Lower quarter is warm red/orange ([220, 80, 40]), so red tint must be lifted above blue-only dark tint.
        let expected = harmonize_shadow_tint([220.0 / 255.0, 80.0 / 255.0, 40.0 / 255.0]);
        for c in 0..3 {
            assert!(
                (decoded.shadow_tint[c] - expected[c]).abs() < 0.03,
                "channel {c}: got {}, expected {}",
                decoded.shadow_tint[c],
                expected[c]
            );
        }
    }

    #[test]
    fn decodes_synthetic_jpeg_preserving_small_dimensions_and_aspect() {
        let small = make_synthetic_image(640, 360);
        let jpg_bytes = encode_image(&small, ImageFormat::Jpeg);
        let decoded = decode_wallpaper_bytes(&jpg_bytes, 3).expect("JPEG decode should succeed");
        assert_eq!(decoded.image.width, 640);
        assert_eq!(decoded.image.height, 360);
        assert_eq!(decoded.image.rgba8.len(), 640 * 360 * 4);
        assert_eq!(decoded.image.revision, 3);
        assert!(!decoded.image.is_live);

        // Tall portrait image > 720p must preserve aspect ratio while fitting within 1280x720.
        let portrait = make_synthetic_image(1000, 1440);
        let portrait_jpg = encode_image(&portrait, ImageFormat::Jpeg);
        let decoded_p = decode_wallpaper_bytes(&portrait_jpg, 4).expect("portrait JPEG decode");
        assert_eq!(decoded_p.image.height, 720);
        assert_eq!(decoded_p.image.width, 500);
    }

    #[test]
    fn anti_feedback_loop_policy_never_allows_capture_when_shown_in_screenshots() {
        let with_wp = evaluate_live_capture_policy(true, true, true, true, "");
        assert!(!with_wp.can_run_live_capture);
        assert!(matches!(
            with_wp.status,
            BackdropStatus::FallbackToWallpaper(ref msg) if msg.contains("screenshots")
        ));

        let without_wp = evaluate_live_capture_policy(true, true, true, false, "");
        assert!(!without_wp.can_run_live_capture);
        assert!(matches!(
            without_wp.status,
            BackdropStatus::FallbackToProcedural(ref msg) if msg.contains("screenshots")
        ));

        // Unsupported exclusion also blocks capture.
        let unsupported = evaluate_live_capture_policy(true, false, false, true, "No exclusion");
        assert!(!unsupported.can_run_live_capture);
        assert_eq!(
            unsupported.status,
            BackdropStatus::FallbackToWallpaper("No exclusion".to_string())
        );

        // Safe configuration activates live capture.
        let allowed = evaluate_live_capture_policy(true, false, true, true, "");
        assert!(allowed.can_run_live_capture);
        assert_eq!(allowed.status, BackdropStatus::LiveCaptureActive);

        // Disabled live capture resolves cleanly to WallpaperActive / ProceduralOnly.
        let wp_only = evaluate_live_capture_policy(false, true, false, true, "");
        assert!(!wp_only.can_run_live_capture);
        assert_eq!(wp_only.status, BackdropStatus::WallpaperActive);

        let proc_only = evaluate_live_capture_policy(false, false, true, false, "");
        assert!(!proc_only.can_run_live_capture);
        assert_eq!(proc_only.status, BackdropStatus::ProceduralOnly);
    }

    #[test]
    fn utf16_path_and_bgra_downscale_helpers_work() {
        let wide: Vec<u16> = "C:\\Users\\Snow\\wall.jpg\0garbage"
            .encode_utf16()
            .collect();
        assert_eq!(
            decode_utf16_path(&wide),
            Some(PathBuf::from("C:\\Users\\Snow\\wall.jpg"))
        );
        assert_eq!(decode_utf16_path(&[0u16; 8]), None);

        let mut bgra = vec![10u8, 20, 30, 0, 40, 50, 60, 128];
        bgra_to_rgba_opaque(&mut bgra);
        assert_eq!(bgra, vec![30, 20, 10, 255, 60, 50, 40, 255]);

        let raw = vec![128u8; 1920 * 1080 * 4];
        let (w, h, out) =
            downscale_rgba8_to_fit(1920, 1080, raw, MAX_LIVE_WIDTH, MAX_LIVE_HEIGHT).unwrap();
        assert_eq!((w, h), (960, 540));
        assert_eq!(out.len(), 960 * 540 * 4);
    }
}
