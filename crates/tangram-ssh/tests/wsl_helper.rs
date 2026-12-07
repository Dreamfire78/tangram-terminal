//! The Linux helper end to end: the static musl build from `scripts/build-helper.ps1` is uploaded
//! over SSH to the test user of the `sshd` in WSL, started over an exec channel and used through
//! `RemoteFs` (POSIX paths) and `RemoteSystem`. Everything it creates is removed again.
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1 -Target x86_64-unknown-linux-musl
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-ssh --test wsl_helper -- --ignored --test-threads=1
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Stop
//! `TANGRAM_HELPER_LINUX` overrides the helper binary (default `target/helper/x86_64-unknown-linux-musl/`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::{is_settled, manager, temp_dir, wait_state};
use russh::keys::PublicKey;
use tangram_fs::{ChangeKind, EntryKind, ErrorKind, FileContent, FileSystem, FsEvent, TextFormat};
use tangram_proto::{
    ClientOptions, Connection, PathStyle, RemoteFs, RemoteSystem, TransportControl, TransportExit,
};
use tangram_ssh::known_hosts;
use tangram_ssh::*;
use tangram_sys::SystemSource;

const HOME: &str = "/home/tangramtest";

fn test_dir() -> PathBuf {
    std::env::var_os("TANGRAM_SSHD_TEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("tangram-sshd-test"))
}

fn port() -> u16 {
    let p = std::fs::read_to_string(test_dir().join("port.txt"))
        .expect("test sshd not set up: run scripts\\test-sshd-wsl.ps1 -Action Start");
    p.trim().parse().unwrap()
}

fn trust_all(dir: &Path) {
    let lookup = known_hosts::lookup_name("127.0.0.1", port());
    for t in ["ed25519", "ecdsa", "rsa"] {
        let text = std::fs::read_to_string(test_dir().join(format!("host_{t}.pub"))).unwrap();
        let key = PublicKey::from_openssh(text.trim()).unwrap();
        known_hosts::append(&dir.join("known_hosts"), &lookup, &key, false).unwrap();
    }
}

/// A connected manager (key login, private known_hosts, no agent, no default keys).
fn connect(tag: &str) -> (SshManager, ConnectionKey) {
    let dir = temp_dir(tag);
    trust_all(&dir);
    let mut p = common::params(port(), &dir);
    p.alias = "wsl-sshd".into();
    p.user = "tangramtest".into();
    p.preferred_auth = vec![AuthMethod::PublicKey];
    p.identity_files = vec![test_dir().join("id_ed25519")];
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    (m, key)
}

/// The helper's transport control on an exec channel (what the M5 glue will do).
struct ExecCtl<'a>(&'a ExecHandle);

impl TransportControl for ExecCtl<'_> {
    fn shutdown(&self) {
        self.0.close();
    }
    fn exit(&self, wait: Duration) -> Option<TransportExit> {
        let code = match self.0.wait_exit(wait)? {
            ShellExit::Code(c) => Some(c),
            _ => None,
        };
        Some(TransportExit {
            code,
            stderr: self.0.stderr().text(),
        })
    }
}

/// Runs `cmd` with `input` on stdin; returns exit code and stdout. Input and output go one after the other
/// (the WSL relay stalls when both directions are busy at once).
fn run(m: &SshManager, key: &ConnectionKey, cmd: &str, input: &[u8]) -> (Option<u32>, String) {
    let ex = m.open_exec(key, ExecOptions::new(cmd));
    let (mut r, mut w) = ex.take_io().unwrap();
    for chunk in input.chunks(64 * 1024) {
        w.write_all(chunk).unwrap();
    }
    drop(w);
    let mut out = Vec::new();
    r.read_to_end(&mut out).unwrap();
    let code = match ex.wait_exit(Duration::from_secs(20)) {
        Some(ShellExit::Code(c)) => Some(c),
        _ => None,
    };
    (code, String::from_utf8_lossy(&out).into_owned())
}

/// Removes the test directories on the target, also when an assertion fails.
struct Cleanup<'a> {
    m: &'a SshManager,
    key: &'a ConnectionKey,
    dirs: Vec<String>,
    /// The trash folder of the tmpfs volume (removed when empty).
    vol_trash: String,
}

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        // The home trash folders stay only if they hold something else (`rmdir` removes empty ones).
        let trash = format!("{HOME}/.local/share/Trash");
        let vt = &self.vol_trash;
        let (code, _) = run(
            self.m,
            self.key,
            &format!(
                "chmod -R u+w {0} 2>/dev/null; rm -rf {0} && {{ rmdir {trash}/files {trash}/info {trash} \
                 {vt}/files {vt}/info {vt} 2>/dev/null; true; }}",
                self.dirs.join(" ")
            ),
            b"",
        );
        if code != Some(0) {
            eprintln!("cleanup of {:?} failed: {code:?}", self.dirs);
        }
    }
}

