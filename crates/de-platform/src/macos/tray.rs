//! macOS Menu Bar status item (`tray-icon`) with template snowflake icon and localized menu.

use de_core::config::SceneConfig;
use de_core::presets::PresetKind;
use de_core::types::{Language, SceneMode};

/// Formats the tray tooltip matching the Linux and Windows tray title format.
pub fn format_tray_tooltip(
    language: Language,
    paused: bool,
    preset: PresetKind,
    scene: &SceneConfig,
) -> String {
    let mode = if scene.mix_enabled {
        language.t("Snow + Rain", "Снег + Дождь")
    } else {
        scene_label(language, scene.primary)
    };
    if paused {
        format!(
            "DesktopEffects — {mode} ({})",
            language.t("Paused", "Пауза")
        )
    } else {
        format!("DesktopEffects — {mode} ({})", preset.label())
    }
}

fn scene_label(language: Language, mode: SceneMode) -> &'static str {
    match mode {
        SceneMode::Snow => language.t("Snow", "Снег"),
        SceneMode::Rain => language.t("Rain", "Дождь"),
    }
}

#[cfg(target_os = "macos")]
mod macos_tray {
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    use de_core::config::SceneConfig;
    use de_core::icon::generate_snowflake_template_rgba;
    use de_core::presets::PresetKind;
    use de_core::types::{Language, SceneMode};
    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

    use super::{format_tray_tooltip, scene_label};
    use crate::{OverlayEvent, PlatformError, TrayCommand};

    /// 36x36 px = 18x18 pt @2x Retina template icon (Apple HIG Menu Bar size).
    const TEMPLATE_ICON_SIZE_PX: u32 = 36;
    const STATUS_ITEM_AUTOSAVE_NAME: &str = "org.desktopeffects.statusitem";

    fn scene_selection_index(scene: &SceneConfig) -> usize {
        if scene.mix_enabled {
            2
        } else if scene.primary == SceneMode::Rain {
            1
        } else {
            0
        }
    }

    struct BuiltMenu {
        menu: Menu,
        ids: HashMap<String, TrayCommand>,
        pause_item: CheckMenuItem,
        scene_items: [CheckMenuItem; 3],
        preset_items: Vec<(PresetKind, CheckMenuItem)>,
        garland_item: CheckMenuItem,
        sound_item: CheckMenuItem,
    }

    fn build_menu(
        language: Language,
        paused: bool,
        preset: PresetKind,
        scene: &SceneConfig,
        garland: bool,
        sound: bool,
    ) -> BuiltMenu {
        let mut ids = HashMap::new();
        let menu = Menu::new();

        let pause_item = CheckMenuItem::new(language.t("Pause", "Пауза"), true, paused, None);
        ids.insert(pause_item.id().0.clone(), TrayCommand::TogglePaused);
        let _ = menu.append(&pause_item);

        let scene_idx = scene_selection_index(scene);
        let scene_menu = Submenu::new(language.t("Effect mode", "Режим эффекта"), true);
        let scene_snow = CheckMenuItem::new(
            scene_label(language, SceneMode::Snow),
            true,
            scene_idx == 0,
            None,
        );
        ids.insert(
            scene_snow.id().0.clone(),
            TrayCommand::SelectScene(SceneMode::Snow),
        );
        let _ = scene_menu.append(&scene_snow);

        let scene_rain = CheckMenuItem::new(
            scene_label(language, SceneMode::Rain),
            true,
            scene_idx == 1,
            None,
        );
        ids.insert(
            scene_rain.id().0.clone(),
            TrayCommand::SelectScene(SceneMode::Rain),
        );
        let _ = scene_menu.append(&scene_rain);

        let scene_mix = CheckMenuItem::new(
            language.t("Mix (Snow + Rain)", "Микс (Снег + Дождь)"),
            true,
            scene_idx == 2,
            None,
        );
        ids.insert(scene_mix.id().0.clone(), TrayCommand::ToggleMix);
        let _ = scene_menu.append(&scene_mix);
        let _ = menu.append(&scene_menu);

        for (label, command) in [
            (
                language.t("Blow away", "Сдуть порывом ветра"),
                TrayCommand::BlowAway,
            ),
            (
                language.t("Drop all icicles", "Сбросить все сосульки"),
                TrayCommand::DropAllIcicles,
            ),
            (
                language.t("Regrow icicles", "Отрастить сосульки"),
                TrayCommand::RegrowAllIcicles,
            ),
        ] {
            let item = MenuItem::new(label, true, None);
            ids.insert(item.id().0.clone(), command);
            let _ = menu.append(&item);
        }

        let garland_item =
            CheckMenuItem::new(language.t("Garland", "Гирлянда"), true, garland, None);
        ids.insert(garland_item.id().0.clone(), TrayCommand::ToggleGarland);
        let _ = menu.append(&garland_item);

        let sound_item =
            CheckMenuItem::new(language.t("Sound effects", "Звуки"), true, sound, None);
        ids.insert(sound_item.id().0.clone(), TrayCommand::ToggleSound);
        let _ = menu.append(&sound_item);

        let presets_menu = Submenu::new(language.t("Graphics preset", "Пресет графики"), true);
        let mut preset_items = Vec::with_capacity(PresetKind::BUILTINS.len());
        for &p in &PresetKind::BUILTINS {
            let item = CheckMenuItem::new(p.label(), true, p == preset, None);
            ids.insert(item.id().0.clone(), TrayCommand::SelectPreset(p));
            let _ = presets_menu.append(&item);
            preset_items.push((p, item));
        }
        let _ = menu.append(&presets_menu);

        let settings_item = MenuItem::new(language.t("Settings...", "Настройки..."), true, None);
        ids.insert(settings_item.id().0.clone(), TrayCommand::OpenSettings);
        let _ = menu.append(&settings_item);
        let _ = menu.append(&PredefinedMenuItem::separator());

        let reload_item = MenuItem::new(
            language.t("Reload config", "Перезагрузить конфиг"),
            true,
            None,
        );
        ids.insert(reload_item.id().0.clone(), TrayCommand::ReloadConfig);
        let _ = menu.append(&reload_item);

        let quit_item = MenuItem::new(language.t("Quit", "Выход"), true, None);
        ids.insert(quit_item.id().0.clone(), TrayCommand::Quit);
        let _ = menu.append(&quit_item);

        BuiltMenu {
            menu,
            ids,
            pause_item,
            scene_items: [scene_snow, scene_rain, scene_mix],
            preset_items,
            garland_item,
            sound_item,
        }
    }

