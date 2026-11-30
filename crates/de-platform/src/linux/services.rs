//! Shared async service runtime for Linux backends (system tray + UPower battery watcher).

use std::sync::{Arc, Mutex, mpsc};

use de_core::presets::PresetKind;
use tokio::runtime::Runtime;

use super::power::spawn_power_monitor;
use super::tray::{TrayHandle, spawn_tray_with_backoff};
use crate::{OverlayEvent, PlatformError, TrayCommand};

/// Hosts the background single-threaded Tokio runtime for D-Bus services (tray, UPower, bridges).
pub struct LinuxServices {
    runtime: Arc<Runtime>,
    tray_handle: Arc<Mutex<TrayHandle>>,
    tray_rx: mpsc::Receiver<TrayCommand>,
    power_rx: mpsc::Receiver<bool>,
}

impl LinuxServices {
    pub fn start(initial_preset: PresetKind) -> Result<Self, PlatformError> {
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

        let tray_handle = spawn_tray_with_backoff(&runtime, false, initial_preset, tray_tx);
        spawn_power_monitor(&runtime, power_tx);

        Ok(Self {
            runtime,
            tray_handle,
            tray_rx,
            power_rx,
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

    pub fn drain_events(&mut self, events: &mut Vec<OverlayEvent>) {
        while let Ok(cmd) = self.tray_rx.try_recv() {
            events.push(OverlayEvent::TrayCommand(cmd));
        }
        while let Ok(on_battery) = self.power_rx.try_recv() {
            events.push(OverlayEvent::BatteryChanged(on_battery));
        }
    }
}
