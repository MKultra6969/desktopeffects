//! Shared async service runtime for Linux backends (system tray, UPower battery watcher,
//! ScreenSaver lock-state monitor, and periodic wallpaper shadow tint sampling).

use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use de_core::config::SceneConfig;
use de_core::presets::PresetKind;
use de_core::types::Language;
use futures_util::StreamExt;
use tokio::runtime::Runtime;
use zbus::Connection;

use super::power::spawn_power_monitor;
use super::tray::{TrayHandle, spawn_tray_with_backoff};
use super::wallpaper::sample_wallpaper_shadow_tint;
use crate::{OverlayEvent, PlatformError, TrayCommand};

/// Hosts the background single-threaded Tokio runtime for D-Bus services (tray, UPower, bridges).
pub struct LinuxServices {
    runtime: Arc<Runtime>,
    tray_handle: Arc<Mutex<TrayHandle>>,
    tray_rx: mpsc::Receiver<TrayCommand>,
    power_rx: mpsc::Receiver<bool>,
    lock_rx: mpsc::Receiver<bool>,
    wallpaper_rx: mpsc::Receiver<[f32; 3]>,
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

        let tray_handle =
            spawn_tray_with_backoff(&runtime, false, initial_preset, language, tray_tx);
        spawn_power_monitor(&runtime, power_tx);
        spawn_screensaver_monitor(&runtime, lock_tx);
        spawn_wallpaper_sampler(wallpaper_tx);

        Ok(Self {
            runtime,
            tray_handle,
            tray_rx,
            power_rx,
            lock_rx,
            wallpaper_rx,
        })
    }

    pub fn runtime(&self) -> &Arc<Runtime> {
        &self.runtime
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
        while let Ok(tint) = self.wallpaper_rx.try_recv() {
            events.push(OverlayEvent::WallpaperTintUpdated(tint));
        }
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

fn spawn_wallpaper_sampler(tx: mpsc::Sender<[f32; 3]>) {
    let _ = std::thread::Builder::new()
        .name("de-wallpaper-tint".to_string())
        .spawn(move || {
            let mut last_tint: Option<[f32; 3]> = None;
            loop {
                let tint = sample_wallpaper_shadow_tint();
                let changed = last_tint.is_none_or(|prev| {
                    (prev[0] - tint[0]).abs() > 0.01
                        || (prev[1] - tint[1]).abs() > 0.01
                        || (prev[2] - tint[2]).abs() > 0.01
                });
                if changed {
                    last_tint = Some(tint);
                    if tx.send(tint).is_err() {
                        break;
                    }
                }
                std::thread::sleep(Duration::from_secs(15));
            }
        });
}
