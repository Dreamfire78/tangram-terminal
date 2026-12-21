//! Transfers against the OpenSSH test server in WSL (user `tangramtest`) through the embedded helper: a large
//! file up and down (memory stays small), a tree with conflicts, cancelling (no temporary file left) and missing
//! rights. Works in folders under `/tmp` only; everything is removed again.
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-remote --test wsl_transfer -- --ignored --test-threads=1 --nocapture
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Stop
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::settle;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tangram_fs::transfer::{Answer, Phase, Summary, Transfer, TransferSpec};
use tangram_fs::{ErrorKind, FileSystem, LocalFs};
use tangram_remote::exec::SshExec;
use tangram_remote::script::HelperDir;
use tangram_remote::{Catalog, HelperPolicy, HelperState, Helpers, Options};
use tangram_ssh::{ConnectionKey, SshManager};

/// A connected manager: key login, own known_hosts, no agent, no default keys.
fn connect() -> (Arc<SshManager>, ConnectionKey) {
    common::connect_with(&common::params("tangram-transfer-wsl-"))
}

fn sh(m: &Arc<SshManager>, key: &ConnectionKey, line: &str) -> String {
    common::sh_text(m, key, line, 60)
}

struct Cleanup(Arc<SshManager>, ConnectionKey, Vec<String>, Vec<PathBuf>);

