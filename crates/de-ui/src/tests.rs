use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc};

use de_core::config::Config;
use de_core::ipc::IpcResponse;
use de_core::presets::PresetKind;
use de_core::types::{ClickEffectStyle, Language, RuntimeStatus, SceneMode};
use iced::time::Instant;
use iced::{Animation, window};

use crate::state::{
    Derived, IpcOp, Message, SettingsApp, SwitchId, Tab, sanitize, wind_slider_pos,
};

#[test]
fn settings_app_updates_sliders_and_blacklist_cleanly() {
    let (_tx, rx) = mpsc::channel();
    let mut app = SettingsApp {
        tab: Tab::General,
        config: Config::default(),
        status: RuntimeStatus::default(),
        daemon_connected: false,
        autostart: false,
        autostart_error: None,
        status_banner: String::new(),
        blacklist_input: "  mpv  ".to_string(),
        whitelist_input: "  steam_app_1  ".to_string(),
        open_window_classes: vec![],
        audio_devices: vec![],
        audio_devices_loaded: true,
        dirty_unsaved: false,
        saved: Config::default(),
        disk_mtime: None,
        bar_dismissed: false,
        close_armed: false,
        close_after_save: false,
        bar: Animation::new(false),
        saved_at: None,
        saved_flash: false,
        switches: HashMap::new(),
        now: Instant::now(),
        focus_rx: Arc::new(Mutex::new(rx)),
        poll_in_flight: false,
        live_in_flight: false,
        live_pending: false,
        live_flush_scheduled: false,
        live_last_sent: None,
        derived: Derived::default(),
    };

    let _ = app.update(Message::IntensityChanged(1.65));
    assert!((app.config.snow.intensity - 1.65).abs() < 1e-4);
    assert!(app.dirty_unsaved);

    let _ = app.update(Message::SceneSelected(SceneMode::Rain));
    assert_eq!(app.config.scene.primary, SceneMode::Rain);
    assert!(app.config.scene.has_rain());

    let _ = app.update(Message::MixToggled(true));
    assert!(app.config.scene.has_snow());
    assert!(app.config.scene.has_rain());

    let _ = app.update(Message::AddWhitelistEntry);
    assert_eq!(
        app.config.performance.fullscreen_whitelist,
        vec!["steam_app_1"]
    );

    let _ = app.update(Message::OpacityChanged(0.55));
    assert!((app.config.snow.opacity - 0.55).abs() < 1e-4);

    let _ = app.update(Message::AddBlacklistEntry);
    assert_eq!(app.config.performance.fullscreen_blacklist, vec!["mpv"]);
    assert!(app.blacklist_input.is_empty());

    let _ = app.update(Message::MonitorToggled("DP-1".to_string(), false));
    assert!(!app.config.is_monitor_enabled("DP-1"));

    let _ = app.update(Message::MonitorFpsCapChanged("DP-1".to_string(), 75));
    assert_eq!(
        app.config
            .monitors
            .get("DP-1")
            .and_then(|o| o.fps_cap_override),
        Some(75)
    );
}

fn offline_app() -> SettingsApp {
    let (_tx, rx) = mpsc::channel();
    SettingsApp {
        tab: Tab::SnowPhysics,
        config: Config::default(),
        status: RuntimeStatus::default(),
        daemon_connected: false,
        autostart: false,
        autostart_error: None,
        status_banner: String::new(),
        blacklist_input: String::new(),
        whitelist_input: String::new(),
        open_window_classes: vec![],
        audio_devices: vec![],
        audio_devices_loaded: true,
        dirty_unsaved: false,
        saved: Config::default(),
        disk_mtime: None,
        bar_dismissed: false,
        close_armed: false,
        close_after_save: false,
        bar: Animation::new(false),
        saved_at: None,
        saved_flash: false,
        switches: HashMap::new(),
        now: Instant::now(),
        focus_rx: Arc::new(Mutex::new(rx)),
        poll_in_flight: false,
        live_in_flight: false,
        live_pending: false,
        live_flush_scheduled: false,
        live_last_sent: None,
        derived: Derived::default(),
    }
}

#[test]
fn derived_cache_tracks_edits() {
    let mut app = offline_app();
    let _ = app.update(Message::IntensityChanged(1.7));
    assert!(app.derived.preset_modified && app.derived.section_dirty[0]);
    assert!(!app.derived.section_dirty[2]);
    let _ = app.update(Message::ResetSection);
    assert!(!app.derived.section_dirty[0]);
}

#[test]
fn disk_reload_adopts_config_when_clean_and_keeps_draft_when_dirty() {
    let mut app = offline_app();
    let mut external = Config::default();
    external.snow.intensity = 2.0;
    app.reconcile_disk_config(external);
    assert!((app.config.snow.intensity - 2.0).abs() < 1e-4);
    assert!(!app.dirty_unsaved);

    app.config.snow.intensity = 1.5;
    app.dirty_unsaved = true;
    let mut external = Config::default();
    external.snow.intensity = 3.0;
    app.reconcile_disk_config(external);
    assert!((app.config.snow.intensity - 1.5).abs() < 1e-4);
    assert!((app.saved.snow.intensity - 3.0).abs() < 1e-4);
    assert!(app.dirty_unsaved);
}

