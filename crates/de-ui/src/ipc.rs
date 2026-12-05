//! Local IPC to the daemon and the single-instance guard for the settings window.

#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::io::{BufRead, BufReader, Write};
#[cfg(windows)]
use std::io::Write;
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::Arc;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
#[cfg(any(unix, windows))]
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
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").ok();
    let user = std::env::var("USER").ok();
    PathBuf::from(de_core::ipc::format_unix_socket_path(
        "desktopeffects-settings",
        runtime_dir.as_deref(),
        user.as_deref(),
    ))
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

#[cfg(windows)]
const SETTINGS_PIPE_PATH: &str = r"\\.\pipe\desktopeffects-settings";

#[cfg(windows)]
fn try_focus_existing_settings_at(path: &str) -> bool {
    const ERROR_PIPE_BUSY: i32 = 231;

    for attempt in 0..5 {
        match std::fs::OpenOptions::new().read(true).write(true).open(path) {
            Ok(mut pipe) => {
                return pipe.write_all(b"focus\n").is_ok() && pipe.flush().is_ok();
            }
            Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempt < 4 => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return false,
        }
    }
    false
}

#[cfg(windows)]
pub(crate) fn try_focus_existing_settings() -> bool {
    try_focus_existing_settings_at(SETTINGS_PIPE_PATH)
}

#[cfg(not(any(unix, windows)))]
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

#[cfg(windows)]
pub(crate) struct SettingsSingleInstanceGuard {
    stop_tx: Option<tokio::sync::oneshot::Sender<()>>,
    join: Option<thread::JoinHandle<()>>,
}

#[cfg(windows)]
impl SettingsSingleInstanceGuard {
    pub(crate) fn start(focus_tx: mpsc::Sender<()>) -> Option<Self> {
        Self::start_at(SETTINGS_PIPE_PATH.to_string(), focus_tx)
    }

    fn start_at(path: String, focus_tx: mpsc::Sender<()>) -> Option<Self> {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<bool>(1);
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();

        let join = thread::Builder::new()
            .name("de-ui-focus-listener".to_string())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_io()
                    .enable_time()
                    .build()
                else {
                    let _ = ready_tx.send(false);
                    return;
                };

                runtime.block_on(async move {
                    let Ok(mut server) = de_core::ipc::windows::create_server(&path, true) else {
                        let _ = ready_tx.send(false);
                        return;
                    };
                    let _ = ready_tx.send(true);

                    loop {
                        tokio::select! {
                            _ = &mut stop_rx => break,
                            res = server.connect() => {
                                if res.is_err() {
                                    break;
                                }
                                let next_server =
                                    de_core::ipc::windows::create_server(&path, false).ok();
                                let connected = server;
                                let mut buf = [0u8; 64];
                                let read_result = tokio::time::timeout(
                                    Duration::from_millis(300),
                                    async {
                                        let mut total = 0usize;
                                        while total < buf.len() {
                                            connected.readable().await.ok()?;
                                            match connected.try_read(&mut buf[total..]) {
                                                Ok(0) => break,
                                                Ok(n) => {
                                                    total += n;
                                                    if buf[..total].contains(&b'\n') {
                                                        break;
                                                    }
                                                }
                                                Err(err)
                                                    if err.kind()
                                                        == std::io::ErrorKind::WouldBlock =>
                                                {
                                                    continue;
                                                }
                                                Err(_) => return None,
                                            }
                                        }
                                        Some(total)
                                    },
                                )
                                .await;

                                if let Ok(Some(n)) = read_result
                                    && let Ok(text) = std::str::from_utf8(&buf[..n])
                                    && text.trim() == "focus"
                                {
                                    let _ = focus_tx.send(());
                                }
                                drop(connected);
                                match next_server {
                                    Some(next) => server = next,
                                    None => break,
                                }
                            }
                        }
                    }
                });
            })
            .ok()?;

        if ready_rx.recv().unwrap_or(false) {
            Some(Self {
                stop_tx: Some(stop_tx),
                join: Some(join),
            })
        } else {
            let _ = join.join();
            None
        }
    }
}

#[cfg(windows)]
impl Drop for SettingsSingleInstanceGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) struct SettingsSingleInstanceGuard;

#[cfg(not(any(unix, windows)))]
impl SettingsSingleInstanceGuard {
    pub(crate) fn start(_focus_tx: mpsc::Sender<()>) -> Option<Self> {
        Some(Self)
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn windows_single_instance_guard_receives_focus_and_blocks_duplicate() {
        let pipe = format!(
            r"\\.\pipe\desktopeffects-settings-test-{}",
            std::process::id()
        );
        assert!(!try_focus_existing_settings_at(&pipe));

        let (tx, rx) = mpsc::channel();
        let guard = SettingsSingleInstanceGuard::start_at(pipe.clone(), tx)
            .expect("first settings instance should bind named pipe");

        // Second guard on the same pipe must fail because first_pipe_instance is enforced.
        let (tx2, _rx2) = mpsc::channel();
        assert!(SettingsSingleInstanceGuard::start_at(pipe.clone(), tx2).is_none());

        assert!(try_focus_existing_settings_at(&pipe));
        rx.recv_timeout(Duration::from_secs(2))
            .expect("focus signal should arrive over named pipe");

        drop(guard);
    }
}
