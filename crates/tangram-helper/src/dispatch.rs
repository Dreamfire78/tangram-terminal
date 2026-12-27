//! The request dispatcher `handle`: maps each request to the local file system / system source.

use super::*;
use crate::serve::{Ctl, MAX_WRITE_CHUNK, MAX_WRITERS, Session};
use crate::streams::{read_stream, shell_stream};

/// Text in a single-byte encoding as binary (for `READ_FILE` of a client without `fs.encodings`, which could not
/// decode the encoding's code).
fn unicode_only(c: tangram_fs::FileContent) -> tangram_fs::FileContent {
    match c {
        tangram_fs::FileContent::Text { format, info, .. } if format.encoding.is_single_byte() => {
            tangram_fs::FileContent::Binary { info }
        }
        c => c,
    }
}

pub(crate) fn fs_err(e: FsError) -> RemoteError {
    RemoteError::Fs(e)
}

pub(crate) fn sys_err(e: tangram_sys::SysError) -> RemoteError {
    RemoteError::Sys(e)
}

pub(crate) fn handle(s: &Session, id: u64, req: Request, ctl: &Ctl) -> Response {
    let fs = &*s.fs;
    match req {
        Request::Ping => Ok(Reply::Unit),
        Request::ListDir { path } => fs.list_dir(&path).map(Reply::Entries).map_err(fs_err),
        Request::Stat { path } => fs.stat(&path).map(Reply::Entry).map_err(fs_err),
        Request::CreateDir { path } => fs.create_dir(&path).map(|()| Reply::Unit).map_err(fs_err),
        Request::CreateFile { path } => fs.create_file(&path).map(|()| Reply::Unit).map_err(fs_err),
        Request::Rename { from, to } => fs.rename(&from, &to).map(|()| Reply::Unit).map_err(fs_err),
        Request::Trash { path } => fs.trash(&path).map(|()| Reply::Unit).map_err(fs_err),
        Request::Remove { path } => fs.remove(&path).map(|()| Reply::Unit).map_err(fs_err),
        Request::FileInfo { path } => fs.file_info(&path).map(Reply::FileInfo).map_err(fs_err),
        // The request of older clients: they know no single-byte encoding, so such text stays binary for them.
        Request::ReadFile { path, max_bytes } => fs
            .read_file(&path, max_bytes)
            .map(unicode_only)
            .map(Reply::Content)
            .map_err(fs_err),
        Request::ReadText {
            path,
            max_bytes,
            encoding,
            raw,
        } => match encoding {
            None => fs.read_file(&path, max_bytes),
            Some(enc) => fs.read_file_as(&path, max_bytes, enc, raw),
        }
        .map(Reply::Content)
        .map_err(fs_err),
        Request::ReadBytes { path, max_bytes } => fs
            .read_bytes(&path, max_bytes)
            .map(Reply::Bytes)
            .map_err(fs_err),
        Request::WriteFile {
            path,
            text,
            format,
            expected_modified,
        } => fs
            .write_file(&path, &text, format, expected_modified)
            .map(Reply::FileInfo)
            .map_err(fs_err),
        Request::ReadTail {
            path,
            max_lines,
            max_bytes,
        } => fs
            .read_tail(
                &path,
                usize::try_from(max_lines).unwrap_or(usize::MAX),
                max_bytes,
            )
            .map(Reply::Chunk)
            .map_err(fs_err),
        Request::ReadAppended {
            path,
            offset,
            max_bytes,
        } => fs
            .read_appended(&path, offset, max_bytes)
            .map(Reply::Appended)
            .map_err(fs_err),
        Request::ReadRange {
            path,
            offset,
            max_len,
        } => {
            // One response must fit into the client's limit; larger ranges are a client error.
            if max_len > s.client_max as u64 {
                return Err(RemoteError::TooLarge(format!("range of {max_len} bytes")));
            }
            fs.read_range(&path, offset, max_len)
                .map(Reply::Bytes)
                .map_err(fs_err)
        }
        Request::Watch { path } => {
            let (tx, rx) = mpsc::channel();
            let handle = fs.watch(&path, tx).map_err(fs_err)?;
            forward(s, id, ctl, &rx, Item::FsEvent, handle)
        }
        Request::Follow {
            path,
            initial_lines,
            interval,
            max_chunk,
        } => {
            let opts = FollowOptions {
                initial_lines: usize::try_from(initial_lines).unwrap_or(usize::MAX),
                interval: interval.max(Duration::from_millis(10)),
                max_chunk: max_chunk.clamp(1, (s.client_max as u64 / 2).max(1)),
            };
            let (tx, rx) = mpsc::channel();
            let handle = fs.follow(&path, opts, tx).map_err(fs_err)?;
            forward(s, id, ctl, &rx, Item::Follow, handle)
        }
        Request::ReadStream {
            path,
            max_bytes,
            chunk,
            window,
        } => read_stream(s, id, ctl, &path, max_bytes, chunk, window),
        Request::ShellStream { stream, window } => shell_stream(s, id, ctl, stream, window),
        Request::ShellAck { event } => match &s.bridge {
            Some(b) => {
                (b.ack)(event);
                Ok(Reply::Unit)
            }
            None => Err(RemoteError::Unsupported("events without an ID".into())),
        },
        Request::WriteOpen { token, path, mode } => {
            if s.writers().contains_key(&token) {
                return Err(RemoteError::BadRequest(format!(
                    "write token {token} in use"
                )));
            }
            if s.writers().len() >= MAX_WRITERS {
                return Err(RemoteError::Busy);
            }
            let w: Arc<dyn FileWriter> = Arc::from(
                fs.open_write(&path, &WriteOptions { mode })
                    .map_err(fs_err)?,
            );
            let mut ws = s.writers();
            if ws.contains_key(&token) || ws.len() >= MAX_WRITERS {
                drop(ws);
                w.abort();
                return Err(RemoteError::Busy);
            }
            ws.insert(token, w);
            Ok(Reply::Unit)
        }
        Request::WriteChunk {
            token,
            offset,
            data,
        } => {
            if data.len() > MAX_WRITE_CHUNK {
                return Err(RemoteError::TooLarge(format!(
                    "piece of {} bytes",
                    data.len()
                )));
            }
            s.writer(token)?
                .write_at(offset, &data)
                .map(|()| Reply::Unit)
                .map_err(fs_err)
        }
        Request::WriteCommit {
            token,
            size,
            replace,
            modified,
        } => {
            let w = s
                .writers()
                .remove(&token)
                .ok_or_else(|| RemoteError::BadRequest(format!("unknown write token {token}")))?;
            let r = w.commit(&CommitOptions {
                size,
                replace,
                modified,
            });
            if r.is_err() {
                w.abort();
            }
            r.map(|()| Reply::Unit).map_err(fs_err)
        }
        Request::WriteAbort { token } => {
            let w = s.writers().remove(&token);
            if let Some(w) = w {
                w.abort();
            }
            Ok(Reply::Unit)
        }
        Request::Sample => s.sys.sample().map(Reply::Sample).map_err(sys_err),
        Request::Processes => s.sys.processes().map(Reply::Processes).map_err(sys_err),
        // Probes hanging mounts with a time limit; repeated requests start no second probe for them (tangram-sys).
        Request::Disks => s.sys.disks().map(Reply::Disks).map_err(sys_err),
        Request::Terminate { pid, signal } => s
            .sys
            .terminate(pid, signal)
            .map(|()| Reply::Unit)
            .map_err(sys_err),
        Request::TerminateTree { pid, signal } => s
            .sys
            .terminate_tree(pid, signal)
            .map(Reply::TreeReport)
            .map_err(sys_err),
        // Routed to the daemon before a thread is started (`start_request`).
        Request::SessionList
        | Request::SessionCreate(_)
        | Request::SessionAttach(_)
        | Request::SessionInput { .. }
        | Request::SessionResize { .. }
        | Request::SessionClose { .. }
        | Request::SessionStatus
        | Request::SessionSecret { .. }
        | Request::SessionSwitchSecret(_) => {
            Err(RemoteError::Unsupported("session request".into()))
        }
        Request::Subscribe { interval } => {
            let interval = interval.max(tangram_sys::MIN_INTERVAL);
            if !s.item(id, &Item::Started) {
                return Err(RemoteError::Cancelled);
            }
            loop {
                let sample = s.sys.sample().map_err(sys_err)?;
                if !s.item(id, &Item::Sample(sample)) || ctl.sleep(interval) {
                    return Err(RemoteError::Cancelled);
                }
            }
        }
    }
}

/// Forward events of a local stream (watch, follow) until cancelled; `guard` keeps the local stream alive.
fn forward<T, G>(
    s: &Session,
    id: u64,
    ctl: &Ctl,
    rx: &mpsc::Receiver<T>,
    wrap: fn(T) -> Item,
    guard: G,
) -> Response {
    let _guard = guard;
    if !s.item(id, &Item::Started) {
        return Err(RemoteError::Cancelled);
    }
    loop {
        if ctl.is_cancelled() {
            return Err(RemoteError::Cancelled);
        }
        match rx.recv_timeout(s.poll) {
            Ok(ev) => {
                if !s.item(id, &wrap(ev)) {
                    return Err(RemoteError::Cancelled);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            // The local stream ended by itself.
            Err(RecvTimeoutError::Disconnected) => return Ok(Reply::Done { bytes: 0 }),
        }
    }
}
