//! Behaviour of `replace_file` on the real file system (Windows and Unix).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::io::{self, Write as _};
use std::path::Path;
use tangram_base::{
    ReplaceOptions, Rights, Symlink, commit_temp, replace_file, replace_file_with, temp_sibling,
};

/// A temporary folder for one test (removed on drop). Not `tangram-testutil`: this crate has no workspace
/// dependencies, not even for tests.
fn dir(tag: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("tangram-test-base-{tag}-"))
        .tempdir()
        .expect("temp dir")
}

/// Names in `dir` besides `keep` (left-over temporary files).
fn others(dir: &Path, keep: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .expect("read dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .filter(|n| !keep.contains(&n.as_str()))
        .collect();
    v.sort();
    v
}

fn plain() -> ReplaceOptions {
    ReplaceOptions {
        sync: true,
        symlink: Symlink::Replace,
        rights: Rights::KeepIfPossible,
        private: false,
        create_parents: false,
        mode: None,
    }
}

#[test]
fn creates_a_new_file() {
    let d = dir("new");
    let t = d.path().join("a.toml");
    let got = replace_file(&t, b"x = 1\n", plain()).expect("replace");
    assert_eq!(got, t);
    assert_eq!(fs::read(&t).expect("read"), b"x = 1\n");
    assert!(others(d.path(), &["a.toml"]).is_empty());
}

#[test]
fn replaces_an_existing_file() {
    let d = dir("replace");
    let t = d.path().join("a.toml");
    fs::write(&t, "old content that is longer").expect("seed");
    replace_file(&t, b"new", plain()).expect("replace");
    assert_eq!(fs::read(&t).expect("read"), b"new");
    replace_file(&t, b"", plain()).expect("replace with nothing");
    assert_eq!(fs::read(&t).expect("read"), b"");
    assert!(others(d.path(), &["a.toml"]).is_empty());
}

#[test]
fn every_option_set_replaces() {
    let d = dir("options");
    let t = d.path().join("a");
    for opts in [
        ReplaceOptions::private(),
        ReplaceOptions::document(),
        ReplaceOptions::default(),
    ] {
        for rights in [Rights::Keep, Rights::KeepIfPossible, Rights::Fresh] {
            for sync in [true, false] {
                let opts = ReplaceOptions {
                    rights,
                    sync,
                    ..opts
                };
                let text = format!("{opts:?}");
                replace_file(&t, text.as_bytes(), opts).expect("replace");
                assert_eq!(fs::read_to_string(&t).expect("read"), text);
            }
        }
    }
    assert!(others(d.path(), &["a"]).is_empty());
}

#[test]
fn a_failing_write_leaves_the_old_file() {
    let d = dir("fail");
    let t = d.path().join("state.json");
    fs::write(&t, "old").expect("seed");
    let r = replace_file_with(&t, plain(), |f| {
        f.write_all(b"half of the new con")?;
        Err(io::Error::other("disk full"))
    });
    assert_eq!(r.expect_err("must fail").to_string(), "disk full");
    assert_eq!(fs::read(&t).expect("read"), b"old");
    assert!(others(d.path(), &["state.json"]).is_empty());
}

#[test]
fn a_panicking_write_leaves_the_old_file() {
    let d = dir("panic");
    let t = d.path().join("state.json");
    fs::write(&t, "old").expect("seed");
    let r = std::panic::catch_unwind(|| {
        let _ = replace_file_with(&t, plain(), |f| {
            f.write_all(b"half")?;
            panic!("writer panics");
        });
    });
    assert!(r.is_err());
    assert_eq!(fs::read(&t).expect("read"), b"old");
    assert!(others(d.path(), &["state.json"]).is_empty());
}

#[test]
fn a_folder_is_not_replaced() {
    let d = dir("folder");
    let t = d.path().join("sub");
    fs::create_dir(&t).expect("mkdir");
    fs::write(t.join("inner"), "x").expect("seed");
    let e = replace_file(&t, b"x", plain()).expect_err("must fail");
    assert_eq!(e.kind(), io::ErrorKind::IsADirectory);
    assert!(t.join("inner").is_file());
    assert!(others(d.path(), &["sub"]).is_empty());
}

#[test]
fn a_target_without_file_name_is_refused() {
    let d = dir("noname");
    let t = d.path().join("..");
    let e = replace_file(&t, b"x", plain()).expect_err("must fail");
    assert!(
        matches!(
            e.kind(),
            io::ErrorKind::InvalidInput | io::ErrorKind::IsADirectory
        ),
        "{e:?}"
    );
}

#[test]
fn parent_folders_are_created_only_on_request() {
    let d = dir("parents");
    let t = d.path().join("a").join("b").join("c.toml");
    let e = replace_file(&t, b"x", plain()).expect_err("no parents");
    assert_eq!(e.kind(), io::ErrorKind::NotFound);
    replace_file(
        &t,
        b"x",
        ReplaceOptions {
            create_parents: true,
            ..plain()
        },
    )
    .expect("with parents");
    assert_eq!(fs::read(&t).expect("read"), b"x");
}

#[test]
fn a_long_file_name_still_fits() {
    let d = dir("long");
    let name = "n".repeat(120);
    let t = d.path().join(&name);
    replace_file(&t, b"one", plain()).expect("new");
    replace_file(&t, b"two", plain()).expect("replace");
    assert_eq!(fs::read(&t).expect("read"), b"two");
    assert!(others(d.path(), &[&name]).is_empty());
}

/// A path longer than `MAX_PATH` (260): std adds the `\\?\` form itself, the Win32 calls of the swap must too.
#[test]
fn a_path_longer_than_max_path_is_replaced() {
    let d = dir("deep");
    let deep = d.path().join("d".repeat(100)).join("e".repeat(100));
    fs::create_dir_all(&deep).expect("deep dirs");
    let t = deep.join("f".repeat(60));
    assert!(t.as_os_str().len() > 260, "{}", t.display());
    for opts in [
        plain(),
        ReplaceOptions::document(),
        ReplaceOptions::private(),
    ] {
        replace_file(&t, b"one", opts).expect("new");
        replace_file(&t, b"two", opts).expect("replace");
        assert_eq!(fs::read(&t).expect("read"), b"two");
        let _ = fs::remove_file(&t);
    }
    assert!(others(&deep, &[]).is_empty());
}

#[test]
fn temp_sibling_names_are_unpredictable_and_hidden() {
    let t = Path::new("dir").join("settings.toml");
    let a = temp_sibling(&t, "tangram-part").expect("name");
    let b = temp_sibling(&t, "tangram-part").expect("name");
    assert_ne!(a, b);
    assert_eq!(a.parent(), t.parent());
    let name = a.file_name().expect("name").to_string_lossy().into_owned();
    assert!(name.starts_with(".settings.toml."), "{name}");
    assert!(name.ends_with(".tangram-part"), "{name}");
    assert!(temp_sibling(Path::new(".."), "x").is_err());
}

#[test]
fn commit_temp_puts_a_written_file_into_place() {
    let d = dir("commit");
    let t = d.path().join("data.bin");
    for (round, content) in [b"first".as_slice(), b"second"].into_iter().enumerate() {
        let tmp = temp_sibling(&t, "tangram-part").expect("name");
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .expect("tmp");
        f.write_all(content).expect("write");
        drop(f);
        let written = commit_temp(&tmp, &t, ReplaceOptions::document()).expect("commit");
        assert_eq!(written, t, "round {round}");
        assert_eq!(fs::read(&t).expect("read"), content);
        assert!(!tmp.exists());
    }
    assert!(others(d.path(), &["data.bin"]).is_empty());
}

#[test]
fn a_refused_commit_removes_the_temporary_file() {
    let d = dir("commit-refused");
    let folder = d.path().join("folder");
    fs::create_dir(&folder).expect("folder");
    let tmp = temp_sibling(&folder, "tangram-part").expect("name");
    fs::write(&tmp, "x").expect("tmp");
    let e = commit_temp(&tmp, &folder, ReplaceOptions::document()).expect_err("folder");
    assert_eq!(e.kind(), io::ErrorKind::IsADirectory);
    assert!(!tmp.exists());
    assert!(folder.is_dir());
    assert!(others(d.path(), &["folder"]).is_empty());
}

/// Concurrent writers: each replace either succeeds or fails cleanly (Windows may refuse while another swap is in
/// progress); the file always holds one complete content and no temporary file is left.
#[test]
fn parallel_writers_leave_one_complete_file() {
    let d = dir("parallel");
    let t = d.path().join("shared.toml");
    fs::write(&t, "seed").expect("seed");
    let contents: Vec<String> = (0..8)
        .map(|i| format!("writer {i} ").repeat(2000))
        .collect();
    std::thread::scope(|s| {
        for c in &contents {
            let t = t.clone();
            s.spawn(move || {
                for _ in 0..10 {
                    let _ = replace_file(&t, c.as_bytes(), plain());
                }
            });
        }
    });
    let now = fs::read_to_string(&t).expect("read");
    assert!(contents.contains(&now), "torn file of {} bytes", now.len());
    assert!(others(d.path(), &["shared.toml"]).is_empty());
}

/// Creates a symbolic link to a file; `None` where the user may not (Windows without developer mode).
fn symlink_file(target: &Path, link: &Path) -> Option<()> {
    #[cfg(unix)]
    let r = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let r = std::os::windows::fs::symlink_file(target, link);
    match r {
        Ok(()) => Some(()),
        Err(e) => {
            eprintln!("symbolic links not available here ({e}); test skipped");
            None
        }
    }
}

#[test]
fn a_link_is_replaced_not_followed_by_default() {
    let d = dir("link-replace");
    let real = d.path().join("real.txt");
    let link = d.path().join("link.txt");
    fs::write(&real, "victim").expect("seed");
    if symlink_file(&real, &link).is_none() {
        return;
    }
    let got = replace_file(&link, b"new", ReplaceOptions::private()).expect("replace");
    assert_eq!(got, link);
    assert!(
        !fs::symlink_metadata(&link)
            .expect("meta")
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read(&link).expect("read"), b"new");
    assert_eq!(fs::read(&real).expect("read"), b"victim");
    assert!(others(d.path(), &["real.txt", "link.txt"]).is_empty());
}

#[test]
fn a_followed_link_stays_a_link() {
    let d = dir("link-follow");
    let real = d.path().join("real.txt");
    let link = d.path().join("link.txt");
    fs::write(&real, "old").expect("seed");
    if symlink_file(&real, &link).is_none() {
        return;
    }
    let got = replace_file(&link, b"new", ReplaceOptions::document()).expect("replace");
    assert_eq!(
        fs::canonicalize(&got).expect("canon"),
        fs::canonicalize(&real).expect("canon")
    );
    assert!(
        fs::symlink_metadata(&link)
            .expect("meta")
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read(&real).expect("read"), b"new");
    assert!(others(d.path(), &["real.txt", "link.txt"]).is_empty());
}

#[test]
fn a_dangling_link_is_not_followed_into_a_new_file() {
    let d = dir("link-dangling");
    let missing = d.path().join("missing.txt");
    let link = d.path().join("link.txt");
    if symlink_file(&missing, &link).is_none() {
        return;
    }
    let e = replace_file(&link, b"new", ReplaceOptions::document()).expect_err("must fail");
    assert_eq!(e.kind(), io::ErrorKind::NotFound);
    assert!(!missing.exists());
    assert!(others(d.path(), &["link.txt"]).is_empty());
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    fn mode(p: &Path) -> u32 {
        fs::metadata(p).expect("meta").permissions().mode() & 0o7777
    }

    #[test]
    fn private_files_and_folders_are_for_the_user_only() {
        let d = dir("private");
        let t = d.path().join("cfg").join("state").join("scrollback.txt");
        replace_file(&t, b"secret", ReplaceOptions::private()).expect("replace");
        assert_eq!(mode(&t), 0o600);
        assert_eq!(mode(&d.path().join("cfg")), 0o700);
        assert_eq!(mode(&d.path().join("cfg").join("state")), 0o700);
    }

    #[test]
    fn private_dirs_are_created_for_the_user_only() {
        let d = dir("private-dirs");
        let existing = d.path().join("old");
        fs::create_dir(&existing).expect("old");
        fs::set_permissions(&existing, fs::Permissions::from_mode(0o755)).expect("chmod");
        tangram_base::create_private_dirs(&existing.join("a").join("b")).expect("create");
        assert_eq!(mode(&existing), 0o755);
        assert_eq!(mode(&existing.join("a")), 0o700);
        assert_eq!(mode(&existing.join("a").join("b")), 0o700);
        tangram_base::create_private_dirs(&existing.join("a")).expect("again");
    }

    #[test]
    fn a_fixed_mode_wins_over_private_and_the_old_mode() {
        let d = dir("mode");
        let t = d.path().join("cli").join("tt");
        let opts = ReplaceOptions {
            mode: Some(0o755),
            ..ReplaceOptions::private()
        };
        replace_file(&t, b"#!/bin/sh", opts).expect("new");
        assert_eq!(mode(&t), 0o755);
        assert_eq!(mode(&d.path().join("cli")), 0o700);
        fs::set_permissions(&t, fs::Permissions::from_mode(0o600)).expect("chmod");
        replace_file(&t, b"#!/bin/sh\n", opts).expect("replace");
        assert_eq!(mode(&t), 0o755);
    }

    #[test]
    fn commit_temp_applies_private_rights() {
        let d = dir("commit-private");
        let t = d.path().join("state.json");
        fs::write(&t, "old").expect("seed");
        fs::set_permissions(&t, fs::Permissions::from_mode(0o644)).expect("chmod");
        let tmp = temp_sibling(&t, "x").expect("name");
        fs::write(&tmp, "new").expect("tmp");
        commit_temp(&tmp, &t, ReplaceOptions::private()).expect("commit");
        assert_eq!(fs::read(&t).expect("read"), b"new");
        assert_eq!(mode(&t), 0o600);
    }

    #[test]
    fn private_narrows_an_existing_wider_file() {
        let d = dir("narrow");
        let t = d.path().join("settings.toml");
        fs::write(&t, "old").expect("seed");
        fs::set_permissions(&t, fs::Permissions::from_mode(0o644)).expect("chmod");
        replace_file(&t, b"new", ReplaceOptions::private()).expect("replace");
        assert_eq!(mode(&t), 0o600);
    }

    #[test]
    fn kept_rights_carry_the_mode_over() {
        let d = dir("keep");
        let t = d.path().join("doc.txt");
        fs::write(&t, "old").expect("seed");
        fs::set_permissions(&t, fs::Permissions::from_mode(0o640)).expect("chmod");
        for rights in [Rights::Keep, Rights::KeepIfPossible] {
            replace_file(
                &t,
                b"new",
                ReplaceOptions {
                    rights,
                    ..ReplaceOptions::document()
                },
            )
            .expect("replace");
            assert_eq!(mode(&t), 0o640, "{rights:?}");
        }
    }

    #[test]
    fn fresh_rights_do_not_copy_the_mode() {
        let d = dir("fresh");
        let t = d.path().join("doc.txt");
        fs::write(&t, "old").expect("seed");
        fs::set_permissions(&t, fs::Permissions::from_mode(0o751)).expect("chmod");
        replace_file(
            &t,
            b"new",
            ReplaceOptions {
                rights: Rights::Fresh,
                ..plain()
            },
        )
        .expect("replace");
        // 0666 minus the umask: never executable, whatever the umask is.
        assert_eq!(mode(&t) & 0o111, 0);
        replace_file(
            &t,
            b"new",
            ReplaceOptions {
                rights: Rights::Fresh,
                private: true,
                ..plain()
            },
        )
        .expect("private");
        assert_eq!(mode(&t), 0o600);
    }

    #[test]
    fn a_new_document_gets_the_usual_rights() {
        let d = dir("usual");
        let t = d.path().join("new.txt");
        let reference = d.path().join("reference.txt");
        fs::write(&reference, "").expect("reference");
        replace_file(&t, b"x", ReplaceOptions::document()).expect("replace");
        assert_eq!(mode(&t), mode(&reference));
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::process::Command;
    use tangram_base::wide::{from_wide_ptr, wide};
    use windows_sys::Win32::Foundation::{GENERIC_READ, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
        SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};

    /// The DACL of `p` as SDDL (`D:P(A;;FA;;;SY)...`).
    fn dacl(p: &Path) -> String {
        let w = wide(p);
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `w` is NUL-terminated; only the descriptor is requested, the other out pointers are null.
        let rc = unsafe {
            GetNamedSecurityInfoW(
                w.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut sd,
            )
        };
        assert_eq!(rc, 0, "GetNamedSecurityInfoW");
        let mut s: *mut u16 = std::ptr::null_mut();
        // SAFETY: `sd` is the descriptor returned above; `s` receives a LocalAlloc'ed string.
        let ok = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut s,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(
            ok, 0,
            "ConvertSecurityDescriptorToStringSecurityDescriptorW"
        );
        // SAFETY: `s` is a NUL-terminated string from the call above.
        let text = unsafe { from_wide_ptr(s) };
        // SAFETY: both were allocated with LocalAlloc by the calls above and are freed once.
        unsafe {
            LocalFree(s.cast());
            LocalFree(sd);
        }
        text
    }

    /// Gives `p` its own ACL: inherited entries become explicit (protected DACL) plus read access for LOCAL SERVICE
    /// (S-1-5-19, `LS` in SDDL), which no new file in a temp folder gets.
    fn own_acl(p: &Path) {
        let out = Command::new("icacls")
            .arg(p)
            .args(["/inheritance:d", "/grant", "*S-1-5-19:(R)"])
            .output()
            .expect("icacls");
        assert!(out.status.success(), "icacls failed: {out:?}");
        let sddl = dacl(p);
        assert!(sddl.starts_with("D:P"), "{sddl}");
        assert!(sddl.contains(";;;LS)"), "{sddl}");
    }

    #[test]
    fn the_acl_of_the_replaced_file_is_kept() {
        let d = dir("acl");
        let t = d.path().join("team.toml");
        fs::write(&t, "old").expect("seed");
        own_acl(&t);
        let before = dacl(&t);
        for rights in [Rights::Keep, Rights::KeepIfPossible] {
            replace_file(
                &t,
                b"new",
                ReplaceOptions {
                    rights,
                    ..ReplaceOptions::document()
                },
            )
            .expect("replace");
            assert_eq!(fs::read(&t).expect("read"), b"new");
            assert_eq!(dacl(&t), before, "{rights:?}");
        }
        assert!(others(d.path(), &["team.toml"]).is_empty());
    }

    #[test]
    fn fresh_rights_take_the_acl_of_the_folder() {
        let d = dir("acl-fresh");
        let t = d.path().join("team.toml");
        fs::write(&t, "old").expect("seed");
        own_acl(&t);
        replace_file(
            &t,
            b"new",
            ReplaceOptions {
                rights: Rights::Fresh,
                ..plain()
            },
        )
        .expect("replace");
        let after = dacl(&t);
        assert!(!after.starts_with("D:P"), "{after}");
        assert!(!after.contains(";;;LS)"), "{after}");
    }

    #[test]
    fn private_changes_nothing_on_windows() {
        let d = dir("private-win");
        let a = d.path().join("a");
        let b = d.path().join("b");
        replace_file(
            &a,
            b"x",
            ReplaceOptions {
                private: true,
                ..plain()
            },
        )
        .expect("private");
        replace_file(
            &b,
            b"x",
            ReplaceOptions {
                private: false,
                ..plain()
            },
        )
        .expect("not private");
        assert_eq!(dacl(&a), dacl(&b));
    }

    /// Another program holds the file open without sharing: nothing is replaced, nothing is left behind.
    #[test]
    fn a_locked_target_is_left_alone() {
        let d = dir("locked");
        let t = d.path().join("in-use.txt");
        fs::write(&t, "old").expect("seed");
        let held = fs::OpenOptions::new()
            .access_mode(GENERIC_READ)
            .share_mode(0)
            .open(&t)
            .expect("open exclusively");
        for rights in [Rights::Keep, Rights::KeepIfPossible, Rights::Fresh] {
            let r = replace_file(&t, b"new", ReplaceOptions { rights, ..plain() });
            assert!(r.is_err(), "{rights:?} replaced a locked file");
            assert!(others(d.path(), &["in-use.txt"]).is_empty(), "{rights:?}");
        }
        drop(held);
        assert_eq!(fs::read(&t).expect("read"), b"old");
    }

    /// A reader that allows sharing (like most programs and `std::fs::File::open`) does not block the replace.
    #[test]
    fn an_open_reader_with_sharing_does_not_block() {
        let d = dir("shared-open");
        let t = d.path().join("log.txt");
        fs::write(&t, "old").expect("seed");
        let reader = fs::File::open(&t).expect("open");
        let r = replace_file(&t, b"new", plain());
        drop(reader);
        match r {
            Ok(_) => assert_eq!(fs::read(&t).expect("read"), b"new"),
            Err(e) => {
                // Older file systems may refuse; then the old file must be intact.
                eprintln!("replace with an open reader refused: {e}");
                assert_eq!(fs::read(&t).expect("read"), b"old");
            }
        }
        assert!(others(d.path(), &["log.txt"]).is_empty());
    }

    #[test]
    fn a_read_only_file_is_not_replaced_with_kept_rights() {
        let d = dir("readonly");
        let t = d.path().join("ro.txt");
        fs::write(&t, "old").expect("seed");
        let mut p = fs::metadata(&t).expect("meta").permissions();
        p.set_readonly(true);
        fs::set_permissions(&t, p.clone()).expect("set ro");
        let r = replace_file(&t, b"new", ReplaceOptions::document());
        assert!(r.is_err());
        assert_eq!(fs::read(&t).expect("read"), b"old");
        assert!(others(d.path(), &["ro.txt"]).is_empty());
        #[allow(clippy::permissions_set_readonly_false)]
        // Windows only: clears the read-only attribute
        p.set_readonly(false);
        fs::set_permissions(&t, p).expect("clear ro");
    }
}
