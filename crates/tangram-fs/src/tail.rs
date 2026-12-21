//! Building blocks for a log view (`tail -f` / `tail -F`): read the end of a file, read appended data, follow a
//! growing file with truncation and rotation detection. All files are opened shared, so writers and log rotation
//! are never blocked.
//!
//! Data is returned as UTF-8 text: a line that is not valid UTF-8 but looks like text is read as Windows-1252
//! (Latin-1 logs), other invalid bytes become U+FFFD. Line positions the log view derives from the text length are
//! therefore approximate for such lines (as they were with U+FFFD; `Chunk::end` stays exact).
//! Chunks never end inside a multi-byte character (the offset stays before
//! the incomplete sequence and the rest is delivered with the next read). Files with a UTF-16 BOM (LE/BE) are
//! decoded to UTF-8 text as well; their offsets stay byte offsets in the file, always even, and chunks never end
//! inside a surrogate pair. A BOM is delivered as U+FEFF at the very start (offset 0). UTF-16 without a BOM is
//! recognized by a careful heuristic (`text::sniff_utf16`, the same as in the editor).

use crate::error::{FsError, Result};
use crate::sys::{FileId, file_id, open_shared};
use crate::types::Encoding;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

/// Text read from a file together with the byte range it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    /// The data that was read, decoded to text.
    pub text: String,
    /// Byte offset of the first byte of `text` in the file.
    pub start: u64,
    /// Byte offset after the last byte read: pass it to `read_appended` / use as follow position.
    pub end: u64,
    /// The file is UTF-16: `start`/`end` count file bytes, which are two per UTF-16 unit of `text`.
    pub wide: bool,
}

/// What `read_appended` found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Appended {
    /// New data (possibly empty text if nothing was added).
    Data(Chunk),
    /// File is shorter than the given offset: it was truncated; restart at 0.
    Truncated {
        /// Current size of the file in bytes.
        size: u64,
    },
}

/// Event of a followed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FollowEvent {
    /// New text at the end of the file (`end` is the new read position).
    Data(Chunk),
    /// File became shorter than the read position; reading restarts at 0.
    Truncated,
    /// The file was replaced (new file ID), reading restarts at 0 of the new file.
    Rotated,
    /// The file does not exist (any more); polling continues until it appears.
    Missing,
    /// Reading failed; polling continues.
    Error(FsError),
}

/// Text encoding of a followed file as far as it matters for reading chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Enc {
    Utf8,
    Utf16Le,
    Utf16Be,
}

impl Enc {
    fn wide(self) -> bool {
        self != Enc::Utf8
    }

    fn unit(self, b: [u8; 2]) -> u16 {
        if self == Enc::Utf16Be {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        }
    }

    /// Whether the (even-aligned) pair of bytes is a line feed.
    fn is_lf(self, a: u8, b: u8) -> bool {
        match self {
            Enc::Utf16Le => a == 0x0A && b == 0,
            Enc::Utf16Be => a == 0 && b == 0x0A,
            Enc::Utf8 => false,
        }
    }
}

/// Encoding of the file: from the BOM at its start, else UTF-16 by the same heuristic as the editor
/// (`text::sniff_utf16`), else UTF-8. The file position is not preserved.
fn detect(f: &mut std::fs::File) -> std::io::Result<Enc> {
    const SAMPLE: usize = 8192;
    let mut head = vec![0u8; SAMPLE];
    f.seek(SeekFrom::Start(0))?;
    let mut n = 0;
    while n < SAMPLE {
        match f.read(&mut head[n..])? {
            0 => break,
            k => n += k,
        }
    }
    let head = &head[..n];
    Ok(match head {
        [0xFF, 0xFE, ..] => Enc::Utf16Le,
        [0xFE, 0xFF, ..] => Enc::Utf16Be,
        _ => match crate::text::sniff_utf16(head) {
            Some(Encoding::Utf16LeNoBom) => Enc::Utf16Le,
            Some(Encoding::Utf16BeNoBom) => Enc::Utf16Be,
            _ => Enc::Utf8,
        },
    })
}

