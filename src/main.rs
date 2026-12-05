//! Entry point for `desktopeffects`: dispatches either the background overlay daemon
//! or the on-demand `--settings` `iced` configuration window.
#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

mod ipc_server;

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result};
use de_audio::SoundEngine;
use de_core::config::Config;
use de_core::ipc::{IpcRequest, IpcResponse, ipc_endpoint_path};
use de_core::policy::{BatteryTransition, RuntimePolicyController, visible_top_edge_segments};
use de_core::presets::PresetKind;
use de_core::types::{
    BackdropStatus, LiquidGlassMode, RuntimeStatus, SessionBackend, SoundEvent, UpdateStatus,
    WindowRect,
};
use de_core::update::{
    InstallStage, UpdateInfo, check_latest_release, cleanup_stale_update_backup, current_version,
    download_and_install_update,
};
use de_platform::{
    OverlayBackend, OverlayEvent, OverlayTarget, TrayCommand, create_platform_overlay_backend,
    notify_battery_saver, notify_update_available, notify_update_installed,
};
use de_render::{
    GpuContext, MonitorRenderWorker, SharedSceneState, SurfaceCommand, SurfaceHandles,
};
use de_scene_snow::SnowMonitorScene;
use ipc_server::{IncomingIpcRequest, IpcServerHandle};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Clone, PartialEq, Eq)]
struct CliArgs {
    settings: bool,
    debug: bool,
    diagnose: bool,
    diagnose_out: Option<PathBuf>,
    export_icon: Option<PathBuf>,
    backend_override: Option<SessionBackend>,
    preset_override: Option<PresetKind>,
}

fn parse_preset_name(s: &str) -> Result<PresetKind> {
    match s.trim().to_ascii_lowercase().as_str() {
        "pentium" => Ok(PresetKind::Pentium),
        "low" => Ok(PresetKind::Low),
        "mid" => Ok(PresetKind::Mid),
        "high" => Ok(PresetKind::High),
        "supermegaultra" | "ultra" => Ok(PresetKind::SuperMegaUltra),
        other => anyhow::bail!("unknown preset '{other}'"),
    }
}

fn parse_args<I>(args: I) -> Result<CliArgs>
where
    I: IntoIterator<Item = String>,
{
    let mut parsed = CliArgs {
        settings: false,
        debug: false,
        diagnose: false,
        diagnose_out: None,
        export_icon: None,
        backend_override: None,
        preset_override: None,
    };

    for arg in args {
        if arg == "--settings" {
            parsed.settings = true;
        } else if arg == "--debug" {
            parsed.debug = true;
        } else if arg == "--diagnose" {
            parsed.diagnose = true;
        } else if let Some(value) = arg.strip_prefix("--diagnose-out=") {
            if value.trim().is_empty() {
                anyhow::bail!("--diagnose-out requires a non-empty file path");
            }
            parsed.diagnose = true;
            parsed.diagnose_out = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--export-icon=") {
            if value.trim().is_empty() {
                anyhow::bail!("--export-icon requires a non-empty file path");
            }
            parsed.export_icon = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--backend=") {
            let backend = SessionBackend::from_str(value)
                .map_err(anyhow::Error::msg)
                .context("invalid --backend value")?;
            parsed.backend_override = Some(backend);
        } else if let Some(value) = arg.strip_prefix("--preset=") {
            parsed.preset_override = Some(parse_preset_name(value)?);
        } else if arg == "--help" || arg == "-h" {
            println!(
                "desktopeffects {}\n\nUSAGE:\n  desktopeffects [OPTIONS]\n\nOPTIONS:\n  --settings              Launch the native settings window\n  --backend=<BACKEND>     Force backend (auto|x11|kde-wayland|gnome-wayland|windows|macos)\n  --preset=<PRESET>       Override graphics preset (pentium|low|mid|high|supermegaultra)\n  --debug                 Enable verbose debug logging and translucent border\n  --diagnose              Print a platform diagnostic report and exit\n  --diagnose-out=<PATH>   Print and save the diagnostic report to a file\n  --export-icon=<PATH>    Export a 1024x1024 PNG application icon and exit\n  --version, -V           Print the current version\n  --check-update          Check GitHub Releases for a newer version\n  --update                Download and install the latest release if available\n  -h, --help              Print help",
                current_version()
            );
            std::process::exit(0);
        } else if arg == "--version" || arg == "-V" {
            println!("desktopeffects {}", current_version());
            std::process::exit(0);
        } else if arg == "--check-update" {
            match check_latest_release() {
                Ok(info) if info.update_available => {
                    println!(
                        "Update available: v{} (current {})\n{}",
                        info.latest_version, info.current_version, info.url
                    );
                    std::process::exit(0);
                }
                Ok(info) => {
                    println!(
                        "Up to date: {} (latest v{})",
                        info.current_version, info.latest_version
                    );
                    std::process::exit(0);
                }
                Err(de_core::update::UpdateError::NoReleases) => {
                    println!(
                        "No published GitHub releases yet (current {})",
                        current_version()
                    );
                    std::process::exit(0);
                }
                Err(err) => {
                    eprintln!("Update check failed: {err}");
                    std::process::exit(1);
                }
            }
        } else if arg == "--update" {
            run_cli_update();
        } else {
            anyhow::bail!("unknown argument '{arg}' (try --help)");
        }
    }

    Ok(parsed)
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MACOS_LOG_ROTATE_BYTES: u64 = 5 * 1024 * 1024;

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn macos_logs_dir() -> Option<PathBuf> {
    de_platform::macos::diagnose::macos_logs_dir()
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn rotated_log_backup_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".1");
    PathBuf::from(os)
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn open_rotated_log_file(path: &Path, max_bytes: u64) -> Option<fs::File> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).ok()?;
    }
    if fs::metadata(path)
        .map(|meta| meta.len() > max_bytes)
        .unwrap_or(false)
    {
        let backup = rotated_log_backup_path(path);
        let _ = fs::rename(path, backup);
    }
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()
}

