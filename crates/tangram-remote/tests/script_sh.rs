//! The real probe and install scripts in a POSIX shell on this machine (Git Bash's `sh` on Windows, `/bin/sh`
//! elsewhere), in a folder under `/tmp`. The commands go through an outer `sh -c` like through a login shell.
//! Skipped (passes with a note) when no `sh` is found; `TANGRAM_TEST_SH` names one.
//!
//! What only a real target can show (noexec mounts, full disks, other owners) is in `wsl_install.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tangram_remote::exec::{self, Channel, ChannelEnd, Exit, Io, Output};
use tangram_remote::script::{self, HelperDir, InstallError, Verified, code};
use tangram_remote::sha256_hex;

fn find_sh() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("TANGRAM_TEST_SH") {
        return Some(PathBuf::from(p));
    }
    let candidates: &[&str] = if cfg!(windows) {
        &[
            r"C:\Program Files\Git\usr\bin\sh.exe",
            r"C:\Program Files\Git\bin\sh.exe",
        ]
    } else {
        &["/bin/sh"]
    };
    candidates.iter().map(PathBuf::from).find(|p| p.is_file())
}

struct ProcChannel {
    child: Mutex<Child>,
    io: Mutex<Option<Io>>,
    stderr: Arc<Mutex<String>>,
}

impl Channel for ProcChannel {
    fn take_io(&self) -> Option<Io> {
        self.io.lock().unwrap().take()
    }
    fn close(&self) {
        let _ = self.child.lock().unwrap().kill();
    }
    fn wait_exit(&self, timeout: Duration) -> Option<Exit> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(Some(s)) = self.child.lock().unwrap().try_wait() {
                return Some(match s.code() {
                    Some(c) => Exit::Code(c as u32),
                    None => Exit::Other(ChannelEnd::Signal("KILL".into())),
                });
            }
            if Instant::now() > deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn stderr(&self) -> String {
        // Give the stderr thread a moment after the end.
        std::thread::sleep(Duration::from_millis(20));
        self.stderr.lock().unwrap().clone()
    }
}

fn run(sh: &PathBuf, command: &str, input: Option<Vec<u8>>) -> Output {
    // The tools (sh, sha256sum, …) next to `sh` come first on PATH, as on a target (from PowerShell, Git
    // Bash's folders are not on PATH).
    let mut path = std::ffi::OsString::new();
    if let Some(dir) = sh.parent() {
        path.push(dir);
        path.push(if cfg!(windows) { ";" } else { ":" });
    }
    path.push(std::env::var_os("PATH").unwrap_or_default());
    let mut child = Command::new(sh)
        .env("PATH", path)
        .arg("-c")
        .arg(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let stderr = Arc::new(Mutex::new(String::new()));
    let s2 = Arc::clone(&stderr);
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        *s2.lock().unwrap() = s;
    });
    let ch: Arc<dyn Channel> = Arc::new(ProcChannel {
        child: Mutex::new(child),
        io: Mutex::new(Some((Box::new(stdout), Box::new(stdin)))),
        stderr,
    });
    exec::run(&ch, input, Duration::from_secs(60)).unwrap()
}

/// A stand-in for the helper: a script that answers `--version` like the real one and leaves a mark when run.
fn fake_helper(version: &str) -> Vec<u8> {
    format!("#!/bin/sh\ntouch \"$0.ran\"\necho \"{version}\"\n").into_bytes()
}

struct Dir {
    sh: PathBuf,
    path: String,
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = run(&self.sh, &format!("rm -rf \"{}\"", self.path), None);
    }
}

fn setup(tag: &str) -> Option<(Dir, HelperDir)> {
    let Some(sh) = find_sh() else {
        eprintln!("no sh found: skipped (set TANGRAM_TEST_SH)");
        return None;
    };
    let path = format!("/tmp/tangram-scriptsh-sh-{tag}-{}", std::process::id());
    let d = Dir { sh, path };
    let _ = run(&d.sh, &format!("rm -rf \"{}\"", d.path), None);
    let hd = HelperDir::absolute(&d.path).unwrap();
    Some((d, hd))
}

fn exists(d: &Dir, rel: &str) -> bool {
    let out = run(
        &d.sh,
        &format!("test -e \"{}/{rel}\" && echo yes", d.path),
        None,
    );
    String::from_utf8_lossy(&out.stdout).contains("yes")
}

