//! Files read and written in pieces (transfers): [`FileReader`] reads a whole file chunk by chunk,
//! [`FileWriter`] writes a temporary file next to the target and moves it into place only on
//! [`FileWriter::commit`]. A writer that is dropped or aborted removes its temporary file, so a cancelled or
//! failed transfer never leaves half a file under the target name.

use crate::error::{ErrorKind, FsError, Result};
#[cfg(unix)]
use crate::owner;
use crate::sys;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::SystemTime;
use tangram_base::ReplaceOptions;

/// Size of the pieces a local reader returns.
pub const CHUNK: usize = 256 * 1024;

/// Reads one file from the start to the end in pieces.
pub trait FileReader: Send {
    /// The next piece; empty at the end of the file.
    fn read_chunk(&mut self) -> Result<Vec<u8>>;
}

/// Options of a file opened with `FileSystem::open_write`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WriteOptions {
    /// Unix permission bits for a new file (the umask of the target applies). `None`: the default (`0o666` minus
    /// umask). Ignored on Windows and for a file that replaces an existing one (that keeps its permissions).
    pub mode: Option<u32>,
}

/// How [`FileWriter::commit`] finishes a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitOptions {
    /// Bytes the file must have (every piece arrived); otherwise the commit fails and the target is untouched.
    pub size: u64,
    /// Replace an existing target. `false`: fail with `AlreadyExists` if the target exists.
    pub replace: bool,
    /// Modification time to set (taken over from the source).
    pub modified: Option<SystemTime>,
}

/// A file being written: pieces go into a temporary file next to the target.
pub trait FileWriter: Send + Sync {
    /// Write `data` at byte `offset` of the temporary file. Pieces may arrive in any order.
    fn write_at(&self, offset: u64, data: &[u8]) -> Result<()>;
    /// Check the size, set the time and move the temporary file to the target (atomic where the owner of a
    /// replaced file can be kept, see `FileSystem::write_file`). After an error the target is unchanged and the
    /// writer can only be aborted.
    fn commit(&self, opts: &CommitOptions) -> Result<()>;
    /// Remove the temporary file (also done on drop if not committed). Later calls fail.
    fn abort(&self);
}

/// Tag of the temporary file of a file being written in pieces: `.<name>.<random>.tangram-part` next to the
/// target (a hidden file on Unix; hidden attribute on Windows). See [`crate::transfer::is_part_name`].
pub(crate) const PART_TAG: &str = "tangram-part";

/// Reads a local file in pieces of [`CHUNK`] bytes.
pub(crate) struct LocalReader {
    file: File,
    path: String,
}

impl LocalReader {
    pub(crate) fn open(path: &str) -> Result<Self> {
        let md = fs::metadata(path).map_err(|e| FsError::from_io(&e, path))?;
        if md.is_dir() {
            return Err(FsError::new(ErrorKind::IsADirectory, path, ""));
        }
        let file = sys::open_shared(Path::new(path)).map_err(|e| FsError::from_io(&e, path))?;
        Ok(Self {
            file,
            path: path.to_owned(),
        })
    }
}

impl FileReader for LocalReader {
    fn read_chunk(&mut self) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; CHUNK];
        let mut n = 0;
        while n < buf.len() {
            match self.file.read(&mut buf[n..]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(FsError::from_io(&e, &self.path)),
            }
        }
        buf.truncate(n);
        Ok(buf)
    }
}

struct WriterState {
    /// `None` once committed or aborted.
    file: Option<File>,
    committed: bool,
}

/// Writes a local file through a temporary sibling.
pub(crate) struct LocalWriter {
    /// The target as given (error messages).
    path: String,
    target: PathBuf,
    tmp: PathBuf,
    state: Mutex<WriterState>,
}