/// Cut `buf` so that it ends on a UTF-16 unit boundary and not between the halves of a surrogate pair.
fn complete_wide_len(buf: &[u8], enc: Enc) -> usize {
    let n = buf.len() & !1;
    if n >= 2 && (0xD800..0xDC00).contains(&enc.unit([buf[n - 2], buf[n - 1]])) {
        n - 2
    } else {
        n
    }
}

/// Decode UTF-16 bytes (even length); unpaired surrogates become U+FFFD (one per unit, so offsets stay exact).
fn decode_wide(buf: &[u8], enc: Enc) -> String {
    let units = buf.as_chunks::<2>().0.iter().map(|&c| enc.unit(c));
    char::decode_utf16(units)
        .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// Complete prefix of `buf` in encoding `enc` as (text, bytes used).
fn decode_chunk(buf: &[u8], enc: Enc) -> (String, usize) {
    if enc.wide() {
        let keep = complete_wide_len(buf, enc);
        (decode_wide(&buf[..keep], enc), keep)
    } else {
        let keep = complete_prefix_len(buf);
        (decode_narrow(&buf[..keep]), keep)
    }
}

/// UTF-8 text; a line that is not valid UTF-8 but looks like text is read as Windows-1252 (Latin-1 logs, also mixed
/// with UTF-8 lines), anything else lossily. Line by line, because a growing log has no single encoding that a
/// sample of its start could tell.
pub fn decode_narrow(buf: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(buf) {
        return s.to_owned();
    }
    let mut out = String::with_capacity(buf.len() + buf.len() / 8);
    for line in buf.split_inclusive(|&b| b == b'\n') {
        match std::str::from_utf8(line) {
            Ok(s) => out.push_str(s),
            Err(_) if crate::text::looks_like_single_byte_text(line) => {
                out.push_str(&crate::legacy::decode(Encoding::Windows1252, line));
            }
            Err(_) => out.push_str(&String::from_utf8_lossy(line)),
        }
    }
    out
}

/// Cut `buf` so that it ends on a UTF-8 character boundary (drops at most 3 trailing bytes).
fn complete_prefix_len(buf: &[u8]) -> usize {
    match std::str::from_utf8(buf) {
        Ok(_) => buf.len(),
        Err(e) if e.error_len().is_none() => e.valid_up_to(), // incomplete sequence at the end
        Err(_) => buf.len(), // invalid byte: lossy conversion handles it
    }
}

fn io_err(e: &std::io::Error, path: &Path) -> FsError {
    FsError::from_io(e, &path.to_string_lossy())
}

/// Last `max_lines` lines of the file, reading backwards in blocks (never more than `max_bytes`).
/// The result starts at a line start unless `max_bytes` was hit first.
pub fn read_tail(path: &Path, max_lines: usize, max_bytes: u64) -> Result<Chunk> {
    let mut f = open_shared(path).map_err(|e| io_err(&e, path))?;
    let mut size = f.metadata().map_err(|e| io_err(&e, path))?.len();
    let enc = detect(&mut f).map_err(|e| io_err(&e, path))?;
    let wide = enc.wide();
    let max_bytes = if wide { max_bytes & !1 } else { max_bytes };
    if wide {
        size &= !1; // an odd trailing byte is the start of an incomplete unit
    }
    const BLOCK: u64 = 8192;
    let mut start = size;
    let mut newlines = 0usize;
    let mut data: Vec<u8> = Vec::new();
    // A trailing newline terminates the last line and does not start another one.
    let mut found_start = max_lines == 0;
    while start > 0 && !found_start && size - start < max_bytes {
        let step = BLOCK.min(start).min(max_bytes - (size - start));
        let new_start = start - step;
        let mut block = vec![0u8; step as usize];
        f.seek(SeekFrom::Start(new_start))
            .and_then(|_| f.read_exact(&mut block))
            .map_err(|e| io_err(&e, path))?;
        // Count from the end of the block towards its start.
        let mut cut = None;
        let unit = if wide { 2 } else { 1 };
        let mut i = block.len();
        while i >= unit {
            i -= unit;
            let is_lf = if wide {
                enc.is_lf(block[i], block[i + 1])
            } else {
                block[i] == b'\n'
            };
            if is_lf {
                // The very last character of the file does not count.
                if new_start + i as u64 + unit as u64 == size {
                    continue;
                }
                newlines += 1;
                if newlines == max_lines {
                    cut = Some(i + unit);
                    break;
                }
            }
        }
        match cut {
            Some(c) => {
                block.drain(..c);
                start = new_start + c as u64;
                found_start = true;
            }
            None => start = new_start,
        }
        block.extend_from_slice(&data);
        data = block;
    }
    if max_lines == 0 {
        start = size;
        data.clear();
    }
    let skip = if wide {
        // The start may fall between the halves of a surrogate pair when `max_bytes` was hit.
        let low = data.len() >= 2 && (0xDC00..0xE000).contains(&enc.unit([data[0], data[1]]));
        if start > 0 && low { 2 } else { 0 }
    } else {
        // The start may cut a character when `max_bytes` was hit: skip continuation bytes.
        let skip = data
            .iter()
            .take(3)
            .take_while(|&&b| b & 0xC0 == 0x80)
            .count();
        if start == 0 { 0 } else { skip }
    };
    let (text, keep) = decode_chunk(&data[skip..], enc);
    Ok(Chunk {
        text,
        start: start + skip as u64,
        end: start + (skip + keep) as u64,
        wide,
    })
}

/// Read data appended after `offset`, at most `max_bytes`. If the file is shorter than `offset`,
/// `Truncated` is returned.
pub fn read_appended(path: &Path, offset: u64, max_bytes: u64) -> Result<Appended> {
    let mut f = open_shared(path).map_err(|e| io_err(&e, path))?;
    read_appended_from(&mut f, path, offset, max_bytes)
}

fn read_appended_from(
    f: &mut std::fs::File,
    path: &Path,
    offset: u64,
    max_bytes: u64,
) -> Result<Appended> {
    let size = f.metadata().map_err(|e| io_err(&e, path))?.len();
    if size < offset {
        return Ok(Appended::Truncated { size });
    }
    let enc = detect(f).map_err(|e| io_err(&e, path))?;
    // UTF-16 offsets are even; round an odd one down and read whole units only.
    let (offset, max_bytes) = if enc.wide() {
        (offset & !1, max_bytes & !1)
    } else {
        (offset, max_bytes)
    };
    let want = (size - offset).min(max_bytes);
    let mut buf = vec![0u8; want as usize];
    f.seek(SeekFrom::Start(offset))
        .and_then(|_| f.read_exact(&mut buf))
        .map_err(|e| io_err(&e, path))?;
    let (text, keep) = decode_chunk(&buf, enc);
    Ok(Appended::Data(Chunk {
        text,
        start: offset,
        end: offset + keep as u64,
        wide: enc.wide(),
    }))
}

/// Options for `follow`.
#[derive(Debug, Clone, Copy)]
pub struct FollowOptions {
    /// Emit the last N lines first (0: start at the current end).
    pub initial_lines: usize,
    /// Poll interval. Polling also works on network drives where change notifications do not.
    pub interval: Duration,
    /// Upper bound of one `Data` event.
    pub max_chunk: u64,
}

impl Default for FollowOptions {
    fn default() -> Self {
        Self {
            initial_lines: 200,
            interval: Duration::from_millis(250),
            max_chunk: 1 << 20,
        }
    }
}

/// Stops following when dropped.
pub struct FollowHandle {
    stop: Arc<AtomicBool>,
    /// State of another implementation (e.g. remote) that stops when dropped.
    _guard: Option<Box<dyn std::any::Any + Send + Sync>>,
}

impl std::fmt::Debug for FollowHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FollowHandle")
    }
}