#[test]
fn probe_install_and_probe_again() {
    let Some((d, hd)) = setup("ok") else {
        return;
    };
    let p = script::parse_probe(&run(&d.sh, &script::probe_command(&hd), None).stdout).unwrap();
    assert!(!p.os.is_empty() && !p.arch.is_empty(), "{p:?}");
    assert_eq!(p.installed, None);

    let bin = fake_helper(&script::version_line());
    let sha = sha256_hex(&bin);
    let out = run(
        &d.sh,
        &script::install_command(&hd, &sha, bin.len() as u64, 1),
        Some(bin.clone()),
    );
    assert_eq!(script::parse_install(&out), Ok(Verified::Sha256), "{out:?}");
    assert!(exists(&d, "bin/tangram-helper"));
    assert!(
        !exists(&d, "bin/.tangram-helper.1.tmp"),
        "temporary file renamed"
    );

    let p = script::parse_probe(&run(&d.sh, &script::probe_command(&hd), None).stdout).unwrap();
    let i = p.installed.unwrap();
    assert_eq!(i.size, Some(bin.len() as u64));
    assert_eq!(i.sha256.as_deref(), Some(sha.as_str()));
    assert_eq!(i.mark.as_deref(), Some(sha.as_str()));
    assert!(i.executable);
    assert!(i.matches(&sha, bin.len() as u64));

    // Installing again over it (update) works too.
    let bin2 = [bin.clone(), b"# v2\n".to_vec()].concat();
    let out = run(
        &d.sh,
        &script::install_command(&hd, &sha256_hex(&bin2), bin2.len() as u64, 2),
        Some(bin2.clone()),
    );
    assert_eq!(script::parse_install(&out), Ok(Verified::Sha256), "{out:?}");
    let p = script::parse_probe(&run(&d.sh, &script::probe_command(&hd), None).stdout).unwrap();
    assert!(
        p.installed
            .unwrap()
            .matches(&sha256_hex(&bin2), bin2.len() as u64)
    );
}

fn stage(out: &Output) -> u32 {
    match script::parse_install(out) {
        Err(InstallError::Stage { code, .. }) => code,
        other => panic!("{other:?} {out:?}"),
    }
}

#[test]
fn a_wrong_checksum_is_never_run() {
    let Some((d, hd)) = setup("sha") else {
        return;
    };
    let bin = fake_helper(&script::version_line());
    let wrong = sha256_hex(b"something else");
    let out = run(
        &d.sh,
        &script::install_command(&hd, &wrong, bin.len() as u64, 3),
        Some(bin),
    );
    assert_eq!(stage(&out), code::CHECKSUM);
    assert!(!exists(&d, "bin/tangram-helper"));
    assert!(
        !exists(&d, "bin/.tangram-helper.3.tmp"),
        "temporary file deleted"
    );
    assert!(
        !exists(&d, "bin/.tangram-helper.3.tmp.ran"),
        "never executed"
    );
}

#[test]
fn incomplete_upload_and_wrong_program_are_refused() {
    let Some((d, hd)) = setup("size") else {
        return;
    };
    let bin = fake_helper(&script::version_line());
    // Fewer bytes arrive than announced.
    let out = run(
        &d.sh,
        &script::install_command(&hd, &sha256_hex(&bin), bin.len() as u64 + 5, 4),
        Some(bin),
    );
    assert_eq!(stage(&out), code::SIZE);
    assert!(!exists(&d, "bin/tangram-helper"));

    // The right bytes of a program that answers with another version.
    let other = fake_helper("tangram-helper 9.9.9 protocol 7..=7");
    let out = run(
        &d.sh,
        &script::install_command(&hd, &sha256_hex(&other), other.len() as u64, 5),
        Some(other),
    );
    assert_eq!(stage(&out), code::VERSION);
    assert!(!exists(&d, "bin/tangram-helper"));
    assert!(!exists(&d, "bin/.tangram-helper.5.tmp"));
}

#[test]
fn folder_rights_are_set_to_owner_only() {
    let Some((d, hd)) = setup("mode") else {
        return;
    };
    let bin = fake_helper(&script::version_line());
    let out = run(
        &d.sh,
        &script::install_command(&hd, &sha256_hex(&bin), bin.len() as u64, 6),
        Some(bin),
    );
    assert_eq!(script::parse_install(&out), Ok(Verified::Sha256), "{out:?}");
    if cfg!(windows) {
        // Git Bash maps rights only partly; the real modes are checked in WSL (wsl_install.rs).
        return;
    }
    let out = run(
        &d.sh,
        &format!(
            "stat -c %a \"{0}\" \"{0}/bin\" \"{0}/bin/tangram-helper\"",
            d.path
        ),
        None,
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "700\n700\n700\n");
}