#[test]
fn unsaved_bar_tracks_difference_from_saved_config() {
    let mut app = offline_app();
    let _ = app.update(Message::IntensityChanged(1.5));
    assert!(app.dirty_unsaved);
    let _ = app.update(Message::DismissBar);
    assert!(app.bar_dismissed);
    // Any further edit brings the bar back; returning to the saved value hides it.
    let _ = app.update(Message::IntensityChanged(1.0));
    assert!(!app.bar_dismissed);
    assert!(!app.dirty_unsaved);
}

#[test]
fn reset_section_only_touches_current_tab() {
    let mut app = offline_app();
    let _ = app.update(Message::IntensityChanged(1.7));
    let _ = app.update(Message::AccumulationChanged(2.0));
    assert!(app.section_differs(Tab::SnowPhysics));
    assert!(app.preset_modified());

    let _ = app.update(Message::ResetSection);
    assert!((app.config.snow.intensity - 1.0).abs() < 1e-4);
    assert!((app.config.snow.accumulation_rate - 2.0).abs() < 1e-4);
    assert!(!app.section_differs(Tab::SnowPhysics));
    assert!(app.section_differs(Tab::DriftsAndInput));
}

#[test]
fn modified_badge_clears_on_clean_preset() {
    let mut app = offline_app();
    assert!(!app.preset_modified());
    let _ = app.update(Message::IntensityChanged(1.4));
    assert!(app.preset_modified());
    let _ = app.update(Message::ApplyPreset(PresetKind::High));
    assert_eq!(app.config.active_preset, PresetKind::High);
    assert!(!app.preset_modified());
}

#[test]
fn effects_keep_custom_settings_across_presets_and_reset_with_section() {
    let mut app = offline_app();
    let _ = app.update(Message::GarlandToggled(false));
    let _ = app.update(Message::ClickStyleChanged(ClickEffectStyle::Snowflakes));
    let _ = app.update(Message::AudioVolumeChanged(0.5));
    let _ = app.update(Message::ApplyPreset(PresetKind::High));
    assert!(!app.config.garland.enabled);
    assert_eq!(app.config.click_effects.style, ClickEffectStyle::Snowflakes);
    assert!((app.config.audio.volume - 0.5).abs() < 1e-6);

    app.tab = Tab::Effects;
    let _ = app.update(Message::ResetSection);
    assert!(app.config.garland.enabled);
    assert_eq!(app.config.click_effects.style, ClickEffectStyle::Fireworks);
    assert!((app.config.audio.volume - 0.85).abs() < 1e-6);
    assert!(!app.section_differs(Tab::Effects));
}

#[test]
fn switch_click_applies_value_and_starts_animation() {
    let mut app = offline_app();
    let _ = app.update(Message::Switch {
        id: SwitchId::DriftSparkles,
        on: false,
        then: Box::new(Message::DriftSparklesToggled(false)),
    });
    assert!(!app.config.snow.drift_sparkles);
    assert!(app.switches[&SwitchId::DriftSparkles].is_animating(app.now));
}

#[test]
fn wind_slider_runs_left_down_right() {
    assert_eq!(wind_slider_pos(180.0), 0.0);
    assert_eq!(wind_slider_pos(90.0), 90.0);
    assert_eq!(wind_slider_pos(0.0), 180.0);
    assert_eq!(wind_slider_pos(350.0), 180.0);
    assert_eq!(wind_slider_pos(200.0), 0.0);
}

#[test]
fn slider_updates_are_coalesced() {
    let mut app = offline_app();
    let _ = app.update(Message::IntensityChanged(1.1));
    assert!(app.live_in_flight && !app.live_pending);
    let _ = app.update(Message::IntensityChanged(1.2));
    let _ = app.update(Message::IntensityChanged(1.3));
    assert!(app.live_pending);
    assert!((app.config.snow.intensity - 1.3).abs() < 1e-4);
    let _ = app.update(Message::IpcReply(IpcOp::Live, Err("x".into())));
    assert!(!app.live_in_flight);
}

#[test]
fn successful_save_resends_current_config() {
    let mut app = offline_app();
    let _ = app.update(Message::IntensityChanged(1.4));
    let _ = app.update(Message::IpcReply(
        IpcOp::Save(Box::new(app.config.clone())),
        Ok(IpcResponse::Ok),
    ));
    assert!(app.live_pending || app.live_in_flight);
}

#[test]
fn poll_reply_does_not_override_unsaved_edits() {
    let mut app = offline_app();
    let _ = app.update(Message::IntensityChanged(1.5));
    let _ = app.update(Message::IpcReply(
        IpcOp::Poll,
        Ok(IpcResponse::State {
            config: Box::new(Config::default()),
            status: Box::new(RuntimeStatus::default()),
        }),
    ));
    assert!(app.daemon_connected);
    assert!((app.config.snow.intensity - 1.5).abs() < 1e-4);
}

