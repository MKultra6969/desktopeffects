//! macOS Tier 2 desktop wallpaper watcher (`NSWorkspace` + native `ImageIO` HEIC/PNG/JPEG decoder)
//! and Tier 3 live capture policy bridge.

use std::path::Path;

use crate::backdrop_common::{LiveCapturePolicyDecision, evaluate_live_capture_policy};

/// Fallback reason reported when Tier 3 live screen capture is requested on macOS before
/// Milestone 2 (`ScreenCaptureKit`) lands.
pub const MACOS_LIVE_CAPTURE_UNSUPPORTED_REASON: &str =
    "Live screen capture on macOS will be enabled in the next milestone (ScreenCaptureKit)";

/// Returns `true` when `path` has a known non-still-image extension (video/aerial wallpapers,
/// property lists, or SQLite stores) that should not be passed to the wallpaper decoder.
pub fn is_unsupported_wallpaper_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "mov" | "mp4" | "m4v" | "avi" | "mkv" | "plist" | "db" | "sqlite"
    )
}

/// Returns `true` when `path` points to a readable regular file whose extension is compatible
/// with macOS static/dynamic image wallpaper decoding (`ImageIO` or `image` fallback).
pub fn is_supported_macos_wallpaper_path(path: &Path) -> bool {
    if path.as_os_str().is_empty() || is_unsupported_wallpaper_extension(path) {
        return false;
    }
    path.is_file()
}

/// Evaluates the macOS Tier 3 live capture anti-feedback-loop policy for Milestone 1.
///
/// Live screen capture is currently deferred to Milestone 2 (`ScreenCaptureKit`), so this
/// delegates to [`evaluate_live_capture_policy`] with `backend_supports_exclusion = false`.
pub fn evaluate_macos_live_capture_policy(
    requested: bool,
    show_in_screenshots: bool,
    has_wallpaper: bool,
) -> LiveCapturePolicyDecision {
    evaluate_live_capture_policy(
        requested,
        show_in_screenshots,
        false,
        has_wallpaper,
        MACOS_LIVE_CAPTURE_UNSUPPORTED_REASON,
    )
}

#[cfg(target_os = "macos")]
mod macos_backdrop {
    use std::ffi::c_void;
    use std::path::{Path, PathBuf};
    use std::ptr::{self, NonNull};
    use std::sync::{Arc, mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::SystemTime;

    use de_core::types::{BackdropImage, BackdropStatus};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSScreen, NSWorkspace};
    use objc2_core_foundation::{CFData, CGPoint, CGRect, CFRetained, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
        CGImageByteOrderInfo, CGInterpolationQuality, kCGColorSpaceSRGB,
    };

    use super::{evaluate_macos_live_capture_policy, is_supported_macos_wallpaper_path};
    use crate::OverlayEvent;
    use crate::backdrop_common::{
        DEFAULT_SHADOW_TINT, DecodedWallpaper, MAX_WALLPAPER_FILE_BYTES, MAX_WALLPAPER_HEIGHT,
        MAX_WALLPAPER_WIDTH, compute_bottom_quarter_rgb, decode_wallpaper_file, fit_dimensions,
        harmonize_shadow_tint, tint_changed,
    };

