//! Windows Tier 2 (wallpaper) + Tier 3 (opt-in GDI live capture) backdrop services,
//! re-exporting shared cross-platform helpers from `crate::backdrop_common`.

pub use crate::backdrop_common::*;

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
        includes_overlay: Arc<AtomicBool>,
        fps_atomic: Arc<AtomicU32>,
        monitors: Arc<Mutex<Vec<MonitorInfo>>>,
        worker: Option<JoinHandle<()>>,
        rx: mpsc::Receiver<CaptureMsg>,
        tx: mpsc::Sender<CaptureMsg>,
    }

    impl WindowsBackdropCapture {
        pub fn new(
            monitors: Vec<MonitorInfo>,
            paused_flag: Arc<AtomicBool>,
            includes_overlay: Arc<AtomicBool>,
        ) -> Self {
            let (tx, rx) = mpsc::channel();
            Self {
                stop_flag: Arc::new(AtomicBool::new(false)),
                paused_flag,
                includes_overlay,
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
            let includes_overlay = Arc::clone(&self.includes_overlay);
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
                                    includes_overlay: includes_overlay.load(Ordering::Relaxed),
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
        includes_overlay: Arc<AtomicBool>,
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
            let includes_overlay = Arc::new(AtomicBool::new(!exclusion_supported));
            let live_capture = WindowsBackdropCapture::new(
                monitors,
                Arc::clone(&paused_flag),
                Arc::clone(&includes_overlay),
            );

            Self {
                wallpaper_stop,
                wallpaper_rx,
                live_capture,
                paused_flag,
                includes_overlay,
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
            self.includes_overlay.store(
                !self.exclusion_supported || self.show_in_screenshots,
                Ordering::Relaxed,
            );
            let decision = evaluate_live_capture_policy(
                self.requested_live,
                self.show_in_screenshots,
                true,
                self.has_wallpaper,
                "Windows live screen capture unavailable",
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
