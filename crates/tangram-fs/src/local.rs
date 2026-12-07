//! Local file system implementation.

use crate::error::{ErrorKind, FsError, Result};
#[cfg(unix)]
use crate::owner;
use crate::stream::{self, FileReader, FileWriter, WriteOptions};
use crate::sys;
use crate::tail::{self, Appended, Chunk, FollowEvent, FollowHandle, FollowOptions};
use crate::text::{self, Decoded};
use crate::types::{
    Encoding, Entry, EntryKind, FileContent, FileInfo, FsEvent, TextFormat, UnixPermissions,
};
use crate::watch::{self, WatchHandle};
use crate::{FileSystem, path};
use std::fs::{self, Metadata};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::time::SystemTime;

/// File system of this computer.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalFs;

impl LocalFs {
    pub fn new() -> Self {
        Self
    }

    /// The bytes of a file for the editor and its metadata; `TooLarge` above `max_bytes`.
    fn read_limited(&self, p: &str, max_bytes: u64) -> Result<(Vec<u8>, FileInfo)> {
        let info = self.file_info(p)?;
        if info.size > max_bytes {
            return Err(FsError::new(
                ErrorKind::TooLarge,
                p,
                format!("{} bytes > limit {max_bytes}", info.size),
            ));
        }
        let bytes = fs::read(p).map_err(|e| err(&e, p))?;
        Ok((bytes, info))
    }
}

fn err(e: &std::io::Error, p: &str) -> FsError {
    FsError::from_io(e, p)
}

/// Format `rwxr-xr-x` from permission bits.
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn mode_string(mode: u32) -> String {
    const BITS: [(u32, char); 9] = [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ];
    BITS.iter()
        .map(|&(bit, c)| if mode & bit != 0 { c } else { '-' })
        .collect()
}

#[cfg(unix)]
fn lookup_name(file: &str, id: u32) -> String {
    // /etc/passwd and /etc/group both have `name:x:id:...`
    if let Ok(content) = fs::read_to_string(file) {
        for line in content.lines() {
            let mut it = line.split(':');
            if let (Some(name), _, Some(num)) = (it.next(), it.next(), it.next())
                && num.parse::<u32>().ok() == Some(id)
            {
                return name.to_owned();
            }
        }
    }
    id.to_string()
}

#[cfg(unix)]
fn platform_flags(name: &str, md: &Metadata) -> (bool, bool, Option<UnixPermissions>) {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let mode = md.permissions().mode() & 0o777;
    let perms = UnixPermissions {
        mode,
        text: mode_string(mode),
        owner: lookup_name("/etc/passwd", md.uid()),
        group: lookup_name("/etc/group", md.gid()),
    };
    (name.starts_with('.'), mode & 0o222 == 0, Some(perms))
}

#[cfg(windows)]
fn platform_flags(_name: &str, md: &Metadata) -> (bool, bool, Option<UnixPermissions>) {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    let attrs = md.file_attributes();
    (
        attrs & (HIDDEN | SYSTEM) != 0,
        md.permissions().readonly(),
        None,
    )
}

#[cfg(not(any(unix, windows)))]
fn platform_flags(name: &str, md: &Metadata) -> (bool, bool, Option<UnixPermissions>) {
    (name.starts_with('.'), md.permissions().readonly(), None)
}

fn entry_from(p: &Path, name: String, md: &Metadata) -> Entry {
    let ft = md.file_type();
    let (kind, link_target, target_is_dir) = if ft.is_symlink() {
        let target = fs::read_link(p)
            .ok()
            .map(|t| t.to_string_lossy().into_owned());
        let is_dir = fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false);
        (EntryKind::Symlink, target, is_dir)
    } else if ft.is_dir() {
        (EntryKind::Dir, None, true)
    } else if ft.is_file() {
        (EntryKind::File, None, false)
    } else {
        (EntryKind::Other, None, false)
    };
    let (hidden, read_only, permissions) = platform_flags(&name, md);
    Entry {
        name,
        path: p.to_string_lossy().into_owned(),
        kind,
        size: if kind == EntryKind::Dir { 0 } else { md.len() },
        modified: md.modified().ok(),
        hidden,
        read_only,
        link_target,
        target_is_dir,
        permissions,
    }
}

