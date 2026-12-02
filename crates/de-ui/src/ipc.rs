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
use std::time::Duration;

#[cfg(unix)]
use de_core::ipc::{ipc_endpoint_path, read_message, write_message};
use de_core::ipc::{IpcRequest, IpcResponse};

/// Connect budget for the async client; a stalled daemon must not hold the UI.
#[cfg(all(unix, not(test)))]
const CONNECT_TIMEOUT: Duration = Duration::from_millis(250);
/// Read/write budget; must exceed the daemon's 2 s reply wait.
#[cfg(unix)]
const IO_TIMEOUT: Duration = Duration::from_millis(2500);
/// Minimum gap between live config updates sent to the daemon.
pub(crate) const LIVE_INTERVAL: Duration = Duration::from_millis(60);

/// Blocking request/response on an already connected socket.
#[cfg(unix)]
fn exchange(mut stream: UnixStream, request: IpcRequest) -> Result<IpcResponse, String> {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    write_message(&mut stream, &request).map_err(|e| format!("write IPC: {e}"))?;
    let mut reader = BufReader::new(stream);
    read_message::<_, IpcResponse>(&mut reader).map_err(|e| format!("read IPC: {e}"))
}

/// Sends a single synchronous IPC request to the running background daemon.
#[cfg(unix)]
pub fn send_daemon_request(request: IpcRequest) -> Result<IpcResponse, String> {
    let path = ipc_endpoint_path();
    let stream = UnixStream::connect(&path).map_err(|e| format!("connect {path}: {e}"))?;
    exchange(stream, request)
}

#[cfg(windows)]
pub fn send_daemon_request(request: IpcRequest) -> Result<IpcResponse, String> {
    de_core::ipc::windows::send_daemon_request(request).map_err(|error| error.to_string())
}

#[cfg(not(any(unix, windows)))]
pub fn send_daemon_request(_request: IpcRequest) -> Result<IpcResponse, String> {
    Err("IPC client not enabled on this OS".to_string())
}

/// Async request to the daemon; the blocking socket I/O runs on tokio's blocking pool.
#[cfg(test)]
pub(crate) async fn request(_request: IpcRequest) -> Result<IpcResponse, String> {
    Err("IPC disabled in tests".into())
}

#[cfg(all(unix, not(test)))]
pub(crate) async fn request(request: IpcRequest) -> Result<IpcResponse, String> {
    let path = ipc_endpoint_path();
    let connect = tokio::net::UnixStream::connect(&path);
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, connect)
        .await
        .map_err(|_| format!("connect {path}: timed out"))?
        .map_err(|e| format!("connect {path}: {e}"))?;
    let stream = stream.into_std().map_err(|e| format!("IPC socket: {e}"))?;
    stream
        .set_nonblocking(false)
        .map_err(|e| format!("IPC socket: {e}"))?;
    match tokio::task::spawn_blocking(move || exchange(stream, request)).await {
        Ok(result) => result,
        Err(e) => Err(format!("IPC task: {e}")),
    }
}

/// Named-pipe request; the blocking pipe client runs off the UI thread.
#[cfg(all(windows, not(test)))]
pub(crate) async fn request(request: IpcRequest) -> Result<IpcResponse, String> {
    match tokio::task::spawn_blocking(move || de_core::ipc::windows::send_daemon_request(request))
        .await
    {
        Ok(result) => result.map_err(|error| error.to_string()),
        Err(error) => Err(format!("IPC task: {error}")),
    }
}

#[cfg(all(not(any(unix, windows)), not(test)))]
pub(crate) async fn request(_request: IpcRequest) -> Result<IpcResponse, String> {
    Err("IPC client not enabled on this OS".to_string())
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