    #[link(name = "ImageIO", kind = "framework")]
    unsafe extern "C" {
        fn CGImageSourceCreateWithData(
            data: *const c_void,
            options: *const c_void,
        ) -> *mut c_void;
        fn CGImageSourceCreateImageAtIndex(
            isrc: *const c_void,
            index: usize,
            options: *const c_void,
        ) -> *mut c_void;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    /// RAII guard for a CoreFoundation `CGImageSourceRef` pointer.
    struct ImageSourceGuard(NonNull<c_void>);

    impl Drop for ImageSourceGuard {
        fn drop(&mut self) {
            unsafe {
                CFRelease(self.0.as_ptr().cast_const());
            }
        }
    }

    enum WallpaperMsg {
        Tint([f32; 3]),
        Image(BackdropImage),
        Availability(bool),
    }

    /// Queries the active desktop wallpaper file path for the primary screen on the main thread.
    ///
    /// Rejects directories, missing paths, non-file URLs, and video/aerial/metadata files
    /// (e.g. `.mov`, `.mp4`, `.plist`, `.db`).
    pub fn query_primary_wallpaper_path(mtm: MainThreadMarker) -> Option<PathBuf> {
        let screens = NSScreen::screens(mtm);
        let primary_screen = screens.firstObject()?;
        let workspace = NSWorkspace::sharedWorkspace();
        let url = workspace.desktopImageURLForScreen(&primary_screen)?;
        if !url.isFileURL() {
            return None;
        }
        let ns_path = url.path()?;
        let path = PathBuf::from(ns_path.to_string());
        if is_supported_macos_wallpaper_path(&path) {
            Some(path)
        } else {
            None
        }
    }

    /// Decodes a macOS wallpaper file (including Apple `.heic` / `.heif`, dynamic wallpapers,
    /// PNG, JPEG, TIFF, and WebP) using native `ImageIO` + `CoreGraphics` into an aspect-preserving
    /// `<= 1280x720` RGBA8 [`DecodedWallpaper`].
    ///
    /// Falls back to [`decode_wallpaper_file`] if `ImageIO` decoding fails for any reason.
    pub fn decode_wallpaper_imageio(path: &Path, revision: u64) -> Option<DecodedWallpaper> {
        if !is_supported_macos_wallpaper_path(path) {
            return None;
        }

        let meta = std::fs::metadata(path).ok()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_WALLPAPER_FILE_BYTES {
            return None;
        }

        let bytes = std::fs::read(path).ok()?;
        if bytes.is_empty() || (bytes.len() as u64) > MAX_WALLPAPER_FILE_BYTES {
            return None;
        }

        decode_wallpaper_imageio_bytes(&bytes, revision)
            .or_else(|| decode_wallpaper_file(path, revision))
    }

    fn decode_wallpaper_imageio_bytes(bytes: &[u8], revision: u64) -> Option<DecodedWallpaper> {
        let cf_data = CFData::from_bytes(bytes);
        let raw_source = unsafe {
            CGImageSourceCreateWithData(
                CFRetained::as_ptr(&cf_data)
                    .as_ptr()
                    .cast::<c_void>()
                    .cast_const(),
                ptr::null(),
            )
        };
        let source = ImageSourceGuard(NonNull::new(raw_source)?);

        let raw_image = unsafe {
            CGImageSourceCreateImageAtIndex(source.0.as_ptr().cast_const(), 0, ptr::null())
        };
        let cg_image: CFRetained<CGImage> = NonNull::new(raw_image.cast::<CGImage>())
            .map(|ptr| unsafe { CFRetained::from_raw(ptr) })?;

        let src_w = u32::try_from(CGImage::width(Some(&cg_image))).ok()?;
        let src_h = u32::try_from(CGImage::height(Some(&cg_image))).ok()?;
        if src_w == 0 || src_h == 0 {
            return None;
        }

        let (target_w, target_h) =
            fit_dimensions(src_w, src_h, MAX_WALLPAPER_WIDTH, MAX_WALLPAPER_HEIGHT);
        if target_w == 0 || target_h == 0 {
            return None;
        }

        let bytes_per_row = (target_w as usize).checked_mul(4)?;
        let buf_len = bytes_per_row.checked_mul(target_h as usize)?;
        let mut rgba = vec![0u8; buf_len];

        let srgb_name = unsafe { kCGColorSpaceSRGB };
        let color_space =
            CGColorSpace::with_name(Some(srgb_name)).or_else(CGColorSpace::new_device_rgb)?;

        // Dense big-endian RGBA8 (R, G, B, A bytes in memory order).
        let bitmap_info =
            CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;

        let ctx = unsafe {
            CGBitmapContextCreate(
                rgba.as_mut_ptr().cast::<c_void>(),
                target_w as usize,
                target_h as usize,
                8,
                bytes_per_row,
                Some(&color_space),
                bitmap_info,
            )
        }?;

        CGContext::set_interpolation_quality(Some(&ctx), CGInterpolationQuality::High);
        let draw_rect = CGRect::new(
            CGPoint::ZERO,
            CGSize::new(f64::from(target_w), f64::from(target_h)),
        );
        CGContext::draw_image(Some(&ctx), draw_rect, Some(&cg_image));
        // Release the bitmap context before inspecting the backing buffer.
        drop(ctx);

        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }

        let raw_rgb = compute_bottom_quarter_rgb(target_w, target_h, &rgba)?;
        let shadow_tint = harmonize_shadow_tint(raw_rgb);

        Some(DecodedWallpaper {
            image: BackdropImage {
                width: target_w,
                height: target_h,
                rgba8: Arc::from(rgba),
                revision,
                is_live: false,
                includes_overlay: false,
            },
            shadow_tint,
        })
    }

    /// Coordinates macOS Tier 2 asynchronous wallpaper decoding and Tier 3 live-capture policy.
    pub struct MacOSBackdropManager {
        req_tx: Option<mpsc::Sender<Option<PathBuf>>>,
        worker: Option<JoinHandle<()>>,
        wallpaper_rx: mpsc::Receiver<WallpaperMsg>,
        requested_live: bool,
        show_in_screenshots: bool,
        has_wallpaper: bool,
        wallpaper_initialized: bool,
        last_status: Option<BackdropStatus>,
        pending_events: Vec<OverlayEvent>,
    }

