//! Integration test against a real Secret Service (gnome-keyring) on Linux.
//!
//! Ignored by default and only run inside the private keyring of `scripts/test-secrets-linux.sh`: a D-Bus
//! session of its own (`dbus-run-session`), a temporary data dir and an obviously fake keyring password. The
//! script sets `TANGRAM_SECRET_SERVICE_TEST=1`; without it the test does nothing, so it can never touch the
//! keyring of a real desktop session.
//!
//! ```text
//! wsl -d Ubuntu-22.04 -- bash scripts/test-secrets-linux.sh
//! ```
//!
//! Uses an own prefix `tangram-test-<pid>-<random>:` and removes everything it created (drop guard); the
//! production prefix `tangram:` is refused by the store anyway.
#![cfg(target_os = "linux")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::HashMap;
use std::time::{Duration, Instant};

use tangram_secrets::{SecretError, SecretKey, SecretServiceStore, SecretStore, Timeouts};

fn enabled() -> bool {
    let on = std::env::var("TANGRAM_SECRET_SERVICE_TEST").is_ok_and(|v| v == "1");
    if !on {
        eprintln!("skipped: run through scripts/test-secrets-linux.sh (private keyring)");
    }
    on
}

fn test_prefix() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("tangram-test-{}-{nanos:08x}:", std::process::id())
}

struct Cleanup(SecretServiceStore);

impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Ok(list) = self.0.list() {
            for e in list {
                let _ = self.0.delete(&e.key);
            }
        }
    }
}

fn ssh_key() -> SecretKey {
    SecretKey::SshPassword {
        user: "tester".into(),
        host: "example.invalid".into(),
        port: 2222,
    }
}

/// Attributes and label of the items with `key=<target>`, read with the crate directly.
fn raw_items(target: &str) -> Vec<(HashMap<String, String>, String)> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let ss = secret_service::SecretService::connect(secret_service::EncryptionType::Dh)
            .await
            .unwrap();
        let c = ss.get_default_collection().await.unwrap();
        let items = c
            .search_items(HashMap::from([("key", target)]))
            .await
            .unwrap();
        let mut out = Vec::new();
        for i in items {
            out.push((
                i.get_attributes().await.unwrap(),
                i.get_label().await.unwrap(),
            ));
        }
        out
    })
}

fn lock_default_collection() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let ss = secret_service::SecretService::connect(secret_service::EncryptionType::Dh)
            .await
            .unwrap();
        let c = ss.get_default_collection().await.unwrap();
        c.lock().await.unwrap();
        assert!(c.is_locked().await.unwrap());
    });
}

#[test]
#[ignore = "needs the private keyring of scripts/test-secrets-linux.sh"]
fn store_get_list_rename_delete_and_locked_keyring() {
    if !enabled() {
        return;
    }
    let prefix = test_prefix();
    // A short wait for the prompt (it cannot be shown here anyway).
    let timeouts = Timeouts {
        prompt: Duration::from_secs(15),
        ..Timeouts::default()
    };
    let store = SecretServiceStore::with_bus(None, &prefix, timeouts).unwrap();
    let cleanup = Cleanup(store.clone());

    // Remember, read back, list with description and time.
    let key = ssh_key();
    store
        .set(&key, "first-fake-pw", "SSH tester@example.invalid")
        .unwrap();
    assert_eq!(
        store.get(&key).unwrap().as_deref().map(String::as_str),
        Some("first-fake-pw")
    );
    let list = store.list().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].key, key);
    assert_eq!(list[0].description, "SSH tester@example.invalid");
    assert!(list[0].modified.is_some());

    // The item as other programs see it.
    let target = format!("{prefix}ssh-password:tester@example.invalid:2222");
    let raw = raw_items(&target);
    assert_eq!(raw.len(), 1);
    assert_eq!(
        raw[0].0.get("application").map(String::as_str),
        Some("tangram")
    );
    assert_eq!(raw[0].0.get("key"), Some(&target));
    assert_eq!(raw[0].1, "SSH tester@example.invalid");

    // Replacing keeps one entry.
    store
        .set(&key, "second-fake-pw", "SSH tester@example.invalid")
        .unwrap();
    assert_eq!(
        store.get(&key).unwrap().as_deref().map(String::as_str),
        Some("second-fake-pw")
    );
    assert_eq!(raw_items(&target).len(), 1);

    // Named secrets: unicode value, empty description, rename.
    let a = SecretKey::Named("db – prod".into());
    store.set(&a, "wert-äöü-✓", "").unwrap();
    let la = store.list().unwrap();
    assert_eq!(la.len(), 2);
    let entry = la.iter().find(|e| e.key == a).unwrap();
    assert_eq!(entry.description, "");
    store.rename("db – prod", "db-renamed").unwrap();
    assert_eq!(store.get(&a).unwrap(), None);
    let b = SecretKey::Named("db-renamed".into());
    assert_eq!(
        store.get(&b).unwrap().as_deref().map(String::as_str),
        Some("wert-äöü-✓")
    );
    store.set(&a, "other", "").unwrap();
    assert_eq!(
        store.rename("db – prod", "db-renamed"),
        Err(SecretError::AlreadyExists)
    );
    assert_eq!(store.rename("missing", "x"), Err(SecretError::NotFound));
    store.rename("db-renamed", "db-renamed").unwrap();

    // Another prefix (another TANGRAM_HOME, or the user's own entries) is never listed.
    let other = SecretServiceStore::with_prefix(&format!("x{prefix}")).unwrap();
    assert!(other.list().unwrap().is_empty());
    assert_eq!(other.get(&key).unwrap(), None);

    // Delete, also a missing entry.
    store.delete(&key).unwrap();
    store.delete(&key).unwrap();
    assert_eq!(store.get(&key).unwrap(), None);
    assert!(raw_items(&target).is_empty());

    // Clean up before locking (a locked collection cannot be cleaned up any more); one entry stays in the
    // temporary keyring to see what a locked collection lists.
    drop(cleanup);
    assert!(store.list().unwrap().is_empty());
    let probe = SecretKey::Named("locked-probe".into());
    store.set(&probe, "probe-fake-value", "probe").unwrap();

    // Locked keyring: listing never asks the user.
    lock_default_collection();
    let listed = store.list();
    eprintln!("list of a locked collection: {listed:?}");
    match &listed {
        // gnome-keyring keeps attributes and labels readable while locked: the list is complete.
        Ok(l) => assert_eq!(l.iter().map(|e| &e.key).collect::<Vec<_>>(), vec![&probe]),
        Err(e) => assert_eq!(e, &SecretError::Locked),
    }

    // The prompt cannot be shown here (no display), so the desktop "declines". A caller that cannot wait
    // is answered at once; a patient one gets the outcome of the prompt.
    let start = Instant::now();
    assert_eq!(store.get(&key), Err(SecretError::Locked));
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    let patient = store.patient();
    let start = Instant::now();
    let r = patient.set(&key, "never-stored", "");
    eprintln!(
        "patient set on a locked collection: {r:?} after {:?}",
        start.elapsed()
    );
    assert!(matches!(r, Err(SecretError::Locked)), "{r:?}");
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "{:?}",
        start.elapsed()
    );
}