#[test]
fn saved_flash_ends_on_timer_message() {
    let mut app = offline_app();
    app.saved_at = Some(app.now);
    app.saved_flash = true;
    let _ = app.update(Message::SavedFlashElapsed);
    assert!(!app.saved_flash);
    assert!(!app.saved_flash_active());
}

#[test]
fn reset_atmosphere_keeps_particle_budget() {
    let mut app = offline_app();
    app.tab = Tab::Atmosphere;
    app.config.quality.max_particles_per_monitor = 12_345;
    let _ = app.update(Message::IciclesToggled(false));
    assert!(!app.config.atmosphere.icicles_enabled);
    let _ = app.update(Message::ResetSection);
    assert!(app.config.atmosphere.icicles_enabled);
    assert_eq!(app.config.quality.max_particles_per_monitor, 12_345);
}

#[test]
fn window_icicles_enable_quality_without_screen_icicles() {
    let mut app = offline_app();
    app.config.atmosphere.icicles_enabled = false;
    app.config.quality.icicles_enabled = false;
    app.config.quality.icicles_detail_level = 0;
    let _ = app.update(Message::WindowIciclesToggled(true));
    assert!(app.config.atmosphere.window_icicles_enabled);
    assert!(app.config.quality.icicles_enabled);
    assert!(app.config.quality.icicles_detail_level > 0);
}

#[test]
fn audio_device_selection_updates_config() {
    let mut app = offline_app();
    let _ = app.update(Message::AudioDeviceSelected(Some("pulse".into())));
    assert_eq!(app.config.audio.device.as_deref(), Some("pulse"));
    let _ = app.update(Message::AudioDeviceSelected(None));
    assert_eq!(app.config.audio.device, None);
}

#[test]
fn effects_tab_renders_audio_device_list() {
    let mut app = offline_app();
    app.config.audio.enabled = true;
    app.config.audio.device = Some("hw:CARD=PCH,DEV=0".into());
    app.audio_devices = vec!["hw:CARD=PCH,DEV=0".into(), "hdmi:CARD=HDMI,DEV=0".into()];
    app.tab = Tab::Effects;
    let _ = app.view();
}

#[test]
fn general_renders_available_update() {
    let mut app = offline_app();
    app.status.app_version = "0.1.0".into();
    app.status.latest_version = Some("0.2.0".into());
    app.status.update_url = Some("https://example.test/release".into());
    app.status.update_available = true;
    app.tab = Tab::General;
    let _ = app.view();
}

#[test]
fn close_request_without_changes_does_not_arm() {
    let mut app = offline_app();
    let _ = app.update(Message::CloseRequested(window::Id::unique()));
    assert!(!app.close_armed);
}

#[test]
fn close_request_with_changes_arms_then_cancel() {
    let mut app = offline_app();
    let _ = app.update(Message::IntensityChanged(1.4));
    let _ = app.update(Message::CloseRequested(window::Id::unique()));
    assert!(app.close_armed && !app.bar_dismissed);
    let _ = app.update(Message::CancelClose);
    assert!(!app.close_armed);
}

#[test]
fn edit_disarms_close() {
    let mut app = offline_app();
    let _ = app.update(Message::IntensityChanged(1.4));
    let _ = app.update(Message::CloseRequested(window::Id::unique()));
    assert!(app.close_armed);
    let _ = app.update(Message::IntensityChanged(1.2));
    assert!(!app.close_armed);
}

#[test]
fn language_defaults_to_english_and_switches_at_runtime() {
    let mut app = offline_app();
    assert_eq!(app.lang(), Language::Eng);
    assert_eq!(app.t("Snow", "Снег"), "Snow");

    let _ = app.update(Message::LanguageSelected(Language::Rus));
    assert_eq!(app.lang(), Language::Rus);
    assert_eq!(app.t("Snow", "Снег"), "Снег");

    let _ = app.update(Message::LanguageSelected(Language::Eng));
    assert_eq!(app.lang(), Language::Eng);
}

#[test]
fn every_tab_renders_in_both_languages() {
    let mut app = offline_app();
    for language in [Language::Eng, Language::Rus] {
        let _ = app.update(Message::LanguageSelected(language));
        for tab in [
            Tab::General,
            Tab::SnowPhysics,
            Tab::DriftsAndInput,
            Tab::Rain,
            Tab::Atmosphere,
            Tab::Effects,
            Tab::Performance,
        ] {
            app.tab = tab;
            let _ = app.view();
        }
    }
}

#[test]
fn sanitize_replaces_non_finite_values_with_defaults() {
    let mut a = Config::default();
    a.snow.intensity = f32::NAN;
    let mut b = Config::default();
    b.snow.intensity = f32::INFINITY;
    sanitize(&mut a);
    sanitize(&mut b);
    assert_eq!(a.snow.intensity, Config::default().snow.intensity);
    assert_eq!(a, b);
}