impl FollowHandle {
    fn new(stop: Arc<AtomicBool>) -> Self {
        Self { stop, _guard: None }
    }

    /// For other implementations (e.g. remote) that keep their own state alive; dropping the handle drops it.
    pub fn from_guard(guard: Box<dyn std::any::Any + Send + Sync>) -> Self {
        Self {
            stop: Arc::new(AtomicBool::new(false)),
            _guard: Some(guard),
        }
    }
}

impl Drop for FollowHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Follow `path` like `tail -F`: events arrive on `tx` from a background thread until the handle is dropped
/// (or the receiver is gone). The file may not exist yet.
pub fn follow(path: &Path, opts: FollowOptions, tx: Sender<FollowEvent>) -> Result<FollowHandle> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = stop.clone();
    let path = path.to_path_buf();
    let path_for_err = path.clone();
    // Initial state is determined synchronously so that errors in the first read are visible and no data between
    // "initial chunk" and "start following" is lost.
    let mut state = FollowState {
        id: None,
        offset: 0,
    };
    if let Ok(f) = open_shared(&path) {
        state.id = file_id(&f);
        let initial = read_tail(&path, opts.initial_lines, opts.max_chunk)?;
        state.offset = initial.end;
        if tx.send(FollowEvent::Data(initial)).is_err() {
            return Ok(FollowHandle::new(stop));
        }
    } else if tx.send(FollowEvent::Missing).is_err() {
        return Ok(FollowHandle::new(stop));
    }
    std::thread::Builder::new()
        .name("tangram-fs-follow".into())
        .spawn(move || {
            let mut missing = state.id.is_none();
            while !stop_thread.load(Ordering::Relaxed) {
                std::thread::sleep(opts.interval);
                if stop_thread.load(Ordering::Relaxed) {
                    break;
                }
                for ev in state.poll(&path, opts.max_chunk, &mut missing) {
                    if tx.send(ev).is_err() {
                        return;
                    }
                }
            }
        })
        .map_err(|e| io_err(&e, &path_for_err))?;
    Ok(FollowHandle::new(stop))
}