fn helper_binary() -> (PathBuf, String) {
    let path = std::env::var_os("TANGRAM_HELPER_LINUX")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/helper/x86_64-unknown-linux-musl/tangram-helper")
        });
    assert!(
        path.is_file(),
        "{} missing: run scripts\\build-helper.ps1 -Target x86_64-unknown-linux-musl",
        path.display()
    );
    let sum_file = path.with_file_name("tangram-helper.sha256");
    let sum = std::fs::read_to_string(&sum_file)
        .unwrap_or_else(|e| panic!("{}: {e}", sum_file.display()));
    let sum = sum.split_whitespace().next().unwrap().to_string();
    (path, sum)
}

fn wait_event(rx: &mpsc::Receiver<FsEvent>, f: impl Fn(&FsEvent) -> bool) -> Option<FsEvent> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(e) if f(&e) => return Some(e),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    None
}

#[test]
#[ignore = "needs scripts/build-helper.ps1 and scripts/test-sshd-wsl.ps1 -Action Start"]
fn linux_helper_serves_files_and_system_data() {
    let (bin_path, sha256) = helper_binary();
    let bin = std::fs::read(&bin_path).unwrap();
    let (m, key) = connect("wsl-helper");
    let tag = format!("tangram-helper-{}", std::process::id());
    let bin_dir = format!("{HOME}/.{tag}");
    let tmp = format!("/tmp/{tag}");
    let shm = format!("/dev/shm/{tag}");
    let trash_name = format!("{tag}-trash.txt");
    // tmpfs is its own volume: its trash is `/dev/shm/.Trash-<uid>` (freedesktop volume trash).
    let (code, uid) = run(&m, &key, "id -u", b"");
    assert_eq!(code, Some(0));
    let vol_trash = format!("/dev/shm/.Trash-{}", uid.trim());
    let vol_name = format!("{tag}-keep.txt");
    let _cleanup = Cleanup {
        m: &m,
        key: &key,
        dirs: vec![
            bin_dir.clone(),
            tmp.clone(),
            shm.clone(),
            format!("{HOME}/.local/share/Trash/files/{trash_name}"),
            format!("{HOME}/.local/share/Trash/info/{trash_name}.trashinfo"),
            format!("{vol_trash}/files/{vol_name}"),
            format!("{vol_trash}/info/{vol_name}.trashinfo"),
        ],
        vol_trash: vol_trash.clone(),
    };

    // Upload (one direction), then check the checksum on the target.
    let helper = format!("{bin_dir}/tangram-helper");
    let (code, _) = run(
        &m,
        &key,
        &format!("mkdir -p {bin_dir} && cat > {helper} && chmod 700 {helper}"),
        &bin,
    );
    assert_eq!(code, Some(0), "upload");
    let (code, out) = run(&m, &key, &format!("sha256sum {helper}"), b"");
    assert_eq!(code, Some(0));
    assert_eq!(out.split_whitespace().next(), Some(sha256.as_str()));

    // Start it over an exec channel.
    let ex = m.open_exec(&key, ExecOptions::new(helper.clone()));
    let (r, w) = ex.take_io().unwrap();
    let conn = Connection::connect_with(r, w, ClientOptions::default(), &ExecCtl(&ex))
        .unwrap_or_else(|e| panic!("handshake: {e:?} / {e}"));
    let welcome = conn.welcome().clone();
    assert_eq!(welcome.os, "linux");
    assert_eq!(welcome.arch, "x86_64");
    assert_eq!(welcome.path_style, PathStyle::Posix);
    assert_eq!(welcome.home.as_deref(), Some(HOME));
    for cap in ["fs", "sys"] {
        assert!(
            conn.has(cap),
            "capability {cap}: {:?}",
            welcome.capabilities
        );
    }

    let fs = RemoteFs::new(conn.clone());
    assert_eq!(fs.path_style(), PathStyle::Posix);
    assert_eq!(fs.home_dir().as_deref(), Some(HOME));
    assert_eq!(
        fs.normalize("b/../c", Some(&tmp)).unwrap(),
        format!("{tmp}/c")
    );

    // Files below /tmp: create, write, read, list, rename, remove.
    fs.create_dir(&tmp).unwrap();
    let a = format!("{tmp}/a.txt");
    fs.write_file(&a, "Hallo Linux\n", TextFormat::default(), None)
        .unwrap();
    let FileContent::Text { text, .. } = fs.read_file(&a, 1 << 20).unwrap() else {
        panic!("not text");
    };
    assert_eq!(text, "Hallo Linux\n");
    assert_eq!(fs.read_range(&a, 6, 5).unwrap(), b"Linux");
    let list = fs.list_dir(&tmp).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "a.txt");
    assert_eq!(list[0].path, a);
    assert_eq!(list[0].kind, EntryKind::File);
    assert_eq!(list[0].size, 12);
    // A Windows-1252 file made on the target: detected, edited, saved in the same encoding; reopened in
    // another encoding; a character Latin-1 lacks is refused without writing.
    assert!(conn.has("fs.encodings"), "{:?}", welcome.capabilities);
    let l1 = format!("{tmp}/latin1.txt");
    let (code, _) = run(
        &m,
        &key,
        &format!("printf 'hinzugef\\374gt \\244 \\200\\r\\nzwei\\r\\n' > {l1}"),
        b"",
    );
    assert_eq!(code, Some(0));
    let original = fs.read_range(&l1, 0, 1 << 20).unwrap();
    assert_eq!(original, b"hinzugef\xFCgt \xA4 \x80\r\nzwei\r\n");
    let FileContent::Text { text, format, info } = fs.read_file(&l1, 1 << 20).unwrap() else {
        panic!("Latin-1 file is not text");
    };
    assert_eq!(format.encoding, tangram_fs::Encoding::Windows1252);
    assert_eq!(text, "hinzugefügt ¤ €\nzwei\n");
    let info = fs.write_file(&l1, &text, format, info.modified).unwrap();
    assert_eq!(
        fs.read_range(&l1, 0, 1 << 20).unwrap(),
        original,
        "unchanged save is byte-exact"
    );
    let info = fs
        .write_file(&l1, &text.replace("zwei", "Maß"), format, info.modified)
        .unwrap();
    assert_eq!(
        fs.read_range(&l1, 0, 1 << 20).unwrap(),
        b"hinzugef\xFCgt \xA4 \x80\r\nMa\xDF\r\n"
    );
    let FileContent::Text { text, format, .. } = fs
        .read_file_as(&l1, 1 << 20, tangram_fs::Encoding::Iso8859_15, false)
        .unwrap()
    else {
        panic!("reopen gives text");
    };
    assert_eq!(format.encoding, tangram_fs::Encoding::Iso8859_15);
    assert_eq!(text, "hinzugefügt € \u{80}\nMaß\n");
    let latin1 = TextFormat {
        encoding: tangram_fs::Encoding::Iso8859_1,
        ..format
    };
    let e = fs
        .write_file(&l1, "5 €\n", latin1, info.modified)
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotText);
    assert_eq!(
        fs.read_range(&l1, 0, 1 << 20).unwrap(),
        b"hinzugef\xFCgt \xA4 \x80\r\nMa\xDF\r\n"
    );
    // A file that is not text, opened anyway: NUL/CR as symbols, saved back byte for byte.
    let (code, _) = run(
        &m,
        &key,
        &format!("printf 'a\\000\\001b\\r\\nc\\rd' > {l1}"),
        b"",
    );
    assert_eq!(code, Some(0));
    assert!(matches!(
        fs.read_file(&l1, 1 << 20).unwrap(),
        FileContent::Binary { .. }
    ));
    let FileContent::Text { text, format, info } = fs
        .read_file_as(&l1, 1 << 20, tangram_fs::Encoding::Windows1252, true)
        .unwrap()
    else {
        panic!("opened anyway");
    };
    assert!(format.raw);
    assert_eq!(text, "a\u{2400}\u{1}b\u{240D}\nc\u{240D}d");
    fs.write_file(&l1, &text.replace('d', "D"), format, info.modified)
        .unwrap();
    assert_eq!(fs.read_range(&l1, 0, 1 << 20).unwrap(), b"a\0\x01b\r\nc\rD");
    fs.remove(&l1).unwrap();

    let b = format!("{tmp}/.b.txt");
    fs.rename(&a, &b).unwrap();
    assert!(fs.stat(&b).unwrap().hidden, "dot file is hidden");
    assert_eq!(fs.stat(&a).unwrap_err().kind(), ErrorKind::NotFound);
    let sub = format!("{tmp}/sub");
    fs.create_dir(&sub).unwrap();
    fs.create_file(&format!("{sub}/x")).unwrap();
    fs.remove(&sub).unwrap();
    assert_eq!(fs.stat(&sub).unwrap_err().kind(), ErrorKind::NotFound);

    // Watching (inotify on the target): a change made by another program on the target.
    let (tx, rx) = mpsc::channel();
    let _watch = fs.watch(&tmp, tx).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let (code, _) = run(&m, &key, &format!("echo neu > {tmp}/new.txt"), b"");
    assert_eq!(code, Some(0));
    let ev = wait_event(&rx, |e| e.paths.iter().any(|p| p.ends_with("/new.txt")));
    assert!(ev.is_some(), "no event for a file created on the target");
    let (ftx, frx) = mpsc::channel();
    let _fwatch = fs.watch(&b, ftx).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let (code, _) = run(&m, &key, &format!("echo mehr >> {b}"), b"");
    assert_eq!(code, Some(0));
    assert!(
        wait_event(&frx, |e| e.kind != ChangeKind::Removed).is_some(),
        "no event for a modified file"
    );

    // Trash (freedesktop): the home trash on its own volume, another volume (tmpfs) gets its `.Trash-<uid>`, no permission fails.
    let t = format!("{tmp}/{trash_name}");
    fs.write_file(&t, "weg", TextFormat::default(), None)
        .unwrap();
    fs.trash(&t).unwrap();
    assert_eq!(fs.stat(&t).unwrap_err().kind(), ErrorKind::NotFound);
    let trashed = format!("{HOME}/.local/share/Trash/files/{trash_name}");
    assert_eq!(fs.stat(&trashed).unwrap().size, 3);
    let info = fs
        .read_file(
            &format!("{HOME}/.local/share/Trash/info/{trash_name}.trashinfo"),
            4096,
        )
        .unwrap();
    let FileContent::Text { text, .. } = info else {
        panic!("trashinfo not text");
    };
    assert!(text.contains(&format!("Path={t}\n")), "{text}");
    fs.create_dir(&shm).unwrap();
    let s = format!("{shm}/{vol_name}");
    fs.write_file(&s, "volume", TextFormat::default(), None)
        .unwrap();
    fs.trash(&s).unwrap();
    assert_eq!(fs.stat(&s).unwrap_err().kind(), ErrorKind::NotFound);
    // Not in the home trash (another volume), but in the volume's own `.Trash-<uid>`.
    assert_eq!(
        fs.stat(&format!("{HOME}/.local/share/Trash/files/{vol_name}"))
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    assert_eq!(
        fs.stat(&format!("{vol_trash}/files/{vol_name}"))
            .unwrap()
            .size,
        6
    );
    let locked = format!("{tmp}/locked");
    fs.create_dir(&locked).unwrap();
    let l = format!("{locked}/keep.txt");
    fs.write_file(&l, "bleibt", TextFormat::default(), None)
        .unwrap();
    let (code, _) = run(&m, &key, &format!("chmod 555 {locked}"), b"");
    assert_eq!(code, Some(0));
    let e = fs.trash(&l).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Other, "{e}");
    assert!(
        fs.stat(&l).is_ok(),
        "file in a read-only directory must stay"
    );

    // System data from /proc.
    let sys = RemoteSystem::new(conn.clone()).unwrap();
    let sample = sys.sample().unwrap();
    assert!(sample.mem_total > 0 && sample.mem_used <= sample.mem_total);
    assert!(!sample.cpu_cores.is_empty());
    let procs = sys.processes().unwrap();
    let me = procs
        .iter()
        .find(|p| p.pid == welcome.pid)
        .expect("helper in its own process list");
    assert_eq!(me.name, "tangram-helper");
    assert_eq!(
        me.user.as_deref(),
        Some("tangramtest"),
        "user from /etc/passwd"
    );
    assert!(me.threads.is_some_and(|n| n >= 1));
    assert!(me.memory_bytes > 0);
    let (stx, srx) = mpsc::channel();
    let _stream = sys.subscribe(Duration::from_millis(200), stx).unwrap();
    for _ in 0..2 {
        let s = srx.recv_timeout(Duration::from_secs(10)).expect("sample");
        assert!(s.mem_total > 0);
    }

    // Closing the channel ends the helper.
    drop((_stream, _watch, _fwatch, sys, fs, conn));
    ex.close();
    assert!(ex.wait_exit(Duration::from_secs(10)).is_some());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (code, out) = run(&m, &key, "pgrep -u tangramtest -x tangram-helper", b"");
        if code == Some(1) {
            break;
        }
        assert!(Instant::now() < deadline, "helper still running: {out}");
        std::thread::sleep(Duration::from_millis(200));
    }
}
