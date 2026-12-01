//! Local IPC to the daemon and the single-instance guard for the settings window.

#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::Arc;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
#[cfg(unix)]
use std::thread;
#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
use de_core::ipc::{ipc_endpoint_path, read_message, write_message};
use de_core::ipc::{IpcRequest, IpcResponse};

/// Sends a single synchronous IPC request to the running background daemon.
#[cfg(unix)]
pub fn send_daemon_request(request: IpcRequest) -> Result<IpcResponse, String> {
    let path = ipc_endpoint_path();
    let mut stream = UnixStream::connect(&path).map_err(|e| format!("connect {path}: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(800)));

    write_message(&mut stream, &request).map_err(|e| format!("write IPC: {e}"))?;
    let mut reader = BufReader::new(stream);
    read_message::<_, IpcResponse>(&mut reader).map_err(|e| format!("read IPC: {e}"))
}

#[cfg(not(unix))]
pub fn send_daemon_request(_request: IpcRequest) -> Result<IpcResponse, String> {
    Err("Named Pipe IPC client not yet enabled on non-Unix OS".to_string())
}

#[cfg(unix)]
pub(crate) fn settings_socket_path() -> PathBuf {
    let base = PathBuf::from(ipc_endpoint_path());
    base.with_file_name("desktopeffects-settings.sock")
}

#[cfg(unix)]
pub(crate) fn try_focus_existing_settings() -> bool {
    let path = settings_socket_path();
    let Ok(mut stream) = UnixStream::connect(&path) else {
        return false;
    };
    let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
    stream.write_all(b"focus\n").is_ok()
}

#[cfg(not(unix))]
pub(crate) fn try_focus_existing_settings() -> bool {
    false
}

#[cfg(unix)]
pub(crate) struct SettingsSingleInstanceGuard {
    path: PathBuf,
    running: Arc<AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
}

#[cfg(unix)]
impl SettingsSingleInstanceGuard {
    pub(crate) fn start(focus_tx: mpsc::Sender<()>) -> Option<Self> {
        let path = settings_socket_path();
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        let listener = UnixListener::bind(&path).ok()?;
        let _ = listener.set_nonblocking(true);

        let running = Arc::new(AtomicBool::new(true));
        let running_clone = Arc::clone(&running);

        let join = thread::Builder::new()
            .name("de-ui-focus-listener".to_string())
            .spawn(move || {
                while running_clone.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let mut reader = BufReader::new(stream);
                            let mut line = String::new();
                            if reader.read_line(&mut line).is_ok() && line.trim() == "focus" {
                                let _ = focus_tx.send(());
                            }
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(40));
                        }
                        Err(_) => break,
                    }
                }
            })
            .ok()?;

        Some(Self {
            path,
            running,
            join: Some(join),
        })
    }
}

#[cfg(unix)]
impl Drop for SettingsSingleInstanceGuard {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(not(unix))]
pub(crate) struct SettingsSingleInstanceGuard;

#[cfg(not(unix))]
impl SettingsSingleInstanceGuard {
    pub(crate) fn start(_focus_tx: mpsc::Sender<()>) -> Option<Self> {
        Some(Self)
    }
}
