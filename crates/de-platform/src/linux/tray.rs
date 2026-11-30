//! Linux system tray (`ksni` StatusNotifierItem) with startup retry/backoff.

use std::sync::mpsc;
use std::time::Duration;

use de_core::icon::{generate_snowflake_rgba, rgba_to_argb_pixmap};
use de_core::presets::PresetKind;
use ksni::TrayMethods;
use tokio::runtime::Runtime;
use zbus::Connection;

use crate::TrayCommand;

#[derive(Debug)]
struct DesktopEffectsTray {
    paused: bool,
    preset: PresetKind,
    tx: mpsc::Sender<TrayCommand>,
}

impl ksni::Tray for DesktopEffectsTray {
    fn id(&self) -> String {
        "desktopeffects".to_string()
    }

    fn icon_name(&self) -> String {
        "desktopeffects".to_string()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        [32u32, 64u32]
            .into_iter()
            .map(|size| {
                let rgba = generate_snowflake_rgba(size);
                ksni::Icon {
                    width: size as i32,
                    height: size as i32,
                    data: rgba_to_argb_pixmap(&rgba),
                }
            })
            .collect()
    }

    fn title(&self) -> String {
        if self.paused {
            "DesktopEffects (Пауза)".to_string()
        } else {
            format!("DesktopEffects ({})", self.preset.label())
        }
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;

        let selected_idx = PresetKind::BUILTINS
            .iter()
            .position(|&p| p == self.preset)
            .unwrap_or(2);

        let preset_options = PresetKind::BUILTINS
            .iter()
            .map(|p| RadioItem {
                label: p.label().to_string(),
                ..Default::default()
            })
            .collect();

        vec![
            CheckmarkItem {
                label: "Пауза".to_string(),
                checked: self.paused,
                activate: Box::new(|this: &mut Self| {
                    this.paused = !this.paused;
                    let _ = this.tx.send(TrayCommand::TogglePaused);
                }),
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: "Пресет графики".to_string(),
                submenu: vec![
                    RadioGroup {
                        selected: selected_idx,
                        select: Box::new(|this: &mut Self, idx| {
                            if let Some(&kind) = PresetKind::BUILTINS.get(idx) {
                                this.preset = kind;
                                let _ = this.tx.send(TrayCommand::SelectPreset(kind));
                            }
                        }),
                        options: preset_options,
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Настройки...".to_string(),
                icon_name: "preferences-system".to_string(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::OpenSettings);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Перезагрузить конфиг".to_string(),
                icon_name: "view-refresh".to_string(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::ReloadConfig);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Выход".to_string(),
                icon_name: "application-exit".to_string(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Handle for updating the tray icon/menu state from the daemon loop.
#[derive(Clone, Default)]
pub struct TrayHandle {
    handle: Option<ksni::Handle<DesktopEffectsTray>>,
}

impl TrayHandle {
    pub fn update(&self, runtime: &Runtime, paused: bool, preset: PresetKind) {
        let Some(handle) = self.handle.clone() else {
            return;
        };
        runtime.spawn(async move {
            handle
                .update(move |tray: &mut DesktopEffectsTray| {
                    tray.paused = paused;
                    tray.preset = preset;
                })
                .await;
        });
    }
}

/// Spawns `ksni` tray icon with exponential backoff if `StatusNotifierWatcher` is not yet ready.
/// Never panics if no StatusNotifierWatcher exists (e.g. GNOME without AppIndicator).
pub fn spawn_tray_with_backoff(
    runtime: &Runtime,
    initial_paused: bool,
    initial_preset: PresetKind,
    cmd_tx: mpsc::Sender<TrayCommand>,
) -> std::sync::Arc<std::sync::Mutex<TrayHandle>> {
    let slot = std::sync::Arc::new(std::sync::Mutex::new(TrayHandle::default()));
    let slot_clone = std::sync::Arc::clone(&slot);

    runtime.spawn(async move {
        let mut backoff = Duration::from_millis(250);
        for attempt in 1..=5 {
            let watcher_ready = has_status_notifier_watcher().await;
            if watcher_ready {
                let tray = DesktopEffectsTray {
                    paused: initial_paused,
                    preset: initial_preset,
                    tx: cmd_tx.clone(),
                };
                match tray.spawn().await {
                    Ok(handle) => {
                        tracing::info!(attempt, "StatusNotifierItem system tray registered");
                        if let Ok(mut guard) = slot_clone.lock() {
                            guard.handle = Some(handle);
                        }
                        return;
                    }
                    Err(err) => {
                        tracing::warn!(attempt, ?err, "ksni tray spawn failed");
                    }
                }
            } else {
                tracing::debug!(
                    attempt,
                    "org.kde.StatusNotifierWatcher not available yet; backing off"
                );
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(4));
        }

        tracing::info!(
            "StatusNotifierWatcher unavailable; relying on GNOME Shell panel button or IPC"
        );
    });

    slot
}

async fn has_status_notifier_watcher() -> bool {
    let Ok(conn) = Connection::session().await else {
        return false;
    };
    let Ok(dbus) = zbus::fdo::DBusProxy::new(&conn).await else {
        return false;
    };
    dbus.name_has_owner("org.kde.StatusNotifierWatcher".try_into().unwrap())
        .await
        .unwrap_or(false)
}
