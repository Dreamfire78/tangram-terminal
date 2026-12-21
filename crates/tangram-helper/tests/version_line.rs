//! The helper binary prints the line the installation compares against (`tangram_proto::helper_version_line`).

use std::process::Command;

#[test]
fn version_flag_prints_the_shared_line() {
    let out = Command::new(env!("CARGO_BIN_EXE_tangram-helper"))
        .arg("--version")
        .output()
        .expect("run helper");
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim_end(),
        tangram_proto::helper_version_line()
    );
}
