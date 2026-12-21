//! Credit-controlled streams: `tt view` output, file reads in pieces.

use super::*;
use crate::dispatch::fs_err;
use crate::serve::{Ctl, Session};

/// An output stream of `tt view` the client takes: one chunk per credit (initially `window`); `CANCEL` closes the
/// `tt` connection (its command ends).
pub(crate) fn shell_stream(s: &Session, id: u64, ctl: &Ctl, stream: u64, window: u32) -> Response {
    let Some(mut conn) = s.streams.take(stream) else {
        return Err(RemoteError::BadRequest(format!("unknown stream {stream}")));
    };
    struct Running<'a>(&'a tt::stream::Streams);
    impl Drop for Running<'_> {
        fn drop(&mut self) {
            self.0.done();
        }
    }
    let _running = Running(&s.streams);
    ctl.add_credit(window.max(1));
    if !s.item(id, &Item::Started) {
        conn.close();
        return Err(RemoteError::Cancelled);
    }
    tt::stream::pump(
        &mut *conn,
        &|| ctl.is_cancelled(),
        &|| ctl.take_credit(),
        &|channel, bytes| s.item(id, &Item::ShellData { channel, bytes }),
    )
    .map(Reply::ShellEnd)
    .map_err(|_| RemoteError::Cancelled)
}

/// Raw bytes in chunks; one chunk per credit (initially `window`).
pub(crate) fn read_stream(
    s: &Session,
    id: u64,
    ctl: &Ctl,
    path: &str,
    max_bytes: u64,
    chunk: u64,
    window: u32,
) -> Response {
    let info = s.fs.file_info(path).map_err(fs_err)?;
    if info.size > max_bytes {
        return Err(fs_err(FsError::new(
            ErrorKind::TooLarge,
            path,
            format!("{} bytes > limit {max_bytes}", info.size),
        )));
    }
    // Chunks stay well below the frame and message limits.
    let chunk = chunk.clamp(1, (MAX_FRAME as u64).min(s.client_max as u64 / 2).max(1));
    ctl.add_credit(window.max(1));
    if !s.item(id, &Item::Started) {
        return Err(RemoteError::Cancelled);
    }
    // Open the file once for the whole stream; only a filesystem without sequential reads falls back to
    // one `read_range` (open + seek) per chunk.
    let mut source = ChunkSource::new(s, path, chunk)?;
    let mut offset = 0u64;
    loop {
        if !ctl.take_credit() {
            return Err(RemoteError::Cancelled);
        }
        let data = source.next(offset)?;
        let n = data.len() as u64;
        if n == 0 {
            return Ok(Reply::Done { bytes: offset });
        }
        offset += n;
        if offset > max_bytes {
            return Err(fs_err(FsError::new(
                ErrorKind::TooLarge,
                path,
                format!("file grew beyond limit {max_bytes}"),
            )));
        }
        if !s.item(id, &Item::Bytes(data)) {
            return Err(RemoteError::Cancelled);
        }
        if n < chunk {
            return Ok(Reply::Done { bytes: offset });
        }
    }
}

/// Delivers a file in pieces of exactly `chunk` bytes (the last one may be shorter; empty means the end).
struct ChunkSource<'a> {
    fs: &'a dyn FileSystem,
    path: &'a str,
    chunk: usize,
    /// `None`: no sequential reader, use `read_range`.
    reader: Option<Box<dyn tangram_fs::FileReader>>,
    pending: Vec<u8>,
    eof: bool,
}

impl<'a> ChunkSource<'a> {
    fn new(s: &'a Session, path: &'a str, chunk: u64) -> Result<Self, RemoteError> {
        let reader = match s.fs.open_read(path) {
            Ok(r) => Some(r),
            Err(e) if e.kind() == ErrorKind::Unsupported => None,
            Err(e) => return Err(fs_err(e)),
        };
        Ok(Self {
            fs: s.fs.as_ref(),
            path,
            chunk: usize::try_from(chunk).unwrap_or(usize::MAX).max(1),
            reader,
            pending: Vec::new(),
            eof: false,
        })
    }

    fn next(&mut self, offset: u64) -> Result<Vec<u8>, RemoteError> {
        let Some(reader) = self.reader.as_mut() else {
            return self
                .fs
                .read_range(self.path, offset, self.chunk as u64)
                .map_err(fs_err);
        };
        while self.pending.len() < self.chunk && !self.eof {
            let piece = reader.read_chunk().map_err(fs_err)?;
            if piece.is_empty() {
                self.eof = true;
            } else if self.pending.is_empty() {
                self.pending = piece;
            } else {
                self.pending.extend_from_slice(&piece);
            }
        }
        if self.pending.len() <= self.chunk {
            return Ok(std::mem::take(&mut self.pending));
        }
        let rest = self.pending.split_off(self.chunk);
        Ok(std::mem::replace(&mut self.pending, rest))
    }
}
