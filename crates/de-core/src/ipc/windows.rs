use std::io;
use std::mem::size_of;
use std::ptr::from_mut;
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};
use windows::Win32::Foundation::{ERROR_PIPE_BUSY, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::core::w;

use super::{
    IpcError, IpcRequest, IpcResponse, MAX_IPC_FRAME_BYTES, decode_message, encode_message,
    ipc_endpoint_path,
};

/// Binds a duplex pipe with access granted only to the pipe owner.
pub fn create_server(path: &str, first_instance: bool) -> io::Result<NamedPipeServer> {
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: The SDDL string is NUL-terminated and descriptor is a valid out parameter.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w!("D:P(A;;GA;;;OW)"),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
        .map_err(io::Error::other)?;
    }

    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        ..Default::default()
    };
    // SAFETY: CreateNamedPipe copies the security descriptor before returning.
    // The returned allocation must be released with LocalFree, including on failure.
    unsafe {
        let server = ServerOptions::new()
            .first_pipe_instance(first_instance)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(path, from_mut(&mut attributes).cast());
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        server
    }
}

pub async fn read_message<R, T>(reader: &mut R) -> Result<T, IpcError>
where
    R: AsyncBufRead + Unpin,
    T: for<'de> Deserialize<'de>,
{
    let mut line = Vec::new();
    reader
        .take((MAX_IPC_FRAME_BYTES + 2) as u64)
        .read_until(b'\n', &mut line)
        .await?;
    let Some(frame) = line.strip_suffix(b"\n") else {
        if line.len() > MAX_IPC_FRAME_BYTES {
            return Err(IpcError::FrameTooLarge(line.len()));
        }
        return Err(IpcError::UnexpectedEof);
    };
    decode_message(frame.strip_suffix(b"\r").unwrap_or(frame))
}

pub async fn write_message<W, T>(writer: &mut W, value: &T) -> Result<(), IpcError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    writer.write_all(&encode_message(value)?).await?;
    writer.flush().await?;
    Ok(())
}

/// Sends one request using a bounded exchange off the settings UI's Tokio runtime.
/// The 2.5 s budget exceeds the daemon's 2 s reply wait so a slow reply is not dropped.
pub fn send_daemon_request(request: IpcRequest) -> Result<IpcResponse, IpcError> {
    thread::Builder::new()
        .name("de-pipe-client".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()?;
            runtime.block_on(async move {
                tokio::time::timeout(Duration::from_millis(2500), exchange(request))
                    .await
                    .map_err(|_| {
                        io::Error::new(io::ErrorKind::TimedOut, "daemon request timed out")
                    })?
            })
        })?
        .join()
        .map_err(|_| io::Error::other("daemon request thread panicked"))?
}

async fn exchange(request: IpcRequest) -> Result<IpcResponse, IpcError> {
    let path = ipc_endpoint_path();
    let pipe = loop {
        match ClientOptions::new().open(&path) {
            Ok(pipe) => break pipe,
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) => {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
            Err(error) => return Err(error.into()),
        }
    };
    let mut pipe = BufReader::new(pipe);
    write_message(&mut pipe, &request).await?;
    read_message(&mut pipe).await
}
