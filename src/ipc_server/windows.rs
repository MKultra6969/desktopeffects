use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use de_core::ipc::windows::{create_server, read_message, write_message};
use de_core::ipc::{IpcError, IpcRequest, IpcResponse, ipc_endpoint_path};
use tokio::io::BufReader;
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::timeout;

use super::IncomingIpcRequest;

const MAX_ACTIVE_CLIENTS: usize = 8;

pub struct IpcServerHandle {
    stop: Option<oneshot::Sender<()>>,
    join: Option<JoinHandle<()>>,
}

impl IpcServerHandle {
    pub fn start(requests: mpsc::Sender<IncomingIpcRequest>) -> anyhow::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()?;
        let path = ipc_endpoint_path();
        let server = runtime.block_on(async { create_server(&path, true) })?;
        let (stop, stop_rx) = oneshot::channel();
        let join = thread::Builder::new()
            .name("de-ipc-server".into())
            .spawn(move || runtime.block_on(listen(path, server, stop_rx, requests)))?;

        Ok(Self {
            stop: Some(stop),
            join: Some(join),
        })
    }
}

impl Drop for IpcServerHandle {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

async fn listen(
    path: String,
    mut server: NamedPipeServer,
    mut stop: oneshot::Receiver<()>,
    requests: mpsc::Sender<IncomingIpcRequest>,
) {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            _ = &mut stop => break,
            _ = clients.join_next(), if !clients.is_empty() => {}
            connected = server.connect(), if clients.len() < MAX_ACTIVE_CLIENTS => {
                // Keep a listening instance available while this client is served.
                let next_server = match create_server(&path, false) {
                    Ok(next) => next,
                    Err(error) => {
                        tracing::warn!(?error, "Failed to create next named pipe instance");
                        break;
                    }
                };
                let accepted = std::mem::replace(&mut server, next_server);
                match connected {
                    Ok(()) => {
                        let sender = requests.clone();
                        clients.spawn(async move {
                            if let Err(error) = handle_client(accepted, sender).await {
                                tracing::debug!(?error, "Named pipe client disconnected");
                            }
                        });
                    }
                    Err(error) => tracing::debug!(?error, "Named pipe connection failed"),
                }
            }
        }
    }
    drop(server);
    while clients.join_next().await.is_some() {}
}

async fn handle_client(
    server: NamedPipeServer,
    requests: mpsc::Sender<IncomingIpcRequest>,
) -> Result<(), IpcError> {
    let mut server = BufReader::new(server);
    let Ok(request) = timeout(Duration::from_secs(2), read_message(&mut server)).await else {
        return Ok(());
    };
    let response = match request? {
        IpcRequest::Ping => IpcResponse::Pong,
        request => {
            let (reply_tx, reply_rx) = oneshot::channel();
            if requests
                .send(IncomingIpcRequest { request, reply_tx })
                .is_ok()
            {
                match timeout(Duration::from_secs(2), reply_rx).await {
                    Ok(Ok(reply)) => reply,
                    Ok(Err(_)) => IpcResponse::Error("daemon is shutting down".into()),
                    Err(_) => IpcResponse::Error("daemon request timed out".into()),
                }
            } else {
                IpcResponse::Error("daemon is shutting down".into())
            }
        }
    };
    if let Ok(result) = timeout(
        Duration::from_secs(2),
        write_message(&mut server, &response),
    )
    .await
    {
        result?;
    }
    Ok(())
}
