use de_core::config::{Config, FullscreenAction, MonitorOverride};
use de_core::ipc::{
    IpcError, IpcRequest, IpcResponse, decode_message, encode_message, read_message, write_message,
};
use de_core::math::{
    MAX_SIMULATION_DT, RectI32, clamp_dt, logical_to_physical, physical_to_logical,
};
use de_core::policy::{
    BatteryTransition, RuntimePolicyController, topmost_window_at, update_cursor_velocity,
    visible_top_edge_segments,
};
use de_core::presets::{DriftSmoothing, PresetKind, PresetTable};
use de_core::types::{
    CursorState, GnomeExtensionStatus, Language, MonitorInfo, RuntimeStatus, SessionBackend,
    UpdateStatus, WindowRect,
};
use de_core::{ClickEffectStyle, GarlandMode, GarlandPalette, SnowShape, SnowStyle};
use std::io::{BufReader, Cursor};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[test]
fn builtin_presets_match_architecture_targets() {
    let table = PresetTable::builtin();

    let pentium = table.get(PresetKind::Pentium);
    assert_eq!(pentium.target_max_fps, 30);
    assert_eq!(pentium.max_particles_per_monitor, 1500);
    assert_eq!(pentium.grid_cell_size_px, 8);
    assert_eq!(pentium.depth_layers, 1);
    assert!(!pentium.icicles_enabled);
    assert!(!pentium.frost_enabled);
    assert_eq!(pentium.drift_smoothing, DriftSmoothing::Nearest);
    assert_eq!(pentium.glass_field_scale_div, 2);
    assert_eq!(pentium.blur_pyramid_levels, 0);

    let low = table.get(PresetKind::Low);
    assert_eq!(low.target_max_fps, 60);
    assert_eq!(low.max_particles_per_monitor, 5000);
    assert_eq!(low.grid_cell_size_px, 4);
    assert!(low.frost_enabled);
    assert!(!low.icicles_enabled);
    assert_eq!(low.glass_field_scale_div, 2);
    assert_eq!(low.blur_pyramid_levels, 2);

    let mid = table.get(PresetKind::Mid);
    assert_eq!(mid.max_particles_per_monitor, 15000);
    assert_eq!(mid.grid_cell_size_px, 3);
    assert_eq!(mid.wind_turbulence_octaves, 2);
    assert!(mid.icicles_enabled);
    assert!(mid.frost_enabled);
    assert_eq!(mid.drift_smoothing, DriftSmoothing::SmoothSdf);
    assert_eq!(mid.glass_field_scale_div, 2);
    assert_eq!(mid.blur_pyramid_levels, 3);

    let high = table.get(PresetKind::High);
    assert_eq!(high.target_max_fps, 144);
    assert_eq!(high.max_particles_per_monitor, 45000);
    assert_eq!(high.grid_cell_size_px, 2);
    assert!(high.time_of_day_tint_enabled);
    assert_eq!(high.glass_field_scale_div, 1);
    assert_eq!(high.blur_pyramid_levels, 4);

    let ultra = table.get(PresetKind::SuperMegaUltra);
    assert_eq!(ultra.target_max_fps, 0);
    assert_eq!(ultra.max_particles_per_monitor, 150000);
    assert_eq!(ultra.grid_cell_size_px, 1);
    assert_eq!(ultra.depth_layers, 5);
    assert_eq!(ultra.drift_smoothing, DriftSmoothing::SubpixelRim);
    assert_eq!(ultra.glass_field_scale_div, 1);
    assert_eq!(ultra.blur_pyramid_levels, 4);
}