impl Drop for Cleanup {
    fn drop(&mut self) {
        for d in &self.2 {
            let _ = sh(
                &self.0,
                &self.1,
                &format!("chmod -R u+rwx \"{d}\"; rm -rf \"{d}\""),
            );
        }
        for d in &self.3 {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

/// Run a transfer, answering questions in order; returns the summary and the time it took.
fn run(spec: TransferSpec, answers: &[(Answer, bool)]) -> (Summary, Duration) {
    let t0 = Instant::now();
    let t = Transfer::start(spec, None).unwrap();
    let mut next = answers.iter();
    let end = Instant::now() + Duration::from_secs(600);
    loop {
        let snap = t.snapshot();
        if snap.phase == Phase::Done {
            break;
        }
        if let Some(q) = snap.question {
            let &(a, all) = next.next().expect("an answer per question");
            t.answer(a, all);
            while t.snapshot().question.as_ref() == Some(&q) {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert!(Instant::now() < end, "transfer hangs");
        std::thread::sleep(Duration::from_millis(10));
    }
    (t.join().unwrap(), t0.elapsed())
}

fn peak_working_set_mb() -> Option<u64> {
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!("(Get-Process -Id {}).PeakWorkingSet64", std::process::id()),
        ])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u64>()
        .ok()
        .map(|b| b >> 20)
}

/// A file of `mb` MiB with a pattern, written in pieces.
fn big_file(path: &Path, mb: usize) {
    let mut f = std::fs::File::create(path).unwrap();
    let mut chunk = vec![0u8; 1 << 20];
    for i in 0..mb {
        for (k, b) in chunk.iter_mut().enumerate() {
            *b = ((k * 7 + i * 13) % 251) as u8;
        }
        f.write_all(&chunk).unwrap();
    }
}

fn same_content(a: &Path, b: &Path) -> bool {
    let (mut fa, mut fb) = (
        std::fs::File::open(a).unwrap(),
        std::fs::File::open(b).unwrap(),
    );
    let (mut ba, mut bb) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    loop {
        let na = fa.read(&mut ba).unwrap();
        let mut nb = 0;
        while nb < na {
            let k = fb.read(&mut bb[nb..na]).unwrap();
            if k == 0 {
                return false;
            }
            nb += k;
        }
        if na == 0 {
            return fb.read(&mut bb).unwrap() == 0;
        }
        if ba[..na] != bb[..na] {
            return false;
        }
    }
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn transfers_through_the_helper() {
    let catalog = Catalog::embedded();
    assert!(
        catalog.for_arch("x86_64").is_some(),
        "no x86_64 helper embedded: run scripts\\build-helper.ps1 first"
    );
    let (m, key) = connect();
    let pid = std::process::id();
    let hdir = format!("/tmp/tangram-transfer-h-{pid}");
    let rdir = format!("/tmp/tangram-transfer-d-{pid}");
    let local = std::env::temp_dir().join(format!("tangram-transfer-local-{pid}"));
    let _ = std::fs::remove_dir_all(&local);
    std::fs::create_dir_all(local.join("up")).unwrap();
    std::fs::create_dir_all(local.join("down")).unwrap();
    let _clean = Cleanup(
        Arc::clone(&m),
        key.clone(),
        vec![hdir.clone(), rdir.clone()],
        vec![local.clone()],
    );
    sh(&m, &key, &format!("mkdir -p \"{rdir}\""));

    let h = Helpers::with(
        Arc::new(SshExec(Arc::clone(&m))),
        Arc::new(|| {}),
        catalog,
        HelperDir::absolute(&hdir).unwrap(),
        Options::default(),
    );
    h.connected(&key, HelperPolicy::default());
    let _ = settle(&h, &key);
    h.install(&key);
    assert_eq!(settle(&h, &key), HelperState::Idle);
    let remote: Arc<dyn FileSystem> = h.file_system(&key);
    let localfs: Arc<dyn FileSystem> = Arc::new(LocalFs::new());

    // 1. A large file up and down; the memory of this process stays small.
    let mb = 200;
    big_file(&local.join("up/big.bin"), mb);
    let before = peak_working_set_mb();
    let (up, t_up) = run(
        TransferSpec {
            src: localfs.clone(),
            items: vec![s(&local.join("up/big.bin"))],
            dst: remote.clone(),
            dst_dir: rdir.clone(),
            rename: None,
            replace_without_asking: false,
            same_fs: false,
        },
        &[],
    );
    assert_eq!(up.copied, 1, "{up:?}");
    let size = sh(&m, &key, &format!("stat -c %s \"{rdir}/big.bin\""));
    assert_eq!(size.trim(), (mb << 20).to_string());
    let (down, t_down) = run(
        TransferSpec {
            src: remote.clone(),
            items: vec![format!("{rdir}/big.bin")],
            dst: localfs.clone(),
            dst_dir: s(&local.join("down")),
            rename: None,
            replace_without_asking: false,
            same_fs: false,
        },
        &[],
    );
    assert_eq!(down.copied, 1, "{down:?}");
    assert!(same_content(
        &local.join("up/big.bin"),
        &local.join("down/big.bin")
    ));
    let after = peak_working_set_mb();
    let rate = |d: Duration| mb as f64 / d.as_secs_f64();
    eprintln!(
        "{mb} MiB up {t_up:?} ({:.1} MiB/s), down {t_down:?} ({:.1} MiB/s); peak working set before {before:?} MiB, after {after:?} MiB",
        rate(t_up),
        rate(t_down)
    );
    if let (Some(b), Some(a)) = (before, after) {
        assert!(a < b + 64, "memory grew from {b} to {a} MiB");
    }

    // 2. Cancel a large upload: nothing (no temporary file) is left.
    sh(&m, &key, &format!("mkdir -p \"{rdir}/cancel\""));
    let t = Transfer::start(
        TransferSpec {
            src: localfs.clone(),
            items: vec![s(&local.join("up/big.bin"))],
            dst: remote.clone(),
            dst_dir: format!("{rdir}/cancel"),
            rename: None,
            replace_without_asking: false,
            same_fs: false,
        },
        None,
    )
    .unwrap();
    let end = Instant::now() + Duration::from_secs(60);
    while t.snapshot().bytes_done < (16 << 20) && t.snapshot().phase != Phase::Done {
        assert!(Instant::now() < end, "no progress");
        std::thread::sleep(Duration::from_millis(10));
    }
    t.cancel();
    let sum = t.join().unwrap();
    assert!(sum.cancelled || sum.fatal.is_some(), "{sum:?}");
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let left = sh(&m, &key, &format!("ls -A \"{rdir}/cancel\""));
        if left.trim().is_empty() {
            break;
        }
        assert!(Instant::now() < end, "left after cancel: {left}");
        std::thread::sleep(Duration::from_millis(50));
    }

    // 3. A tree with conflicts: replace, skip, keep both, for all.
    std::fs::create_dir_all(local.join("tree/sub")).unwrap();
    for n in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        std::fs::write(local.join("tree").join(n), format!("v1 {n}")).unwrap();
    }
    std::fs::write(local.join("tree/sub/x.txt"), "x").unwrap();
    let up_tree = |answers: &[(Answer, bool)]| {
        let items = ["a.txt", "b.txt", "c.txt", "d.txt", "sub"]
            .iter()
            .map(|n| s(&local.join("tree").join(n)))
            .collect();
        run(
            TransferSpec {
                src: localfs.clone(),
                items,
                dst: remote.clone(),
                dst_dir: format!("{rdir}/tree"),
                rename: None,
                replace_without_asking: false,
                same_fs: false,
            },
            answers,
        )
        .0
    };
    sh(&m, &key, &format!("mkdir -p \"{rdir}/tree\""));
    let first = up_tree(&[]);
    assert_eq!(first.copied, 5, "{first:?}");
    for n in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        std::fs::write(local.join("tree").join(n), format!("v2 {n}")).unwrap();
    }
    let second = up_tree(&[
        (Answer::Replace, false),
        (Answer::Skip, false),
        (Answer::KeepBoth, true),
    ]);
    assert_eq!(second.skipped, 1, "{second:?}");
    let listing = sh(
        &m,
        &key,
        &format!(
            "cd \"{rdir}/tree\" && for f in *.txt; do printf '%s=%s\\n' \"$f\" \"$(cat \"$f\")\"; done; ls sub \"sub (1)\""
        ),
    );
    assert_eq!(
        listing,
        "a.txt=v2 a.txt\nb.txt=v1 b.txt\nc (1).txt=v2 c.txt\nc.txt=v1 c.txt\nd (1).txt=v2 d.txt\nd.txt=v1 d.txt\nsub:\nx.txt\n\nsub (1):\nx.txt\n"
    );

    // 4. Missing rights: a folder without write permission, a file that cannot be read.
    sh(
        &m,
        &key,
        &format!("mkdir -p \"{rdir}/ro\" && chmod 555 \"{rdir}/ro\""),
    );
    let (ro, _) = run(
        TransferSpec {
            src: localfs.clone(),
            items: vec![s(&local.join("tree/a.txt"))],
            dst: remote.clone(),
            dst_dir: format!("{rdir}/ro"),
            rename: None,
            replace_without_asking: false,
            same_fs: false,
        },
        &[],
    );
    assert_eq!(ro.copied, 0);
    assert_eq!(
        ro.errors.first().map(|e| e.kind()),
        Some(ErrorKind::PermissionDenied),
        "{ro:?}"
    );
    let (unreadable, _) = run(
        TransferSpec {
            src: remote.clone(),
            items: vec!["/tmp/tangram-sshd-test/root-only.txt".into()],
            dst: localfs.clone(),
            dst_dir: s(&local.join("down")),
            rename: None,
            replace_without_asking: false,
            same_fs: false,
        },
        &[],
    );
    assert_eq!(unreadable.copied, 0);
    assert!(
        unreadable
            .errors
            .first()
            .is_some_and(|e| e.kind() == ErrorKind::PermissionDenied),
        "{unreadable:?}"
    );
    assert!(!local.join("down/root-only.txt").exists());
    h.disconnected(&key);
}

/// Names a Linux server may hold that are not valid on Windows (security review 0.4.5, SB-01): skipped and
/// reported, nothing written outside the local target folder.
#[cfg(windows)]
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn names_not_valid_on_windows_are_skipped() {
    let catalog = Catalog::embedded();
    assert!(
        catalog.for_arch("x86_64").is_some(),
        "no x86_64 helper embedded: run scripts\\build-helper.ps1 first"
    );
    let (m, key) = connect();
    let pid = std::process::id();
    let hdir = format!("/tmp/tangram-names-h-{pid}");
    let rdir = format!("/tmp/tangram-names-d-{pid}");
    let local = std::env::temp_dir().join(format!("tangram-names-local-{pid}"));
    let _ = std::fs::remove_dir_all(&local);
    let dst = local.join("a").join("b").join("dst");
    std::fs::create_dir_all(&dst).unwrap();
    let _clean = Cleanup(
        Arc::clone(&m),
        key.clone(),
        vec![hdir.clone(), rdir.clone()],
        vec![local.clone()],
    );
    // Single quotes: the shell takes `\` and `:` as they are.
    sh(
        &m,
        &key,
        &format!(
            "mkdir -p '{rdir}/d/sub' '{rdir}/d/evil\\dir' && cd '{rdir}/d' && echo ok > ok.txt && \
             echo in > sub/in.txt && echo e > '..\\..\\..\\evil.txt' && echo e > 'a:b' && echo e > CON && \
             echo e > 'trail.' && echo e > 'evil\\dir/x.txt' && echo e > 'sub\\y.txt'"
        ),
    );
    let h = Helpers::with(
        Arc::new(SshExec(Arc::clone(&m))),
        Arc::new(|| {}),
        catalog,
        HelperDir::absolute(&hdir).unwrap(),
        Options::default(),
    );
    h.connected(&key, HelperPolicy::default());
    let _ = settle(&h, &key);
    h.install(&key);
    assert_eq!(settle(&h, &key), HelperState::Idle);
    let (sum, _) = run(
        TransferSpec {
            src: h.file_system(&key),
            items: vec![format!("{rdir}/d")],
            dst: Arc::new(LocalFs::new()),
            dst_dir: s(&dst),
            rename: None,
            replace_without_asking: false,
            same_fs: false,
        },
        &[],
    );
    eprintln!("{sum:?}");
    assert_eq!(sum.copied, 2, "{sum:?}");
    let mut skipped: Vec<&str> = sum.errors.iter().map(|e| e.path()).collect();
    skipped.sort_unstable();
    assert_eq!(
        skipped,
        [
            r"..\..\..\evil.txt",
            "CON",
            "a:b",
            r"evil\dir",
            r"sub\y.txt",
            "trail."
        ]
    );
    assert!(sum.errors.iter().all(|e| {
        tangram_fs::transfer::problem(e) == Some(tangram_fs::transfer::Problem::InvalidName)
    }));
    assert!(!local.join("a").join("evil.txt").exists());
    assert!(dst.join("d").join("ok.txt").is_file());
    assert!(dst.join("d").join("sub").join("in.txt").is_file());
    assert!(!dst.join("d").join("sub").join("y.txt").exists());
}