fn init_tracing(debug: bool) {
    let default_level = if debug { "debug" } else { "info" };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));

    #[cfg(target_os = "macos")]
    {
        use std::io::IsTerminal;
        use tracing_subscriber::fmt::writer::MakeWriterExt;

        let should_log_to_file = debug || !std::io::stderr().is_terminal();
        if should_log_to_file
            && let Some(log_path) = macos_logs_dir().map(|dir| dir.join("desktopeffects.log"))
            && let Some(file) = open_rotated_log_file(&log_path, MACOS_LOG_ROTATE_BYTES)
        {
            let writer = std::io::stderr.and(std::sync::Mutex::new(file));
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_writer(writer)
                .init();
            return;
        }
    }

    tracing_subscriber::fmt().with_env_filter(filter).init();
}

fn effective_fps_cap(config: &Config, monitor_name: &str, fs_override: Option<u32>) -> u32 {
    let base = if let Some(ov) = config.monitors.get(monitor_name)
        && let Some(cap) = ov.fps_cap_override
    {
        cap
    } else if config.performance.fps_cap > 0 {
        config.performance.fps_cap
    } else {
        config.quality.target_max_fps
    };

    match (base, fs_override) {
        (0, Some(ovr)) => ovr,
        (b, Some(ovr)) => b.min(ovr),
        (b, None) => b,
    }
}

fn attach_overlay_worker(
    gpu: &mut GpuContext,
    config: &Config,
    target: OverlayTarget,
    debug_visual: bool,
    fs_override: Option<u32>,
    shared_state: &Arc<RwLock<SharedSceneState>>,
    workers: &mut HashMap<u64, MonitorRenderWorker>,
) {
    let monitor_id = target.monitor.id;
    let enabled = config.is_monitor_enabled(&target.monitor.name);
    let fps_cap = effective_fps_cap(config, &target.monitor.name, fs_override);
    let handles = SurfaceHandles {
        display_handle: target.display_handle,
        window_handle: target.window_handle,
    };

    // SAFETY: `workers` are always stopped and dropped before `backend` drops or acknowledges
    // `SurfaceRemoved`, keeping native display/window handles alive for the surface lifetime.
    match unsafe { gpu.create_monitor_surface(target.monitor, handles, debug_visual) } {
        Ok(mut surface) => {
            let scene = SnowMonitorScene::new(surface.device(), surface.surface_format());
            #[cfg(target_os = "macos")]
            let scene = {
                let mut scene = scene;
                if let Some(window_handle) = target.wallpaper_window_handle {
                    let wallpaper_handles = SurfaceHandles {
                        display_handle: target.display_handle,
                        window_handle,
                    };
                    // Both AppKit panels are retained until the monitor worker is stopped.
                    match unsafe {
                        gpu.create_monitor_surface(
                            surface.monitor().clone(),
                            wallpaper_handles,
                            false,
                        )
                    } {
                        Ok(wallpaper) if wallpaper.surface_format() == surface.surface_format() => {
                            surface.attach_wallpaper(wallpaper);
                            scene.set_ice_below_windows();
                        }
                        Ok(_) => tracing::warn!(
                            monitor_id,
                            "Wallpaper surface format differs from overlay"
                        ),
                        Err(err) => tracing::warn!(
                            monitor_id,
                            ?err,
                            "Could not initialize wallpaper surface"
                        ),
                    }
                }
                scene
            };
            surface.attach_scene(Box::new(scene));
            let worker = MonitorRenderWorker::spawn(surface, fps_cap, Arc::clone(shared_state));
            if !enabled {
                tracing::info!(monitor = %worker.monitor_name(), "Monitor disabled in config; pausing overlay output");
                worker.send(SurfaceCommand::SetMonitorEnabled(false));
            }
            workers.insert(monitor_id, worker);
        }
        Err(err) => {
            tracing::error!(
                monitor_id,
                ?err,
                "Failed to initialize overlay wgpu surface"
            );
        }
    }
}

fn broadcast_fps_caps(
    workers: &HashMap<u64, MonitorRenderWorker>,
    config: &Config,
    fs_override: Option<u32>,
) {
    for worker in workers.values() {
        let enabled = config.is_monitor_enabled(worker.monitor_name());
        worker.send(SurfaceCommand::SetMonitorEnabled(enabled));
        let cap = effective_fps_cap(config, worker.monitor_name(), fs_override);
        worker.send(SurfaceCommand::SetFpsCap(cap));
    }
}

fn spawn_settings_process() {
    match std::env::current_exe() {
        Ok(exe) => {
            if let Err(err) = Command::new(exe).arg("--settings").spawn() {
                tracing::error!(?err, "Failed to launch desktopeffects --settings");
            }
        }
        Err(err) => {
            tracing::error!(?err, "Could not resolve current_exe for --settings");
        }
    }
}

const UPDATE_STARTUP_DELAY: Duration = Duration::from_secs(5);
const UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

fn run_cli_update() -> ! {
    match check_latest_release() {
        Ok(info) if !info.update_available => {
            println!(
                "Already up to date: {} (latest v{})",
                info.current_version, info.latest_version
            );
            std::process::exit(0);
        }
        Ok(info) => {
            println!(
                "Updating desktopeffects {} -> v{}...",
                info.current_version, info.latest_version
            );
            match download_and_install_update(&info, |stage| match stage {
                InstallStage::Downloading => println!("Downloading release archive..."),
                InstallStage::Installing => println!("Verifying and installing binary..."),
            }) {
                Ok(path) => {
                    println!(
                        "Updated to v{} at {}. Restart a running daemon to load the new build.",
                        info.latest_version,
                        path.display()
                    );
                    std::process::exit(0);
                }
                Err(err) => {
                    eprintln!("Update failed: {err}\nRelease page: {}", info.url);
                    std::process::exit(1);
                }
            }
        }
        Err(de_core::update::UpdateError::NoReleases) => {
            println!(
                "No published GitHub releases yet (current {})",
                current_version()
            );
            std::process::exit(0);
        }
        Err(err) => {
            eprintln!("Update check failed: {err}");
            std::process::exit(1);
        }
    }
}

enum UpdateWorkerCmd {
    Check { manual: bool },
    Install(Option<UpdateInfo>),
}

enum UpdateWorkerEvent {
    Status(UpdateStatus),
    Checked { info: UpdateInfo, manual: bool },
    Installed { version: String, target_exe: PathBuf },
    Failed { message: String, manual: bool },
}

