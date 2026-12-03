use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc};

use de_core::config::Config;
use de_core::ipc::IpcResponse;
use de_core::presets::PresetKind;
use de_core::types::{
    BackdropStatus, ClickEffectStyle, CondensationZone, DesktopIceStyle, Language,
    LiquidGlassMode, RainDropSurface, RuntimeStatus, SceneMode, SnowShape, SnowStyle, UpdateStatus,
};
use de_core::update::{ReleaseAsset, UpdateInfo};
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
        local_update_status: UpdateStatus::Idle,
        local_update_info: None,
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
        local_update_status: UpdateStatus::Idle,
        local_update_info: None,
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
    a.rain.gustiness = f32::NAN;
    a.condensation.density = f32::NAN;
    a.condensation.buildup_rate = f32::INFINITY;
    a.condensation.refog_rate = f32::NEG_INFINITY;
    a.condensation.wipe_radius_px = f32::NAN;
    a.liquid_glass.refraction_strength = f32::INFINITY;
    a.liquid_glass.blur_strength = f32::NAN;
    a.liquid_glass.dispersion = f32::NEG_INFINITY;
    a.liquid_glass.caustic_intensity = f32::NAN;
    a.atmosphere.desktop_ice_intensity = f32::NAN;
    a.atmosphere.desktop_ice_refreeze_rate = f32::INFINITY;

    let mut b = Config::default();
    b.snow.intensity = f32::INFINITY;
    b.rain.gustiness = f32::INFINITY;
    b.condensation.density = f32::NEG_INFINITY;
    b.condensation.buildup_rate = f32::NAN;
    b.condensation.refog_rate = f32::INFINITY;
    b.condensation.wipe_radius_px = f32::INFINITY;
    b.liquid_glass.refraction_strength = f32::NAN;
    b.liquid_glass.blur_strength = f32::INFINITY;
    b.liquid_glass.dispersion = f32::NAN;
    b.liquid_glass.caustic_intensity = f32::INFINITY;
    b.atmosphere.desktop_ice_intensity = f32::INFINITY;
    b.atmosphere.desktop_ice_refreeze_rate = f32::NAN;

    sanitize(&mut a);
    sanitize(&mut b);
    let def = Config::default();
    assert_eq!(a.snow.intensity, def.snow.intensity);
    assert_eq!(a.rain.gustiness, def.rain.gustiness);
    assert_eq!(a.condensation.density, def.condensation.density);
    assert_eq!(a.condensation.buildup_rate, def.condensation.buildup_rate);
    assert_eq!(a.condensation.refog_rate, def.condensation.refog_rate);
    assert_eq!(a.condensation.wipe_radius_px, def.condensation.wipe_radius_px);
    assert_eq!(
        a.liquid_glass.refraction_strength,
        def.liquid_glass.refraction_strength
    );
    assert_eq!(a.liquid_glass.blur_strength, def.liquid_glass.blur_strength);
    assert_eq!(a.liquid_glass.dispersion, def.liquid_glass.dispersion);
    assert_eq!(
        a.liquid_glass.caustic_intensity,
        def.liquid_glass.caustic_intensity
    );
    assert_eq!(
        a.atmosphere.desktop_ice_intensity,
        def.atmosphere.desktop_ice_intensity
    );
    assert_eq!(
        a.atmosphere.desktop_ice_refreeze_rate,
        def.atmosphere.desktop_ice_refreeze_rate
    );
    assert_eq!(a, b);
}