    /// Stateful macOS Menu Bar status item (`NSStatusItem` via `tray-icon`) and localized menu.
    pub struct MacOSTray {
        tray_icon: TrayIcon,
        ids: HashMap<String, TrayCommand>,
        pause_item: CheckMenuItem,
        scene_items: [CheckMenuItem; 3],
        preset_items: Vec<(PresetKind, CheckMenuItem)>,
        garland_item: CheckMenuItem,
        sound_item: CheckMenuItem,
        paused: Cell<bool>,
        preset: Cell<PresetKind>,
        scene: RefCell<SceneConfig>,
        garland: Cell<bool>,
        sound: Cell<bool>,
        language: Language,
    }

    impl MacOSTray {
        /// Creates the macOS Menu Bar status item on the main thread (after `NSApplication` launch).
        pub fn new(initial_preset: PresetKind, language: Language) -> Result<Self, PlatformError> {
            let scene = SceneConfig::default();
            let built = build_menu(language, false, initial_preset, &scene, true, false);
            let tooltip = format_tray_tooltip(language, false, initial_preset, &scene);

            let mut builder = TrayIconBuilder::new()
                .with_tooltip(tooltip)
                .with_menu(Box::new(built.menu))
                .with_menu_on_left_click(true)
                .with_autosave_name(STATUS_ITEM_AUTOSAVE_NAME);

            let rgba = generate_snowflake_template_rgba(TEMPLATE_ICON_SIZE_PX);
            match Icon::from_rgba(rgba, TEMPLATE_ICON_SIZE_PX, TEMPLATE_ICON_SIZE_PX) {
                Ok(icon) => {
                    builder = builder.with_icon_templated(icon);
                }
                Err(err) => {
                    tracing::warn!(?err, "Failed to build procedural macOS template tray icon");
                }
            }

            let tray_icon = builder.build().map_err(|err| {
                PlatformError::InitFailed(format!(
                    "failed to initialize macOS menu bar tray icon: {err}"
                ))
            })?;

            Ok(Self {
                tray_icon,
                ids: built.ids,
                pause_item: built.pause_item,
                scene_items: built.scene_items,
                preset_items: built.preset_items,
                garland_item: built.garland_item,
                sound_item: built.sound_item,
                paused: Cell::new(false),
                preset: Cell::new(initial_preset),
                scene: RefCell::new(scene),
                garland: Cell::new(true),
                sound: Cell::new(false),
                language,
            })
        }

        /// Drains pending Menu Bar commands emitted by `muda`/`tray-icon`.
        pub fn drain_events(&self) -> Vec<OverlayEvent> {
            let mut events = Vec::new();
            while let Ok(ev) = MenuEvent::receiver().try_recv() {
                if let Some(&cmd) = self.ids.get(ev.id.0.as_str()) {
                    events.push(OverlayEvent::TrayCommand(cmd));
                }
            }
            // Drain icon pointer/click notifications so the unbounded channel never grows.
            while TrayIconEvent::receiver().try_recv().is_ok() {}
            events
        }

