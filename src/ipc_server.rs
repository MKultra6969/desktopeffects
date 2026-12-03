//! Local IPC server for live communication with `desktopeffects --settings`.

#[cfg(not(windows))]
use std::sync::mpsc;
#[cfg(windows)]
use tokio::sync::oneshot;

use de_core::ipc::{IpcRequest, IpcResponse};

/// Pending request from a connected IPC client waiting for the daemon's response.
pub struct IncomingIpcRequest {
    pub request: IpcRequest,
    #[cfg(not(windows))]
    pub reply_tx: mpsc::Sender<IpcResponse>,
    #[cfg(windows)]
    pub reply_tx: oneshot::Sender<IpcResponse>,
}

#[cfg(unix)]
mod unix_impl {
    use std::fs;
    use std::io::BufReader;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use de_core::ipc::{IpcRequest, IpcResponse, ipc_endpoint_path, read_message, write_message};

    use super::IncomingIpcRequest;

    /// Manages the local IPC listener thread and cleans up the socket file on drop.
    pub struct IpcServerHandle {
        socket_path: PathBuf,
        running: Arc<AtomicBool>,
        join: Option<JoinHandle<()>>,
    }

    impl IpcServerHandle {
        /// Binds the local IPC endpoint (verifying no other live daemon owns it) and starts accepting.
        pub fn start(req_tx: mpsc::Sender<IncomingIpcRequest>) -> anyhow::Result<Self> {
            let socket_path = PathBuf::from(ipc_endpoint_path());
            if let Some(parent) = socket_path.parent() {
                fs::create_dir_all(parent)?;
            }

            if socket_path.exists() {
                if is_daemon_alive(&socket_path) {
                    anyhow::bail!(
                        "another desktopeffects daemon is already listening on {}",
                        socket_path.display()
                    );
                }
                let _ = fs::remove_file(&socket_path);
            }

            let listener = UnixListener::bind(&socket_path)?;
            listener.set_nonblocking(true)?;

            let running = Arc::new(AtomicBool::new(true));
            let running_clone = Arc::clone(&running);

            let join = thread::Builder::new()
                .name("de-ipc-server".to_string())
                .spawn(move || {
                    while running_clone.load(Ordering::Relaxed) {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                let tx = req_tx.clone();
                                thread::spawn(move || handle_client(stream, tx));
                            }
                            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(15));
                            }
                            Err(err) => {
                                tracing::warn!(?err, "IPC accept error");
                                thread::sleep(Duration::from_millis(50));
                            }
                        }
                    }
                })?;

            Ok(Self {
                socket_path,
                running,
                join: Some(join),
            })
        }
    }

    impl Drop for IpcServerHandle {
        fn drop(&mut self) {
            self.running.store(false, Ordering::Relaxed);
            if let Some(handle) = self.join.take() {
                let _ = handle.join();
            }
            let _ = fs::remove_file(&self.socket_path);
        }
    }

    fn is_daemon_alive(path: &Path) -> bool {
        let Ok(mut stream) = UnixStream::connect(path) else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
        if write_message(&mut stream, &IpcRequest::Ping).is_err() {
            return false;
        }
        let mut reader = BufReader::new(stream);
        matches!(
            read_message::<_, IpcResponse>(&mut reader),
            Ok(IpcResponse::Pong)
        )
    }

    fn handle_client(stream: UnixStream, req_tx: mpsc::Sender<IncomingIpcRequest>) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let Ok(mut writer) = stream.try_clone() else {
            return;
        };
        let mut reader = BufReader::new(stream);

        while let Ok(request) = read_message::<_, IpcRequest>(&mut reader) {
            if matches!(request, IpcRequest::Ping) {
                if write_message(&mut writer, &IpcResponse::Pong).is_err() {
                    break;
                }
                continue;
            }

            let (reply_tx, reply_rx) = mpsc::channel();
            if req_tx
                .send(IncomingIpcRequest { request, reply_tx })
                .is_err()
            {
                let _ = write_message(
                    &mut writer,
                    &IpcResponse::Error("daemon is shutting down".to_string()),
                );
                break;
            }

            let response = reply_rx
                .recv_timeout(Duration::from_secs(2))
                .unwrap_or_else(|_| IpcResponse::Error("daemon request timed out".to_string()));

            if write_message(&mut writer, &response).is_err() {
                break;
            }
        }
    }
}

#[cfg(unix)]
pub use unix_impl::IpcServerHandle;

#[cfg(windows)]
#[path = "ipc_server/windows.rs"]
mod windows_impl;

#[cfg(windows)]
pub use windows_impl::IpcServerHandle;

#[cfg(not(any(unix, windows)))]
pub struct IpcServerHandle;

#[cfg(not(any(unix, windows)))]
impl IpcServerHandle {
    pub fn start(_req_tx: mpsc::Sender<IncomingIpcRequest>) -> anyhow::Result<Self> {
        tracing::warn!("IPC listener is not enabled on this OS");
        Ok(Self)
    }
}