#[test]
fn rain_condensation_and_liquid_glass_controls_update_and_clamp() {
    let mut app = offline_app();
    app.tab = Tab::Rain;

    let _ = app.update(Message::RainGustinessChanged(1.25));
    assert!((app.config.rain.gustiness - 1.25).abs() < 1e-4);
    let _ = app.update(Message::RainGustinessChanged(9.0));
    assert!((app.config.rain.gustiness - 1.5).abs() < 1e-4);

    let _ = app.update(Message::RainDropSurfaceChanged(RainDropSurface::Both));
    assert_eq!(app.config.rain.drop_surface, RainDropSurface::Both);
    let _ = app.update(Message::RainDropSurfaceChanged(RainDropSurface::Screen));
    assert_eq!(app.config.rain.drop_surface, RainDropSurface::Screen);

    let _ = app.update(Message::Switch {
        id: SwitchId::Condensation,
        on: true,
        then: Box::new(Message::CondensationToggled(true)),
    });
    assert!(app.config.condensation.enabled);
    assert!(app.switches[&SwitchId::Condensation].is_animating(app.now));

    let _ = app.update(Message::CondensationZoneChanged(
        CondensationZone::WallpaperOnly,
    ));
    assert_eq!(app.config.condensation.zone, CondensationZone::WallpaperOnly);

    let _ = app.update(Message::CondensationDensityChanged(0.85));
    assert!((app.config.condensation.density - 0.85).abs() < 1e-4);

    let _ = app.update(Message::CondensationBuildupChanged(1.4));
    assert!((app.config.condensation.buildup_rate - 1.4).abs() < 1e-4);
    let _ = app.update(Message::CondensationBuildupChanged(0.0));
    assert!((app.config.condensation.buildup_rate - 0.05).abs() < 1e-4);

    let _ = app.update(Message::CondensationRefogChanged(0.42));
    assert!((app.config.condensation.refog_rate - 0.42).abs() < 1e-4);

    let _ = app.update(Message::CondensationWipeRadiusChanged(56.0));
    assert!((app.config.condensation.wipe_radius_px - 56.0).abs() < 1e-4);
    let _ = app.update(Message::CondensationWipeRadiusChanged(200.0));
    assert!((app.config.condensation.wipe_radius_px - 90.0).abs() < 1e-4);

    let _ = app.update(Message::Switch {
        id: SwitchId::CondensationDrips,
        on: false,
        then: Box::new(Message::CondensationDripsToggled(false)),
    });
    assert!(!app.config.condensation.drips_enabled);

    let _ = app.update(Message::LiquidGlassModeChanged(LiquidGlassMode::LiveScreen));
    assert_eq!(
        app.config.liquid_glass.backdrop_mode,
        LiquidGlassMode::LiveScreen
    );

    let _ = app.update(Message::LiquidGlassRefractionChanged(1.2));
    assert!((app.config.liquid_glass.refraction_strength - 1.2).abs() < 1e-4);
    let _ = app.update(Message::LiquidGlassRefractionChanged(5.0));
    assert!((app.config.liquid_glass.refraction_strength - 1.5).abs() < 1e-4);

    let _ = app.update(Message::LiquidGlassBlurChanged(0.8));
    assert!((app.config.liquid_glass.blur_strength - 0.8).abs() < 1e-4);

    let _ = app.update(Message::LiquidGlassDispersionChanged(0.55));
    assert!((app.config.liquid_glass.dispersion - 0.55).abs() < 1e-4);

    let _ = app.update(Message::LiquidGlassCausticsChanged(0.9));
    assert!((app.config.liquid_glass.caustic_intensity - 0.9).abs() < 1e-4);

    let _ = app.update(Message::LiquidGlassCaptureFpsChanged(30));
    assert_eq!(app.config.liquid_glass.live_capture_fps, 30);
    let _ = app.update(Message::LiquidGlassCaptureFpsChanged(120));
    assert_eq!(app.config.liquid_glass.live_capture_fps, 60);

    // IPC action does not panic and routes cleanly through EffectAction reply.
    let _ = app.update(Message::ClearCondensation);
    let _ = app.update(Message::IpcReply(IpcOp::EffectAction, Ok(IpcResponse::Ok)));
    assert!(app.daemon_connected);

    assert!(app.dirty_unsaved);
    assert!(app.derived.preset_modified);
    assert!(app.derived.section_dirty[2]);
}

#[test]
fn rain_reset_section_restores_rain_condensation_and_liquid_glass() {
    let mut app = offline_app();
    app.tab = Tab::Rain;

    let _ = app.update(Message::RainGustinessChanged(1.1));
    let _ = app.update(Message::RainDropSurfaceChanged(RainDropSurface::Both));
    let _ = app.update(Message::CondensationToggled(true));
    let _ = app.update(Message::CondensationZoneChanged(CondensationZone::Fullscreen));
    let _ = app.update(Message::LiquidGlassModeChanged(LiquidGlassMode::Procedural));
    let _ = app.update(Message::LiquidGlassCausticsChanged(0.15));
    let _ = app.update(Message::DesktopIceStyleChanged(DesktopIceStyle::Cracked));

    assert!(app.derived.section_dirty[2]);
    assert!(app.derived.section_dirty[3]);
    assert!(app.derived.preset_modified);

    let _ = app.update(Message::ResetSection);
    let def = Config::default();
    assert_eq!(app.config.rain, def.rain);
    assert_eq!(app.config.condensation, def.condensation);
    assert_eq!(app.config.liquid_glass, def.liquid_glass);
    assert!(!app.derived.section_dirty[2]);
    // Atmosphere tab edit remains intact.
    assert_eq!(
        app.config.atmosphere.desktop_ice_style,
        DesktopIceStyle::Cracked
    );
    assert!(app.derived.section_dirty[3]);
}

