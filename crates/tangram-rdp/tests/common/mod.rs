//! Helpers shared by the WSL xrdp tests (each test file includes this with `mod common;`).
#![allow(dead_code)]

use std::path::PathBuf;

use tangram_rdp::KnownHosts;

/// Folder of the test xrdp's files (`TANGRAM_XRDP_TEST_DIR` overrides it).
pub fn test_dir() -> PathBuf {
    std::env::var_os("TANGRAM_XRDP_TEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("tangram-xrdp-test"))
}

/// Text file of the test folder, trimmed; `hint` says what to do when it is missing.
pub fn read(name: &str, hint: &str) -> String {
    std::fs::read_to_string(test_dir().join(name))
        .unwrap_or_else(|e| panic!("{name}: {e} - {hint}"))
        .trim()
        .to_owned()
}

/// A fresh, empty pin file for one test; the folder is deleted when the guard is dropped.
pub fn pin_file(prefix: &str, test: &str) -> (tangram_testutil::TestDir, KnownHosts) {
    let dir = tangram_testutil::TestDir::new(&format!("{prefix}{test}"));
    let kh = KnownHosts::new(dir.join(KnownHosts::FILE_NAME));
    (dir, kh)
}

/// A command run as root in the distribution of the test xrdp.
pub fn wsl_command(args: &[&str]) -> std::process::Command {
    let distro = std::env::var("TANGRAM_XRDP_DISTRO").unwrap_or_else(|_| "kali-linux".into());
    let mut c = std::process::Command::new("wsl.exe");
    c.args(["-d", &distro, "-u", "root", "--"]).args(args);
    c
}
