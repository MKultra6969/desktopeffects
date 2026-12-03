//! Shared async service runtime for Linux backends (system tray, UPower battery watcher,
//! ScreenSaver lock-state monitor, and periodic wallpaper decoding + shadow-tint sampling).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use de_core::config::SceneConfig;
use de_core::presets::PresetKind;
use de_core::types::{BackdropImage, Language};
use futures_util::StreamExt;
use tokio::runtime::Runtime;
use zbus::Connection;

use super::power::spawn_power_monitor;
use super::tray::{TrayHandle, spawn_tray_with_backoff};
use super::wallpaper::WallpaperWatcher;
use crate::{OverlayEvent, PlatformError, TrayCommand};

const WALLPAPER_POLL_INTERVAL: Duration = Duration::from_secs(15);

enum WallpaperMsg {
    Tint([f32; 3]),
    Image(BackdropImage),
    Availability(bool),
}

/// Hosts the background single-threaded Tokio runtime for D-Bus services (tray, UPower, bridges)
/// and the periodic mtime-cached desktop wallpaper watcher.
pub struct LinuxServices {
    runtime: Arc<Runtime>,
    tray_handle: Arc<Mutex<TrayHandle>>,
    tray_rx: mpsc::Receiver<TrayCommand>,
    power_rx: mpsc::Receiver<bool>,
    lock_rx: mpsc::Receiver<bool>,
    wallpaper_rx: mpsc::Receiver<WallpaperMsg>,
    wallpaper_stop: Arc<AtomicBool>,
    wallpaper_initialized: bool,
    has_wallpaper: bool,
}

impl LinuxServices {
    pub fn start(initial_preset: PresetKind, language: Language) -> Result<Self, PlatformError> {
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .thread_name("de-dbus-worker")
                .build()
                .map_err(|e| PlatformError::InitFailed(format!("tokio runtime init: {e}")))?,
        );

        let (tray_tx, tray_rx) = mpsc::channel();
        let (power_tx, power_rx) = mpsc::channel();
        let (lock_tx, lock_rx) = mpsc::channel();
        let (wallpaper_tx, wallpaper_rx) = mpsc::channel();
        let wallpaper_stop = Arc::new(AtomicBool::new(false));

        let tray_handle =
            spawn_tray_with_backoff(&runtime, false, initial_preset, language, tray_tx);
        spawn_power_monitor(&runtime, power_tx);
        spawn_screensaver_monitor(&runtime, lock_tx);
        spawn_wallpaper_watcher(Arc::clone(&wallpaper_stop), wallpaper_tx);

        Ok(Self {
            runtime,
            tray_handle,
            tray_rx,
            power_rx,
            lock_rx,
            wallpaper_rx,
            wallpaper_stop,
            wallpaper_initialized: false,
            has_wallpaper: false,
        })
    }

    pub fn runtime(&self) -> &Arc<Runtime> {
        &self.runtime
    }

    /// Returns `(initialized, has_wallpaper)` reflecting the latest completed wallpaper poll.
    pub fn wallpaper_state(&self) -> (bool, bool) {
        (self.wallpaper_initialized, self.has_wallpaper)
    }

    pub fn sync_tray(&self, paused: bool, preset: PresetKind) {
        if let Ok(guard) = self.tray_handle.lock() {
            guard.update(&self.runtime, paused, preset);
        }
    }

    pub fn sync_tray_scene(&self, scene: &SceneConfig) {
        if let Ok(guard) = self.tray_handle.lock() {
            guard.update_scene(&self.runtime, scene.clone());
        }
    }

    pub fn sync_tray_language(&self, language: Language) {
        if let Ok(guard) = self.tray_handle.lock() {
            guard.update_language(&self.runtime, language);
        }
    }

    pub fn sync_tray_effects(&self, garland: bool, sound: bool) {
        if let Ok(guard) = self.tray_handle.lock() {
            guard.update_effects(&self.runtime, garland, sound);
        }
    }

    pub fn drain_events(&mut self, events: &mut Vec<OverlayEvent>) {
        while let Ok(cmd) = self.tray_rx.try_recv() {
            events.push(OverlayEvent::TrayCommand(cmd));
        }
        while let Ok(on_battery) = self.power_rx.try_recv() {
            events.push(OverlayEvent::BatteryChanged(on_battery));
        }
        while let Ok(locked) = self.lock_rx.try_recv() {
            events.push(OverlayEvent::ScreenLockedChanged(locked));
        }
        while let Ok(msg) = self.wallpaper_rx.try_recv() {
            match msg {
                WallpaperMsg::Tint(tint) => {
                    events.push(OverlayEvent::WallpaperTintUpdated(tint));
                }
                WallpaperMsg::Image(image) => {
                    self.wallpaper_initialized = true;
                    self.has_wallpaper = true;
                    events.push(OverlayEvent::WallpaperImageUpdated(image));
                }
                WallpaperMsg::Availability(available) => {
                    self.wallpaper_initialized = true;
                    self.has_wallpaper = available;
                }
            }
        }
    }
}

impl Drop for LinuxServices {
    fn drop(&mut self) {
        self.wallpaper_stop.store(true, Ordering::SeqCst);
    }
}

fn spawn_screensaver_monitor(runtime: &Runtime, tx: mpsc::Sender<bool>) {
    runtime.spawn(async move {
        let Ok(conn) = Connection::session().await else {
            return;
        };

        for path in ["/org/freedesktop/ScreenSaver", "/ScreenSaver"] {
            if let Ok(proxy) = zbus::Proxy::new(
                &conn,
                "org.freedesktop.ScreenSaver",
                path,
                "org.freedesktop.ScreenSaver",
            )
            .await
            {
                if let Ok(active) = proxy.call::<_, _, bool>("GetActive", &()).await {
                    let _ = tx.send(active);
                }

                if let Ok(mut stream) = proxy.receive_signal("ActiveChanged").await {
                    while let Some(msg) = stream.next().await {
                        if let Ok((active,)) = msg.body().deserialize::<(bool,)>()
                            && tx.send(active).is_err()
                        {
                            return;
                        }
                    }
                    return;
                }
            }
        }
    });
}

fn spawn_wallpaper_watcher(stop: Arc<AtomicBool>, tx: mpsc::Sender<WallpaperMsg>) {
    let _ = std::thread::Builder::new()
        .name("de-wallpaper-watcher".to_string())
        .spawn(move || {
            let mut watcher = WallpaperWatcher::new();
            let mut last_availability: Option<bool> = None;

            while !stop.load(Ordering::Relaxed) {
                let res = watcher.poll_wallpaper();
                if let Some(tint) = res.shadow_tint
                    && tx.send(WallpaperMsg::Tint(tint)).is_err()
                {
                    break;
                }
                if let Some(image) = res.backdrop
                    && tx.send(WallpaperMsg::Image(image)).is_err()
                {
                    break;
                }
                if last_availability != Some(res.has_wallpaper) {
                    last_availability = Some(res.has_wallpaper);
                    if tx.send(WallpaperMsg::Availability(res.has_wallpaper)).is_err() {
                        break;
                    }
                }

                let mut slept = Duration::ZERO;
                while slept < WALLPAPER_POLL_INTERVAL && !stop.load(Ordering::Relaxed) {
                    let step = (WALLPAPER_POLL_INTERVAL - slept).min(Duration::from_millis(250));
                    std::thread::sleep(step);
                    slept += step;
                }
            }
        });
}
