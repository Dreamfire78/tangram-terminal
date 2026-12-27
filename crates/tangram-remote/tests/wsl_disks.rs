//! Disk usage and disk I/O through the helper (`sys.disks`) against the OpenSSH test server in WSL (user
//! `tangramtest`). Installs the embedded x86_64 helper into a folder under `/tmp` and removes it again.
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1 -Target x86_64-unknown-linux-musl
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-remote --test wsl_disks -- --ignored --test-threads=1
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Stop
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::settle;

use std::sync::Arc;
use std::time::{Duration, Instant};

use tangram_remote::exec::{self, Exec, SshExec};
use tangram_remote::script::HelperDir;
use tangram_remote::{Catalog, HelperPolicy, HelperState, Helpers, Options};
use tangram_ssh::{ConnectionKey, SshManager};
use tangram_sys::{DiskState, Sampler, SamplerConfig};

/// A connected manager: key login, own known_hosts, no agent, no default keys.
fn connect() -> (Arc<SshManager>, ConnectionKey) {
    common::connect_with(&common::params("tangram-disks-wsl-"))
}

/// Removes the helper folder on the target, also after a failure.
struct Cleanup(Arc<SshManager>, ConnectionKey, String);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let ch = SshExec(Arc::clone(&self.0)).exec(&self.1, &format!("rm -rf \"{}\"", self.2));
        let _ = exec::run(&ch, None, Duration::from_secs(20));
    }
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn disks_through_the_helper() {
    let catalog = Catalog::embedded();
    assert!(
        catalog.for_arch("x86_64").is_some(),
        "no x86_64 helper embedded: run scripts\\build-helper.ps1 first"
    );
    let (m, key) = connect();
    let dir = format!("/tmp/tangram-disks-{}", std::process::id());
    let _clean = Cleanup(Arc::clone(&m), key.clone(), dir.clone());
    let h = Helpers::with(
        Arc::new(SshExec(Arc::clone(&m))),
        Arc::new(|| {}),
        catalog,
        HelperDir::absolute(&dir).unwrap(),
        Options::default(),
    );
    h.connected(&key, HelperPolicy::default());
    settle(&h, &key);
    h.install(&key);
    assert_eq!(settle(&h, &key), HelperState::Idle);

    let sys = h.system(&key);
    let t0 = Instant::now();
    let disks = sys.disks().unwrap();
    eprintln!("disks in {:?}", t0.elapsed());
    for d in &disks {
        eprintln!("{d:?}");
    }
    let root = disks.iter().find(|d| d.mount == "/").expect("root listed");
    assert_eq!(root.state, DiskState::Ok);
    assert!(root.total > 0 && root.used <= root.total && !root.network);
    assert!(root.inodes_total.is_some(), "ext4 has inodes");
    for d in &disks {
        assert!(
            ![
                "tmpfs", "proc", "sysfs", "overlay", "cgroup2", "devtmpfs", "rootfs"
            ]
            .contains(&d.fs_type.as_str()),
            "pseudo file system listed: {d:?}"
        );
    }
    assert!(
        !disks.iter().any(|d| d.mount == "/mnt/wslg/distro"),
        "bind mount of the root disk merged"
    );
    // WSL: Windows drives are local disks with a mark, without made-up inode numbers; WSL helper mounts hidden.
    if let Some(c) = disks.iter().find(|d| d.mount == "/mnt/c") {
        assert!(c.windows_drive && !c.network, "{c:?}");
        assert_eq!(c.inodes_total, None);
    }
    assert!(
        disks.iter().all(|d| !d.mount.starts_with("/usr/lib/wsl")
            && !d.mount.starts_with("/usr/src/linux-headers-")
            && d.mount != "/init"),
        "WSL helper mounts hidden"
    );

    // Disk I/O comes with every sample (rates need two of them).
    let _ = sys.sample().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let s = sys.sample().unwrap();
    for io in &s.disk_io {
        eprintln!("{io:?}");
    }
    assert!(!s.disk_io.is_empty(), "physical disks of the target");
    assert!(
        s.disk_io
            .iter()
            .all(|d| !d.name.starts_with("loop") && !d.name.starts_with("ram")),
        "virtual block devices left out"
    );

    // Boot time (`sys.boot`): the uptime agrees with what the target itself reports.
    let ch = SshExec(Arc::clone(&m)).exec(&key, "cat /proc/uptime");
    let out = exec::run(&ch, None, Duration::from_secs(20)).unwrap();
    let theirs: f64 = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .and_then(|v| v.parse().ok())
        .expect("/proc/uptime");
    let ours = s.uptime_secs().expect("boot time arrives") as f64;
    eprintln!("uptime: sample {ours} s, /proc/uptime {theirs} s");
    assert!((ours - theirs).abs() < 30.0, "{ours} {theirs}");

    // The sampler fetches the usage on its own thread.
    let sampler = Sampler::new(
        sys,
        SamplerConfig {
            interval: Duration::from_millis(200),
            history: 10,
            disk_interval: Duration::from_secs(1),
        },
    );
    let sub = sampler.subscribe().unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while sub.disks().list().is_none() || sub.history().len() < 2 {
        assert!(Instant::now() < deadline, "no data from the sampler");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        sub.disks()
            .list()
            .is_some_and(|l| l.iter().any(|d| d.mount == "/"))
    );
    assert!(!sub.latest().unwrap().disk_io.is_empty());
    drop(sub);
    h.disconnected(&key);
}