#[test]
fn config_toml_roundtrip_and_preset_application() {
    let mut cfg = Config::default();
    assert_eq!(cfg.active_preset, PresetKind::Mid);
    assert_eq!(cfg.language, Language::Eng);
    assert_eq!(cfg.quality.max_particles_per_monitor, 15000);
    cfg.language = Language::Rus;

    cfg.apply_preset(PresetKind::Pentium);
    assert_eq!(cfg.active_preset, PresetKind::Pentium);
    assert!(!cfg.atmosphere.icicles_enabled);
    assert!(!cfg.atmosphere.frost_enabled);
    assert!(!cfg.atmosphere.desktop_ice_enabled);

    cfg.apply_preset(PresetKind::SuperMegaUltra);
    assert_eq!(cfg.active_preset, PresetKind::SuperMegaUltra);
    assert_eq!(cfg.quality.max_particles_per_monitor, 150000);
    assert!(cfg.atmosphere.time_of_day_tint);

    cfg.performance.fullscreen_action = FullscreenAction::ReduceFps(15);
    cfg.performance.fullscreen_blacklist.push("mpv".to_string());
    cfg.snow.intensity = 99.0; // out-of-range, must clamp on save/validate
    cfg.snow.wind_direction_deg = -45.0;

    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let temp_dir = std::env::temp_dir().join(format!("desktopeffects_test_{unique}"));
    let temp_file = temp_dir.join("config.toml");

    cfg.save_to_path(&temp_file)
        .expect("save_to_path should succeed");
    let saved = std::fs::read_to_string(&temp_file).expect("saved TOML should be readable");
    assert!(saved.contains("language = \"rus\""));
    let loaded = Config::load_from_path(&temp_file).expect("load_from_path should succeed");
    std::fs::remove_dir_all(&temp_dir).ok();

    assert_eq!(loaded.active_preset, PresetKind::SuperMegaUltra);
    assert_eq!(loaded.language, Language::Rus);
    assert_eq!(
        loaded.performance.fullscreen_action,
        FullscreenAction::ReduceFps(15)
    );
    assert_eq!(loaded.performance.fullscreen_blacklist, vec!["mpv"]);
    assert_eq!(loaded.snow.intensity, 3.0);
    assert!((loaded.snow.wind_direction_deg - 315.0).abs() < 1e-4);
}

#[test]
fn config_partial_toml_uses_defaults() {
    let partial = r#"
active_preset = "SUPERMEGAULTRA"

[snow]
intensity = 1.4
"#;
    let mut parsed: Config = toml::from_str(partial).expect("partial TOML should deserialize");
    parsed.validate();
    assert_eq!(parsed.active_preset, PresetKind::SuperMegaUltra);
    assert_eq!(parsed.language, Language::Eng);
    assert!((parsed.snow.intensity - 1.4).abs() < 1e-6);
    assert!((parsed.snow.opacity - 1.0).abs() < 1e-6);
    assert!(parsed.is_monitor_enabled("DP-1"));
    assert_eq!(parsed.snow.snow_style, SnowStyle::Classic);
    assert_eq!(parsed.snow.snow_shape, SnowShape::Classic);
    assert!(parsed.snow.live_weather && parsed.snow.snowballs_enabled);
    assert!(parsed.atmosphere.window_icicles_enabled && parsed.atmosphere.icicle_drops_enabled);
    assert!(!parsed.atmosphere.deep_corner_frost && parsed.atmosphere.corner_frost_cursor_melt);
    assert!(parsed.garland.enabled && parsed.garland.snow_on_wire);
    assert_eq!(parsed.garland.palette, GarlandPalette::Classic);
    assert_eq!(parsed.garland.mode, GarlandMode::Twinkle);
    assert_eq!(parsed.garland.opacity, 1.0);
    assert!(parsed.click_effects.enabled);
    assert_eq!(parsed.click_effects.style, ClickEffectStyle::Fireworks);
    assert_eq!(parsed.click_effects.scale, 1.0);
    assert!(!parsed.audio.enabled);
    assert_eq!(parsed.audio.volume, 0.85);
    assert!(parsed.updates.auto_update);
}

