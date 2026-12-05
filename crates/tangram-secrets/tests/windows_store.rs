//! Integration test against the real Windows credential store.
//!
//! Uses an own prefix `tangram-test-<pid>-<random>:` and removes everything it created, even on
//! failure (drop guard). Never touches entries with the production prefix `tangram:`.
#![cfg(windows)]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::atomic::{AtomicU32, Ordering};

use tangram_secrets::{SecretError, SecretKey, SecretKind, SecretStore, WindowsStore};

struct Guard {
    store: WindowsStore,
    keys: Vec<SecretKey>,
}

impl Guard {
    fn new() -> Self {
        // The tests of one binary run in parallel threads: the clock alone is too coarse to make
        // the prefix unique (equal prefixes made the tests clean up each other's entries), so a
        // counter is part of it.
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let prefix = format!("tangram-test-{}-{n}-{nanos:08x}:", std::process::id());
        assert_ne!(prefix, "tangram:");
        let store = WindowsStore::with_prefix(&prefix).expect("prefix");
        Self {
            store,
            keys: Vec::new(),
        }
    }

    fn track(&mut self, k: SecretKey) -> SecretKey {
        self.keys.push(k.clone());
        k
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        // Everything listed under our unique prefix plus everything tracked.
        if let Ok(list) = self.store.list() {
            for e in list {
                let _ = self.store.delete(&e.key);
            }
        }
        for k in &self.keys {
            let _ = self.store.delete(k);
        }
    }
}

#[test]
fn full_lifecycle() {
    let mut g = Guard::new();
    let named = g.track(SecretKey::Named("Prod ÄÖ".into()));
    let ssh = g.track(SecretKey::SshPassword {
        user: "root".into(),
        host: "127.0.0.1".into(),
        port: 22,
    });
    let pass = g.track(SecretKey::KeyPassphrase {
        path: r"C:\nonexistent\id_test".into(),
    });
    let renamed = g.track(SecretKey::Named("Neu".into()));

    assert!(g.store.get(&named).unwrap().is_none());
    assert!(g.store.list().unwrap().is_empty());

    g.store
        .set(&named, "pässwörd 🔑 日本", "Beschreibung")
        .unwrap();
    g.store.set(&ssh, "", "").unwrap();
    g.store.set(&pass, "pp", "k").unwrap();

    assert_eq!(
        g.store.get(&named).unwrap().unwrap().as_str(),
        "pässwörd 🔑 日本"
    );
    assert_eq!(g.store.get(&ssh).unwrap().unwrap().as_str(), "");

    // Overwrite
    g.store.set(&pass, "pp2", "k2").unwrap();
    assert_eq!(g.store.get(&pass).unwrap().unwrap().as_str(), "pp2");

    let list = g.store.list().unwrap();
    assert_eq!(list.len(), 3);
    let e = list.iter().find(|e| e.key == named).unwrap();
    assert_eq!(e.description, "Beschreibung");
    assert_eq!(e.kind(), SecretKind::Named);
    assert!(e.modified.is_some());
    assert!(list.iter().any(|e| e.key == ssh));

    // Rename
    assert_eq!(
        g.store.rename("gibt-es-nicht", "x"),
        Err(SecretError::NotFound)
    );
    g.store.set(&renamed, "other", "").unwrap();
    assert_eq!(
        g.store.rename("Prod ÄÖ", "Neu"),
        Err(SecretError::AlreadyExists)
    );
    g.store.delete(&renamed).unwrap();
    g.store.rename("Prod ÄÖ", "Neu").unwrap();
    assert!(g.store.get(&named).unwrap().is_none());
    assert_eq!(
        g.store.get(&renamed).unwrap().unwrap().as_str(),
        "pässwörd 🔑 日本"
    );
    let list = g.store.list().unwrap();
    let e = list.iter().find(|e| e.key == renamed).unwrap();
    assert_eq!(e.description, "Beschreibung");

    // Delete (idempotent)
    g.store.delete(&renamed).unwrap();
    g.store.delete(&renamed).unwrap();
    assert!(g.store.get(&renamed).unwrap().is_none());
    assert_eq!(g.store.list().unwrap().len(), 2);
}

#[test]
fn size_limits() {
    let mut g = Guard::new();
    let k = g.track(SecretKey::Named("big".into()));
    // 1280 UTF-16 units (2560 bytes) is the Win32 maximum.
    let max = "a".repeat(1280);
    g.store.set(&k, &max, "").unwrap();
    assert_eq!(g.store.get(&k).unwrap().unwrap().len(), 1280);
    let too_big = "a".repeat(1281);
    assert!(matches!(
        g.store.set(&k, &too_big, ""),
        Err(SecretError::ValueTooLarge { .. })
    ));
    // The old value is still there.
    assert_eq!(g.store.get(&k).unwrap().unwrap().len(), 1280);
    // Surrogate pairs count as two units.
    let emoji = "🔑".repeat(641);
    assert!(g.store.set(&k, &emoji, "").is_err());
    // Very long description is truncated, not rejected.
    g.store.set(&k, "x", &"d".repeat(2000)).unwrap();
}

#[test]
fn production_prefix_is_refused() {
    assert!(WindowsStore::with_prefix("tangram:").is_err());
    assert!(WindowsStore::with_prefix("").is_err());
    assert!(WindowsStore::with_prefix("a*").is_err());
}

#[test]
fn invalid_name_rejected() {
    let g = Guard::new();
    assert!(matches!(
        g.store.set(&SecretKey::Named(String::new()), "x", ""),
        Err(SecretError::InvalidName(_))
    ));
}

/// The cleanup itself: after the guard is dropped nothing is left under its prefix, also when
/// several threads write and delete at the same time (regression for entries left behind by
/// the parallel integration tests).
#[test]
fn cleanup_leaves_nothing_behind() {
    let prefix;
    {
        let g = Guard::new();
        prefix = g.store.prefix().to_owned();
        let store = &g.store;
        std::thread::scope(|s| {
            for t in 0..6 {
                s.spawn(move || {
                    for i in 0..8 {
                        let k = SecretKey::Named(format!("t{t}-{i}"));
                        store.set(&k, "v", "d").unwrap();
                        if i % 2 == 0 {
                            store.delete(&k).unwrap();
                        }
                    }
                });
            }
        });
        let l = g.store.list().unwrap();
        assert_eq!(
            l.len(),
            24,
            "{:?}",
            l.iter().map(|e| &e.key).collect::<Vec<_>>()
        );
    }
    let again = WindowsStore::with_prefix(&prefix).unwrap();
    assert!(again.list().unwrap().is_empty(), "entries left behind");
}
