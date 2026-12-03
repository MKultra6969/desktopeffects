//! Linux system tray (`ksni` StatusNotifierItem) with startup retry/backoff.

use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use de_core::config::SceneConfig;
use de_core::icon::{generate_snowflake_rgba, rgba_to_argb_pixmap};
use de_core::presets::PresetKind;
use de_core::types::{Language, SceneMode};
use ksni::TrayMethods;
use tokio::runtime::Runtime;
use zbus::Connection;

use crate::TrayCommand;

#[derive(Debug)]
struct DesktopEffectsTray {
    paused: bool,
    preset: PresetKind,
    scene: SceneConfig,
    garland: bool,
    sound: bool,
    language: Language,
    tx: mpsc::Sender<TrayCommand>,
}

impl DesktopEffectsTray {
    fn tr(&self, en: &'static str, ru: &'static str) -> &'static str {
        self.language.t(en, ru)
    }

    fn scene_label(&self, mode: SceneMode) -> &'static str {
        match mode {
            SceneMode::Snow => self.tr("Snow", "Снег"),
            SceneMode::Rain => self.tr("Rain", "Дождь"),
        }
    }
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
        let mode = if self.scene.mix_enabled {
            self.tr("Snow + Rain", "Снег + Дождь")
        } else {
            self.scene_label(self.scene.primary)
        };
        if self.paused {
            format!("DesktopEffects — {mode} ({})", self.tr("Paused", "Пауза"))
        } else {
            format!("DesktopEffects — {mode} ({})", self.preset.label())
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

        let scene_idx = if self.scene.mix_enabled {
            2
        } else if self.scene.primary == SceneMode::Rain {
            1
        } else {
            0
        };

        let scene_options = vec![
            RadioItem {
                label: self.scene_label(SceneMode::Snow).to_string(),
                ..Default::default()
            },
            RadioItem {
                label: self.scene_label(SceneMode::Rain).to_string(),
                ..Default::default()
            },
            RadioItem {
                label: self
                    .tr("Mix (Snow + Rain)", "Микс (Снег + Дождь)")
                    .to_string(),
                ..Default::default()
            },
        ];

        let icicle_actions = [
            (
                self.tr("Drop all icicles", "Сбросить все сосульки"),
                TrayCommand::DropAllIcicles,
            ),
            (
                self.tr("Regrow icicles", "Отрастить сосульки"),
                TrayCommand::RegrowAllIcicles,
            ),
        ]
        .map(|(label, command)| StandardItem {
            label: label.into(),
            activate: Box::new(move |this: &mut Self| {
                let _ = this.tx.send(command);
            }),
            ..Default::default()
        });
        let [drop_icicles, regrow_icicles] = icicle_actions;

        vec![
            CheckmarkItem {
                label: self.tr("Pause", "Пауза").to_string(),
                checked: self.paused,
                activate: Box::new(|this: &mut Self| {
                    this.paused = !this.paused;
                    let _ = this.tx.send(TrayCommand::TogglePaused);
                }),
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: self.tr("Effect mode", "Режим эффекта").to_string(),
                submenu: vec![
                    RadioGroup {
                        selected: scene_idx,
                        select: Box::new(|this: &mut Self, idx| match idx {
                            0 => {
                                this.scene.primary = SceneMode::Snow;
                                this.scene.mix_enabled = false;
                                let _ = this.tx.send(TrayCommand::SelectScene(SceneMode::Snow));
                            }
                            1 => {
                                this.scene.primary = SceneMode::Rain;
                                this.scene.mix_enabled = false;
                                let _ = this.tx.send(TrayCommand::SelectScene(SceneMode::Rain));
                            }
                            2 => {
                                this.scene.mix_enabled = true;
                                let _ = this.tx.send(TrayCommand::ToggleMix);
                            }
                            _ => {}
                        }),
                        options: scene_options,
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.tr("Blow away", "Сдуть порывом ветра").to_string(),
                icon_name: "weather-windy".to_string(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::BlowAway);
                }),
                ..Default::default()
            }
            .into(),
            drop_icicles.into(),
            regrow_icicles.into(),
            CheckmarkItem {
                label: self.tr("Garland", "Гирлянда").into(),
                checked: self.garland,
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::ToggleGarland);
                }),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: self.tr("Sound effects", "Звуки").into(),
                checked: self.sound,
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::ToggleSound);
                }),
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: self.tr("Graphics preset", "Пресет графики").to_string(),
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
                label: self.tr("Settings...", "Настройки...").to_string(),
                icon_name: "preferences-system".to_string(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::OpenSettings);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: self.tr("Reload config", "Перезагрузить конфиг").to_string(),
                icon_name: "view-refresh".to_string(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::ReloadConfig);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.tr("Quit", "Выход").to_string(),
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

/// Latest tray state; also kept while the tray is still spawning so early updates are not lost.
#[derive(Debug, Clone, Default)]
struct TraySnapshot {
    paused: bool,
    preset: PresetKind,
    scene: SceneConfig,
    garland: bool,
    sound: bool,
    language: Language,
}

/// Handle for updating the tray icon/menu state from the daemon loop.
#[derive(Clone, Default)]
pub struct TrayHandle {
    handle: Option<ksni::Handle<DesktopEffectsTray>>,
    snapshot: Arc<Mutex<TraySnapshot>>,
}

