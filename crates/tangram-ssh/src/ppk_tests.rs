#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::writer::{Argon, Options, to_ppk};
use super::*;
use russh::keys::EcdsaCurve;

const PASSPHRASE: &str = "tangram-test-passphrase";

fn key(algorithm: Algorithm) -> PrivateKey {
    PrivateKey::random(&mut rand::rng(), algorithm).unwrap()
}

/// One RSA key for all tests (generating one is slow in debug builds).
fn rsa() -> &'static PrivateKey {
    static KEY: std::sync::OnceLock<PrivateKey> = std::sync::OnceLock::new();
    KEY.get_or_init(|| {
        let kp = russh::keys::ssh_key::private::RsaKeypair::random(&mut rand::rng(), 2048).unwrap();
        PrivateKey::new(kp.into(), "").unwrap()
    })
}

fn keys() -> Vec<PrivateKey> {
    let mut v = vec![key(Algorithm::Ed25519)];
    for curve in [
        EcdsaCurve::NistP256,
        EcdsaCurve::NistP384,
        EcdsaCurve::NistP521,
    ] {
        v.push(key(Algorithm::Ecdsa { curve }));
    }
    v.push(rsa().clone());
    v
}

fn encrypted(version: u8) -> Options<'static> {
    Options {
        passphrase: Some(PASSPHRASE),
        ..Options::v(version)
    }
}

fn file(text: &str) -> PpkFile {
    match read(text) {
        Ok(Ppk::Encrypted(f)) => f,
        Ok(Ppk::Plain(_)) => panic!("not encrypted"),
        Err(e) => panic!("{e}"),
    }
}

fn problem(text: &str) -> Option<KeyFileProblem> {
    read(text).err()
}

#[test]
fn unencrypted_v2_and_v3_of_every_supported_type_read() {
    for k in keys() {
        for version in [2, 3] {
            let text = to_ppk(&k, &Options::v(version));
            assert!(is_ppk(&text));
            match read(&text) {
                Ok(Ppk::Plain(read)) => {
                    assert_eq!(
                        read.key_data(),
                        k.key_data(),
                        "{:?} v{version}",
                        k.algorithm()
                    )
                }
                Ok(Ppk::Encrypted(_)) => panic!("encrypted"),
                Err(e) => panic!("{:?} v{version}: {e}", k.algorithm()),
            }
        }
    }
}

#[test]
fn encrypted_v2_and_v3_need_the_right_passphrase() {
    for k in keys() {
        for version in [2, 3] {
            let f = file(&to_ppk(&k, &encrypted(version)));
            // The public key is known before the passphrase.
            assert_eq!(f.public.key_data(), k.public_key().key_data());
            assert!(f.decode(Some("wrong")).is_none());
            assert!(f.decode(None).is_none());
            let read = f.decode(Some(PASSPHRASE)).expect("right passphrase");
            assert_eq!(
                read.key_data(),
                k.key_data(),
                "{:?} v{version}",
                k.algorithm()
            );
        }
    }
}

#[test]
fn every_argon2_variant_reads() {
    let k = key(Algorithm::Ed25519);
    for variant in ["Argon2id", "Argon2i", "Argon2d"] {
        let o = Options {
            argon: Argon {
                variant,
                ..Argon::default()
            },
            ..encrypted(3)
        };
        let f = file(&to_ppk(&k, &o));
        assert!(f.decode(Some(PASSPHRASE)).is_some(), "{variant}");
    }
}

#[test]
fn line_endings_byte_order_mark_and_trailing_lines_are_accepted() {
    let k = key(Algorithm::Ed25519);
    let lf = to_ppk(
        &k,
        &Options {
            crlf: false,
            ..Options::v(3)
        },
    );
    let crlf = to_ppk(&k, &Options::v(3));
    for text in [
        lf.clone(),
        crlf.clone(),
        format!("\u{feff}{crlf}"),
        format!("{lf}\n\n"),
        format!("  \r\n{crlf}\r\n"),
    ] {
        assert!(is_ppk(&text));
        assert!(matches!(read(&text), Ok(Ppk::Plain(_))));
    }
}

#[test]
fn detection_is_by_content() {
    assert!(!is_ppk("-----BEGIN OPENSSH PRIVATE KEY-----\n"));
    assert!(!is_ppk(""));
    assert!(!is_ppk("PuTTY"));
    assert!(is_ppk("PuTTY-User-Key-File-9: whatever"));
}

/// Changes the hex digit at the start of the MAC.
fn break_mac(text: &str) -> String {
    let i = text.find("Private-MAC: ").unwrap() + "Private-MAC: ".len();
    let mut s = text.to_owned();
    let c = if &s[i..=i] == "0" { "1" } else { "0" };
    s.replace_range(i..=i, c);
    s
}

