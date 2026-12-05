//! Integration tests for `LocalFs`; everything happens below the system temp directory.
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[cfg(windows)]
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
#[cfg(windows)]
use std::time::SystemTime;
use tangram_fs::*;

mod suite;
use suite::TempDir;

suite::fs_suite!(LocalFs::new());

#[test]
fn worker_does_not_block_and_wakes() {
    let t = TempDir::new("worker");
    std::fs::write(t.s("a"), "").unwrap();
    let fs: Arc<dyn FileSystem> = Arc::new(LocalFs::new());
    let worker = FsWorker::new(fs, 2);
    let woken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let w2 = woken.clone();
    worker.set_waker(move || {
        w2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
    let root = t.root();
    let pending = worker.run(move |fs| fs.list_dir(&root));
    let list = pending.wait().expect("job result").unwrap();
    assert_eq!(list.len(), 1);
    std::thread::sleep(Duration::from_millis(100));
    assert!(woken.load(std::sync::atomic::Ordering::SeqCst) >= 1);
}

// ---- tail / follow -------------------------------------------------------------------------------------

// ---- trash ---------------------------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn trash_moves_to_recycle_bin() {
    let t = TempDir::new("trash");
    let fs = LocalFs::new();
    let stem = format!(
        "tangram-fs-trashtest-{}-{}",
        std::process::id(),
        t.0.file_name().unwrap().to_string_lossy().len()
    );
    let stem = format!(
        "{stem}-{}",
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let p = t.s(&format!("{stem}.txt"));
    std::fs::write(&p, "trash me").unwrap();
    fs.trash(&p).unwrap();
    assert!(!Path::new(&p).exists());

    // Remove our test entry from the recycle bin again (matches only the unique name).
    let script = format!(
        "$s = New-Object -ComObject Shell.Application; \
         $s.Namespace(10).Items() | Where-Object {{ $_.Name -like '*{stem}*' }} | ForEach-Object {{ \
         $r = $_.Path; $i = Join-Path (Split-Path $r) ('$I' + (Split-Path $r -Leaf).Substring(2)); \
         Remove-Item -LiteralPath $r -Force -Recurse -ErrorAction SilentlyContinue; \
         Remove-Item -LiteralPath $i -Force -ErrorAction SilentlyContinue }}"
    );
    let _ = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .status();
}

/// A file below the system temp directory, reached through the administrative share of the
/// local machine (`\\localhost\C$\...`), is a network path to the shell: no recycle bin. The
/// crate must refuse and leave the file alone. Skipped when the share is not reachable.
#[cfg(windows)]
#[test]
fn trash_refuses_unc_path_and_keeps_file() {
    let t = TempDir::new("trash-unc");
    let local = t.s("keep.txt");
    std::fs::write(&local, "must survive").unwrap();
    let Some((drive, rest)) = local.split_once(":\\") else {
        return;
    };
    let unc = format!(r"\\localhost\{drive}$\{rest}");
    if std::fs::metadata(&unc).is_err() {
        eprintln!("skipped: {unc} is not reachable without admin rights");
        return;
    }
    let fs = LocalFs::new();
    assert_eq!(fs.trash(&unc).unwrap_err().kind(), ErrorKind::Unsupported);
    assert_eq!(std::fs::read_to_string(&local).unwrap(), "must survive");
    let _ = std::fs::remove_dir_all(&t.0);
}

#[cfg(unix)]
#[test]
fn trash_unix_is_available_or_unsupported() {
    // Only checks the error mapping; we never touch the real trash in tests.
    let fs = LocalFs::new();
    let t = TempDir::new("trash");
    assert_eq!(
        fs.trash(&t.s("missing")).unwrap_err().kind(),
        ErrorKind::NotFound
    );
}
