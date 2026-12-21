//! Atomic replacement of a file: write a temporary file next to the target, put it on disk, then swap it in.
//!
//! Guarantees of [`replace_file_with`]:
//!
//! - Readers see the old or the new content, never a mix or an empty file; after a failure (also a panic in the
//!   write callback) the old file is untouched and the temporary file is gone.
//! - With [`ReplaceOptions::sync`] the data is on disk before the swap (`fsync` / `FlushFileBuffers`); on Unix the
//!   folder entry is synced after the rename as well.
//! - The temporary file has an unpredictable name and is created exclusively (`O_EXCL` / `CREATE_NEW`, never
//!   through an existing file or link), so a folder other users may write to cannot redirect or pre-empt it.
//! - The access rights of the replaced file are kept on request ([`Rights`]): on Windows with `ReplaceFileW` (DACL,
//!   attributes, creation time, alternate streams), on Unix group and mode. Private files ([`ReplaceOptions::private`])
//!   end with mode 0600 on Unix, created folders with 0700.

use std::fs::{self, File, Metadata, OpenOptions};
use std::hash::{BuildHasher as _, Hasher as _, RandomState};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// What happens when the target is a symbolic link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Symlink {
    /// The link itself is replaced by the new file; the file it pointed to is not touched. Safe in folders other
    /// users may write to: a planted link cannot redirect the write to another file of the user.
    Replace,
    /// The file the link points to is replaced and the link stays a link. A dangling link is an error
    /// ([`io::ErrorKind::NotFound`]); nothing is created at the place it points to.
    Follow,
}

/// Which access rights the new file gets when it replaces an existing one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rights {
    /// The rights of the replaced file are carried over (Windows: DACL, attributes, streams via `ReplaceFileW`;
    /// Unix: group and mode). If that is not possible, nothing is replaced and the error is returned.
    Keep,
    /// Like [`Rights::Keep`], but where the file system cannot carry the rights over, the file is replaced without
    /// them: on Windows when `ReplaceFileW` is not supported there (`ERROR_INVALID_FUNCTION`, `ERROR_NOT_SUPPORTED`,
    /// e.g. some network redirectors), on Unix when the group cannot be set. Every other error (no access, file in
    /// use) is still returned and nothing is replaced.
    KeepIfPossible,
    /// The new file has the rights of a newly created file (Windows: inherited from the folder; Unix: 0600 when
    /// private, else 0666 minus the umask).
    Fresh,
}

/// How [`replace_file`] writes. The constructors cover the two usual cases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplaceOptions {
    /// Put the data on disk before the swap (and, on Unix, sync the folder entry after it).
    pub sync: bool,
    /// What happens when the target is a symbolic link.
    pub symlink: Symlink,
    /// Rights of the new file when it replaces an existing one.
    pub rights: Rights,
    /// A file only for the user who writes it: on Unix the file ends with mode 0600 (also when it replaces a file
    /// with wider rights) and folders created for it get 0700. No effect on Windows, where the profile folders
    /// protect such files.
    pub private: bool,
    /// Create missing parent folders.
    pub create_parents: bool,
    /// A fixed mode for the new file (Unix only, applied last: wins over [`ReplaceOptions::private`] and the mode of
    /// the replaced file), e.g. `0o755` for a script. No effect on Windows.
    pub mode: Option<u32>,
}

impl ReplaceOptions {
    /// Program data of the user (settings, state, known hosts, licences, logs): synced, private, parent folders
    /// created, a link at the target is replaced (not followed), rights of the old file kept where possible
    /// (on Unix the mode is 0600 regardless).
    pub const fn private() -> Self {
        Self {
            sync: true,
            symlink: Symlink::Replace,
            rights: Rights::KeepIfPossible,
            private: true,
            create_parents: true,
            mode: None,
        }
    }

    /// A file of the user's own (saving in the editor, a transfer target): synced, a link is followed, the rights of
    /// the replaced file are kept where possible, a new file gets the usual rights, no folders are created.
    pub const fn document() -> Self {
        Self {
            sync: true,
            symlink: Symlink::Follow,
            rights: Rights::KeepIfPossible,
            private: false,
            create_parents: false,
            mode: None,
        }
    }
}