fn spawn_update_worker(
    auto_update_enabled: Arc<AtomicBool>,
    event_tx: mpsc::Sender<UpdateWorkerEvent>,
) -> mpsc::Sender<UpdateWorkerCmd> {
    let (cmd_tx, cmd_rx) = mpsc::channel::<UpdateWorkerCmd>();
    let _ = thread::Builder::new()
        .name("de-update-worker".into())
        .spawn(move || {
            let mut next_auto_check = Instant::now() + UPDATE_STARTUP_DELAY;

            let perform_install = |info: &UpdateInfo, tx: &mpsc::Sender<UpdateWorkerEvent>| {
                let version = info.latest_version.clone();
                let res = download_and_install_update(info, |stage| {
                    let status = match stage {
                        InstallStage::Downloading => UpdateStatus::Downloading {
                            version: version.clone(),
                        },
                        InstallStage::Installing => UpdateStatus::Installing {
                            version: version.clone(),
                        },
                    };
                    let _ = tx.send(UpdateWorkerEvent::Status(status));
                });
                match res {
                    Ok(target_exe) => {
                        let _ = tx.send(UpdateWorkerEvent::Installed {
                            version,
                            target_exe,
                        });
                    }
                    Err(err) => {
                        let _ = tx.send(UpdateWorkerEvent::Failed {
                            message: err.to_string(),
                            manual: true,
                        });
                    }
                }
            };

            let perform_check = |manual: bool, tx: &mpsc::Sender<UpdateWorkerEvent>| {
                if manual {
                    let _ = tx.send(UpdateWorkerEvent::Status(UpdateStatus::Checking));
                }
                match check_latest_release() {
                    Ok(info) => {
                        let can_install = info.can_auto_install();
                        let should_auto_install = !manual
                            && info.update_available
                            && can_install
                            && auto_update_enabled.load(Ordering::Relaxed);
                        let _ = tx.send(UpdateWorkerEvent::Checked {
                            info: info.clone(),
                            manual,
                        });
                        if should_auto_install {
                            perform_install(&info, tx);
                        } else if info.update_available {
                            let _ = tx.send(UpdateWorkerEvent::Status(UpdateStatus::Available {
                                version: info.latest_version.clone(),
                                url: info.url.clone(),
                                can_auto_install: can_install,
                            }));
                        } else {
                            let _ = tx.send(UpdateWorkerEvent::Status(UpdateStatus::UpToDate));
                        }
                    }
                    Err(de_core::update::UpdateError::NoReleases) => {
                        let _ = tx.send(UpdateWorkerEvent::Status(UpdateStatus::UpToDate));
                    }
                    Err(err) => {
                        let _ = tx.send(UpdateWorkerEvent::Failed {
                            message: err.to_string(),
                            manual,
                        });
                    }
                }
            };

            loop {
                let wait = next_auto_check
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_secs(60));
                match cmd_rx.recv_timeout(wait) {
                    Ok(UpdateWorkerCmd::Check { manual }) => {
                        perform_check(manual, &event_tx);
                    }
                    Ok(UpdateWorkerCmd::Install(maybe_info)) => {
                        let info = match maybe_info {
                            Some(info) if info.update_available => Ok(info),
                            _ => {
                                let _ =
                                    event_tx.send(UpdateWorkerEvent::Status(UpdateStatus::Checking));
                                check_latest_release()
                            }
                        };
                        match info {
                            Ok(info) if info.update_available => {
                                let _ = event_tx.send(UpdateWorkerEvent::Checked {
                                    info: info.clone(),
                                    manual: true,
                                });
                                perform_install(&info, &event_tx);
                            }
                            Ok(info) => {
                                let _ = event_tx.send(UpdateWorkerEvent::Checked {
                                    info,
                                    manual: true,
                                });
                                let _ = event_tx
                                    .send(UpdateWorkerEvent::Status(UpdateStatus::UpToDate));
                            }
                            Err(de_core::update::UpdateError::NoReleases) => {
                                let _ = event_tx
                                    .send(UpdateWorkerEvent::Status(UpdateStatus::UpToDate));
                            }
                            Err(err) => {
                                let _ = event_tx.send(UpdateWorkerEvent::Failed {
                                    message: err.to_string(),
                                    manual: true,
                                });
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if Instant::now() >= next_auto_check {
                            next_auto_check = Instant::now() + UPDATE_CHECK_INTERVAL;
                            if auto_update_enabled.load(Ordering::Relaxed) {
                                perform_check(false, &event_tx);
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
    cmd_tx
}

fn relaunch_updated_daemon(exe: &Path, args: &[OsString]) {
    tracing::info!(exe = %exe.display(), "Relaunching updated desktopeffects daemon");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = Command::new(exe).args(args).exec();
        tracing::error!(?err, "Failed to exec updated daemon binary");
    }
    #[cfg(not(unix))]
    {
        if let Err(err) = Command::new(exe).args(args).spawn() {
            tracing::error!(?err, "Failed to spawn updated daemon binary");
        }
    }
}

fn read_config_mtime() -> Option<SystemTime> {
    let path = Config::default_config_path().ok()?;
    fs::metadata(path).ok()?.modified().ok()
}

#[allow(clippy::too_many_arguments)]
fn build_runtime_status(
    backend: &dyn OverlayBackend,
    policy: &RuntimePolicyController,
    config: &Config,
    workers: &HashMap<u64, MonitorRenderWorker>,
    paused: bool,
    fullscreen_paused_by: &Option<String>,
    latest_update: Option<&UpdateInfo>,
    update_status: &UpdateStatus,
    backdrop_status: &BackdropStatus,
) -> RuntimeStatus {
    let mut per_monitor_fps: Vec<(String, f32)> = workers
        .values()
        .map(|w| (w.monitor_name().to_string(), w.current_fps()))
        .collect();
    per_monitor_fps.sort_by(|a, b| a.0.cmp(&b.0));

    let average_fps = if per_monitor_fps.is_empty() {
        0.0
    } else {
        per_monitor_fps.iter().map(|(_, f)| *f).sum::<f32>() / per_monitor_fps.len() as f32
    };

    let mut active_monitors: Vec<_> = workers.values().map(|w| w.monitor_info().clone()).collect();
    active_monitors.sort_by(|a, b| a.name.cmp(&b.name));

    let current_pace = workers
        .values()
        .next()
        .map(|w| w.current_pace_label().to_string())
        .unwrap_or_default();

    RuntimeStatus {
        backend: backend.backend_kind(),
        paused,
        screen_locked: policy.is_screen_locked(),
        on_battery: policy.is_on_battery(),
        effective_preset: config.active_preset,
        average_fps,
        per_monitor_fps,
        active_monitors,
        gnome_extension_status: backend.gnome_extension_status(),
        fullscreen_paused_by: fullscreen_paused_by.clone(),
        current_pace,
        app_version: current_version().to_string(),
        latest_version: latest_update.map(|info| info.latest_version.clone()),
        update_url: latest_update.map(|info| info.url.clone()),
        update_available: latest_update.is_some_and(|info| info.update_available),
        update_status: update_status.clone(),
        backdrop_status: backdrop_status.clone(),
    }
}

fn log_occlusion_debug(windows: &[WindowRect]) {
    let visible: Vec<&WindowRect> = windows
        .iter()
        .filter(|w| !w.is_minimized && !w.is_desktop_or_panel && w.width > 0 && w.height > 0)
        .collect();
    tracing::debug!(
        total_windows = windows.len(),
        visible_app_windows = visible.len(),
        "Window stacking update"
    );
    for w in visible.iter().rev().take(4) {
        let segs = visible_top_edge_segments(windows, w);
        tracing::debug!(
            id = w.id,
            z = w.z_order,
            class = %w.app_class,
            rect = ?(w.x, w.y, w.width, w.height),
            fullscreen = w.is_fullscreen,
            visible_top_segments = ?segs,
            "Tracked window occlusion state"
        );
    }
}

fn update_scene_for_ipc(
    state: &RwLock<SharedSceneState>,
    update: impl FnOnce(&mut SharedSceneState),
) -> IpcResponse {
    match state.write() {
        Ok(mut state) => {
            update(&mut state);
            IpcResponse::Ok
        }
        Err(err) => IpcResponse::Error(err.to_string()),
    }
}

fn run_daemon(cli: CliArgs) -> Result<()> {
    // If a background daemon is already alive, launching the app again (e.g. double-clicking
    // DesktopEffects.app or invoking it from Spotlight when the Menu Bar is full) opens or
    // focuses the Settings window instead of failing with an IPC conflict.
    if de_ui::send_daemon_request(IpcRequest::FocusSettingsWindow).is_ok() {
        tracing::info!("Existing daemon is already running; opened Settings window");
        return Ok(());
    }

    let mut config = Config::load_or_default().context("failed to load configuration")?;
    if let Some(preset) = cli.preset_override {
        config.apply_preset(preset);
    }
    let mut last_config_mtime = read_config_mtime();

    let shutdown = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGINT, Arc::clone(&shutdown))
        .context("failed to register SIGINT handler")?;
    signal_hook::flag::register(signal_hook::consts::SIGTERM, Arc::clone(&shutdown))
        .context("failed to register SIGTERM handler")?;

    let (ipc_tx, ipc_rx) = mpsc::channel::<IncomingIpcRequest>();
    let ipc_server =
        IpcServerHandle::start(ipc_tx).context("failed to bind local IPC endpoint")?;

    let mut backend: Box<dyn OverlayBackend> = create_platform_overlay_backend(
        cli.backend_override,
        config.active_preset,
        config.language,
    )
    .context("failed to initialize platform overlay backend")?;
    backend.set_show_in_screenshots(config.performance.show_in_screenshots);
    backend.set_live_capture(
        config.liquid_glass.backdrop_mode == LiquidGlassMode::LiveScreen,
        config.liquid_glass.live_capture_fps,
        config.performance.show_in_screenshots,
    );
    backend.sync_tray_scene(&config.scene);
    backend.sync_tray_effects(config.garland.enabled, config.audio.enabled);

    tracing::info!(
        backend = backend.backend_kind().display_name(),
        gnome_extension = ?backend.gnome_extension_status(),
        preset = config.active_preset.label(),
        ipc_endpoint = %ipc_endpoint_path(),
        "Starting desktopeffects GPU snow overlay daemon"
    );

    let (sound_tx, sound_rx) = mpsc::channel::<SoundEvent>();
    let mut sound = SoundEngine::new();
    sound.set_volume(config.audio.volume);
    let mut audio_requested = config.audio.enabled;
    let mut applied_audio_device = config.audio.device.clone();
    sound.set_device(applied_audio_device.clone());
    sound.set_enabled(audio_requested);
    let mut applied_audio_volume = config.audio.volume;

    let auto_update_enabled = Arc::new(AtomicBool::new(config.updates.auto_update));
    let (update_event_tx, update_event_rx) = mpsc::channel::<UpdateWorkerEvent>();
    let update_cmd_tx = spawn_update_worker(Arc::clone(&auto_update_enabled), update_event_tx);
    let mut latest_update: Option<UpdateInfo> = None;
    let mut update_status = UpdateStatus::Idle;
    let mut update_notified_version: Option<String> = None;
    let mut restart_after_shutdown: Option<PathBuf> = None;

    let shared_state = Arc::new(RwLock::new(SharedSceneState {
        config: config.clone(),
        debug_visual: cli.debug,
        revision: 1,
        sound_tx: Some(sound_tx),
        ..Default::default()
    }));

    let mut gpu = GpuContext::new();
    let mut workers: HashMap<u64, MonitorRenderWorker> = HashMap::new();
    for target in backend.overlay_targets() {
        attach_overlay_worker(
            &mut gpu,
            &config,
            target,
            cli.debug,
            None,
            &shared_state,
            &mut workers,
        );
    }
    if let Ok(mut guard) = shared_state.write() {
        guard.monitor_layout =
            Arc::new(workers.values().map(|w| w.monitor_info().clone()).collect());
    }

    let mut policy = RuntimePolicyController::new();
    let mut latest_windows: Vec<WindowRect> = Vec::new();
    let mut applied_paused = false;
    let mut applied_fs_override: Option<u32> = None;
    let mut applied_fullscreen_by: Option<String> = None;
    let mut backdrop_status = BackdropStatus::ProceduralOnly;
    let mut has_wallpaper_backdrop = false;
    let mut last_cursor_log = Instant::now();
    let mut last_hotreload_check = Instant::now();

    while !shutdown.load(Ordering::Relaxed) {
        let mut policy_dirty = false;
        let mut caps_dirty = false;
        let mut config_dirty = false;

        match backend.pump_events() {
            Ok(events) => {
                for event in events {
                    match event {
                        OverlayEvent::SurfaceReady(target) => {
                            attach_overlay_worker(
                                &mut gpu,
                                &config,
                                target,
                                cli.debug,
                                applied_fs_override,
                                &shared_state,
                                &mut workers,
                            );
                            if let Ok(mut guard) = shared_state.write() {
                                guard.monitor_layout = Arc::new(
                                    workers.values().map(|w| w.monitor_info().clone()).collect(),
                                );
                            }
                        }
                        OverlayEvent::SurfaceResized {
                            monitor_id,
                            width,
                            height,
                            scale_factor,
                        } => {
                            tracing::debug!(
                                monitor_id,
                                width,
                                height,
                                scale_factor,
                                "Overlay resized"
                            );
                            if let Some(worker) = workers.get(&monitor_id) {
                                worker.send(SurfaceCommand::Resize { width, height });
                            }
                        }
                        OverlayEvent::SurfaceRemoved { monitor_id } => {
                            tracing::info!(monitor_id, "Monitor overlay removed");
                            if let Some(mut worker) = workers.remove(&monitor_id) {
                                worker.stop_and_join();
                            }
                            if let Ok(mut guard) = shared_state.write() {
                                guard.monitor_layout = Arc::new(
                                    workers.values().map(|w| w.monitor_info().clone()).collect(),
                                );
                            }
                            backend.ack_surface_destroyed(monitor_id);
                        }
                        OverlayEvent::WindowsUpdated(windows) => {
                            if windows != latest_windows {
                                if cli.debug {
                                    log_occlusion_debug(&windows);
                                }
                                latest_windows = windows;
                                if let Ok(mut guard) = shared_state.write() {
                                    guard.windows = Arc::new(latest_windows.clone());
                                    guard.revision = guard.revision.wrapping_add(1);
                                }
                                policy_dirty = true;
                            }
                        }
                        OverlayEvent::CursorUpdated(cursor) => {
                            if let Ok(mut guard) = shared_state.write() {
                                guard.cursor = cursor;
                            }
                            if cli.debug && last_cursor_log.elapsed() >= Duration::from_secs(1) {
                                tracing::debug!(
                                    x = format_args!("{:.1}", cursor.x),
                                    y = format_args!("{:.1}", cursor.y),
                                    vx = format_args!("{:.1}", cursor.vx),
                                    vy = format_args!("{:.1}", cursor.vy),
                                    "Cursor state"
                                );
                                last_cursor_log = Instant::now();
                            }
                        }
                        OverlayEvent::LeftClick { x, y } => {
                            if let Ok(mut guard) = shared_state.write() {
                                guard.record_click(x, y);
                            }
                        }
                        OverlayEvent::ReleaseSnowball => {
                            if let Ok(mut guard) = shared_state.write() {
                                guard.snowball_release_seq =
                                    guard.snowball_release_seq.wrapping_add(1);
                            }
                        }
                        OverlayEvent::PickupSnowball => {
                            if let Ok(mut guard) = shared_state.write() {
                                guard.snowball_pickup_seq =
                                    guard.snowball_pickup_seq.wrapping_add(1);
                            }
                            tracing::debug!("Snowball pickup requested");
                        }
                        OverlayEvent::BatteryChanged(on_battery) => {
                            match policy.handle_battery_change(on_battery, &mut config) {
                                BatteryTransition::SwitchedToBattery {
                                    preset,
                                    should_notify,
                                } => {
                                    tracing::info!(
                                        preset = preset.label(),
                                        "Battery saver activated"
                                    );
                                    if should_notify {
                                        notify_battery_saver(preset, config.language);
                                    }
                                    backend.sync_tray_state(applied_paused, config.active_preset);
                                    config_dirty = true;
                                    caps_dirty = true;
                                }
                                BatteryTransition::RestoredAc { preset } => {
                                    tracing::info!(
                                        preset = preset.label(),
                                        "AC power restored; preset restored"
                                    );
                                    backend.sync_tray_state(applied_paused, config.active_preset);
                                    config_dirty = true;
                                    caps_dirty = true;
                                }
                                BatteryTransition::None => {}
                            }
                        }
                        OverlayEvent::ScreenLockedChanged(locked) => {
                            tracing::info!(locked, "Desktop screen lock state changed");
                            policy.set_screen_locked(locked);
                            policy_dirty = true;
                        }
                        OverlayEvent::WallpaperTintUpdated(tint) => {
                            if let Ok(mut guard) = shared_state.write() {
                                guard.wallpaper_tint = tint;
                            }
                        }
                        OverlayEvent::TrayCommand(cmd) => match cmd {
                            TrayCommand::TogglePaused => {
                                policy.toggle_user_paused();
                                policy_dirty = true;
                            }
                            TrayCommand::SetPaused(p) => {
                                policy.set_user_paused(p);
                                policy_dirty = true;
                            }
                            TrayCommand::SelectPreset(preset) => {
                                tracing::info!(
                                    preset = preset.label(),
                                    "Preset selected from tray/panel"
                                );
                                config.apply_preset(preset);
                                backend.sync_tray_state(applied_paused, config.active_preset);
                                config_dirty = true;
                                caps_dirty = true;
                            }
                            TrayCommand::SelectScene(mode) => {
                                tracing::info!(
                                    scene = mode.label(),
                                    "Scene selected from tray/panel"
                                );
                                config.scene.primary = mode;
                                config.scene.mix_enabled = false;
                                config.scene.secondary = mode.other();
                                config_dirty = true;
                            }
                            TrayCommand::ToggleMix => {
                                config.scene.mix_enabled = !config.scene.mix_enabled;
                                config.scene.secondary = config.scene.primary.other();
                                tracing::info!(
                                    mix = config.scene.mix_enabled,
                                    "Scene mix toggled from tray/panel"
                                );
                                config_dirty = true;
                            }
                            TrayCommand::BlowAway => {
                                tracing::info!("Blow-away wind gust triggered from tray/panel");
                                if let Ok(mut guard) = shared_state.write() {
                                    guard.blow_away_seq = guard.blow_away_seq.wrapping_add(1);
                                }
                            }
                            TrayCommand::DropAllIcicles => {
                                if let Ok(mut guard) = shared_state.write() {
                                    guard.drop_all_icicles();
                                }
                            }
                            TrayCommand::RegrowAllIcicles => {
                                if let Ok(mut guard) = shared_state.write() {
                                    guard.regrow_all_icicles();
                                }
                            }
                            TrayCommand::ToggleGarland => {
                                config.garland.enabled = !config.garland.enabled;
                                config_dirty = true;
                            }
                            TrayCommand::ToggleSound => {
                                config.audio.enabled = !config.audio.enabled;
                                config_dirty = true;
                            }
                            TrayCommand::OpenSettings => {
                                spawn_settings_process();
                            }
                            TrayCommand::ReloadConfig => match Config::load_or_default() {
                                Ok(new_cfg) => {
                                    tracing::info!(
                                        preset = new_cfg.active_preset.label(),
                                        "Reloaded config.toml"
                                    );
                                    config = new_cfg;
                                    last_config_mtime = read_config_mtime();
                                    backend.sync_tray_state(applied_paused, config.active_preset);
                                    config_dirty = true;
                                    policy_dirty = true;
                                    caps_dirty = true;
                                }
                                Err(err) => {
                                    tracing::error!(?err, "Failed to reload configuration");
                                }
                            },
                            TrayCommand::Quit => {
                                tracing::info!("Quit requested from tray/panel");
                                shutdown.store(true, Ordering::Relaxed);
                            }
                        },
                        OverlayEvent::GnomeStatusChanged(status) => {
                            tracing::info!(?status, "GNOME extension status updated");
                        }
                        OverlayEvent::WallpaperImageUpdated(image) => {
                            has_wallpaper_backdrop = true;
                            if let Ok(mut guard) = shared_state.write() {
                                guard.wallpaper_backdrop = Some(image);
                            }
                            if config.liquid_glass.backdrop_mode == LiquidGlassMode::Wallpaper
                                && backdrop_status == BackdropStatus::ProceduralOnly
                            {
                                backdrop_status = BackdropStatus::WallpaperActive;
                            }
                        }
                        OverlayEvent::LiveBackdropUpdated { monitor_id, image } => {
                            if let Ok(mut guard) = shared_state.write() {
                                let mut next = (*guard.live_backdrops).clone();
                                next.insert(monitor_id, image);
                                guard.live_backdrops = Arc::new(next);
                            }
                        }
                        OverlayEvent::BackdropStatusChanged(status) => {
                            tracing::debug!(?status, "Liquid Glass backdrop status updated");
                            backdrop_status = status;
                        }
                    }
                }
            }
            Err(err) => {
                tracing::error!(?err, "Platform event pump failed; shutting down");
                break;
            }
        }

        // Drain incoming live IPC requests from `desktopeffects --settings`
        while let Ok(IncomingIpcRequest { request, reply_tx }) = ipc_rx.try_recv() {
            let reply = match request {
                IpcRequest::Ping => IpcResponse::Pong,
                IpcRequest::GetState => {
                    let status = build_runtime_status(
                        backend.as_ref(),
                        &policy,
                        &config,
                        &workers,
                        applied_paused,
                        &applied_fullscreen_by,
                        latest_update.as_ref(),
                        &update_status,
                        &backdrop_status,
                    );
                    IpcResponse::State {
                        config: Box::new(config.clone()),
                        status: Box::new(status),
                    }
                }
                IpcRequest::UpdateConfig {
                    config: mut new_cfg,
                    persist,
                } => {
                    new_cfg.validate();
                    config = *new_cfg;
                    if persist {
                        match config.save() {
                            Ok(_) => {
                                last_config_mtime = read_config_mtime();
                            }
                            Err(err) => {
                                // The live config was accepted; keep the tray and runtime policy
                                // in sync even if persisting it failed.
                                backend.sync_tray_state(applied_paused, config.active_preset);
                                config_dirty = true;
                                policy_dirty = true;
                                caps_dirty = true;
                                let _ = reply_tx.send(IpcResponse::Error(format!(
                                    "failed to save config: {err}"
                                )));
                                continue;
                            }
                        }
                    }
                    backend.sync_tray_state(applied_paused, config.active_preset);
                    config_dirty = true;
                    policy_dirty = true;
                    caps_dirty = true;
                    IpcResponse::Ok
                }
                IpcRequest::SetPreset(preset) => {
                    config.apply_preset(preset);
                    if let Err(err) = config.save() {
                        IpcResponse::Error(format!("failed to save config: {err}"))
                    } else {
                        last_config_mtime = read_config_mtime();
                        backend.sync_tray_state(applied_paused, config.active_preset);
                        config_dirty = true;
                        caps_dirty = true;
                        IpcResponse::Ok
                    }
                }
                IpcRequest::SetPaused(p) => {
                    policy.set_user_paused(p);
                    policy_dirty = true;
                    IpcResponse::Ok
                }
                IpcRequest::TogglePaused => {
                    policy.toggle_user_paused();
                    policy_dirty = true;
                    IpcResponse::Ok
                }
                IpcRequest::ReloadConfig => match Config::load_or_default() {
                    Ok(new_cfg) => {
                        config = new_cfg;
                        last_config_mtime = read_config_mtime();
                        backend.sync_tray_state(applied_paused, config.active_preset);
                        config_dirty = true;
                        policy_dirty = true;
                        caps_dirty = true;
                        IpcResponse::Ok
                    }
                    Err(err) => IpcResponse::Error(format!("reload failed: {err}")),
                },
                IpcRequest::GetOpenWindows => IpcResponse::OpenWindows(latest_windows.clone()),
                IpcRequest::FocusSettingsWindow => {
                    spawn_settings_process();
                    IpcResponse::Ok
                }
                IpcRequest::BlowAway => {
                    if let Ok(mut guard) = shared_state.write() {
                        guard.blow_away_seq = guard.blow_away_seq.wrapping_add(1);
                    }
                    IpcResponse::Ok
                }
                IpcRequest::TriggerClickEffect { x, y } if !x.is_finite() || !y.is_finite() => {
                    IpcResponse::Error("click coordinates must be finite".into())
                }
                IpcRequest::TriggerClickEffect { x, y } => {
                    update_scene_for_ipc(&shared_state, |state| state.record_click(x, y))
                }
                IpcRequest::DropAllIcicles => {
                    update_scene_for_ipc(&shared_state, SharedSceneState::drop_all_icicles)
                }
                IpcRequest::RegrowAllIcicles => {
                    update_scene_for_ipc(&shared_state, SharedSceneState::regrow_all_icicles)
                }
                IpcRequest::ClearCondensation => {
                    update_scene_for_ipc(&shared_state, SharedSceneState::clear_condensation)
                }
                IpcRequest::ResetDesktopIce => {
                    update_scene_for_ipc(&shared_state, SharedSceneState::reset_desktop_ice)
                }
                IpcRequest::CheckForUpdates => {
                    update_status = UpdateStatus::Checking;
                    let _ = update_cmd_tx.send(UpdateWorkerCmd::Check { manual: true });
                    IpcResponse::Ok
                }
                IpcRequest::InstallUpdate => {
                    let _ = update_cmd_tx.send(UpdateWorkerCmd::Install(latest_update.clone()));
                    IpcResponse::Ok
                }
                IpcRequest::Shutdown => {
                    shutdown.store(true, Ordering::Relaxed);
                    IpcResponse::Ok
                }
            };
            let _ = reply_tx.send(reply);
        }

        while let Ok(event) = sound_rx.try_recv() {
            sound.play(event);
        }

        while let Ok(event) = update_event_rx.try_recv() {
            match event {
                UpdateWorkerEvent::Status(status) => {
                    update_status = status;
                }
                UpdateWorkerEvent::Checked { info, manual } => {
                    if info.update_available
                        && !manual
                        && !info.can_auto_install()
                        && update_notified_version.as_deref() != Some(info.latest_version.as_str())
                    {
                        update_notified_version = Some(info.latest_version.clone());
                        notify_update_available(&info.latest_version, &info.url, config.language);
                    }
                    tracing::info!(
                        current = %info.current_version,
                        latest = %info.latest_version,
                        update_available = info.update_available,
                        can_auto_install = info.can_auto_install(),
                        "Checked GitHub releases"
                    );
                    latest_update = Some(info);
                }
                UpdateWorkerEvent::Installed {
                    version,
                    target_exe,
                } => {
                    tracing::info!(version = %version, exe = %target_exe.display(), "Update installed; restarting daemon");
                    update_status = UpdateStatus::Restarting {
                        version: version.clone(),
                    };
                    notify_update_installed(&version, config.language);
                    restart_after_shutdown = Some(target_exe);
                    shutdown.store(true, Ordering::Relaxed);
                }
                UpdateWorkerEvent::Failed { message, manual } => {
                    if manual {
                        tracing::warn!(error = %message, "Update operation failed");
                        update_status = UpdateStatus::Failed(message);
                    } else {
                        tracing::debug!(error = %message, "Background update check failed");
                    }
                }
            }
        }

        // Hot-reload config.toml if modified externally by user
        if last_hotreload_check.elapsed() >= Duration::from_secs(1) {
            last_hotreload_check = Instant::now();
            if let Some(mtime) = read_config_mtime()
                && last_config_mtime != Some(mtime)
            {
                last_config_mtime = Some(mtime);
                if let Ok(new_cfg) = Config::load_or_default() {
                    tracing::info!(
                        preset = new_cfg.active_preset.label(),
                        "Detected external config.toml edit; hot-reloaded"
                    );
                    config = new_cfg;
                    backend.sync_tray_state(applied_paused, config.active_preset);
                    config_dirty = true;
                    policy_dirty = true;
                    caps_dirty = true;
                }
            }
        }

        if config_dirty {
            auto_update_enabled.store(config.updates.auto_update, Ordering::Relaxed);
            backend.set_show_in_screenshots(config.performance.show_in_screenshots);
            let live_requested = config.liquid_glass.backdrop_mode == LiquidGlassMode::LiveScreen;
            backend.set_live_capture(
                live_requested,
                config.liquid_glass.live_capture_fps,
                config.performance.show_in_screenshots,
            );
            if !live_requested {
                backdrop_status = match config.liquid_glass.backdrop_mode {
                    LiquidGlassMode::Procedural => BackdropStatus::ProceduralOnly,
                    LiquidGlassMode::Wallpaper => {
                        if has_wallpaper_backdrop {
                            BackdropStatus::WallpaperActive
                        } else {
                            BackdropStatus::ProceduralOnly
                        }
                    }
                    LiquidGlassMode::LiveScreen => backdrop_status,
                };
            }
            backend.sync_tray_scene(&config.scene);
            backend.sync_tray_language(config.language);
            backend.sync_tray_effects(config.garland.enabled, config.audio.enabled);
            if config.audio.device != applied_audio_device {
                applied_audio_device = config.audio.device.clone();
                sound.set_device(applied_audio_device.clone());
            }
            if config.audio.enabled != audio_requested {
                audio_requested = config.audio.enabled;
                sound.set_enabled(audio_requested);
            }
            if (config.audio.volume - applied_audio_volume).abs() > f32::EPSILON {
                sound.set_volume(config.audio.volume);
                applied_audio_volume = config.audio.volume;
            }
            if let Ok(mut guard) = shared_state.write() {
                if !live_requested && !guard.live_backdrops.is_empty() {
                    guard.live_backdrops = Arc::new(BTreeMap::new());
                }
                guard.config = config.clone();
                guard.revision = guard.revision.wrapping_add(1);
            }
        }

        if policy_dirty {
            let eff = policy.evaluate(&latest_windows, &config);
            if eff.fullscreen_paused_by != applied_fullscreen_by {
                match &eff.fullscreen_paused_by {
                    Some(app) => {
                        tracing::info!(app = %app, action = ?config.performance.fullscreen_action, "Fullscreen rule triggered")
                    }
                    None => tracing::info!("Fullscreen trigger cleared"),
                }
                applied_fullscreen_by = eff.fullscreen_paused_by;
            }
            if eff.paused != applied_paused {
                applied_paused = eff.paused;
                for worker in workers.values() {
                    worker.send(SurfaceCommand::SetPaused(applied_paused));
                }
                backend.sync_tray_state(applied_paused, config.active_preset);
            }
            if eff.fullscreen_fps_cap_override != applied_fs_override {
                applied_fs_override = eff.fullscreen_fps_cap_override;
                caps_dirty = true;
            }
        }

        if caps_dirty {
            broadcast_fps_caps(&workers, &config, applied_fs_override);
        }

        thread::sleep(Duration::from_millis(16));
    }

    tracing::info!("Shutting down overlay workers and platform surfaces");
    sound.shutdown();
    for (_, mut worker) in workers.drain() {
        worker.stop_and_join();
    }
    drop(backend);
    drop(ipc_server);
    drop(update_cmd_tx);

    if let Some(exe) = restart_after_shutdown {
        let orig_args: Vec<OsString> = std::env::args_os().skip(1).collect();
        relaunch_updated_daemon(&exe, &orig_args);
    }
    Ok(())
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn crash_log_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        Some(macos_logs_dir()?.join("crash.log"))
    }
    #[cfg(target_os = "windows")]
    {
        let dir = Config::default_config_path().ok()?.parent()?.to_path_buf();
        Some(dir.join("crash.log"))
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn append_crash_log(text: &str) {
    use std::io::Write;
    let Some(path) = crash_log_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{text}");
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn install_crash_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("<unnamed>");
        let bt = std::backtrace::Backtrace::force_capture();
        append_crash_log(&format!(
            "=== PANIC on thread '{name}' ===\n{info}\nBacktrace:\n{bt}\n"
        ));
        prev(info);
    }));
}

fn main() -> Result<()> {
    #[cfg(target_os = "windows")]
    de_platform::windows::attach_parent_console_if_needed();
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    install_crash_panic_hook();

    cleanup_stale_update_backup();
    let cli = parse_args(std::env::args().skip(1))?;

    if let Some(icon_path) = cli.export_icon {
        de_platform::export_app_icon_png(&icon_path, 1024)
            .with_context(|| format!("failed to export icon PNG to {}", icon_path.display()))?;
        return Ok(());
    }

    if cli.diagnose {
        let gpu_info = de_render::diagnose_gpu_adapter();
        let audio_devices = de_audio::output_device_names();
        let report = de_platform::macos::diagnose::run_macos_diagnostics(&gpu_info, &audio_devices);
        print!("{report}");
        if let Some(out_path) = cli.diagnose_out {
            if let Some(parent) = out_path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create directory for {}", out_path.display())
                })?;
            }
            fs::write(&out_path, &report).with_context(|| {
                format!("failed to write diagnostic report to {}", out_path.display())
            })?;
        }
        return Ok(());
    }

    init_tracing(cli.debug);

    let result = if cli.settings {
        de_ui::run_settings_ui()
    } else {
        run_daemon(cli)
    };

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    if let Err(ref err) = result {
        append_crash_log(&format!("=== FATAL ERROR ===\n{err:?}\n"));
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli_flags() {
        let args = parse_args([
            "--debug".to_string(),
            "--backend=kde-wayland".to_string(),
            "--preset=high".to_string(),
        ])
        .unwrap();
        assert!(!args.settings);
        assert!(args.debug);
        assert!(!args.diagnose);
        assert!(args.diagnose_out.is_none());
        assert!(args.export_icon.is_none());
        assert_eq!(args.backend_override, Some(SessionBackend::KdeWayland));
        assert_eq!(args.preset_override, Some(PresetKind::High));

        let settings = parse_args(["--settings".to_string()]).unwrap();
        assert!(settings.settings);

        let macos = parse_args(["--backend=macos".to_string()]).unwrap();
        assert_eq!(macos.backend_override, Some(SessionBackend::MacOS));
    }

    #[test]
    fn parses_diagnose_and_export_icon_flags() {
        let diag = parse_args(["--diagnose".to_string()]).unwrap();
        assert!(diag.diagnose);
        assert!(diag.diagnose_out.is_none());

        let diag_out = parse_args(["--diagnose-out=/tmp/de-report.txt".to_string()]).unwrap();
        assert!(diag_out.diagnose);
        assert_eq!(diag_out.diagnose_out, Some(PathBuf::from("/tmp/de-report.txt")));

        let icon = parse_args(["--export-icon=/tmp/AppIcon.png".to_string()]).unwrap();
        assert_eq!(icon.export_icon, Some(PathBuf::from("/tmp/AppIcon.png")));
        assert!(!icon.diagnose);

        assert!(parse_args(["--diagnose-out=".to_string()]).is_err());
        assert!(parse_args(["--export-icon=   ".to_string()]).is_err());
    }

    #[test]
    fn open_rotated_log_file_rotates_when_over_limit() {
        use std::io::Write;

        let dir = std::env::temp_dir().join(format!(
            "de-main-log-rotate-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let log_path = dir.join("desktopeffects.log");
        let backup_path = rotated_log_backup_path(&log_path);
        assert_eq!(backup_path, dir.join("desktopeffects.log.1"));

        {
            let mut file = open_rotated_log_file(&log_path, 16).expect("create log file");
            writeln!(file, "01234567890123456789").unwrap();
        }
        assert!(!backup_path.exists());

        {
            let mut file = open_rotated_log_file(&log_path, 16).expect("rotate log file");
            writeln!(file, "fresh").unwrap();
        }
        assert!(backup_path.is_file());
        assert_eq!(
            fs::read_to_string(&backup_path).unwrap().trim(),
            "01234567890123456789"
        );
        assert_eq!(fs::read_to_string(&log_path).unwrap().trim(), "fresh");

        let _ = fs::remove_dir_all(&dir);
    }
}