#[test]
fn desktop_ice_controls_update_and_reset_with_atmosphere_section() {
    let mut app = offline_app();
    app.tab = Tab::Atmosphere;

    let _ = app.update(Message::DesktopIceStyleChanged(DesktopIceStyle::Frosted));
    assert_eq!(
        app.config.atmosphere.desktop_ice_style,
        DesktopIceStyle::Frosted
    );

    let _ = app.update(Message::DesktopIceIntensityChanged(0.92));
    assert!((app.config.atmosphere.desktop_ice_intensity - 0.92).abs() < 1e-4);

    let _ = app.update(Message::DesktopIceRefreezeChanged(0.25));
    assert!((app.config.atmosphere.desktop_ice_refreeze_rate - 0.25).abs() < 1e-4);
    let _ = app.update(Message::DesktopIceRefreezeChanged(3.0));
    assert!((app.config.atmosphere.desktop_ice_refreeze_rate - 0.5).abs() < 1e-4);

    let _ = app.update(Message::Switch {
        id: SwitchId::DesktopIceOnlyWinter,
        on: false,
        then: Box::new(Message::DesktopIceOnlyWinterToggled(false)),
    });
    assert!(!app.config.atmosphere.desktop_ice_only_winter);
    assert!(app.switches[&SwitchId::DesktopIceOnlyWinter].is_animating(app.now));

    let _ = app.update(Message::ResetDesktopIce);
    let _ = app.update(Message::IpcReply(IpcOp::EffectAction, Ok(IpcResponse::Ok)));
    assert!(app.daemon_connected);

    assert!(app.derived.section_dirty[3]);
    assert!(app.derived.preset_modified);

    let _ = app.update(Message::ResetSection);
    let def = Config::default();
    assert_eq!(app.config.atmosphere, def.atmosphere);
    assert!(!app.derived.section_dirty[3]);
    assert!(!app.derived.preset_modified);
}

#[test]
fn liquid_glass_status_strings_and_views_cover_all_states_in_en_and_ru() {
    let mut app = offline_app();
    let states = [
        BackdropStatus::ProceduralOnly,
        BackdropStatus::WallpaperActive,
        BackdropStatus::LiveCaptureActive,
        BackdropStatus::FallbackToWallpaper("excluded capture required".into()),
        BackdropStatus::FallbackToWallpaper("Wayland portal unavailable".into()),
        BackdropStatus::FallbackToProcedural(String::new()),
    ];

    for language in [Language::Eng, Language::Rus] {
        let _ = app.update(Message::LanguageSelected(language));
        for connected in [false, true] {
            app.daemon_connected = connected;
            for mode in [
                LiquidGlassMode::Procedural,
                LiquidGlassMode::Wallpaper,
                LiquidGlassMode::LiveScreen,
            ] {
                let _ = app.update(Message::LiquidGlassModeChanged(mode));
                for status in &states {
                    app.status.backdrop_status = status.clone();
                    assert!(!app.liquid_glass_status_short().is_empty());
                    assert!(!app.liquid_glass_status_hint().is_empty());

                    app.tab = Tab::General;
                    let _ = app.view();

                    app.tab = Tab::Rain;
                    let _ = app.view();

                    app.tab = Tab::Atmosphere;
                    let _ = app.view();
                }
            }
        }
    }

    // Verify specific fallback hints mention screenshots when excluded capture is required.
    app.daemon_connected = true;
    app.status.backdrop_status =
        BackdropStatus::FallbackToWallpaper("excluded capture required".into());
    let _ = app.update(Message::LanguageSelected(Language::Eng));
    assert!(app.liquid_glass_status_short().contains("fallback"));
    assert!(app.liquid_glass_status_hint().contains("Show in screenshots"));

    let _ = app.update(Message::LanguageSelected(Language::Rus));
    assert!(app.liquid_glass_status_short().contains("резерв"));
    assert!(
        app.liquid_glass_status_hint()
            .contains("Показывать на скриншотах")
    );
}

#[test]
fn rain_and_atmosphere_tabs_render_with_dependent_controls_enabled_and_disabled() {
    let mut app = offline_app();
    for language in [Language::Eng, Language::Rus] {
        let _ = app.update(Message::LanguageSelected(language));
        for enabled in [false, true] {
            let _ = app.update(Message::SceneSelected(if enabled {
                SceneMode::Rain
            } else {
                SceneMode::Snow
            }));
            let _ = app.update(Message::CondensationToggled(enabled));
            let _ = app.update(Message::DesktopIceToggled(enabled));
            let _ = app.update(Message::IciclesToggled(false));
            let _ = app.update(Message::WindowIciclesToggled(enabled));

            app.tab = Tab::Rain;
            let _ = app.view();
            app.tab = Tab::Atmosphere;
            let _ = app.view();
        }
    }
}