    impl MacOSBackdropManager {
        /// Starts the background wallpaper decoder worker thread and queues the initial wallpaper.
        pub fn start(initial_wallpaper: Option<PathBuf>) -> Self {
            let (req_tx, req_rx) = mpsc::channel::<Option<PathBuf>>();
            let (wp_tx, wallpaper_rx) = mpsc::channel::<WallpaperMsg>();

            let worker = spawn_macos_wallpaper_worker(req_rx, wp_tx);
            let _ = req_tx.send(initial_wallpaper);

            Self {
                req_tx: Some(req_tx),
                worker,
                wallpaper_rx,
                requested_live: false,
                show_in_screenshots: false,
                has_wallpaper: false,
                wallpaper_initialized: false,
                last_status: None,
                pending_events: Vec::new(),
            }
        }

        /// Submits the latest primary-screen wallpaper path queried on the main thread
        /// (at startup, on display/space changes, and periodically every ~15s).
        pub fn notify_wallpaper_path(&mut self, path: Option<PathBuf>) {
            if let Some(tx) = &self.req_tx {
                let _ = tx.send(path);
            }
        }

        /// Updates whether the overlay is visible in screenshots and reconciles backdrop policy.
        pub fn set_show_in_screenshots(&mut self, show: bool) {
            self.show_in_screenshots = show;
            self.reconcile_policy();
        }

        /// Updates opt-in Tier 3 live capture preference and reconciles macOS fallback status.
        pub fn set_live_capture(&mut self, enabled: bool, _fps: u32, show_in_screenshots: bool) {
            self.requested_live = enabled;
            self.show_in_screenshots = show_in_screenshots;
            self.reconcile_policy();
        }

        /// Drains decoded wallpaper tints, images, and backdrop status transitions into `events`.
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
        }