#[test]
fn winter_effect_settings_are_clamped_and_preserved_across_presets() {
    let mut cfg: Config = toml::from_str(
        r#"
        [snow]
        snow_style = "minimal-dots"
        snow_shape = "geometric"
        [garland]
        palette = "winter-ice"
        opacity = -0.5
        [click_effects]
        style = "mixed"
        scale = 3.0
        [audio]
        enabled = true
        volume = nan
        "#,
    )
    .unwrap();
    for preset in [PresetKind::Low, PresetKind::High, PresetKind::Custom] {
        cfg.apply_preset(preset);
        assert_eq!(cfg.snow.snow_style, SnowStyle::MinimalDots);
        assert_eq!(cfg.snow.snow_shape, SnowShape::Geometric);
        assert_eq!(cfg.garland.palette, GarlandPalette::WinterIce);
        assert_eq!(cfg.garland.opacity, 0.0);
        assert_eq!(cfg.click_effects.style, ClickEffectStyle::Mixed);
        assert_eq!(cfg.click_effects.scale, 2.0);
        assert!(cfg.audio.enabled);
        assert_eq!(cfg.audio.volume, 0.85);
        assert_eq!(
            cfg.atmosphere.window_icicles_enabled,
            cfg.quality.icicles_enabled
        );
        assert_eq!(
            cfg.atmosphere.icicle_drops_enabled,
            cfg.quality.icicles_enabled
        );
    }
    cfg.audio.volume = 1.4;
    cfg.click_effects.scale = 0.0;
    cfg.garland.opacity = 1.5;
    cfg.validate();
    assert_eq!(cfg.audio.volume, 1.0);
    assert_eq!(cfg.click_effects.scale, 0.4);
    assert_eq!(cfg.garland.opacity, 1.0);
}

#[test]
fn monitor_and_math_helpers_work_for_mixed_refresh_and_dpi() {
    let m144 = MonitorInfo {
        id: 1,
        name: "DP-1".to_string(),
        x: 0,
        y: 0,
        width: 2560,
        height: 1440,
        scale_factor: 1.25,
        refresh_hz: 144.0,
    };
    let m60 = MonitorInfo {
        id: 2,
        name: "HDMI-A-1".to_string(),
        x: 2560,
        y: 0,
        width: 1920,
        height: 1080,
        scale_factor: 1.0,
        refresh_hz: 60.0,
    };

    assert!((m144.logical_width() - 2048.0).abs() < 1e-3);
    assert!((m144.logical_height() - 1152.0).abs() < 1e-3);
    assert!(m144.target_frame_time() < m60.target_frame_time());
    assert_eq!(m60.target_frame_time(), Duration::from_secs_f64(1.0 / 60.0));

    assert_eq!(clamp_dt(-1.0), 0.0);
    assert_eq!(clamp_dt(f32::NAN), 0.0);
    assert_eq!(clamp_dt(0.5), MAX_SIMULATION_DT);
    assert!((logical_to_physical(100.0, 1.5) - 150.0).abs() < 1e-5);
    assert!((physical_to_logical(150.0, 1.5) - 100.0).abs() < 1e-5);

    let a = RectI32::new(0, 0, 100, 100);
    let b = RectI32::new(50, 25, 100, 100);
    assert_eq!(a.intersect(b), Some(RectI32::new(50, 25, 50, 75)));
    assert_eq!(a.intersect(RectI32::new(200, 200, 10, 10)), None);
}