impl Default for ReplaceOptions {
    /// [`ReplaceOptions::private`]: the cautious choice.
    fn default() -> Self {
        Self::private()
    }
}

/// Replaces (or creates) `target` with `data`. See [`replace_file_with`].
pub fn replace_file(target: &Path, data: &[u8], opts: ReplaceOptions) -> io::Result<PathBuf> {
    replace_file_with(target, opts, |f| f.write_all(data))
}

/// Replaces (or creates) `target` with what `write` writes into the temporary file, as described in the module
/// documentation. Returns the path of the file that was written: `target`, or the file a link points to with
/// [`Symlink::Follow`].
///
/// `write` gets the open temporary file. Besides writing it may set the owner or extended attributes on it; group
/// and mode from [`Rights`] and [`ReplaceOptions::private`] are applied afterwards. When it fails (or panics),
/// nothing is replaced and the temporary file is removed.
///
/// Errors: [`io::ErrorKind::IsADirectory`] when the target is a folder; [`io::ErrorKind::InvalidInput`] for a
/// target without file name; otherwise the error of the failing step. One rare Windows case can leave a file
/// behind: `ReplaceFileW` moved the old file to its backup name, could not move the new one into place, and neither
/// the retry nor putting the old file back works; the old content then stays in a
/// `.<name>.<random>.tangram-bak` file next to the target.
pub fn replace_file_with<F>(target: &Path, opts: ReplaceOptions, write: F) -> io::Result<PathBuf>
where
    F: FnOnce(&mut File) -> io::Result<()>,
{
    let plan = Plan::new(target, opts)?;
    let (mut tmp, mut file) = Temp::create(&plan.path, opts.private)?;
    write(&mut file)?;
    plan.finish(&mut tmp, file)
}

/// Puts a temporary file the caller has already written into place of `target`, with the same guarantees and
/// options as [`replace_file_with`] (group, mode and sync are applied to `tmp` here). For data that arrives in many
/// pieces over time, e.g. a file transfer: create the file with [`temp_sibling`] next to the target, write it, close
/// it, then commit it.
///
/// `tmp` should be in the folder of the file that gets replaced (with [`Symlink::Follow`] that is the folder of the
/// link's target): a swap across volumes fails. On failure nothing is replaced and `tmp` is removed (also when the
/// target is refused, e.g. a folder). Returns the path of the file that was written.
pub fn commit_temp(tmp: &Path, target: &Path, opts: ReplaceOptions) -> io::Result<PathBuf> {
    let mut guard = Temp {
        path: tmp.to_path_buf(),
        done: false,
    };
    let plan = Plan::new(target, opts)?;
    // Open for writing: Windows can only flush a handle with write access; no truncation.
    let file = OpenOptions::new().write(true).open(tmp)?;
    plan.finish(&mut guard, file)
}

/// An unpredictable name for a temporary file next to `target`: `.<name>.<16 random hex digits>.<tag>` (at most
/// 64 characters of the target's name). Create it with `create_new` (`O_EXCL` / `CREATE_NEW`) and try a new name
/// when it exists; see [`commit_temp`].
///
/// Errors: [`io::ErrorKind::InvalidInput`] for a target without file name.
pub fn temp_sibling(target: &Path, tag: &str) -> io::Result<PathBuf> {
    sibling(target, tag)
}

/// The resolved target of one replacement and what to keep of it.
struct Plan {
    /// The file that gets replaced (the link's target with [`Symlink::Follow`]).
    path: PathBuf,
    /// Metadata of the replaced file, when its rights are kept (Unix: group and mode are copied from it).
    #[cfg(unix)]
    existing: Option<Metadata>,
    keep: Option<Rights>,
    opts: ReplaceOptions,
}

impl Plan {
    fn new(target: &Path, opts: ReplaceOptions) -> io::Result<Self> {
        if opts.create_parents
            && let Some(parent) = target.parent()
            && !parent.as_os_str().is_empty()
        {
            create_dirs(parent, opts.private)?;
        }
        let (path, existing) = resolve(target, opts.symlink)?;
        if existing.as_ref().is_some_and(Metadata::is_dir) {
            return Err(io::Error::from(io::ErrorKind::IsADirectory));
        }
        let keep = match (&existing, opts.rights) {
            (Some(_), Rights::Keep | Rights::KeepIfPossible) => Some(opts.rights),
            _ => None,
        };
        Ok(Self {
            path,
            #[cfg(unix)]
            existing: existing.filter(|_| keep.is_some()),
            keep,
            opts,
        })
    }