        fn reconcile_policy(&mut self) {
            let decision = evaluate_macos_live_capture_policy(
                self.requested_live,
                self.show_in_screenshots,
                self.has_wallpaper,
            );

            if (self.wallpaper_initialized || self.requested_live)
                && self.last_status.as_ref() != Some(&decision.status)
            {
                self.last_status = Some(decision.status.clone());
                self.pending_events
                    .push(OverlayEvent::BackdropStatusChanged(decision.status));
            }
        }
    }

    impl Drop for MacOSBackdropManager {
        fn drop(&mut self) {
            // Closing the request sender wakes the worker from `recv()` so it exits promptly.
            self.req_tx.take();
            if let Some(handle) = self.worker.take() {
                let _ = handle.join();
            }
        }
    }

    fn spawn_macos_wallpaper_worker(
        req_rx: mpsc::Receiver<Option<PathBuf>>,
        tx: mpsc::Sender<WallpaperMsg>,
    ) -> Option<JoinHandle<()>> {
        thread::Builder::new()
            .name("de-macos-wallpaper".to_string())
            .spawn(move || {
                let mut cached_key: Option<(PathBuf, Option<SystemTime>)> = None;
                let mut last_tint: Option<[f32; 3]> = None;
                let mut has_wallpaper = false;
                let mut revision = 0u64;

                while let Ok(mut path_opt) = req_rx.recv() {
                    // Coalesce bursty display/space notifications so we only decode the newest path.
                    while let Ok(newer) = req_rx.try_recv() {
                        path_opt = newer;
                    }

                    if let Some(path) = path_opt {
                        let mtime = std::fs::metadata(&path)
                            .ok()
                            .and_then(|m| m.modified().ok());
                        let key = (path.clone(), mtime);
                        if cached_key.as_ref() != Some(&key) || !has_wallpaper {
                            revision = revision.saturating_add(1);
                            if let Some(decoded) = decode_wallpaper_imageio(&path, revision) {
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
                }
            })
            .ok()
    }
}

#[cfg(target_os = "macos")]
pub use macos_backdrop::{
    MacOSBackdropManager, decode_wallpaper_imageio, query_primary_wallpaper_path,
};

#[cfg(test)]
mod tests {
    use super::*;
    use de_core::types::BackdropStatus;

    #[test]
    fn unsupported_wallpaper_extensions_are_filtered_case_insensitively() {
        // Supported static & dynamic image formats
        for ok in [
            "/System/Library/Desktop Pictures/Sequoia.heic",
            "/Users/alice/Pictures/wall.HEIC",
            "/Users/alice/Pictures/wall.heif",
            "/Users/alice/Pictures/wall.png",
            "/Users/alice/Pictures/wall.JPG",
            "/Users/alice/Pictures/wall.jpeg",
            "/Users/alice/Pictures/wall.webp",
            "/Users/alice/Pictures/wall.tif",
            "/Users/alice/Pictures/wall.tiff",
            "/Users/alice/Pictures/wall.bmp",
            "/Users/alice/Pictures/wall.jp2",
            "/Users/alice/Pictures/extensionless_wallpaper",
        ] {
            assert!(
                !is_unsupported_wallpaper_extension(Path::new(ok)),
                "expected {ok} to be allowed"
            );
        }

        // Unsupported video/aerial/metadata extensions
        for bad in [
            "/Library/Application Support/com.apple.idleassetsd/Customer/aerial.mov",
            "/Users/alice/Movies/aerial.MOV",
            "/Users/alice/Movies/loop.mp4",
            "/Users/alice/Movies/loop.M4V",
            "/Users/alice/Movies/clip.avi",
            "/Users/alice/Movies/clip.mkv",
            "/Users/alice/Library/Preferences/com.apple.wallpaper.plist",
            "/Users/alice/Library/Application Support/Dock/desktoppicture.db",
            "/Users/alice/Library/Application Support/Dock/store.SQLITE",
        ] {
            assert!(
                is_unsupported_wallpaper_extension(Path::new(bad)),
                "expected {bad} to be rejected"
            );
        }
    }

    #[test]
    fn supported_macos_wallpaper_path_rejects_empty_and_directories() {
        assert!(!is_supported_macos_wallpaper_path(Path::new("")));
        assert!(!is_supported_macos_wallpaper_path(&std::env::temp_dir()));
        assert!(!is_supported_macos_wallpaper_path(Path::new(
            "/nonexistent/path/to/wallpaper.heic"
        )));

        let unique = std::process::id();
        let dir = std::env::temp_dir().join(format!("de-macos-backdrop-test-{unique}"));
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let heic = dir.join("Sequoia.heic");
        let extensionless = dir.join("wallpaper_blob");
        let mov = dir.join("aerial.MOV");
        std::fs::write(&heic, b"stub").expect("write heic stub");
        std::fs::write(&extensionless, b"stub").expect("write extensionless stub");
        std::fs::write(&mov, b"stub").expect("write mov stub");

        assert!(is_supported_macos_wallpaper_path(&heic));
        assert!(is_supported_macos_wallpaper_path(&extensionless));
        assert!(!is_supported_macos_wallpaper_path(&mov));
        assert!(!is_supported_macos_wallpaper_path(&dir));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn macos_live_capture_policy_matrix() {
        // Live requested, hidden from screenshots, wallpaper available -> fallback to wallpaper with macOS reason
        let live_with_wp = evaluate_macos_live_capture_policy(true, false, true);
        assert!(!live_with_wp.can_run_live_capture);
        assert_eq!(
            live_with_wp.status,
            BackdropStatus::FallbackToWallpaper(MACOS_LIVE_CAPTURE_UNSUPPORTED_REASON.to_string())
        );

        // Live requested, hidden from screenshots, no wallpaper -> fallback to procedural with macOS reason
        let live_no_wp = evaluate_macos_live_capture_policy(true, false, false);
        assert!(!live_no_wp.can_run_live_capture);
        assert_eq!(
            live_no_wp.status,
            BackdropStatus::FallbackToProcedural(MACOS_LIVE_CAPTURE_UNSUPPORTED_REASON.to_string())
        );

        // Live requested, shown in screenshots, wallpaper available -> still reports macOS Milestone 2 reason
        let live_ss_wp = evaluate_macos_live_capture_policy(true, true, true);
        assert!(!live_ss_wp.can_run_live_capture);
        assert_eq!(
            live_ss_wp.status,
            BackdropStatus::FallbackToWallpaper(MACOS_LIVE_CAPTURE_UNSUPPORTED_REASON.to_string())
        );

        // Live requested, shown in screenshots, no wallpaper -> reports macOS Milestone 2 reason
        let live_ss_no_wp = evaluate_macos_live_capture_policy(true, true, false);
        assert!(!live_ss_no_wp.can_run_live_capture);
        assert_eq!(
            live_ss_no_wp.status,
            BackdropStatus::FallbackToProcedural(MACOS_LIVE_CAPTURE_UNSUPPORTED_REASON.to_string())
        );

        // Live not requested, wallpaper available -> WallpaperActive
        let wp_only = evaluate_macos_live_capture_policy(false, false, true);
        assert!(!wp_only.can_run_live_capture);
        assert_eq!(wp_only.status, BackdropStatus::WallpaperActive);

        // Live not requested, shown in screenshots, wallpaper available -> WallpaperActive
        let wp_only_ss = evaluate_macos_live_capture_policy(false, true, true);
        assert!(!wp_only_ss.can_run_live_capture);
        assert_eq!(wp_only_ss.status, BackdropStatus::WallpaperActive);

        // Live not requested, no wallpaper -> ProceduralOnly
        let proc_only = evaluate_macos_live_capture_policy(false, false, false);
        assert!(!proc_only.can_run_live_capture);
        assert_eq!(proc_only.status, BackdropStatus::ProceduralOnly);
    }
}