#[test]
fn ipc_protocol_roundtrip_over_stream() {
    let req = IpcRequest::UpdateConfig {
        config: Box::new(Config::default()),
        persist: true,
    };
    let mut wire = Vec::new();
    write_message(&mut wire, &req).expect("write request");

    let mut reader = BufReader::new(Cursor::new(wire));
    let decoded_req: IpcRequest = read_message(&mut reader).expect("read request");
    assert_eq!(req, decoded_req);

    for req in [
        IpcRequest::DropAllIcicles,
        IpcRequest::RegrowAllIcicles,
        IpcRequest::ClearCondensation,
        IpcRequest::ResetDesktopIce,
        IpcRequest::CheckForUpdates,
        IpcRequest::InstallUpdate,
        IpcRequest::TriggerClickEffect { x: -80.5, y: 32.0 },
    ] {
        let wire = encode_message(&req).unwrap();
        assert_eq!(decode_message::<IpcRequest>(&wire).unwrap(), req);
    }

    let resp = IpcResponse::State {
        config: Box::new(Config::default()),
        status: Box::new(RuntimeStatus {
            backend: SessionBackend::KdeWayland,
            paused: false,
            screen_locked: false,
            on_battery: false,
            effective_preset: PresetKind::Mid,
            average_fps: 143.8,
            per_monitor_fps: vec![("DP-1".into(), 143.8), ("HDMI-A-1".into(), 60.0)],
            active_monitors: vec![],
            gnome_extension_status: GnomeExtensionStatus::NotApplicable,
            fullscreen_paused_by: None,
            current_pace: "Calm".into(),
            update_status: UpdateStatus::Available {
                version: "0.3.0".into(),
                url: "https://example.test/release".into(),
                can_auto_install: true,
            },
            ..RuntimeStatus::default()
        }),
    };
    let bytes = encode_message(&resp).expect("encode response");
    let decoded_resp: IpcResponse = decode_message(&bytes).expect("decode response");
    assert_eq!(resp, decoded_resp);

    let mut empty_reader = BufReader::new(Cursor::new(Vec::<u8>::new()));
    let err = read_message::<_, IpcRequest>(&mut empty_reader).unwrap_err();
    assert!(matches!(err, IpcError::UnexpectedEof));
}

