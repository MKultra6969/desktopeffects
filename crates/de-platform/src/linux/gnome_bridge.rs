//! GNOME Shell D-Bus bridge (`org.desktopeffects.GnomeBridge`) receiving window stacking,
//! geometry, cursor coordinates, and fallback top-bar panel commands from `extension.js`.

use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;

use de_core::presets::PresetKind;
use de_core::types::{CursorState, Language, SceneMode, WindowRect};
use tokio::runtime::Runtime;
use zbus::{Connection, interface};

use super::bridge_types::{BridgePayload, convert_bridge_payload, sanitize_click_pos};
use crate::TrayCommand;

const GNOME_BRIDGE_SERVICE: &str = "org.desktopeffects.GnomeBridge";
const GNOME_BRIDGE_PATH: &str = "/Bridge";

fn tray_command_from(command: &str, arg: &str) -> Option<TrayCommand> {
    match (command, arg) {
        ("toggle_pause", _) => Some(TrayCommand::TogglePaused),
        ("blow_away", _) => Some(TrayCommand::BlowAway),
        ("drop_all_icicles", _) => Some(TrayCommand::DropAllIcicles),
        ("regrow_all_icicles", _) => Some(TrayCommand::RegrowAllIcicles),
        ("toggle_garland", _) => Some(TrayCommand::ToggleGarland),
        ("toggle_sound", _) => Some(TrayCommand::ToggleSound),
        ("toggle_mix", _) => Some(TrayCommand::ToggleMix),
        ("set_scene", "snow") => Some(TrayCommand::SelectScene(SceneMode::Snow)),
        ("set_scene", "rain") => Some(TrayCommand::SelectScene(SceneMode::Rain)),
        ("open_settings", _) => Some(TrayCommand::OpenSettings),
        ("reload_config", _) => Some(TrayCommand::ReloadConfig),
        ("quit", _) => Some(TrayCommand::Quit),
        ("set_preset", "Pentium") => Some(TrayCommand::SelectPreset(PresetKind::Pentium)),
        ("set_preset", "Low") => Some(TrayCommand::SelectPreset(PresetKind::Low)),
        ("set_preset", "Mid") => Some(TrayCommand::SelectPreset(PresetKind::Mid)),
        ("set_preset", "High") => Some(TrayCommand::SelectPreset(PresetKind::High)),
        ("set_preset", "SUPERMEGAULTRA") => {
            Some(TrayCommand::SelectPreset(PresetKind::SuperMegaUltra))
        }
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub enum GnomeBridgeUpdate {
    State {
        windows: Vec<WindowRect>,
        cursor: CursorState,
    },
    PickupSnowball,
    ReleaseSnowball,
    ClickEffect {
        x: f32,
        y: f32,
    },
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

    async fn request_snowball_release(&self) {
        if let Ok(guard) = self.state.lock() {
            let _ = guard.tx.send(GnomeBridgeUpdate::ReleaseSnowball);
        }
    }

    async fn trigger_click_effect(&self, x: f64, y: f64) {
        let Some([x, y]) = sanitize_click_pos(x as f32, y as f32) else {
            return;
        };
        if let Ok(guard) = self.state.lock() {
            let _ = guard.tx.send(GnomeBridgeUpdate::ClickEffect { x, y });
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
        if let Some(cmd) = tray_command_from(command, arg)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_commands_map_to_new_tray_actions() {
        assert_eq!(
            tray_command_from("drop_all_icicles", ""),
            Some(TrayCommand::DropAllIcicles)
        );
        assert_eq!(
            tray_command_from("regrow_all_icicles", ""),
            Some(TrayCommand::RegrowAllIcicles)
        );
        assert_eq!(
            tray_command_from("toggle_garland", ""),
            Some(TrayCommand::ToggleGarland)
        );
        assert_eq!(
            tray_command_from("toggle_sound", ""),
            Some(TrayCommand::ToggleSound)
        );
        assert_eq!(tray_command_from("bogus", ""), None);
    }
}