/// Target user names of "run as" arrive byte for byte: the word of `run_as::user_word` in the script's
/// `sh -c '…'` under an outer `sh -c` (the login shell), read back as `"$t"` like `sudo -u "$t"` / `su "$t"`.
#[test]
fn run_as_user_names_arrive_unchanged_through_two_shells() {
    let Some(sh) = find_sh() else {
        eprintln!("no sh found: skipped (set TANGRAM_TEST_SH)");
        return;
    };
    let names = [
        "root",
        "www-data",
        "Admin",
        "first.last@corp.example.com",
        r"CORP\Admin",
        "_svc.x-1",
    ];
    for name in names {
        let word = tangram_remote::run_as::user_word(name).unwrap();
        let cmd = format!("sh -c 'LC_ALL=C; t={word}; printf \"[%s]\" \"$t\"'");
        let out = run(&sh, &cmd, None);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            format!("[{name}]"),
            "{cmd}"
        );
    }
}

/// One line of `/proc/net/unix` as the kernel writes it (`%pK: %08X %08X %08X %04X %02X %5lu`, one space, path).
fn unix_line(path: &str) -> String {
    format!("0000000000000000: 00000002 00000000 00010000 0001 01 12345 {path}\n")
}

#[test]
fn only_this_users_bound_daemon_sockets_count() {
    // SB-03: a socket of another user whose path merely contains ours must not count as a daemon of this user.
    let Some((d, hd)) = setup("daemons") else {
        return;
    };
    let home = format!("{}/home", d.path);
    let run_dir = format!("{home}/.tangram/run/h");
    let ours = format!("{run_dir}/sessions-v1.sock");
    let stale = format!("{run_dir}/sessions-v5.sock");
    let table = format!("{}/unix", d.path);
    let mut lines = String::from("Num       RefCount Protocol Flags    Type St Inode Path\n");
    lines += &unix_line(&ours);
    // Not ours: elsewhere, but the path contains ours (prefix, after a space, after a leading space).
    lines += &unix_line(&format!("/tmp/x{run_dir}/sessions-v99.sock"));
    lines += &unix_line(&format!("/tmp/a {run_dir}/sessions-v98.sock"));
    lines += &unix_line(&format!(" {run_dir}/sessions-v97.sock"));
    lines += &unix_line(&format!("{run_dir}/sessions-v96.sock.x"));
    // A generation whose file is ours but which nobody listens on (left behind) does not count either.
    let out = run(
        &d.sh,
        &format!(
            "mkdir -p \"{run_dir}\" && : > \"{ours}\" && : > \"{stale}\" && cat > \"{table}\""
        ),
        Some(lines.into_bytes()),
    );
    assert_eq!(out.exit, Some(Exit::Code(0)), "{out:?}");
    let probe = script::probe_command_with_unix_table(&hd, &table);
    let out = run(&d.sh, &format!("HOME=\"{home}\" {probe}"), None);
    let p = script::parse_probe(&out.stdout).unwrap();
    assert_eq!(p.daemons, vec![1], "{out:?}");
}

#[test]
fn without_proc_the_files_go_and_the_result_says_so() {
    let Some((d, _)) = setup("no-proc") else {
        return;
    };
    let dir = format!("{}/h", d.path);
    let hd = HelperDir::absolute(&dir).unwrap();
    let out = run(&d.sh, &format!("mkdir -p \"{dir}/bin\""), None);
    assert_eq!(out.exit, Some(Exit::Code(0)), "{out:?}");
    let cmd = script::remove_command_with_proc(&hd, &[1], &format!("{}/none", d.path));
    let out = run(&d.sh, &cmd, None);
    let e = script::parse_remove(&out, "h", &dir).unwrap_err();
    assert_eq!(
        e.kind,
        tangram_remote::RemoveKind::Unchecked { dir: dir.clone() },
        "{out:?}"
    );
    let out = run(&d.sh, &format!("test -e \"{dir}\" || echo gone"), None);
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "gone");
}