struct FollowState {
    id: Option<FileId>,
    offset: u64,
}

impl FollowState {
    /// One polling step; returns the events to send.
    fn poll(&mut self, path: &Path, max_chunk: u64, missing: &mut bool) -> Vec<FollowEvent> {
        let mut out = Vec::new();
        let mut f = match open_shared(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if !*missing {
                    *missing = true;
                    out.push(FollowEvent::Missing);
                }
                return out;
            }
            Err(e) => {
                out.push(FollowEvent::Error(io_err(&e, path)));
                return out;
            }
        };
        let id = file_id(&f);
        if self.id.is_some() && id.is_some() && id != self.id {
            out.push(FollowEvent::Rotated);
            self.offset = 0;
        } else if *missing && self.id.is_some() {
            // Same file ID reappeared after being missing: treat as continuing.
        } else if *missing {
            // Appeared for the first time after Missing (or after rotation by rename): start from the top.
            self.offset = 0;
        }
        *missing = false;
        self.id = id;
        loop {
            match read_appended_from(&mut f, path, self.offset, max_chunk) {
                Ok(Appended::Truncated { .. }) => {
                    out.push(FollowEvent::Truncated);
                    self.offset = 0;
                }
                Ok(Appended::Data(c)) => {
                    let more = c.end > self.offset;
                    self.offset = c.end;
                    if more {
                        out.push(FollowEvent::Data(c));
                        // Chunk limit reached: read on right away.
                        if f.metadata().map(|m| m.len() > self.offset).unwrap_or(false) {
                            continue;
                        }
                    }
                    break;
                }
                Err(e) => {
                    out.push(FollowEvent::Error(e));
                    break;
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latin1_lines_of_a_log_are_read_as_windows_1252() {
        // A UTF-8 line, a Latin-1 line, a line of binary noise.
        let buf = b"ok \xC3\xA4\nfehler: Datei ge\xF6ffnet \x80\n\x01\x02\x03\xFF\n";
        let (text, keep) = decode_chunk(buf, Enc::Utf8);
        assert_eq!(keep, buf.len());
        assert_eq!(
            text,
            "ok \u{e4}\nfehler: Datei ge\u{f6}ffnet \u{20ac}\n\u{1}\u{2}\u{3}\u{FFFD}\n"
        );
        // Pure UTF-8 stays as it is; an incomplete sequence at the end waits for the next read.
        let (text, keep) = decode_chunk(b"a\xC3\xA4b\xC3", Enc::Utf8);
        assert_eq!((text.as_str(), keep), ("a\u{e4}b", 4));
    }
}
