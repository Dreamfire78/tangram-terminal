//! Freedesktop.org trash (specification 1.0). Compiled on Unix only.
//!
//! An entry goes to the home trash (`$XDG_DATA_HOME/Trash`) if it lives on the same filesystem; otherwise to the
//! trash of its volume: `<topdir>/.Trash/<uid>` if the administrator prepared a sticky `.Trash` folder there,
//! else `<topdir>/.Trash-<uid>` (created with mode 0700). Nothing is ever copied across filesystems: where no
//! trash can take the entry the call fails with `Unsupported` and the caller may offer permanent deletion.
//! The `directorysizes` cache of the specification is optional and not written.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use crate::sys::TrashError;

/// The home trash folder for the given `XDG_DATA_HOME` and `HOME`.
fn home_root_from(xdg: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    let base = match xdg {
        Some(v) if !v.is_empty() && Path::new(v).is_absolute() => PathBuf::from(v),
        _ => PathBuf::from(home.filter(|h| !h.is_empty())?).join(".local/share"),
    };
    Some(base.join("Trash"))
}

fn home_root() -> Option<PathBuf> {
    home_root_from(
        std::env::var_os("XDG_DATA_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

fn euid() -> u32 {
    // SAFETY: geteuid has no arguments and cannot fail.
    unsafe { libc::geteuid() }
}

/// Percent-encode bytes for the `Path=` key (keeps `/` and unreserved characters).
pub(crate) fn percent_encode(s: &[u8]) -> String {
    let mut out = String::new();
    for &b in s {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `YYYY-MM-DDThh:mm:ss` from Unix seconds (the caller shifts them to local time, as the specification wants).
pub(crate) fn iso_datetime(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// The current local time as the specification writes it.
fn deletion_date() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let local = crate::localtime::to_local_secs(i64::try_from(secs).unwrap_or(0));
    iso_datetime(u64::try_from(local).unwrap_or(0))
}

/// Where an entry goes.
#[derive(Debug, PartialEq, Eq)]
struct Plan {
    /// The trash folder (containing `files` and `info`).
    root: PathBuf,
    /// The volume's top directory: `Path=` is relative to it. `None` for the home trash (absolute paths).
    topdir: Option<PathBuf>,
}

/// Whether the current user may create entries in `dir`.
fn writable(dir: &Path) -> bool {
    let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `c` is a NUL-terminated string that outlives the call.
    unsafe { libc::access(c.as_ptr(), libc::W_OK | libc::X_OK) == 0 }
}

/// Creates `dir` (mode 0700) when `create`, otherwise only checks that it exists and is writable or could be
/// created below its nearest existing ancestor.
fn prepare(dir: &Path, create: bool) -> Result<(), String> {
    if create {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| format!("trash not usable: {e}"))?;
        return if writable(dir) {
            Ok(())
        } else {
            Err("trash not writable".into())
        };
    }
    let mut cur = Some(dir);
    while let Some(d) = cur {
        match fs::metadata(d) {
            Ok(m) if m.is_dir() => {
                return if writable(d) {
                    Ok(())
                } else {
                    Err("trash not writable".into())
                };
            }
            Ok(_) => return Err("trash folder is not a directory".into()),
            Err(_) => cur = d.parent(),
        }
    }
    Err("no trash folder".into())
}

/// The trash of the volume whose top directory is `topdir`.
fn plan_topdir(topdir: &Path, uid: u32, create: bool) -> Result<Plan, String> {
    let shared = topdir.join(".Trash");
    // The administrator's folder is only trusted if it is a real directory (no symlink) with the sticky bit.
    let usable = fs::symlink_metadata(&shared)
        .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink() && m.mode() & 0o1000 != 0);
    if usable {
        let root = shared.join(uid.to_string());
        if prepare(&root, create).is_ok() {
            return Ok(Plan {
                root,
                topdir: Some(topdir.to_owned()),
            });
        }
    }
    let root = topdir.join(format!(".Trash-{uid}"));
    prepare(&root, create)?;
    Ok(Plan {
        root,
        topdir: Some(topdir.to_owned()),
    })
}

/// The device of `dir` or of its nearest existing ancestor.
fn device_of_existing(dir: &Path) -> Option<u64> {
    dir.ancestors()
        .find_map(|d| fs::metadata(d).ok())
        .map(|m| m.dev())
}

/// The top directory of the volume `dir` (on device `dev`) belongs to: the highest ancestor on the same device.
fn volume_top(dir: &Path, dev: u64) -> PathBuf {
    let mut top = dir;
    for parent in dir.ancestors().skip(1) {
        match fs::metadata(parent) {
            Ok(m) if m.dev() == dev => top = parent,
            _ => break,
        }
    }
    top.to_owned()
}

fn plan(path: &Path, home: Option<&Path>, uid: u32, create: bool) -> Result<Plan, String> {
    let parent = path.parent().ok_or("no parent folder")?;
    let dev = fs::metadata(parent)
        .map_err(|e| format!("cannot look at the folder: {e}"))?
        .dev();
    if let Some(home) = home
        && device_of_existing(home) == Some(dev)
        && prepare(home, create).is_ok()
    {
        return Ok(Plan {
            root: home.to_owned(),
            topdir: None,
        });
    }
    plan_topdir(&volume_top(parent, dev), uid, create)
}

/// Whether [`move_to_trash`] would find a trash for `path` (an absolute path). Looks only, creates nothing.
pub fn trash_available(path: &Path) -> bool {
    plan(path, home_root().as_deref(), euid(), false).is_ok()
}

/// Moves `path` (absolute) into `plan`'s trash.
fn trash_into(path: &Path, plan: &Plan, date: &str) -> Result<(), TrashError> {
    let unsupported = |m: String| TrashError::Unsupported(m);
    let files = plan.root.join("files");
    let info = plan.root.join("info");
    prepare(&files, true).map_err(unsupported)?;
    prepare(&info, true).map_err(unsupported)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| unsupported("no file name".into()))?;
    let recorded = match &plan.topdir {
        Some(top) => path.strip_prefix(top).unwrap_or(path),
        None => path,
    };
    let content = format!(
        "[Trash Info]\nPath={}\nDeletionDate={date}\n",
        percent_encode(recorded.as_os_str().as_bytes())
    );
    // The info file is created exclusively: it reserves the name against a second process.
    let mut candidate = name.clone();
    let mut n = 1;
    let info_path = loop {
        let p = info.join(format!("{candidate}.trashinfo"));
        if files.join(&candidate).symlink_metadata().is_err() {
            match fs::OpenOptions::new().write(true).create_new(true).open(&p) {
                Ok(mut f) => {
                    use std::io::Write;
                    f.write_all(content.as_bytes())
                        .map_err(|e| unsupported(format!("trash not usable: {e}")))?;
                    break p;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(unsupported(format!("trash not usable: {e}"))),
            }
        }
        n += 1;
        candidate = format!("{name}.{n}");
    };
    if let Err(e) = fs::rename(path, files.join(&candidate)) {
        let _ = fs::remove_file(&info_path);
        return Err(if e.kind() == std::io::ErrorKind::CrossesDevices {
            unsupported(format!("cannot move to trash (other filesystem): {e}"))
        } else {
            TrashError::Failed(format!("cannot move to trash: {e}"))
        });
    }
    Ok(())
}

/// Move `path` (absolute) into the trash of its volume. `Unsupported` means no trash can take the item (no home,
/// trash not writable, no usable trash on its volume) and nothing was changed; `Failed` means the move itself
/// failed for another reason (e.g. no permission on the parent directory), also without changes.
pub fn move_to_trash(path: &Path) -> Result<(), TrashError> {
    let plan = plan(path, home_root().as_deref(), euid(), true).map_err(TrashError::Unsupported)?;
    trash_into(path, &plan, &deletion_date())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tangram-trash-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn encoding_and_date() {
        assert_eq!(percent_encode("/a b/ä".as_bytes()), "/a%20b/%C3%A4");
        assert_eq!(iso_datetime(0), "1970-01-01T00:00:00");
        assert_eq!(iso_datetime(1_700_000_000), "2023-11-14T22:13:20");
    }

    #[test]
    fn home_trash_folder_follows_xdg_data_home() {
        let h = |x: Option<&str>, home: Option<&str>| {
            home_root_from(x.map(OsStr::new), home.map(OsStr::new))
        };
        assert_eq!(
            h(Some("/data"), Some("/home/u")),
            Some(PathBuf::from("/data/Trash"))
        );
        // Empty or relative values are ignored (specification of the base directories).
        assert_eq!(
            h(Some(""), Some("/home/u")),
            Some(PathBuf::from("/home/u/.local/share/Trash"))
        );
        assert_eq!(
            h(Some("rel"), Some("/home/u")),
            Some(PathBuf::from("/home/u/.local/share/Trash"))
        );
        assert_eq!(h(None, None), None);
    }

    #[test]
    fn moves_into_the_home_trash_with_info() {
        let dir = temp("home");
        let home = dir.join("share/Trash");
        let victim = dir.join("hello world.txt");
        fs::write(&victim, "x").unwrap();
        let p = plan(&victim, Some(&home), 1000, true).unwrap();
        assert_eq!(p.root, home);
        trash_into(&victim, &p, "2026-12-06T10:30:00").unwrap();
        assert!(!victim.exists());
        assert_eq!(
            fs::read_to_string(home.join("files/hello world.txt")).unwrap(),
            "x"
        );
        let info = fs::read_to_string(home.join("info/hello world.txt.trashinfo")).unwrap();
        assert!(info.starts_with("[Trash Info]\nPath=/"));
        assert!(info.contains("hello%20world.txt\n"));
        assert!(info.ends_with("DeletionDate=2026-12-06T10:30:00\n"));
        assert_eq!(
            fs::metadata(&home).unwrap().mode() & 0o777,
            0o700,
            "the trash folder is private"
        );
        // The same name again gets a free name; the info file belongs to it.
        fs::write(&victim, "y").unwrap();
        let p = plan(&victim, Some(&home), 1000, true).unwrap();
        trash_into(&victim, &p, "2026-12-06T10:31:00").unwrap();
        assert_eq!(
            fs::read_to_string(home.join("files/hello world.txt.2")).unwrap(),
            "y"
        );
        assert!(home.join("info/hello world.txt.2.trashinfo").is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn folders_and_dangling_links_can_be_trashed() {
        let dir = temp("kinds");
        let home = dir.join("Trash");
        let folder = dir.join("folder");
        fs::create_dir_all(folder.join("sub")).unwrap();
        fs::write(folder.join("sub/f"), "1").unwrap();
        let link = dir.join("dangling");
        std::os::unix::fs::symlink("/nonexistent/target", &link).unwrap();
        for item in [&folder, &link] {
            let p = plan(item, Some(&home), 1000, true).unwrap();
            trash_into(item, &p, "2026-12-06T00:00:00").unwrap();
            assert!(item.symlink_metadata().is_err());
        }
        assert!(home.join("files/folder/sub/f").is_file());
        assert!(home.join("files/dangling").symlink_metadata().is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn volume_trash_prefers_the_prepared_shared_folder() {
        let top = temp("topdir");
        // No `.Trash`: the per-user folder at the top.
        let p = plan_topdir(&top, 1234, true).unwrap();
        assert_eq!(p.root, top.join(".Trash-1234"));
        assert_eq!(p.topdir.as_deref(), Some(top.as_path()));
        // A `.Trash` without the sticky bit is not trusted.
        fs::create_dir(top.join(".Trash")).unwrap();
        let p = plan_topdir(&top, 1234, true).unwrap();
        assert_eq!(p.root, top.join(".Trash-1234"));
        // With the sticky bit it is used (a folder per user inside).
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(top.join(".Trash"), fs::Permissions::from_mode(0o1777)).unwrap();
        let p = plan_topdir(&top, 1234, true).unwrap();
        assert_eq!(p.root, top.join(".Trash/1234"));
        // A symlink named `.Trash` is not trusted either.
        let other = temp("topdir-link");
        std::os::unix::fs::symlink(top.join(".Trash"), other.join(".Trash")).unwrap();
        let p = plan_topdir(&other, 1234, true).unwrap();
        assert_eq!(p.root, other.join(".Trash-1234"));
        let _ = fs::remove_dir_all(&top);
        let _ = fs::remove_dir_all(&other);
    }

    #[test]
    fn volume_entries_record_paths_relative_to_the_top() {
        let top = temp("volume");
        fs::create_dir_all(top.join("docs")).unwrap();
        let victim = top.join("docs/a b.txt");
        fs::write(&victim, "x").unwrap();
        let p = plan_topdir(&top, 1234, true).unwrap();
        trash_into(&victim, &p, "2026-12-06T10:30:00").unwrap();
        let info = fs::read_to_string(top.join(".Trash-1234/info/a b.txt.trashinfo")).unwrap();
        assert!(info.contains("Path=docs/a%20b.txt\n"), "{info}");
        assert!(top.join(".Trash-1234/files/a b.txt").is_file());
        let _ = fs::remove_dir_all(&top);
    }

    #[test]
    fn availability_looks_without_creating() {
        let dir = temp("avail");
        let home = dir.join("share/Trash");
        let victim = dir.join("f");
        fs::write(&victim, "x").unwrap();
        assert!(plan(&victim, Some(&home), 1000, false).is_ok());
        assert!(!home.exists(), "checking creates nothing");
        // A missing folder has no trash.
        assert!(plan(&dir.join("gone/x"), Some(&home), 1000, false).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
