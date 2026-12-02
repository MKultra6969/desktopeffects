//! GNOME Shell D-Bus bridge (`org.desktopeffects.GnomeBridge`) receiving window stacking,
//! geometry, cursor coordinates, and fallback top-bar panel commands from `extension.js`.

use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;

use de_core::presets::PresetKind;
use de_core::types::{CursorState, Language, SceneMode, WindowRect};
use tokio::runtime::Runtime;
use zbus::{Connection, interface};

use super::bridge_types::{BridgePayload, convert_bridge_payload};
use crate::TrayCommand;

const GNOME_BRIDGE_SERVICE: &str = "org.desktopeffects.GnomeBridge";
const GNOME_BRIDGE_PATH: &str = "/Bridge";

#[derive(Debug, Clone)]
pub enum GnomeBridgeUpdate {
    State {
        windows: Vec<WindowRect>,
        cursor: CursorState,
    },
    PickupSnowball,
    Command(TrayCommand),
}

struct GnomeBridgeState {
    prev_cursor: CursorState,
    last_update: Instant,
    language: Language,
    tx: mpsc::Sender<GnomeBridgeUpdate>,
}

struct GnomeBridgeIface {
    state: Arc<Mutex<GnomeBridgeState>>,
}

#[interface(name = "org.desktopeffects.GnomeBridge")]
impl GnomeBridgeIface {
    async fn update_state(&self, payload_json: &str) {
        let payload: BridgePayload = match serde_json::from_str(payload_json) {
            Ok(p) => p,
            Err(err) => {
                tracing::warn!(?err, "Invalid JSON payload received from GNOME extension");
                return;
            }
        };

        let mut guard = self.state.lock().expect("GnomeBridgeState mutex poisoned");
        let now = Instant::now();
        let dt = now.duration_since(guard.last_update).as_secs_f32();
        guard.last_update = now;

        let (windows, cursor) = convert_bridge_payload(payload, guard.prev_cursor, dt);
        guard.prev_cursor = cursor;
        let _ = guard.tx.send(GnomeBridgeUpdate::State { windows, cursor });
    }

    async fn request_snowball_pickup(&self) {
        if let Ok(guard) = self.state.lock() {
            let _ = guard.tx.send(GnomeBridgeUpdate::PickupSnowball);
        }
    }

    async fn get_language(&self) -> String {
        let language = self
            .state
            .lock()
            .map(|state| state.language)
            .unwrap_or_default();
        match language {
            Language::Eng => "eng".to_string(),
            Language::Rus => "rus".to_string(),
        }
    }

    async fn trigger_command(&self, command: &str, arg: &str) {
        let parsed = match command {
            "toggle_pause" => Some(TrayCommand::TogglePaused),
            "blow_away" => Some(TrayCommand::BlowAway),
            "toggle_mix" => Some(TrayCommand::ToggleMix),
            "set_scene" => match arg {
                "snow" => Some(TrayCommand::SelectScene(SceneMode::Snow)),
                "rain" => Some(TrayCommand::SelectScene(SceneMode::Rain)),
                _ => None,
            },
            "open_settings" => Some(TrayCommand::OpenSettings),
            "reload_config" => Some(TrayCommand::ReloadConfig),
            "quit" => Some(TrayCommand::Quit),
            "set_preset" => match arg {
                "Pentium" => Some(TrayCommand::SelectPreset(PresetKind::Pentium)),
                "Low" => Some(TrayCommand::SelectPreset(PresetKind::Low)),
                "Mid" => Some(TrayCommand::SelectPreset(PresetKind::Mid)),
                "High" => Some(TrayCommand::SelectPreset(PresetKind::High)),
                "SUPERMEGAULTRA" => Some(TrayCommand::SelectPreset(PresetKind::SuperMegaUltra)),
                _ => None,
            },
            _ => None,
        };
        if let Some(cmd) = parsed
            && let Ok(guard) = self.state.lock()
        {
            let _ = guard.tx.send(GnomeBridgeUpdate::Command(cmd));
        }
    }
}

/// Owns the D-Bus service connection for `org.desktopeffects.GnomeBridge`.
pub struct GnomeBridgeHandle {
    _conn: Connection,
    state: Arc<Mutex<GnomeBridgeState>>,
}

impl GnomeBridgeHandle {
    pub fn start(
        runtime: &Arc<Runtime>,
        tx: mpsc::Sender<GnomeBridgeUpdate>,
        language: Language,
    ) -> anyhow::Result<Self> {
        let state = Arc::new(Mutex::new(GnomeBridgeState {
            prev_cursor: CursorState::default(),
            last_update: Instant::now(),
            language,
            tx,
        }));

        let iface_state = Arc::clone(&state);
        let conn = runtime.block_on(async move {
            zbus::connection::Builder::session()
                .name(GNOME_BRIDGE_SERVICE)
                .serve_at(GNOME_BRIDGE_PATH, GnomeBridgeIface { state: iface_state })
                .build()
                .await
        })?;

        tracing::info!("Registered GNOME Shell D-Bus bridge org.desktopeffects.GnomeBridge");
        Ok(Self { _conn: conn, state })
    }

    pub fn set_language(&self, language: Language) {
        if let Ok(mut state) = self.state.lock() {
            state.language = language;
        }
    }
}