impl TrayHandle {
    pub fn update(&self, runtime: &Runtime, paused: bool, preset: PresetKind) {
        if let Ok(mut snapshot) = self.snapshot.lock() {
            snapshot.paused = paused;
            snapshot.preset = preset;
        }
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

    pub fn update_scene(&self, runtime: &Runtime, scene: SceneConfig) {
        if let Ok(mut snapshot) = self.snapshot.lock() {
            snapshot.scene = scene.clone();
        }
        let Some(handle) = self.handle.clone() else {
            return;
        };
        runtime.spawn(async move {
            handle
                .update(move |tray: &mut DesktopEffectsTray| {
                    tray.scene = scene;
                })
                .await;
        });
    }

    pub fn update_language(&self, runtime: &Runtime, language: Language) {
        if let Ok(mut snapshot) = self.snapshot.lock() {
            snapshot.language = language;
        }
        let Some(handle) = self.handle.clone() else {
            return;
        };
        runtime.spawn(async move {
            handle
                .update(move |tray: &mut DesktopEffectsTray| {
                    tray.language = language;
                })
                .await;
        });
    }

    pub fn update_effects(&self, runtime: &Runtime, garland: bool, sound: bool) {
        if let Ok(mut snapshot) = self.snapshot.lock() {
            snapshot.garland = garland;
            snapshot.sound = sound;
        }
        let Some(handle) = self.handle.clone() else {
            return;
        };
        let snapshot = Arc::clone(&self.snapshot);
        runtime.spawn(async move {
            handle
                .update(move |tray: &mut DesktopEffectsTray| {
                    if let Ok(latest) = snapshot.lock() {
                        tray.garland = latest.garland;
                        tray.sound = latest.sound;
                    }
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
    initial_language: Language,
    cmd_tx: mpsc::Sender<TrayCommand>,
) -> Arc<Mutex<TrayHandle>> {
    let snapshot = Arc::new(Mutex::new(TraySnapshot {
        paused: initial_paused,
        preset: initial_preset,
        scene: SceneConfig::default(),
        garland: true,
        sound: false,
        language: initial_language,
    }));
    let slot = Arc::new(Mutex::new(TrayHandle {
        handle: None,
        snapshot: Arc::clone(&snapshot),
    }));
    let slot_clone = Arc::clone(&slot);

    runtime.spawn(async move {
        let mut backoff = Duration::from_millis(250);
        for attempt in 1..=5 {
            let watcher_ready = has_status_notifier_watcher().await;
            if watcher_ready {
                let state = snapshot.lock().map(|s| s.clone()).unwrap_or_default();
                let tray = DesktopEffectsTray {
                    paused: state.paused,
                    preset: state.preset,
                    scene: state.scene.clone(),
                    garland: state.garland,
                    sound: state.sound,
                    language: state.language,
                    tx: cmd_tx.clone(),
                };
                match tray.spawn().await {
                    Ok(handle) => {
                        tracing::info!(attempt, "StatusNotifierItem system tray registered");
                        if let Ok(mut guard) = slot_clone.lock() {
                            guard.handle = Some(handle.clone());
                        }
                        // Apply anything that changed between the snapshot and registration.
                        handle
                            .update(move |tray: &mut DesktopEffectsTray| {
                                if let Ok(state) = snapshot.lock() {
                                    tray.paused = state.paused;
                                    tray.preset = state.preset;
                                    tray.scene = state.scene.clone();
                                    tray.language = state.language;
                                    tray.garland = state.garland;
                                    tray.sound = state.sound;
                                }
                            })
                            .await;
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

#[cfg(test)]
mod tests {
    use super::*;
    use ksni::Tray as _;

    fn tray(language: Language) -> DesktopEffectsTray {
        let (tx, _rx) = mpsc::channel();
        DesktopEffectsTray {
            paused: false,
            preset: PresetKind::Mid,
            scene: SceneConfig::default(),
            garland: true,
            sound: false,
            language,
            tx,
        }
    }

    fn labels(menu: &[ksni::MenuItem<DesktopEffectsTray>]) -> Vec<String> {
        menu.iter()
            .filter_map(|item| match item {
                ksni::MenuItem::Standard(item) => Some(item.label.clone()),
                ksni::MenuItem::Checkmark(item) => Some(item.label.clone()),
                ksni::MenuItem::SubMenu(item) => Some(item.label.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn early_updates_are_kept_before_the_tray_spawns() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        let handle = TrayHandle::default();
        handle.update_effects(&runtime, false, true);
        handle.update_language(&runtime, Language::Rus);
        handle.update_scene(
            &runtime,
            SceneConfig {
                primary: SceneMode::Rain,
                mix_enabled: true,
                secondary: SceneMode::Snow,
            },
        );
        let snapshot = handle.snapshot.lock().expect("snapshot lock");
        assert_eq!(snapshot.language, Language::Rus);
        assert!(snapshot.scene.mix_enabled);
        assert_eq!(snapshot.scene.primary, SceneMode::Rain);
        assert!(!snapshot.garland && snapshot.sound);
    }

    #[test]
    fn tray_menu_and_title_follow_the_ui_language() {
        let english = tray(Language::Eng);
        assert!(english.title().contains("Snow"));
        let english_labels = labels(&english.menu());
        assert!(english_labels.iter().any(|l| l == "Effect mode"));
        assert!(english_labels.iter().any(|l| l == "Drop all icicles"));
        assert!(english_labels.iter().any(|l| l == "Garland"));
        assert!(english_labels.iter().any(|l| l == "Sound effects"));
        assert!(
            !english_labels
                .iter()
                .any(|l| { l.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c)) })
        );

        let russian = tray(Language::Rus);
        assert!(russian.title().contains("Снег"));
        let russian_labels = labels(&russian.menu());
        assert!(russian_labels.iter().any(|l| l == "Режим эффекта"));
        assert!(russian_labels.iter().any(|l| l == "Сбросить все сосульки"));
        assert!(russian_labels.iter().any(|l| l == "Гирлянда"));
        assert!(russian_labels.iter().any(|l| l == "Звуки"));
    }
}