    /// Rights, sync and swap of the written temporary file `file` (at `tmp`).
    fn finish(self, tmp: &mut Temp, file: File) -> io::Result<PathBuf> {
        #[cfg(unix)]
        unix::apply_rights(&file, self.existing.as_ref(), self.opts)?;
        if self.opts.sync {
            file.sync_all()?;
        }
        drop(file);
        swap(tmp, &self.path, self.keep)?;
        tmp.done = true;
        #[cfg(unix)]
        if self.opts.sync {
            unix::sync_parent(&self.path);
        }
        Ok(self.path)
    }
}

/// The file to replace and its metadata (`None`: it does not exist, or it is a link that gets replaced).
fn resolve(target: &Path, symlink: Symlink) -> io::Result<(PathBuf, Option<Metadata>)> {
    match fs::symlink_metadata(target) {
        Ok(md) if md.file_type().is_symlink() => match symlink {
            Symlink::Replace => Ok((target.to_path_buf(), None)),
            Symlink::Follow => {
                let real = fs::canonicalize(target)?;
                let md = fs::metadata(&real)?;
                Ok((real, Some(md)))
            }
        },
        Ok(md) => Ok((target.to_path_buf(), Some(md))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok((target.to_path_buf(), None)),
        Err(e) => Err(e),
    }
}

/// Creates `dir` and its missing parents for files of the program's own (settings, state, logs): on Unix the
/// folders created here get mode 0700; folders that already exist are left as they are. On Windows the same as
/// [`fs::create_dir_all`] (the folders inherit the rights of their parent).
pub fn create_private_dirs(dir: &Path) -> io::Result<()> {
    create_dirs(dir, true)
}

#[cfg(unix)]
fn create_dirs(dir: &Path, private: bool) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(if private { 0o700 } else { 0o777 })
        .create(dir)
}

#[cfg(not(unix))]
fn create_dirs(dir: &Path, _private: bool) -> io::Result<()> {
    fs::create_dir_all(dir)
}

/// The temporary file next to the target; removed on drop unless the swap succeeded.
struct Temp {
    path: PathBuf,
    /// The swap moved it into place (nothing to remove).
    done: bool,
}

impl Temp {
    const ATTEMPTS: usize = 8;

