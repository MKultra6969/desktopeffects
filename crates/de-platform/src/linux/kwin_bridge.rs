//! KWin D-Bus bridge (`org.desktopeffects.KWinBridge`) and lifecycle-safe KWin script loader.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use de_core::types::{CursorState, WindowRect};
use tokio::runtime::Runtime;
use zbus::{Connection, interface};

use super::bridge_types::{BridgePayload, convert_bridge_payload, sanitize_click_pos};

const KWIN_BRIDGE_SERVICE: &str = "org.desktopeffects.KWinBridge";
const KWIN_BRIDGE_PATH: &str = "/Bridge";
const KWIN_SCRIPT_PLUGIN: &str = "desktopeffects_bridge";
const KWIN_SCRIPT_SOURCE: &str = include_str!("kwin_script.js");

/// Updates received asynchronously from `kwin_script.js` over D-Bus.
#[derive(Debug, Clone)]
pub enum KWinBridgeUpdate {
    State {
        windows: Vec<WindowRect>,
        cursor: CursorState,
    },
    PickupSnowball,
    ClickEffect {
        x: f32,
        y: f32,
    },
}

struct KWinBridgeState {
    prev_cursor: CursorState,
    last_update: Instant,
    tx: mpsc::Sender<KWinBridgeUpdate>,
}

struct KWinBridgeIface {
    state: Arc<Mutex<KWinBridgeState>>,
    show_in_screenshots: Arc<AtomicBool>,
    exclude_from_capture_supported: Arc<AtomicBool>,
}

#[interface(name = "org.desktopeffects.KWinBridge")]
impl KWinBridgeIface {
    async fn update_state(&self, payload_json: &str) -> bool {
        let show = self.show_in_screenshots.load(Ordering::Relaxed);
        let payload: BridgePayload = match serde_json::from_str(payload_json) {
            Ok(p) => p,
            Err(err) => {
                tracing::warn!(
                    ?err,
                    "Invalid JSON payload received from KWin bridge script"
                );
                return show;
            }
        };

        self.exclude_from_capture_supported
            .store(payload.exclude_from_capture_supported, Ordering::Relaxed);

        let mut guard = self.state.lock().expect("KWinBridgeState mutex poisoned");
        let now = Instant::now();
        let dt = now.duration_since(guard.last_update).as_secs_f32();
        guard.last_update = now;

        let (windows, cursor) = convert_bridge_payload(payload, guard.prev_cursor, dt);
        guard.prev_cursor = cursor;
        let _ = guard.tx.send(KWinBridgeUpdate::State { windows, cursor });
        show
    }

    async fn request_snowball_pickup(&self) {
        if let Ok(guard) = self.state.lock() {
            let _ = guard.tx.send(KWinBridgeUpdate::PickupSnowball);
        }
    }

    async fn trigger_click_effect(&self, coords_json: &str) {
        let Some([x, y]) = serde_json::from_str::<[f32; 2]>(coords_json)
            .ok()
            .and_then(|[x, y]| sanitize_click_pos(x, y))
        else {
            return;
        };
        if let Ok(guard) = self.state.lock() {
            let _ = guard.tx.send(KWinBridgeUpdate::ClickEffect { x, y });
        }
    }
}

/// Owns the D-Bus connection and loaded `desktopeffects_bridge` KWin script.
/// Unloads the KWin script cleanly on `Drop` so no ghost scripts remain after exit.
pub struct KWinBridgeHandle {
    runtime: Arc<Runtime>,
    conn: Option<Connection>,
    script_id: Option<i32>,
    script_path: PathBuf,
    show_in_screenshots: Arc<AtomicBool>,
    exclude_from_capture_supported: Arc<AtomicBool>,
}

