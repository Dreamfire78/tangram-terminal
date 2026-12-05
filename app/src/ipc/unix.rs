//! Unix transport (not tested before M9): a Unix socket in the runtime folder
//! (`$XDG_RUNTIME_DIR`, else the state folder), mode 0600, one request and one answer per
//! connection.

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{
    IpcError, MAX_MESSAGE, Reply, Request, decode_reply, decode_request, encode, instance_key,
};

const IO_LIMIT: Duration = Duration::from_secs(2);

fn socket_path(state_dir: &Path) -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|d| d.is_dir())
        .unwrap_or_else(|| state_dir.to_path_buf());
    dir.join(format!("tangram-{}.sock", instance_key(state_dir)))
}

/// No network drives are detected on Unix.
pub(super) fn is_remote_drive(_path: &str) -> bool {
    false
}

fn path_error(path: &Path, e: &std::io::Error) -> IpcError {
    IpcError::PathDetail {
        path: path.display().to_string(),
        detail: e.to_string(),
    }
}

fn read_limited(s: &mut UnixStream) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    s.take(MAX_MESSAGE as u64 + 1).read_to_end(&mut buf)?;
    Ok(buf)
}

pub(super) fn serve(
    state_dir: &Path,
    handler: impl Fn(Request) -> Reply + Send + 'static,
) -> Result<(), IpcError> {
    let path = socket_path(state_dir);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| path_error(dir, &e))?;
    }
    if path.exists() {
        if UnixStream::connect(&path).is_ok() {
            return Err(IpcError::PipeTaken);
        }
        // Left by an ended instance.
        let _ = std::fs::remove_file(&path);
    }
    let listener = UnixListener::bind(&path).map_err(|e| path_error(&path, &e))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| path_error(&path, &e))?;
    std::thread::Builder::new()
        .name("tangram-view".to_owned())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let _ = s.set_read_timeout(Some(IO_LIMIT));
                let _ = s.set_write_timeout(Some(IO_LIMIT));
                let reply = match read_limited(&mut s) {
                    Ok(b) if b.len() > MAX_MESSAGE => Reply::error(&IpcError::RequestTooLarge),
                    Ok(b) => match decode_request(&b) {
                        Ok(req) => handler(req),
                        Err(e) => Reply::error(&e),
                    },
                    Err(_) => continue,
                };
                let _ = s.write_all(&encode(&reply));
            }
        })
        .map_err(|e| IpcError::Thread(e.to_string()))?;
    Ok(())
}

pub(super) enum SendError {
    NoInstance,
    Failed(IpcError),
}

pub(super) fn send(state_dir: &Path, req: &Request) -> Result<Reply, SendError> {
    let path = socket_path(state_dir);
    let mut s = match UnixStream::connect(&path) {
        Ok(s) => s,
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Err(SendError::NoInstance);
        }
        Err(e) => {
            return Err(SendError::Failed(IpcError::ConnectFailedDetail(
                e.to_string(),
            )));
        }
    };
    let _ = s.set_read_timeout(Some(IO_LIMIT * 2));
    let _ = s.set_write_timeout(Some(IO_LIMIT * 2));
    let failed = |e: std::io::Error| SendError::Failed(IpcError::NoAnswerDetail(e.to_string()));
    s.write_all(&encode(req)).map_err(failed)?;
    s.shutdown(std::net::Shutdown::Write).map_err(failed)?;
    let b = read_limited(&mut s).map_err(failed)?;
    decode_reply(&b).map_err(SendError::Failed)
}