#[test]
fn window_rect_and_cursor_state_serialize_cleanly() {
    let win = WindowRect {
        id: 42,
        x: 100,
        y: 200,
        width: 1280,
        height: 720,
        z_order: 3,
        is_minimized: false,
        is_fullscreen: false,
        is_desktop_or_panel: false,
        app_class: "org.kde.konsole".to_string(),
        ..Default::default()
    };
    let json = serde_json::to_string(&win).unwrap();
    let parsed: WindowRect = serde_json::from_str(&json).unwrap();
    assert_eq!(win, parsed);

    let cursor = CursorState {
        x: 512.5,
        y: 384.0,
        vx: -120.0,
        vy: 45.0,
        left_down: true,
    };
    let cjson = serde_json::to_string(&cursor).unwrap();
    let cparsed: CursorState = serde_json::from_str(&cjson).unwrap();
    assert_eq!(cursor, cparsed);
    let legacy: CursorState = serde_json::from_str(r#"{"x":1,"y":2,"vx":3,"vy":4}"#).unwrap();
    assert!(!legacy.left_down);
    for dt in [0.0, 0.01] {
        assert!(update_cursor_velocity(cursor, 10.0, 20.0, dt).left_down);
    }
}

#[test]
fn policy_handles_fullscreen_blacklist_whitelist_and_battery() {
    let mut cfg = Config::default();
    cfg.performance.fullscreen_blacklist = vec!["plasmashell".into(), "vlc".into()];
    cfg.performance.battery_preset = PresetKind::Pentium;

    let mut ctrl = RuntimePolicyController::new();

    let windows = vec![
        WindowRect {
            id: 1,
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            z_order: 0,
            is_minimized: false,
            is_fullscreen: true,
            is_desktop_or_panel: true,
            app_class: "plasmashell".into(),
            ..Default::default()
        },
        WindowRect {
            id: 2,
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            z_order: 1,
            is_minimized: false,
            is_fullscreen: true,
            is_desktop_or_panel: false,
            app_class: "VLC".into(),
            ..Default::default()
        },
    ];

    let pol = ctrl.evaluate(&windows, &cfg);
    assert!(!pol.paused);
    assert_eq!(pol.fullscreen_paused_by, None);

    let mut game = windows[1].clone();
    game.id = 3;
    game.z_order = 2;
    game.app_class = "steam_app_1234".into();
    let mut all = windows.clone();
    all.push(game);

    let pol = ctrl.evaluate(&all, &cfg);
    assert!(pol.paused);
    assert_eq!(pol.fullscreen_paused_by.as_deref(), Some("steam_app_1234"));

    // ReduceFps mode
    cfg.performance.fullscreen_action = FullscreenAction::ReduceFps(10);
    let pol = ctrl.evaluate(&all, &cfg);
    assert!(!pol.paused);
    assert_eq!(pol.fullscreen_fps_cap_override, Some(10));

    // Battery saver transition & AC restoration
    let t1 = ctrl.handle_battery_change(true, &mut cfg);
    assert_eq!(
        t1,
        BatteryTransition::SwitchedToBattery {
            preset: PresetKind::Pentium,
            should_notify: true,
        }
    );
    assert_eq!(cfg.active_preset, PresetKind::Pentium);

    let t2 = ctrl.handle_battery_change(false, &mut cfg);
    assert_eq!(
        t2,
        BatteryTransition::RestoredAc {
            preset: PresetKind::Mid,
        }
    );
    assert_eq!(cfg.active_preset, PresetKind::Mid);
}

#[test]
fn occlusion_and_cursor_velocity_compute_correctly() {
    let lower = WindowRect {
        id: 1,
        x: 100,
        y: 100,
        width: 800,
        height: 500,
        z_order: 1,
        is_minimized: false,
        is_fullscreen: false,
        is_desktop_or_panel: false,
        app_class: "firefox".into(),
        ..Default::default()
    };
    let upper = WindowRect {
        id: 2,
        x: 300,
        y: 50,
        width: 200,
        height: 400,
        z_order: 2,
        is_minimized: false,
        is_fullscreen: false,
        is_desktop_or_panel: false,
        app_class: "konsole".into(),
        ..Default::default()
    };
    let windows = vec![lower.clone(), upper.clone()];

    // Upper window covers [300, 500) along lower window's top edge (y = 100).
    let segs = visible_top_edge_segments(&windows, &lower);
    assert_eq!(segs, vec![(100, 300), (500, 900)]);

    assert_eq!(topmost_window_at(&windows, 350, 150).map(|w| w.id), Some(2));
    assert_eq!(topmost_window_at(&windows, 150, 150).map(|w| w.id), Some(1));

    let c0 = CursorState::default();
    let c1 = update_cursor_velocity(c0, 100.0, 50.0, 0.01);
    assert!((c1.x - 100.0).abs() < 1e-3);
    assert!(c1.vx > 5000.0);
    assert!(c1.vy > 2500.0);
}

#[test]
fn preset_switch_and_monitor_toggle_stress() {
    let mut cfg = Config::default();
    let presets = [
        PresetKind::Pentium,
        PresetKind::Low,
        PresetKind::Mid,
        PresetKind::High,
        PresetKind::SuperMegaUltra,
    ];

    for round in 0..25 {
        for &preset in &presets {
            cfg.apply_preset(preset);
            assert_eq!(cfg.active_preset, preset);
            assert!(cfg.quality.max_particles_per_monitor >= 1500);
            assert!(cfg.quality.grid_cell_size_px >= 1);
            assert!(cfg.quality.target_max_fps == 0 || cfg.quality.target_max_fps >= 30);
        }
        let enabled = round % 2 == 0;
        cfg.monitors.insert(
            "HDMI-A-2".to_string(),
            MonitorOverride {
                enabled,
                fps_cap_override: if enabled { Some(60) } else { None },
            },
        );
        assert_eq!(cfg.is_monitor_enabled("HDMI-A-2"), enabled);
        assert!(cfg.is_monitor_enabled("HDMI-A-1"));
    }

    let tmp_dir = std::env::temp_dir().join(format!(
        "desktopeffects-stress-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_else(|_| Duration::from_secs(0))
            .as_nanos()
    ));
    let cfg_path = tmp_dir.join("config.toml");
    cfg.save_to_path(&cfg_path).expect("save stressed config");
    let loaded = Config::load_from_path(&cfg_path).expect("reload stressed config");
    assert_eq!(cfg, loaded);
    let _ = std::fs::remove_dir_all(tmp_dir);
}

#[test]
fn scene_rain_and_screen_lock_policy_work() {
    use de_core::types::SceneMode;

    let mut cfg = Config::default();
    assert!(cfg.scene.has_snow());
    assert!(!cfg.scene.has_rain());

    cfg.scene.primary = SceneMode::Rain;
    assert!(!cfg.scene.has_snow());
    assert!(cfg.scene.has_rain());

    cfg.scene.mix_enabled = true;
    cfg.scene.secondary = SceneMode::Rain;
    cfg.validate();
    assert_eq!(cfg.scene.secondary, SceneMode::Snow);
    assert!(cfg.scene.has_snow());
    assert!(cfg.scene.has_rain());

    let mut ctrl = RuntimePolicyController::new();
    ctrl.set_screen_locked(true);
    let pol = ctrl.evaluate(&[], &cfg);
    assert!(pol.paused);

    cfg.performance.pause_on_screen_lock = false;
    let pol2 = ctrl.evaluate(&[], &cfg);
    assert!(!pol2.paused);
}

#[test]
fn rain_condensation_ice_and_liquid_glass_config_defaults_and_clamping() {
    use de_core::types::{
        BackdropStatus, CondensationZone, DesktopIceStyle, LiquidGlassMode, RainDropSurface,
    };

    let mut cfg = Config::default();
    assert_eq!(cfg.rain.drop_surface, RainDropSurface::Windows);
    assert!((cfg.rain.gustiness - 0.35).abs() < 1e-6);
    assert!(!cfg.condensation.enabled);
    assert_eq!(cfg.condensation.zone, CondensationZone::Edges);
    assert!((cfg.condensation.density - 0.65).abs() < 1e-6);
    assert!((cfg.condensation.wipe_radius_px - 34.0).abs() < 1e-6);
    assert!(cfg.condensation.drips_enabled);
    assert_eq!(cfg.atmosphere.desktop_ice_style, DesktopIceStyle::Crystalline);
    assert!((cfg.atmosphere.desktop_ice_intensity - 0.75).abs() < 1e-6);
    assert!((cfg.atmosphere.desktop_ice_refreeze_rate - 0.06).abs() < 1e-6);
    assert!(cfg.atmosphere.desktop_ice_only_winter);
    assert_eq!(cfg.liquid_glass.backdrop_mode, LiquidGlassMode::Wallpaper);
    assert_eq!(LiquidGlassMode::default(), LiquidGlassMode::Procedural);
    assert_eq!(cfg.liquid_glass.live_capture_fps, 20);
    assert_eq!(RuntimeStatus::default().backdrop_status, BackdropStatus::ProceduralOnly);

    cfg.rain.gustiness = 9.0;
    cfg.condensation.density = -1.0;
    cfg.condensation.buildup_rate = 0.0;
    cfg.condensation.refog_rate = 5.0;
    cfg.condensation.wipe_radius_px = 500.0;
    cfg.atmosphere.desktop_ice_intensity = 2.0;
    cfg.atmosphere.desktop_ice_refreeze_rate = 2.0;
    cfg.liquid_glass.refraction_strength = 4.0;
    cfg.liquid_glass.blur_strength = -0.2;
    cfg.liquid_glass.dispersion = 2.0;
    cfg.liquid_glass.caustic_intensity = f32::NAN;
    cfg.liquid_glass.live_capture_fps = 120;
    cfg.validate();

    assert_eq!(cfg.rain.gustiness, 1.5);
    assert_eq!(cfg.condensation.density, 0.0);
    assert_eq!(cfg.condensation.buildup_rate, 0.05);
    assert_eq!(cfg.condensation.refog_rate, 1.0);
    assert_eq!(cfg.condensation.wipe_radius_px, 90.0);
    assert_eq!(cfg.atmosphere.desktop_ice_intensity, 1.0);
    assert_eq!(cfg.atmosphere.desktop_ice_refreeze_rate, 0.5);
    assert_eq!(cfg.liquid_glass.refraction_strength, 1.5);
    assert_eq!(cfg.liquid_glass.blur_strength, 0.0);
    assert_eq!(cfg.liquid_glass.dispersion, 1.0);
    assert!((cfg.liquid_glass.caustic_intensity - 0.65).abs() < 1e-6);
    assert_eq!(cfg.liquid_glass.live_capture_fps, 60);
}