impl KWinBridgeHandle {
    /// Starts the `org.desktopeffects.KWinBridge` D-Bus object, unloads any leftover
    /// `desktopeffects_bridge` from a previous run, and loads/runs `kwin_script.js`.
    pub fn start(
        runtime: Arc<Runtime>,
        tx: mpsc::Sender<KWinBridgeUpdate>,
    ) -> anyhow::Result<Self> {
        let script_path = runtime_script_path();
        fs::write(&script_path, KWIN_SCRIPT_SOURCE)?;

        let show_in_screenshots = Arc::new(AtomicBool::new(false));
        let show_clone = Arc::clone(&show_in_screenshots);
        let exclude_from_capture_supported = Arc::new(AtomicBool::new(false));
        let exclude_clone = Arc::clone(&exclude_from_capture_supported);
        let state = Arc::new(Mutex::new(KWinBridgeState {
            prev_cursor: CursorState::default(),
            last_update: Instant::now(),
            tx,
        }));

        let path_clone = script_path.clone();
        let (conn, script_id) = runtime.block_on(async move {
            let conn = zbus::connection::Builder::session()
                .name(KWIN_BRIDGE_SERVICE)
                .serve_at(
                    KWIN_BRIDGE_PATH,
                    KWinBridgeIface {
                        state,
                        show_in_screenshots: show_clone,
                        exclude_from_capture_supported: exclude_clone,
                    },
                )
                .build()
                .await?;

            // Guardrail 3: clean up any stale script left behind by an earlier crash.
            unload_kwin_script_async(&conn, None).await;

            let id = load_and_run_kwin_script(&conn, &path_clone).await?;
            anyhow::Ok((conn, id))
        })?;

        tracing::info!(
            script_id,
            shortcut = "Meta+Shift+B",
            script = %script_path.display(),
            "Loaded and started KWin event-driven window/cursor bridge"
        );

        Ok(Self {
            runtime,
            conn: Some(conn),
            script_id: Some(script_id),
            script_path,
            show_in_screenshots,
            exclude_from_capture_supported,
        })
    }

    pub fn set_show_in_screenshots(&self, show: bool) {
        self.show_in_screenshots.store(show, Ordering::Relaxed);
    }

    /// Returns `true` once `kwin_script.js` confirmed that `window.excludeFromCapture`
    /// is exposed by the running KWin compositor for our overlay windows.
    pub fn exclude_from_capture_supported(&self) -> bool {
        self.exclude_from_capture_supported.load(Ordering::Relaxed)
    }

    /// Explicitly stops and unloads the KWin script.
    pub fn stop(&mut self) {
        if let Some(conn) = self.conn.take() {
            let script_id = self.script_id.take();
            let rt = Arc::clone(&self.runtime);
            std::thread::scope(|_| {
                rt.block_on(async move {
                    let _ = tokio::time::timeout(
                        Duration::from_millis(800),
                        unload_kwin_script_async(&conn, script_id),
                    )
                    .await;
                });
            });
            tracing::info!("Unloaded KWin desktopeffects_bridge script");
        }
        let _ = fs::remove_file(&self.script_path);
    }
}

impl Drop for KWinBridgeHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn runtime_script_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir).join("desktopeffects_kwin_bridge.js");
    }
    std::env::temp_dir().join("desktopeffects_kwin_bridge.js")
}

async fn load_and_run_kwin_script(conn: &Connection, script_path: &Path) -> anyhow::Result<i32> {
    let scripting =
        zbus::Proxy::new(conn, "org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting").await?;

    let path_str = script_path.to_string_lossy().into_owned();
    let script_id: i32 = scripting
        .call("loadScript", &(path_str, KWIN_SCRIPT_PLUGIN))
        .await?;

    if script_id < 0 {
        anyhow::bail!("KWin Scripting.loadScript returned error code {script_id}");
    }

    // KWin 6 uses `/Scripting/Script<id>`; KWin 5 used `/<id>`.
    let kwin6_path = format!("/Scripting/Script{script_id}");
    let kwin5_path = format!("/{script_id}");

    let run_res = async {
        let proxy = zbus::Proxy::new(
            conn,
            "org.kde.KWin",
            kwin6_path.as_str(),
            "org.kde.kwin.Script",
        )
        .await?;
        proxy.call::<_, _, ()>("run", &()).await
    }
    .await;

    if run_res.is_err() {
        let proxy = zbus::Proxy::new(
            conn,
            "org.kde.KWin",
            kwin5_path.as_str(),
            "org.kde.kwin.Script",
        )
        .await?;
        proxy.call::<_, _, ()>("run", &()).await?;
    }

    Ok(script_id)
}

async fn unload_kwin_script_async(conn: &Connection, script_id: Option<i32>) {
    if let Some(id) = script_id {
        for path in [format!("/Scripting/Script{id}"), format!("/{id}")] {
            if let Ok(proxy) =
                zbus::Proxy::new(conn, "org.kde.KWin", path.as_str(), "org.kde.kwin.Script").await
            {
                let _ = proxy.call::<_, _, ()>("stop", &()).await;
            }
        }
    }

    if let Ok(scripting) =
        zbus::Proxy::new(conn, "org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting").await
    {
        if let Ok(loaded) = scripting
            .call::<_, _, bool>("isScriptLoaded", &(KWIN_SCRIPT_PLUGIN,))
            .await
            && loaded
        {
            let _ = scripting
                .call::<_, _, bool>("unloadScript", &(KWIN_SCRIPT_PLUGIN,))
                .await;
        } else if script_id.is_some() {
            let _ = scripting
                .call::<_, _, bool>("unloadScript", &(KWIN_SCRIPT_PLUGIN,))
                .await;
        }
    }
}
