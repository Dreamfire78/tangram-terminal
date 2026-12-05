//! Helper for GUI tests: puts a test password into the **isolated** store of a test home (as
//! "remember password" would) or removes it again, so that no password is ever typed into a dialog.
//!
//! ```text
//! set TANGRAM_HOME=%TEMP%\guitest
//! set TANGRAM_GUI_SECRET_FILE=<file with the test password>   (only for set)
//! set TANGRAM_GUI_RDP_NAME=<connection name>
//! cargo test -p tangram-secrets --test gui_test_secret -- --ignored set_rdp_password
//! cargo test -p tangram-secrets --test gui_test_secret -- --ignored delete_rdp_password
//! ```
//!
//! Refuses to run without `TANGRAM_HOME` (the user's own store is never touched).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use tangram_secrets::{SecretKey, default_prefix, default_store};

fn key() -> SecretKey {
    let home = std::env::var_os("TANGRAM_HOME").filter(|h| !h.is_empty());
    assert!(home.is_some(), "TANGRAM_HOME must point to a test home");
    assert_ne!(default_prefix(), "tangram:", "not the user's own prefix");
    SecretKey::RdpPassword {
        name: std::env::var("TANGRAM_GUI_RDP_NAME").expect("TANGRAM_GUI_RDP_NAME"),
    }
}

#[test]
#[ignore = "GUI test helper"]
fn set_rdp_password() {
    let key = key();
    let path = std::env::var_os("TANGRAM_GUI_SECRET_FILE").expect("TANGRAM_GUI_SECRET_FILE");
    let raw = std::fs::read_to_string(path).expect("secret file");
    let value =
        tangram_secrets::Zeroizing::new(raw.trim_start_matches('\u{feff}').trim().to_owned());
    default_store()
        .set(&key, &value, "Tangram Terminal GUI test")
        .expect("store");
    eprintln!("stored under prefix {}", default_prefix());
}

#[test]
#[ignore = "GUI test helper"]
fn delete_rdp_password() {
    let key = key();
    default_store().delete(&key).expect("delete");
    eprintln!("deleted under prefix {}", default_prefix());
}