impl LocalWriter {
    pub(crate) fn create(path: &str, opts: &WriteOptions) -> Result<Self> {
        let target = PathBuf::from(path);
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| FsError::new(ErrorKind::InvalidPath, path, "no parent folder"))?;
        let pmd = fs::metadata(parent).map_err(|e| FsError::from_io(&e, path))?;
        if !pmd.is_dir() {
            return Err(FsError::new(ErrorKind::NotADirectory, path, ""));
        }
        let mut oo = fs::OpenOptions::new();
        oo.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            oo.mode(opts.mode.map_or(0o666, |m| m & 0o777));
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let _ = opts;
            // Hidden while it is written (the directory block lists the target folder); cleared at commit.
            oo.attributes(FILE_ATTRIBUTE_HIDDEN);
        }
        #[cfg(not(any(unix, windows)))]
        let _ = opts;
        // An unpredictable name, created exclusively: nobody can prepare a file or link under it.
        let (tmp, file) = (|| {
            let mut last = std::io::Error::from(std::io::ErrorKind::AlreadyExists);
            for _ in 0..8 {
                let tmp = tangram_base::temp_sibling(&target, PART_TAG)?;
                match oo.open(&tmp) {
                    Ok(f) => return Ok((tmp, f)),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = e,
                    Err(e) => return Err(e),
                }
            }
            Err(last)
        })()
        .map_err(|e| FsError::from_io(&e, path))?;
        Ok(Self {
            path: path.to_owned(),
            target,
            tmp,
            state: Mutex::new(WriterState {
                file: Some(file),
                committed: false,
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, WriterState> {
        tangram_base::lock(&self.state)
    }

    fn err(&self, e: &std::io::Error) -> FsError {
        FsError::from_io(e, &self.path)
    }

    fn closed(&self) -> FsError {
        FsError::new(ErrorKind::Other, &self.path, "transfer already finished")
    }

    /// Move the finished temporary file `file` to the target (see `commit`).
    fn finish(&self, file: File, opts: &CommitOptions) -> Result<()> {
        let mut target = self.target.clone();
        let existing = match fs::symlink_metadata(&target) {
            Ok(md) => {
                if !opts.replace {
                    return Err(FsError::new(
                        ErrorKind::AlreadyExists,
                        &self.path,
                        "target exists",
                    ));
                }
                if md.file_type().is_symlink() {
                    // Like saving in the editor: replace the file the link points to, not the link.
                    target = fs::canonicalize(&target).map_err(|e| self.err(&e))?;
                    Some(fs::metadata(&target).map_err(|e| self.err(&e))?)
                } else {
                    Some(md)
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(self.err(&e)),
        };
        if let Some(md) = &existing {
            if md.is_dir() {
                return Err(FsError::new(ErrorKind::IsADirectory, &self.path, ""));
            }
            if md.permissions().readonly() {
                return Err(FsError::new(ErrorKind::ReadOnly, &self.path, ""));
            }
        }
        // Unix: a replaced file keeps owner, group, ACLs and permission bits. As root the new file is
        // handed over; a normal user cannot do that and copies the content into the old file instead (not atomic,
        // but the only way to keep the owner; the same as saving in the editor).
        // Exactly as `write_file`: owner/group (as root any, as user a group we belong to), then xattrs and the
        // permission bits on the open descriptor (chown clears setuid/setgid).
        #[cfg(unix)]
        if let Some(md) = &existing {
            if owner::give_owner(&file, md).map_err(|e| self.err(&e))? == owner::Chown::NotPermitted
            {
                drop(file);
                return self.copy_into(&target, opts.modified);
            }
            owner::copy_xattrs(&target, &file);
            file.set_permissions(md.permissions())
                .map_err(|e| self.err(&e))?;
        }
        drop(file);
        #[cfg(windows)]
        clear_hidden(&self.tmp).map_err(|e| self.err(&e))?;
        // The swap keeps the access rights of a replaced file (Windows: DACL, attributes and streams via
        // `ReplaceFileW`); `target` is already resolved, a link is not followed again.
        tangram_base::commit_temp(&self.tmp, &target, ReplaceOptions::document())
            .map(|_| ())
            .map_err(|e| self.err(&e))
    }

    /// Copy the temporary file into the existing `target` (keeps its owner), then remove the temporary file.
    #[cfg(unix)]
    fn copy_into(&self, target: &Path, modified: Option<SystemTime>) -> Result<()> {
        let mut src = File::open(&self.tmp).map_err(|e| self.err(&e))?;
        let mut dst = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(target)
            .map_err(|e| self.err(&e))?;
        std::io::copy(&mut src, &mut dst).map_err(|e| self.err(&e))?;
        if let Some(t) = modified {
            let _ = dst.set_modified(t);
        }
        dst.sync_all().map_err(|e| self.err(&e))?;
        let _ = fs::remove_file(&self.tmp);
        Ok(())
    }
}

impl FileWriter for LocalWriter {
    fn write_at(&self, offset: u64, data: &[u8]) -> Result<()> {
        let mut s = self.lock();
        let Some(f) = s.file.as_mut() else {
            return Err(self.closed());
        };
        f.seek(SeekFrom::Start(offset)).map_err(|e| self.err(&e))?;
        f.write_all(data).map_err(|e| self.err(&e))
    }

    fn commit(&self, opts: &CommitOptions) -> Result<()> {
        let mut s = self.lock();
        let Some(file) = s.file.take() else {
            return Err(self.closed());
        };
        let result = (|| {
            let len = file.metadata().map_err(|e| self.err(&e))?.len();
            if len != opts.size {
                return Err(FsError::new(
                    ErrorKind::Other,
                    &self.path,
                    format!("incomplete: {len} of {} bytes", opts.size),
                ));
            }
            if let Some(t) = opts.modified {
                // Best effort: a time the file system cannot store must not fail the copy.
                let _ = file.set_modified(t);
            }
            file.sync_all().map_err(|e| self.err(&e))?;
            self.finish(file, opts)
        })();
        match result {
            Ok(()) => {
                s.committed = true;
                Ok(())
            }
            Err(e) => {
                let _ = fs::remove_file(&self.tmp);
                Err(e)
            }
        }
    }

    fn abort(&self) {
        let mut s = self.lock();
        if s.committed {
            return;
        }
        if s.file.take().is_some() {
            let _ = fs::remove_file(&self.tmp);
        }
    }
}

impl Drop for LocalWriter {
    fn drop(&mut self) {
        self.abort();
    }
}

#[cfg(windows)]
const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;

#[cfg(windows)]
fn clear_hidden(path: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_NORMAL, GetFileAttributesW, INVALID_FILE_ATTRIBUTES, SetFileAttributesW,
    };
    let wide = tangram_base::wide::wide(path);
    // SAFETY: `wide` is a NUL-terminated UTF-16 string that lives across both calls.
    unsafe {
        let attrs = GetFileAttributesW(wide.as_ptr());
        if attrs == INVALID_FILE_ATTRIBUTES {
            return Err(std::io::Error::last_os_error());
        }
        let mut new = attrs & !FILE_ATTRIBUTE_HIDDEN;
        if new == 0 {
            new = FILE_ATTRIBUTE_NORMAL;
        }
        if SetFileAttributesW(wide.as_ptr(), new) == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> tangram_testutil::TestDir {
        tangram_testutil::TestDir::new(&format!("fs-stream-{tag}"))
    }

    fn names(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(d)
            .expect("list")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    fn opts(size: u64, replace: bool) -> CommitOptions {
        CommitOptions {
            size,
            replace,
            modified: None,
        }
    }

    #[test]
    fn pieces_in_any_order_become_the_file_on_commit() {
        let d = temp_dir("order");
        let target = d.join("a.bin");
        let p = target.to_string_lossy().into_owned();
        let w = LocalWriter::create(&p, &WriteOptions::default()).expect("create");
        w.write_at(3, b"def").expect("write");
        w.write_at(0, b"abc").expect("write");
        assert!(
            !target.exists(),
            "nothing under the target name before commit"
        );
        assert_eq!(names(&d).len(), 1, "only the temporary file");
        let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
        w.commit(&CommitOptions {
            size: 6,
            replace: false,
            modified: Some(t),
        })
        .expect("commit");
        assert_eq!(fs::read(&target).expect("read"), b"abcdef");
        assert_eq!(names(&d), vec!["a.bin"]);
        let md = fs::metadata(&target).expect("md");
        assert_eq!(md.modified().expect("mtime"), t);
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            assert_eq!(md.file_attributes() & FILE_ATTRIBUTE_HIDDEN, 0);
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn dropping_or_a_short_file_leaves_nothing() {
        let d = temp_dir("abort");
        let p = d.join("b.txt").to_string_lossy().into_owned();
        let w = LocalWriter::create(&p, &WriteOptions::default()).expect("create");
        w.write_at(0, b"xy").expect("write");
        drop(w);
        assert!(names(&d).is_empty());
        let w = LocalWriter::create(&p, &WriteOptions::default()).expect("create");
        w.write_at(0, b"xy").expect("write");
        let e = w.commit(&opts(3, false)).expect_err("short");
        assert_eq!(e.kind(), ErrorKind::Other);
        assert!(names(&d).is_empty());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn an_existing_target_is_kept_unless_replace() {
        let d = temp_dir("exists");
        let target = d.join("c.txt");
        fs::write(&target, b"old").expect("seed");
        let p = target.to_string_lossy().into_owned();
        let w = LocalWriter::create(&p, &WriteOptions::default()).expect("create");
        w.write_at(0, b"new!").expect("write");
        let e = w.commit(&opts(4, false)).expect_err("exists");
        assert_eq!(e.kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&target).expect("read"), b"old");
        assert_eq!(names(&d), vec!["c.txt"]);
        let w = LocalWriter::create(&p, &WriteOptions::default()).expect("create");
        w.write_at(0, b"new!").expect("write");
        w.commit(&opts(4, true)).expect("replace");
        assert_eq!(fs::read(&target).expect("read"), b"new!");
        assert_eq!(names(&d), vec!["c.txt"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_folder_is_never_replaced_by_a_file() {
        let d = temp_dir("dir");
        let target = d.join("sub");
        fs::create_dir(&target).expect("dir");
        let p = target.to_string_lossy().into_owned();
        let w = LocalWriter::create(&p, &WriteOptions::default()).expect("create");
        let e = w.commit(&opts(0, true)).expect_err("dir");
        assert_eq!(e.kind(), ErrorKind::IsADirectory);
        assert!(target.is_dir());
        assert_eq!(names(&d), vec!["sub"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_reader_returns_the_file_in_pieces() {
        let d = temp_dir("read");
        let target = d.join("r.bin");
        let data: Vec<u8> = (0..(CHUNK * 2 + 17)).map(|i| (i % 251) as u8).collect();
        fs::write(&target, &data).expect("seed");
        let mut r = LocalReader::open(&target.to_string_lossy()).expect("open");
        let mut got = Vec::new();
        let mut pieces = 0;
        loop {
            let c = r.read_chunk().expect("chunk");
            if c.is_empty() {
                break;
            }
            assert!(c.len() <= CHUNK);
            pieces += 1;
            got.extend_from_slice(&c);
        }
        assert_eq!(pieces, 3);
        assert_eq!(got, data);
        let e = LocalReader::open(&d.to_string_lossy())
            .err()
            .expect("dir fails");
        assert_eq!(e.kind(), ErrorKind::IsADirectory);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn long_names_get_a_short_enough_temporary_name() {
        let long = "ä".repeat(120); // 240 bytes
        let t =
            tangram_base::temp_sibling(Path::new(&format!("/x/{long}")), PART_TAG).expect("name");
        let name = t.file_name().expect("name").to_string_lossy().into_owned();
        assert!(name.len() < 255, "{}", name.len());
        assert!(crate::transfer::is_part_name(&name), "{name}");
    }
}
