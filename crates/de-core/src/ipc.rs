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

/// Maximum Unix domain socket path length safe on macOS (`sizeof(sockaddr_un.sun_path) - 1`).
pub const MAX_UNIX_SOCKET_PATH_BYTES: usize = 103;

/// Formats a Unix domain socket path for `socket_base` (e.g. `"desktopeffects"` or
/// `"desktopeffects-settings"`) using `xdg_runtime_dir` if set and short enough, otherwise
/// `/tmp/{socket_base}-{sanitized_user}.sock` truncated to stay within macOS's 104-byte `sun_path`.
pub fn format_unix_socket_path(
    socket_base: &str,
    xdg_runtime_dir: Option<&str>,
    user: Option<&str>,
) -> String {
    if let Some(runtime_dir) = xdg_runtime_dir
        && !runtime_dir.is_empty()
    {
        let candidate = format!("{}/{socket_base}.sock", runtime_dir.trim_end_matches('/'));
        if candidate.len() <= MAX_UNIX_SOCKET_PATH_BYTES {
            return candidate;
        }
    }
    let sanitized: String = user
        .unwrap_or("default")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    let user_part = if sanitized.is_empty() {
        "default"
    } else {
        sanitized.as_str()
    };
    let prefix = format!("/tmp/{socket_base}-");
    let suffix = ".sock";
    let max_user = MAX_UNIX_SOCKET_PATH_BYTES.saturating_sub(prefix.len() + suffix.len());
    let truncated_user = &user_part[..user_part.len().min(max_user)];
    format!("{prefix}{truncated_user}{suffix}")
}

/// Resolves the platform-specific local IPC endpoint path.
///
/// - Linux/macOS: `$XDG_RUNTIME_DIR/desktopeffects.sock`, or `/tmp/desktopeffects-<user>.sock` fallback.
/// - Windows: `\\.\pipe\desktopeffects`.
pub fn ipc_endpoint_path() -> String {
    #[cfg(windows)]
    {
        r"\\.\pipe\desktopeffects".to_string()
    }
    #[cfg(not(windows))]
    {
        let runtime_dir = std::env::var("XDG_RUNTIME_DIR").ok();
        let user = std::env::var("USER").ok();
        format_unix_socket_path("desktopeffects", runtime_dir.as_deref(), user.as_deref())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_socket_path_uses_user_suffix_in_tmp_and_respects_darwin_limit() {
        assert_eq!(
            format_unix_socket_path("desktopeffects", Some("/run/user/1000"), Some("alice")),
            "/run/user/1000/desktopeffects.sock"
        );
        assert_eq!(
            format_unix_socket_path("desktopeffects-settings", None, Some("alice")),
            "/tmp/desktopeffects-settings-alice.sock"
        );
        let long_user = "a".repeat(120);
        let path = format_unix_socket_path("desktopeffects-settings", None, Some(&long_user));
        assert!(path.len() <= MAX_UNIX_SOCKET_PATH_BYTES);
        assert!(path.starts_with("/tmp/desktopeffects-settings-"));
        assert!(path.ends_with(".sock"));
    }
}
