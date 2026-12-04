//! Windows system tray menu construction (`tray-icon`).

use std::collections::HashMap;

use de_core::presets::PresetKind;
use de_core::types::Language;
use tray_icon::TrayIconBuilder;
use tray_icon::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};

use crate::TrayCommand;

pub(super) fn create_win32_tray(
    language: Language,
    checked: [bool; 2],
) -> (
    Option<tray_icon::TrayIcon>,
    HashMap<String, TrayCommand>,
    [CheckMenuItem; 2],
) {
    let mut map = HashMap::new();
    let menu = Menu::new();
    let pause_item = MenuItem::new(
        language.t("Pause / Resume", "Пауза / Возобновить"),
        true,
        None,
    );
    map.insert(pause_item.id().0.clone(), TrayCommand::TogglePaused);
    let _ = menu.append(&pause_item);

    let presets_menu = Submenu::new(language.t("Graphics preset", "Пресет графики"), true);
    for &p in &PresetKind::BUILTINS {
        let item = MenuItem::new(p.label(), true, None);
        map.insert(item.id().0.clone(), TrayCommand::SelectPreset(p));
        let _ = presets_menu.append(&item);
    }
    let _ = menu.append(&presets_menu);

    for (label, command) in [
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
        map.insert(item.id().0.clone(), command);
        let _ = menu.append(&item);
    }
    let checks = [
        (
            language.t("Garland", "Гирлянда"),
            TrayCommand::ToggleGarland,
            checked[0],
        ),
        (
            language.t("Sound effects", "Звуки"),
            TrayCommand::ToggleSound,
            checked[1],
        ),
    ]
    .map(|(label, command, checked)| {
        let item = CheckMenuItem::new(label, true, checked, None);
        map.insert(item.id().0.clone(), command);
        let _ = menu.append(&item);
        item
    });

    let settings_item = MenuItem::new(language.t("Settings...", "Настройки..."), true, None);
    map.insert(settings_item.id().0.clone(), TrayCommand::OpenSettings);
    let _ = menu.append(&settings_item);
    let _ = menu.append(&PredefinedMenuItem::separator());

    let reload_item = MenuItem::new(
        language.t("Reload config", "Перезагрузить конфиг"),
        true,
        None,
    );
    map.insert(reload_item.id().0.clone(), TrayCommand::ReloadConfig);
    let _ = menu.append(&reload_item);

    let quit_item = MenuItem::new(language.t("Quit", "Выход"), true, None);
    map.insert(quit_item.id().0.clone(), TrayCommand::Quit);
    let _ = menu.append(&quit_item);

    let tray = TrayIconBuilder::new()
        .with_tooltip("DesktopEffects")
        .with_menu(Box::new(menu))
        .build()
        .ok();

    (tray, map, checks)
}
