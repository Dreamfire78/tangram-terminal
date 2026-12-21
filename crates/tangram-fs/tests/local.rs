//! Integration tests for `LocalFs`; everything happens below the system temp directory.
#![allow(clippy::unwrap_used, clippy::expect_used)]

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

/// A panicking job yields no result, but the single worker thread lives on and runs the next job.
#[test]
fn worker_survives_a_panicking_job() {
    let fs: Arc<dyn FileSystem> = Arc::new(LocalFs::new());
    let worker = FsWorker::new(fs, 1);
    let failed = worker.run(|_| -> u32 { panic!("job panics on purpose") });
    assert_eq!(failed.wait(), None);
    let next = worker.run(|_| 7_u32);
    assert_eq!(next.wait(), Some(7));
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

/// Windows: saving keeps an access list of the file's own (SA-03); before, the new file got the folder's.
#[cfg(windows)]
#[test]
fn saving_keeps_the_access_rights_of_the_file() {
    let t = TempDir::new("save-acl");
    let p = t.s("secret.txt");
    std::fs::write(&p, "old").unwrap();
    tangram_testutil::acl::give_own_acl(Path::new(&p));
    LocalFs::new()
        .write_file(&p, "new", TextFormat::default(), None)
        .unwrap();
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "new");
    assert!(
        tangram_testutil::acl::has_own_acl(Path::new(&p)),
        "{}",
        tangram_testutil::acl::sddl(Path::new(&p))
    );
    assert_eq!(
        tangram_testutil::entries(Path::new(&t.root())),
        ["secret.txt"]
    );
}

/// Windows: a transfer that replaces a file keeps its access list as well.
#[cfg(windows)]
#[test]
fn a_transfer_keeps_the_access_rights_of_a_replaced_file() {
    let t = TempDir::new("stream-acl");
    let p = t.s("secret.bin");
    std::fs::write(&p, "old").unwrap();
    tangram_testutil::acl::give_own_acl(Path::new(&p));
    let fs = LocalFs::new();
    let w = fs.open_write(&p, &WriteOptions::default()).unwrap();
    w.write_at(0, b"new content").unwrap();
    w.commit(&CommitOptions {
        size: 11,
        replace: true,
        modified: None,
    })
    .unwrap();
    assert_eq!(std::fs::read(&p).unwrap(), b"new content");
    assert!(tangram_testutil::acl::has_own_acl(Path::new(&p)));
    assert_eq!(
        tangram_testutil::entries(Path::new(&t.root())),
        ["secret.bin"]
    );
}

/// The temporary file of a transfer has an unpredictable name that lists leave out; a file planted at the
/// name older versions used is neither used nor removed.
#[test]
fn a_transfer_writes_through_an_unpredictable_temporary_name() {
    let t = TempDir::new("stream-name");
    let p = t.s("data.bin");
    let planted = format!(".data.bin.tangram-part-{}-0", std::process::id());
    std::fs::write(t.s(&planted), "planted").unwrap();
    let fs = LocalFs::new();
    let w = fs.open_write(&p, &WriteOptions::default()).unwrap();
    let mut names = tangram_testutil::entries(Path::new(&t.root()));
    names.retain(|n| n != &planted);
    assert_eq!(names.len(), 1, "{names:?}");
    assert!(tangram_fs::transfer::is_part_name(&names[0]), "{names:?}");
    assert!(names[0].ends_with(".tangram-part"), "{names:?}");
    w.write_at(0, b"x").unwrap();
    w.commit(&CommitOptions {
        size: 1,
        replace: false,
        modified: None,
    })
    .unwrap();
    assert_eq!(std::fs::read_to_string(t.s(&planted)).unwrap(), "planted");
    let mut after = tangram_testutil::entries(Path::new(&t.root()));
    after.sort();
    let mut want = vec![planted.clone(), "data.bin".to_owned()];
    want.sort();
    assert_eq!(after, want);
}