fn info_of(md: &Metadata) -> FileInfo {
    FileInfo {
        size: md.len(),
        modified: md.modified().ok(),
        read_only: md.permissions().readonly(),
    }
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Whether `seen` (the change time read earlier, possibly by a program on another system) is the
/// file's change time `now`. Compared in steps of 100 ns: Windows keeps times in that unit, so a
/// Linux time read by the program on Windows (remote helper) comes back shortened; a real
/// change of the file within the same 100 ns does not happen.
fn same_change_time(seen: SystemTime, now: SystemTime) -> bool {
    fn ticks(t: SystemTime) -> i128 {
        match t.duration_since(SystemTime::UNIX_EPOCH) {
            Ok(d) => (d.as_nanos() / 100) as i128,
            Err(e) => -(e.duration().as_nanos().div_ceil(100) as i128),
        }
    }
    ticks(seen) == ticks(now)
}

fn temp_sibling(target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    target.with_file_name(format!(".{name}.tangram-tmp-{}-{n}", std::process::id()))
}

impl FileSystem for LocalFs {
    fn normalize(&self, input: &str, base: Option<&str>) -> Result<String> {
        let home = self.home_dir();
        path::normalize(input, base, home.as_deref())
    }

    fn home_dir(&self) -> Option<String> {
        let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        std::env::var_os(var)
            .filter(|v| !v.is_empty())
            .map(|v| v.to_string_lossy().into_owned())
    }

    fn list_dir(&self, p: &str) -> Result<Vec<Entry>> {
        let rd = fs::read_dir(p).map_err(|e| err(&e, p))?;
        let mut out = Vec::new();
        for item in rd {
            let Ok(item) = item else { continue };
            let full = item.path();
            // symlink_metadata: do not follow links; entries deleted meanwhile are skipped.
            let Ok(md) = fs::symlink_metadata(&full) else {
                continue;
            };
            let name = item.file_name().to_string_lossy().into_owned();
            out.push(entry_from(&full, name, &md));
        }
        Ok(out)
    }

    fn stat(&self, p: &str) -> Result<Entry> {
        let md = fs::symlink_metadata(p).map_err(|e| err(&e, p))?;
        let path = Path::new(p);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.to_owned());
        Ok(entry_from(path, name, &md))
    }

    fn create_dir(&self, p: &str) -> Result<()> {
        fs::create_dir(p).map_err(|e| err(&e, p))
    }

    fn create_file(&self, p: &str) -> Result<()> {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(p)
            .map(|_| ())
            .map_err(|e| err(&e, p))
    }

    fn rename(&self, from: &str, to: &str) -> Result<()> {
        // std::fs::rename replaces existing files on Windows and Unix; the UI expects a refusal instead.
        if fs::symlink_metadata(to).is_ok() {
            // Case-only rename on case-insensitive volumes refers to the same file: allow.
            let same = fs::canonicalize(from).ok() == fs::canonicalize(to).ok()
                && from != to
                && from.eq_ignore_ascii_case(to);
            if !same {
                return Err(FsError::new(ErrorKind::AlreadyExists, to, "target exists"));
            }
        }
        fs::rename(from, to).map_err(|e| err(&e, from))
    }

    fn trash(&self, p: &str) -> Result<()> {
        let md = fs::symlink_metadata(p).map_err(|e| err(&e, p))?;
        let _ = md;
        let abs = fs::canonicalize(Path::new(p).parent().unwrap_or(Path::new(".")))
            .map_err(|e| err(&e, p))?
            .join(Path::new(p).file_name().unwrap_or_default());
        sys::move_to_trash(&abs).map_err(|e| match e {
            sys::TrashError::Unsupported(m) => FsError::new(ErrorKind::Unsupported, p, m),
            sys::TrashError::Failed(m) => FsError::new(ErrorKind::Other, p, m),
        })?;
        if fs::symlink_metadata(p).is_ok() {
            return Err(FsError::new(
                ErrorKind::Other,
                p,
                "still present after trash",
            ));
        }
        Ok(())
    }

    fn remove(&self, p: &str) -> Result<()> {
        let md = fs::symlink_metadata(p).map_err(|e| err(&e, p))?;
        let r = if md.file_type().is_symlink() {
            fs::remove_file(p).or_else(|_| fs::remove_dir(p))
        } else if md.is_dir() {
            fs::remove_dir_all(p)
        } else {
            fs::remove_file(p)
        };
        r.map_err(|e| err(&e, p))
    }

    fn file_info(&self, p: &str) -> Result<FileInfo> {
        let md = fs::metadata(p).map_err(|e| err(&e, p))?;
        if md.is_dir() {
            return Err(FsError::new(ErrorKind::IsADirectory, p, ""));
        }
        Ok(info_of(&md))
    }

    fn read_file(&self, p: &str, max_bytes: u64) -> Result<FileContent> {
        let (bytes, info) = self.read_limited(p, max_bytes)?;
        Ok(match text::decode(&bytes) {
            Decoded::Text { text, format } => FileContent::Text { text, format, info },
            Decoded::Binary => FileContent::Binary { info },
        })
    }

    fn read_file_as(
        &self,
        p: &str,
        max_bytes: u64,
        encoding: Encoding,
        raw: bool,
    ) -> Result<FileContent> {
        let (bytes, info) = self.read_limited(p, max_bytes)?;
        let decoded = if raw {
            text::decode_raw(&bytes, encoding)
        } else {
            text::decode_as(&bytes, encoding)
        };
        match decoded {
            Some(Decoded::Text { text, format }) => Ok(FileContent::Text { text, format, info }),
            _ => Err(FsError::new(
                ErrorKind::NotText,
                p,
                format!("not valid {}", encoding.label()),
            )),
        }
    }

    fn read_bytes(&self, p: &str, max_bytes: u64) -> Result<Vec<u8>> {
        let info = self.file_info(p)?;
        if info.size > max_bytes {
            return Err(FsError::new(
                ErrorKind::TooLarge,
                p,
                format!("{} bytes > limit {max_bytes}", info.size),
            ));
        }
        fs::read(p).map_err(|e| err(&e, p))
    }

    fn read_range(&self, p: &str, offset: u64, max_len: u64) -> Result<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        // Windows cannot open a directory as a file; check first so the error kind is right everywhere.
        if fs::metadata(p).map_err(|e| err(&e, p))?.is_dir() {
            return Err(FsError::new(ErrorKind::IsADirectory, p, ""));
        }
        let mut f = sys::open_shared(Path::new(p)).map_err(|e| err(&e, p))?;
        f.seek(SeekFrom::Start(offset)).map_err(|e| err(&e, p))?;
        // Bounded by the caller's limit; never reserve more than one chunk up front.
        let mut out = Vec::with_capacity(usize::try_from(max_len.min(1 << 20)).unwrap_or(0));
        f.take(max_len)
            .read_to_end(&mut out)
            .map_err(|e| err(&e, p))?;
        Ok(out)
    }

    fn open_read(&self, p: &str) -> Result<Box<dyn FileReader>> {
        Ok(Box::new(stream::LocalReader::open(p)?))
    }

    fn open_write(&self, p: &str, opts: &WriteOptions) -> Result<Box<dyn FileWriter>> {
        Ok(Box::new(stream::LocalWriter::create(p, opts)?))
    }

    fn write_file(
        &self,
        p: &str,
        content: &str,
        format: TextFormat,
        expected_modified: Option<SystemTime>,
    ) -> Result<FileInfo> {
        let mut target = PathBuf::from(p);
        let existing = match fs::symlink_metadata(&target) {
            Ok(md) => {
                if md.file_type().is_symlink() {
                    // Replace the file the link points to, not the link itself.
                    target = fs::canonicalize(&target).map_err(|e| err(&e, p))?;
                    fs::metadata(&target).ok()
                } else {
                    Some(md)
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(err(&e, p)),
        };
        if let Some(md) = &existing {
            if md.is_dir() {
                return Err(FsError::new(ErrorKind::IsADirectory, p, ""));
            }
            if md.permissions().readonly() {
                return Err(FsError::new(ErrorKind::ReadOnly, p, ""));
            }
            if let (Some(expected), Ok(now)) = (expected_modified, md.modified())
                && !same_change_time(expected, now)
            {
                return Err(FsError::new(
                    ErrorKind::Conflict,
                    p,
                    "file changed since it was read",
                ));
            }
        }
        // A character the encoding cannot hold: nothing is written (never a silent `?`).
        let bytes = text::encode(content, format).map_err(|u| {
            FsError::new(
                ErrorKind::NotText,
                p,
                format!(
                    "U+{:04X} (line {}) cannot be written in {}",
                    u32::from(u.ch),
                    u.line,
                    format.encoding.label()
                ),
            )
        })?;
        // Unix: a file of someone else must keep its owner. A normal user cannot hand a new file to another
        // owner, so the old file is written into directly (not atomic, but the only way to keep the owner).
        #[cfg(unix)]
        let in_place = existing
            .as_ref()
            .is_some_and(|md| owner::owned_by_someone_else(md) && !owner::is_root());
        #[cfg(not(unix))]
        let in_place = false;
        if !in_place {
            let tmp = temp_sibling(&target);
            let write_tmp = || -> std::io::Result<bool> {
                let mut f = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&tmp)?;
                f.write_all(&bytes)?;
                f.sync_all()?;
                if let Some(md) = &existing {
                    // Keep owner/group (as root any owner; as user at most a group we belong to) ...
                    #[cfg(unix)]
                    {
                        if owner::give_owner(&f, md)? == owner::Chown::NotPermitted {
                            return Ok(false);
                        }
                        // ... and ACLs / security label, then the permission bits (chown clears setuid/setgid).
                        // All on the open descriptor: the new owner could replace the path by a symlink meanwhile.
                        owner::copy_xattrs(&target, &f);
                        f.set_permissions(md.permissions())?;
                        drop(f);
                    }
                    #[cfg(not(unix))]
                    {
                        drop(f);
                        // Keep permissions/attributes of the original.
                        fs::set_permissions(&tmp, md.permissions())?;
                    }
                } else {
                    drop(f);
                }
                fs::rename(&tmp, &target)?;
                Ok(true)
            };
            match write_tmp() {
                Ok(true) => {
                    let md = fs::metadata(&target).map_err(|e| err(&e, p))?;
                    return Ok(info_of(&md));
                }
                Ok(false) => {
                    // The owner cannot be kept with a new file: fall back to writing into the old one.
                    let _ = fs::remove_file(&tmp);
                }
                Err(e) => {
                    let _ = fs::remove_file(&tmp);
                    return Err(err(&e, p));
                }
            }
        }
        let write_in_place = || -> std::io::Result<()> {
            let mut f = fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&target)?;
            f.write_all(&bytes)?;
            f.sync_all()
        };
        write_in_place().map_err(|e| err(&e, p))?;
        let md = fs::metadata(&target).map_err(|e| err(&e, p))?;
        Ok(info_of(&md))
    }

    fn watch(&self, p: &str, tx: Sender<FsEvent>) -> Result<WatchHandle> {
        watch::watch_path(Path::new(p), tx)
    }

    fn read_tail(&self, p: &str, max_lines: usize, max_bytes: u64) -> Result<Chunk> {
        tail::read_tail(Path::new(p), max_lines, max_bytes)
    }

    fn read_appended(&self, p: &str, offset: u64, max_bytes: u64) -> Result<Appended> {
        tail::read_appended(Path::new(p), offset, max_bytes)
    }

    fn follow(
        &self,
        p: &str,
        opts: FollowOptions,
        tx: Sender<FollowEvent>,
    ) -> Result<FollowHandle> {
        tail::follow(Path::new(p), opts, tx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_times_compare_in_steps_of_100_ns() {
        use std::time::Duration;
        let t = SystemTime::UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_789);
        // Read on Windows: shortened to 100 ns.
        let short = SystemTime::UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_700);
        assert!(same_change_time(short, t));
        assert!(same_change_time(t, t));
        let later = SystemTime::UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_800);
        assert!(!same_change_time(later, t));
        assert!(!same_change_time(t + Duration::from_millis(1), t));
        let before = SystemTime::UNIX_EPOCH - Duration::new(5, 50);
        assert!(same_change_time(before, before));
        assert!(!same_change_time(before, SystemTime::UNIX_EPOCH));
    }

    #[test]
    fn mode_text() {
        assert_eq!(mode_string(0o755), "rwxr-xr-x");
        assert_eq!(mode_string(0o640), "rw-r-----");
        assert_eq!(mode_string(0), "---------");
    }
}