        /// Synchronizes pause checkmark, active preset radio checkmark, and tooltip.
        pub fn sync_state(&self, paused: bool, preset: PresetKind) {
            self.paused.set(paused);
            self.preset.set(preset);
            self.pause_item.set_checked(paused);
            for (kind, item) in &self.preset_items {
                item.set_checked(*kind == preset);
            }
            self.refresh_tooltip();
        }

        /// Synchronizes active weather scene checkmarks (Snow / Rain / Mix) and tooltip.
        pub fn sync_scene(&self, scene: &SceneConfig) {
            *self.scene.borrow_mut() = scene.clone();
            let selected = scene_selection_index(scene);
            for (idx, item) in self.scene_items.iter().enumerate() {
                item.set_checked(idx == selected);
            }
            self.refresh_tooltip();
        }

        /// Synchronizes checkmarks for garland and sound effects toggles.
        pub fn sync_effects(&self, garland: bool, sound: bool) {
            self.garland.set(garland);
            self.sound.set(sound);
            self.garland_item.set_checked(garland);
            self.sound_item.set_checked(sound);
        }

        /// Rebuilds the Menu Bar menu and tooltip in the requested language on the fly.
        pub fn set_language(&mut self, language: Language) {
            if self.language == language {
                return;
            }
            self.language = language;
            let scene = self.scene.borrow().clone();
            let built = build_menu(
                language,
                self.paused.get(),
                self.preset.get(),
                &scene,
                self.garland.get(),
                self.sound.get(),
            );
            self.tray_icon.set_menu(Some(Box::new(built.menu)));
            self.ids = built.ids;
            self.pause_item = built.pause_item;
            self.scene_items = built.scene_items;
            self.preset_items = built.preset_items;
            self.garland_item = built.garland_item;
            self.sound_item = built.sound_item;
            self.refresh_tooltip();
        }

        fn refresh_tooltip(&self) {
            let scene = self.scene.borrow();
            let tooltip = format_tray_tooltip(
                self.language,
                self.paused.get(),
                self.preset.get(),
                &scene,
            );
            let _ = self.tray_icon.set_tooltip(Some(tooltip));
        }
    }
}

#[cfg(target_os = "macos")]
pub use macos_tray::MacOSTray;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_tray_tooltip_covers_eng_rus_scenes_and_pause() {
        let mut scene = SceneConfig::default();

        // Snow: active & paused in ENG and RUS
        assert_eq!(
            format_tray_tooltip(Language::Eng, false, PresetKind::Mid, &scene),
            "DesktopEffects — Snow (Mid)"
        );
        assert_eq!(
            format_tray_tooltip(Language::Eng, true, PresetKind::Mid, &scene),
            "DesktopEffects — Snow (Paused)"
        );
        assert_eq!(
            format_tray_tooltip(Language::Rus, false, PresetKind::Low, &scene),
            "DesktopEffects — Снег (Low)"
        );
        assert_eq!(
            format_tray_tooltip(Language::Rus, true, PresetKind::Low, &scene),
            "DesktopEffects — Снег (Пауза)"
        );

        // Rain: active & paused in ENG and RUS
        scene.primary = SceneMode::Rain;
        assert_eq!(
            format_tray_tooltip(Language::Eng, false, PresetKind::High, &scene),
            "DesktopEffects — Rain (High)"
        );
        assert_eq!(
            format_tray_tooltip(Language::Eng, true, PresetKind::High, &scene),
            "DesktopEffects — Rain (Paused)"
        );
        assert_eq!(
            format_tray_tooltip(Language::Rus, false, PresetKind::High, &scene),
            "DesktopEffects — Дождь (High)"
        );
        assert_eq!(
            format_tray_tooltip(Language::Rus, true, PresetKind::High, &scene),
            "DesktopEffects — Дождь (Пауза)"
        );

        // Mix: active & paused in ENG and RUS
        scene.mix_enabled = true;
        assert_eq!(
            format_tray_tooltip(Language::Eng, false, PresetKind::Custom, &scene),
            "DesktopEffects — Snow + Rain (Custom)"
        );
        assert_eq!(
            format_tray_tooltip(Language::Eng, true, PresetKind::Custom, &scene),
            "DesktopEffects — Snow + Rain (Paused)"
        );
        assert_eq!(
            format_tray_tooltip(Language::Rus, false, PresetKind::High, &scene),
            "DesktopEffects — Снег + Дождь (High)"
        );
        assert_eq!(
            format_tray_tooltip(Language::Rus, true, PresetKind::High, &scene),
            "DesktopEffects — Снег + Дождь (Пауза)"
        );
    }
}