#[test]
fn auto_update_toggle_and_all_update_states_render_cleanly() {
    let mut app = offline_app();
    assert!(app.config.updates.auto_update);

    let _ = app.update(Message::Switch {
        id: SwitchId::AutoUpdate,
        on: false,
        then: Box::new(Message::AutoUpdateToggled(false)),
    });
    assert!(!app.config.updates.auto_update);
    assert!(app.dirty_unsaved);

    // Presets must not override the user's auto-update preference.
    let _ = app.update(Message::ApplyPreset(PresetKind::High));
    assert!(!app.config.updates.auto_update);

    // Local check & install transitions in offline mode.
    let _ = app.update(Message::CheckForUpdates);
    assert_eq!(app.effective_update_status(), UpdateStatus::Checking);

    let info = UpdateInfo {
        current_version: "0.2.0".into(),
        latest_version: "0.3.0".into(),
        tag: "v0.3.0".into(),
        url: "https://github.com/MKUltra6969/desktopeffects/releases/tag/v0.3.0".into(),
        update_available: true,
        asset: Some(ReleaseAsset {
            name: "desktopeffects-0.3.0-linux-x86_64.tar.gz".into(),
            download_url: "https://example.test/archive.tar.gz".into(),
            size: 1024,
        }),
        sha256_url: None,
    };
    let _ = app.update(Message::LocalUpdateCheckDone(Ok(info)));
    assert!(app.has_available_update());

    let _ = app.update(Message::LocalUpdateInstallDone(Ok("0.3.0".into())));
    assert_eq!(
        app.effective_update_status(),
        UpdateStatus::InstalledNeedsRestart {
            version: "0.3.0".into()
        }
    );

    let states = [
        UpdateStatus::Idle,
        UpdateStatus::Checking,
        UpdateStatus::UpToDate,
        UpdateStatus::Available {
            version: "0.3.0".into(),
            url: "https://example.test/release".into(),
            can_auto_install: true,
        },
        UpdateStatus::Available {
            version: "0.3.0".into(),
            url: "https://example.test/release".into(),
            can_auto_install: false,
        },
        UpdateStatus::Downloading {
            version: "0.3.0".into(),
        },
        UpdateStatus::Installing {
            version: "0.3.0".into(),
        },
        UpdateStatus::Restarting {
            version: "0.3.0".into(),
        },
        UpdateStatus::InstalledNeedsRestart {
            version: "0.3.0".into(),
        },
        UpdateStatus::Failed("network timeout".into()),
    ];

    app.daemon_connected = true;
    app.tab = Tab::General;
    for language in [Language::Eng, Language::Rus] {
        let _ = app.update(Message::LanguageSelected(language));
        for state in &states {
            app.status.update_status = state.clone();
            let _ = app.view();
        }
    }
}

#[test]
fn reset_section_restores_snow_style_shape_live_weather_and_snowballs() {
    let mut app = offline_app();
    app.tab = Tab::SnowPhysics;
    let _ = app.update(Message::SnowStyleChanged(SnowStyle::Snowstorm));
    let _ = app.update(Message::SnowShapeChanged(SnowShape::Geometric));
    let _ = app.update(Message::LiveWeatherToggled(false));
    assert!(app.section_differs(Tab::SnowPhysics));

    let _ = app.update(Message::ResetSection);
    assert_eq!(app.config.snow.snow_style, SnowStyle::Classic);
    assert_eq!(app.config.snow.snow_shape, SnowShape::Classic);
    assert!(app.config.snow.live_weather);
    assert!(!app.section_differs(Tab::SnowPhysics));

    app.tab = Tab::DriftsAndInput;
    let _ = app.update(Message::SnowballsToggled(false));
    assert!(app.section_differs(Tab::DriftsAndInput));
    let _ = app.update(Message::ResetSection);
    assert!(app.config.snow.snowballs_enabled);
    assert!(!app.section_differs(Tab::DriftsAndInput));
}

#[test]
fn performance_open_windows_picker_renders_existing_entries() {
    let mut app = offline_app();
    app.daemon_connected = true;
    app.tab = Tab::Performance;
    app.open_window_classes = vec!["mpv".into(), "steam_app_1".into(), "firefox".into()];
    app.config.performance.fullscreen_blacklist = vec!["mpv".into()];
    app.config.performance.fullscreen_whitelist = vec!["steam_app_1".into()];
    for language in [Language::Eng, Language::Rus] {
        let _ = app.update(Message::LanguageSelected(language));
        let _ = app.view();
    }
}
