//! Local IPC protocol between the background daemon and the on-demand `--settings` UI.
//! Uses newline-delimited JSON messages over Unix Domain Sockets (Linux) or Named Pipes (Windows).

use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use thiserror::Error;

use crate::config::Config;
use crate::presets::PresetKind;
use crate::types::{RuntimeStatus, WindowRect};

#[cfg(windows)]
pub mod windows;

/// Maximum single IPC frame size (4 MiB) to guard against malformed streams.
pub const MAX_IPC_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Errors occurring during IPC framing or serialization.
#[derive(Debug, Error)]
pub enum IpcError {
    #[error("IPC I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("IPC JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("IPC message exceeded maximum allowed size ({0} bytes)")]
    FrameTooLarge(usize),
    #[error("IPC stream reached unexpected EOF")]
    UnexpectedEof,
}

/// Request sent by `--settings`, tray helpers, or CLI commands to the daemon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IpcRequest {
    Ping,
    GetState,
    UpdateConfig {
        config: Box<Config>,
        persist: bool,
    },
    SetPreset(PresetKind),
    SetPaused(bool),
    TogglePaused,
    ReloadConfig,
    GetOpenWindows,
    FocusSettingsWindow,
    BlowAway,
    DropAllIcicles,
    RegrowAllIcicles,
    ClearCondensation,
    ResetDesktopIce,
    /// Trigger a burst at global desktop coordinates in logical pixels.
    TriggerClickEffect {
        x: f32,
        y: f32,
    },
    /// Check GitHub Releases for a newer version immediately.
    CheckForUpdates,
    /// Download and install the latest available release immediately.
    InstallUpdate,
    Shutdown,
}

/// Response returned by the daemon over the local IPC endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IpcResponse {
    Pong,
    Ok,
    State {
        config: Box<Config>,
        status: Box<RuntimeStatus>,
    },
    OpenWindows(Vec<WindowRect>),
    Error(String),
}

/// Resolves the platform-specific local IPC endpoint path.
///
/// - Linux: `$XDG_RUNTIME_DIR/desktopeffects.sock`, or `/tmp/desktopeffects-<uid>.sock` fallback.
/// - Windows: `\\.\pipe\desktopeffects`.
pub fn ipc_endpoint_path() -> String {
    #[cfg(windows)]
    {
        r"\\.\pipe\desktopeffects".to_string()
    }
    #[cfg(not(windows))]
    {
        if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR")
            && !runtime_dir.is_empty()
        {
            return format!("{}/desktopeffects.sock", runtime_dir.trim_end_matches('/'));
        }
        let user = std::env::var("USER").unwrap_or_else(|_| "default".to_string());
        format!("/tmp/desktopeffects-{user}.sock")
    }
}

/// Encodes any serializable IPC message as a newline-terminated JSON line.
pub fn encode_message<T: Serialize>(msg: &T) -> Result<Vec<u8>, IpcError> {
    let mut bytes = serde_json::to_vec(msg)?;
    if bytes.len() > MAX_IPC_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge(bytes.len()));
    }
    bytes.push(b'\n');
    Ok(bytes)
}

/// Decodes a single newline-terminated (or trimmed) JSON line into `T`.
pub fn decode_message<T: for<'de> Deserialize<'de>>(line: &[u8]) -> Result<T, IpcError> {
    if line.len() > MAX_IPC_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge(line.len()));
    }
    Ok(serde_json::from_slice(line)?)
}

/// Writes an encoded IPC message to any synchronous writer and flushes it.
pub fn write_message<W: Write, T: Serialize>(writer: &mut W, msg: &T) -> Result<(), IpcError> {
    let encoded = encode_message(msg)?;
    writer.write_all(&encoded)?;
    writer.flush()?;
    Ok(())
}

/// Reads a single newline-delimited IPC message from a buffered reader.
pub fn read_message<R: Read, T: for<'de> Deserialize<'de>>(
    reader: &mut BufReader<R>,
) -> Result<T, IpcError> {
    let mut line = String::new();
    let bytes_read = reader.read_line(&mut line)?;
    if bytes_read == 0 {
        return Err(IpcError::UnexpectedEof);
    }
    decode_message(line.trim_end_matches(&['\r', '\n'][..]).as_bytes())
}