    fn create(target: &Path, private: bool) -> io::Result<(Self, File)> {
        let mut last = io::Error::from(io::ErrorKind::AlreadyExists);
        for _ in 0..Self::ATTEMPTS {
            let path = sibling(target, "tangram-tmp")?;
            let mut o = OpenOptions::new();
            o.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                o.mode(if private { 0o600 } else { 0o666 });
            }
            #[cfg(not(unix))]
            let _ = private;
            match o.open(&path) {
                Ok(file) => {
                    let tmp = Self { path, done: false };
                    return Ok((tmp, file));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = e,
                Err(e) => return Err(e),
            }
        }
        Err(last)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        if !self.done {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Longest part of the target's name used in a sibling name (keeps it below the usual 255 limit).
const NAME_CHARS: usize = 64;

/// An unpredictable name next to `target`: `.<name>.<random>.<suffix>`.
fn sibling(target: &Path, suffix: &str) -> io::Result<PathBuf> {
    let name: String = target
        .file_name()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?
        .to_string_lossy()
        .chars()
        .take(NAME_CHARS)
        .collect();
    Ok(target.with_file_name(format!(".{name}.{:016x}.{suffix}", random())))
}

/// An unpredictable number for the temporary name (std's randomly keyed hasher; no extra dependency).
fn random() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut h = RandomState::new().build_hasher();
    h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    h.write_u32(std::process::id());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    h.write_u128(nanos);
    h.finish()
}

#[cfg(not(windows))]
fn swap(tmp: &mut Temp, target: &Path, _keep: Option<Rights>) -> io::Result<()> {
    fs::rename(&tmp.path, target)
}

/// Without rights to keep a plain rename; else `ReplaceFileW`, which carries DACL, attributes, creation time and
/// streams of the replaced file over and fails instead of replacing when it cannot.
///
/// `ReplaceFileW` gets an explicit backup name: then its failures leave both files under their own names, except
/// `ERROR_UNABLE_TO_MOVE_REPLACEMENT_2` (old file already at the backup name), which is finished or rolled back
/// here. Without a backup name it would use a hidden `~RF*.TMP` file of its own and leave it behind in that case.
#[cfg(windows)]
fn swap(tmp: &mut Temp, target: &Path, keep: Option<Rights>) -> io::Result<()> {
    use windows_sys::Win32::Foundation::{
        ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED, ERROR_UNABLE_TO_MOVE_REPLACEMENT_2,
    };
    let Some(rights) = keep else {
        return windows::retry(|| fs::rename(&tmp.path, target));
    };
    let backup = sibling(target, "tangram-bak")?;
    let Err(e) = windows::retry(|| windows::replace_file_w(target, &tmp.path, &backup)) else {
        let _ = fs::remove_file(&backup);
        return Ok(());
    };
    let code = e.raw_os_error().and_then(|c| u32::try_from(c).ok());
    match code {
        Some(ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED) if rights == Rights::KeepIfPossible => {
            fs::rename(&tmp.path, target)
        }
        // The old file is at the backup name, the new one could not take its place: try once more, else put the
        // old file back (unless another writer has created the target meanwhile).
        Some(ERROR_UNABLE_TO_MOVE_REPLACEMENT_2) => {
            if fs::rename(&tmp.path, target).is_ok() {
                let _ = fs::remove_file(&backup);
                return Ok(());
            }
            if fs::symlink_metadata(target).is_err() {
                let _ = fs::rename(&backup, target);
            }
            Err(e)
        }
        // The old file vanished meanwhile: there are no rights left to keep.
        _ if fs::symlink_metadata(target).is_err_and(|m| m.kind() == io::ErrorKind::NotFound) => {
            fs::rename(&tmp.path, target)
        }
        _ => Err(e),
    }
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::path::Path;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{
        ERROR_SHARING_VIOLATION, ERROR_UNABLE_TO_MOVE_REPLACEMENT, ERROR_UNABLE_TO_REMOVE_REPLACED,
    };
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;

    /// Runs `op` again a few times (10 to 80 ms apart, at most 150 ms in all) while the target is briefly in use by
    /// another program that opened it without sharing, typically a virus scanner, an indexer or a second writer.
    /// With a backup name both `ReplaceFileW` errors listed leave the files unchanged, so trying again is safe. Every
    /// other error is returned at once.
    pub(super) fn retry(mut op: impl FnMut() -> io::Result<()>) -> io::Result<()> {
        let mut wait = Duration::from_millis(10);
        for _ in 0..4 {
            match op() {
                Err(e) if is_busy(&e) => std::thread::sleep(wait),
                r => return r,
            }
            wait *= 2;
        }
        op()
    }

    fn is_busy(e: &io::Error) -> bool {
        matches!(
            e.raw_os_error().and_then(|c| u32::try_from(c).ok()),
            Some(
                ERROR_SHARING_VIOLATION
                    | ERROR_UNABLE_TO_REMOVE_REPLACED
                    | ERROR_UNABLE_TO_MOVE_REPLACEMENT
            )
        )
    }

    /// Paths up to this many UTF-16 units are passed as they are; longer ones get the `\\?\` form. Win32 file
    /// calls without long path support accept at most `MAX_PATH` (260, including the NUL); std switches below that
    /// as well, because some calls stop at 248.
    const PLAIN_LIMIT: usize = 247;

    /// `path` as a NUL-terminated wide string a Win32 file call accepts at any length: short paths unchanged, longer
    /// ones made absolute and normalised (`GetFullPathNameW`, as std does) and given the `\\?\` (or `\\?\UNC\`)
    /// prefix, which lifts the `MAX_PATH` limit. Without it `ReplaceFileW` fails with `ERROR_PATH_NOT_FOUND` for
    /// a long path that std's own calls (which add the prefix themselves) handle.
    pub(super) fn long_wide(path: &Path) -> io::Result<Vec<u16>> {
        use std::os::windows::ffi::OsStrExt as _;
        let plain: Vec<u16> = path.as_os_str().encode_wide().collect();
        if plain.len() <= PLAIN_LIMIT || plain.starts_with(&wide_units(r"\\?\")) {
            return Ok(crate::wide::wide(path));
        }
        let abs: Vec<u16> = std::path::absolute(path)?
            .as_os_str()
            .encode_wide()
            .collect();
        let mut out =
            if abs.starts_with(&wide_units(r"\\?\")) || abs.starts_with(&wide_units(r"\\.\")) {
                abs
            } else if let Some(rest) = abs.strip_prefix(wide_units(r"\\").as_slice()) {
                let mut v = wide_units(r"\\?\UNC\");
                v.extend_from_slice(rest);
                v
            } else {
                let mut v = wide_units(r"\\?\");
                v.extend_from_slice(&abs);
                v
            };
        out.push(0);
        Ok(out)
    }

    fn wide_units(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// `ReplaceFileW(replaced, replacement, backup)` without ignoring merge errors.
    pub(super) fn replace_file_w(
        replaced: &Path,
        replacement: &Path,
        backup: &Path,
    ) -> io::Result<()> {
        let (t, r, b) = (
            long_wide(replaced)?,
            long_wide(replacement)?,
            long_wide(backup)?,
        );
        // SAFETY: all paths are NUL-terminated and live for the call; no reserved pointers.
        let ok = unsafe {
            ReplaceFileW(
                t.as_ptr(),
                r.as_ptr(),
                b.as_ptr(),
                0,
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::long_wide;
        use std::path::Path;

        fn text(w: &[u16]) -> String {
            crate::wide::from_wide(w)
        }

        #[test]
        fn short_paths_stay_as_they_are() {
            assert_eq!(
                text(&long_wide(Path::new(r"C:\a\b.txt")).unwrap_or_default()),
                r"C:\a\b.txt"
            );
            assert_eq!(
                text(&long_wide(Path::new("rel/x")).unwrap_or_default()),
                "rel/x"
            );
        }

        #[test]
        fn long_paths_get_the_verbatim_form() {
            let long = "x".repeat(300);
            let local = long_wide(Path::new(&format!(r"C:\d\.\{long}"))).unwrap_or_default();
            assert_eq!(text(&local), format!(r"\\?\C:\d\{long}"));
            assert_eq!(local.last(), Some(&0));
            let unc = long_wide(Path::new(&format!(r"\\srv\share\{long}"))).unwrap_or_default();
            assert_eq!(text(&unc), format!(r"\\?\UNC\srv\share\{long}"));
            let verbatim = format!(r"\\?\C:\{long}");
            assert_eq!(
                text(&long_wide(Path::new(&verbatim)).unwrap_or_default()),
                verbatim
            );
        }
    }
}

#[cfg(unix)]
mod unix {
    use super::{ReplaceOptions, Rights};
    use std::fs::{File, Metadata, Permissions};
    use std::io;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    use std::path::Path;

    /// Group and mode of the new file: those of the replaced file (`old`), mode 0600 when private. Set on the open
    /// descriptor, so a swapped path cannot redirect them.
    pub(super) fn apply_rights(
        f: &File,
        old: Option<&Metadata>,
        opts: ReplaceOptions,
    ) -> io::Result<()> {
        let mut mode = None;
        if let Some(old) = old {
            if f.metadata()?.gid() != old.gid()
                && let Err(e) = std::os::unix::fs::fchown(f, None, Some(old.gid()))
                && opts.rights == Rights::Keep
            {
                return Err(e);
            }
            mode = Some(old.mode() & 0o7777);
        }
        if opts.private {
            mode = Some(0o600);
        }
        if let Some(fixed) = opts.mode {
            mode = Some(fixed & 0o7777);
        }
        if let Some(mode) = mode {
            f.set_permissions(Permissions::from_mode(mode))?;
        }
        Ok(())
    }

    /// Syncs the folder entry after the rename (best effort: not every file system supports it).
    pub(super) fn sync_parent(path: &Path) {
        let dir = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        if let Ok(d) = File::open(dir) {
            let _ = d.sync_all();
        }
    }
}