#[test]
fn a_wrong_checksum_is_refused() {
    let k = key(Algorithm::Ed25519);
    for version in [2, 3] {
        let plain = to_ppk(&k, &Options::v(version));
        assert_eq!(
            problem(&break_mac(&plain)),
            Some(KeyFileProblem::PpkDamaged)
        );
        // Encrypted: indistinguishable from a wrong passphrase (the MAC key comes from it).
        let f = file(&break_mac(&to_ppk(&k, &encrypted(version))));
        assert!(f.decode(Some(PASSPHRASE)).is_none());
        // A changed comment is covered by the checksum as well.
        let changed = plain.replace("Comment: tangram-test-key", "Comment: tangram-test-kez");
        assert_eq!(problem(&changed), Some(KeyFileProblem::PpkDamaged));
    }
}

#[test]
fn a_cut_off_file_is_damaged_wherever_it_ends() {
    let k = key(Algorithm::Ecdsa {
        curve: EcdsaCurve::NistP256,
    });
    for o in [Options::v(2), Options::v(3), encrypted(2), encrypted(3)] {
        let text = to_ppk(&k, &o);
        let whole = normalized(&text).to_owned();
        for cut in 0..text.len() {
            let part = &text[..cut];
            if normalized(part) == whole {
                continue;
            }
            assert!(
                read(part).is_err(),
                "v{} enc {}: cut at {cut}",
                o.version,
                o.passphrase.is_some()
            );
        }
    }
}

#[test]
fn too_expensive_argon2_settings_are_refused_before_deriving() {
    let k = key(Algorithm::Ed25519);
    let text = to_ppk(&k, &encrypted(3));
    let with = |field: &str, value: &str| -> String {
        text.lines()
            .map(|l| match l.split_once(": ") {
                Some((f, _)) if f == field => format!("{f}: {value}"),
                _ => l.to_owned(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let too_much = KeyFileProblem::PpkTooExpensive;
    for (field, value) in [
        ("Argon2-Memory", "1048576"),
        ("Argon2-Memory", "4294967295"),
        ("Argon2-Memory", "99999999999999999999"),
        ("Argon2-Passes", "1025"),
        ("Argon2-Passes", "4294967295"),
        ("Argon2-Parallelism", "17"),
        // Within each bound, too much together: 256 MiB × 17 passes.
        ("Argon2-Passes", "17"),
    ] {
        let t = with(field, value);
        let t = if field == "Argon2-Passes" && value == "17" {
            t.replace("Argon2-Memory: 1024", "Argon2-Memory: 262144")
        } else {
            t
        };
        assert_eq!(problem(&t), Some(too_much.clone()), "{field}: {value}");
    }
    // The largest accepted values are checked, not derived here.
    let t = with("Argon2-Passes", "16").replace("Argon2-Memory: 1024", "Argon2-Memory: 262144");
    assert!(matches!(read(&t), Ok(Ppk::Encrypted(_))));
    // Not numbers / below Argon2's minimums: damaged.
    for (field, value) in [
        ("Argon2-Memory", "-1"),
        ("Argon2-Memory", "1k"),
        ("Argon2-Memory", "4"),
        ("Argon2-Passes", "0"),
        ("Argon2-Parallelism", "0"),
        ("Argon2-Salt", "zz"),
        ("Argon2-Salt", ""),
    ] {
        assert_eq!(
            problem(&with(field, value)),
            Some(KeyFileProblem::PpkDamaged),
            "{field}: {value}"
        );
    }
}

#[test]
fn unsupported_files_name_what_is_unsupported() {
    let k = key(Algorithm::Ed25519);
    let v3 = to_ppk(&k, &encrypted(3));
    let v1 = v3.replace("PuTTY-User-Key-File-3:", "PuTTY-User-Key-File-1:");
    assert_eq!(problem(&v1), Some(KeyFileProblem::PpkVersion("1".into())));
    let dss = v3.replace(": ssh-ed25519\r\n", ": ssh-dss\r\n");
    assert_eq!(
        problem(&dss),
        Some(KeyFileProblem::PpkKeyType("ssh-dss".into()))
    );
    let aes128 = v3.replace("Encryption: aes256-cbc", "Encryption: aes128-cbc");
    assert_eq!(
        problem(&aes128),
        Some(KeyFileProblem::PpkEncryption("aes128-cbc".into()))
    );
    let scrypt = v3.replace("Key-Derivation: Argon2id", "Key-Derivation: scrypt");
    assert_eq!(
        problem(&scrypt),
        Some(KeyFileProblem::PpkEncryption("scrypt".into()))
    );
    // The header's key type must be the public key's.
    let other = v3.replace(": ssh-ed25519\r\n", ": ecdsa-sha2-nistp256\r\n");
    assert_eq!(problem(&other), Some(KeyFileProblem::PpkDamaged));
    // Unknown or repeated fields.
    let unknown = v3.replace("Comment:", "Remark:");
    assert_eq!(problem(&unknown), Some(KeyFileProblem::PpkDamaged));
    let twice = v3.replace("Comment: tangram-test-key", "Comment: a\r\nComment: b");
    assert_eq!(problem(&twice), Some(KeyFileProblem::PpkDamaged));
}

#[test]
fn messages_show_values_short_and_printable() {
    assert_eq!(shorten("ab\u{1b}[31mc"), "ab[31mc");
    assert_eq!(shorten(&"x".repeat(100)).len(), 40);
}
