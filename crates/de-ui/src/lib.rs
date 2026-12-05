//! Native settings UI powered by `iced` (launched on demand via `--settings`).
//! Communicates with the background `desktopeffects` daemon over the local IPC socket
//! for live parameter updates, open-window picking, and real-time FPS telemetry.
//! Visual language follows `DESIGN.md` in the repository root.

mod format;
mod icons;
mod ipc;
#[cfg(target_os = "macos")]
mod macos;
mod state;
mod tabs;
mod theme;
mod view;
mod widgets;
#[cfg(target_os = "windows")]
mod win32;
#[cfg(test)]
mod tests;

pub use ipc::send_daemon_request;
pub use state::{FullscreenChoice, Message, Tab};

use std::sync::{Arc, Mutex, mpsc};

use de_core::icon::generate_snowflake_rgba;
use iced::{Size, window};

use ipc::{SettingsSingleInstanceGuard, try_focus_existing_settings};
use state::SettingsApp;

/// Runs the native `iced` settings window (single-instance, live IPC with daemon).
pub fn run_settings_ui() -> anyhow::Result<()> {
    if try_focus_existing_settings() {
        tracing::info!("Existing settings window focused; exiting duplicate instance");
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    macos::prepare_settings_app();

    let (focus_tx, focus_rx) = mpsc::channel();
    let _single_instance = SettingsSingleInstanceGuard::start(focus_tx);
    let focus_rx = Arc::new(Mutex::new(focus_rx));
    let app_icon = window::icon::from_rgba(generate_snowflake_rgba(64), 64, 64).ok();
    #[cfg(target_os = "linux")]
    let platform_specific = window::settings::PlatformSpecific {
        application_id: "desktopeffects".to_string(),
        ..Default::default()
    };
    #[cfg(not(target_os = "linux"))]
    let platform_specific = Default::default();

    iced::application(
        move || SettingsApp::boot(Arc::clone(&focus_rx)),
        SettingsApp::update,
        SettingsApp::view,
    )
    .title(SettingsApp::title)
    .theme(SettingsApp::theme)
    .subscription(SettingsApp::subscription)
    .window(window::Settings {
        // Close requests go through `Message::CloseRequested` so unsaved edits can be guarded.
        exit_on_close_request: false,
        size: Size::new(960.0, 680.0),
        min_size: Some(Size::new(820.0, 560.0)),
        icon: app_icon,
        platform_specific,
        ..Default::default()
    })
    .run()
    .map_err(|err| anyhow::anyhow!("iced UI error: {err}"))
}
