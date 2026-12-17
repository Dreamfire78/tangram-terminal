//! Test-only writer of PuTTY key files (`.ppk` versions 2 and 3), following the format description
//! (<https://the.earth.li/~sgtatham/putty/latest/htmldoc/AppendixC.html>). `puttygen` is not
//! available on the test machines; this writes throw-away keys made by the tests. Shared by the unit
//! tests (`src/ppk.rs`) and the WSL tests (`tests/wsl_sshd.rs`).
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use data_encoding::{BASE64, HEXLOWER};
use hmac::{KeyInit, Mac};
use russh::keys::PrivateKey;
use russh::keys::ssh_key::private::KeypairData;
use russh::keys::ssh_key::{Cipher, sha2::Sha256};
use sha1::{Digest, Sha1};

/// Argon2 settings of a version 3 file.
#[derive(Clone, Debug)]
pub struct Argon {
    pub variant: &'static str,
    pub memory: u32,
    pub passes: u32,
    pub parallelism: u32,
}

impl Default for Argon {
    /// Smaller than PuTTY's (8 MiB, ~0.1 s) so that debug-build tests stay fast.
    fn default() -> Self {
        Self {
            variant: "Argon2id",
            memory: 1024,
            passes: 2,
            parallelism: 1,
        }
    }
}

/// What to write.
#[derive(Clone, Debug)]
pub struct Options<'a> {
    pub version: u8,
    pub passphrase: Option<&'a str>,
    pub argon: Argon,
    pub comment: &'a str,
    /// Line ending (PuTTY on Windows writes CRLF).
    pub crlf: bool,
}

impl Options<'_> {
    pub fn v(version: u8) -> Self {
        Self {
            version,
            passphrase: None,
            argon: Argon::default(),
            comment: "tangram-test-key",
            crlf: true,
        }
    }
}

fn string(out: &mut Vec<u8>, data: &[u8]) {
    out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
    out.extend_from_slice(data);
}

fn mpint(out: &mut Vec<u8>, bytes: &[u8]) {
    let start = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
    let bytes = &bytes[start..];
    let mut v = Vec::new();
    if bytes.first().is_some_and(|&b| b & 0x80 != 0) {
        v.push(0);
    }
    v.extend_from_slice(bytes);
    string(out, &v);
}

fn private_blob(key: &PrivateKey) -> Vec<u8> {
    let mut out = Vec::new();
    match key.key_data() {
        KeypairData::Ed25519(k) => string(&mut out, &k.private.to_bytes()),
        KeypairData::Ecdsa(k) => mpint(&mut out, k.private_key_bytes()),
        KeypairData::Rsa(k) => {
            let p = k.private();
            for m in [p.d(), p.p(), p.q(), p.iqmp()] {
                mpint(&mut out, m.as_bytes());
            }
        }
        other => panic!("not written: {:?}", other.algorithm()),
    }
    out
}

fn lines(b64: &str, nl: &str) -> String {
    let chars: Vec<char> = b64.chars().collect();
    let rows: Vec<String> = chars.chunks(64).map(|c| c.iter().collect()).collect();
    format!("{}{nl}{}{nl}", rows.len(), rows.join(nl))
}

/// Key, IV and MAC key for `passphrase` (`None`: unencrypted, only the MAC key matters).
fn keys(o: &Options<'_>, salt: &[u8]) -> ([u8; 32], [u8; 16], Vec<u8>) {
    match (o.version, o.passphrase) {
        (2, None) => {
            let mac = Sha1::digest(b"putty-private-key-file-mac-key").to_vec();
            ([0; 32], [0; 16], mac)
        }
        (2, Some(p)) => {
            let mut k = Vec::new();
            for i in [0u32, 1] {
                let mut h = Sha1::new();
                h.update(i.to_be_bytes());
                h.update(p.as_bytes());
                k.extend_from_slice(&h.finalize());
            }
            let mut h = Sha1::new();
            h.update(b"putty-private-key-file-mac-key");
            h.update(p.as_bytes());
            (k[..32].try_into().unwrap(), [0; 16], h.finalize().to_vec())
        }
        (3, None) => ([0; 32], [0; 16], Vec::new()),
        (3, Some(p)) => {
            let a = &o.argon;
            let variant = match a.variant {
                "Argon2d" => argon2::Algorithm::Argon2d,
                "Argon2i" => argon2::Algorithm::Argon2i,
                _ => argon2::Algorithm::Argon2id,
            };
            let params = argon2::Params::new(a.memory, a.passes, a.parallelism, None).unwrap();
            let mut out = [0u8; 80];
            argon2::Argon2::new(variant, argon2::Version::V0x13, params)
                .hash_password_into(p.as_bytes(), salt, &mut out)
                .unwrap();
            (
                out[..32].try_into().unwrap(),
                out[32..48].try_into().unwrap(),
                out[48..].to_vec(),
            )
        }
        (v, _) => panic!("version {v}"),
    }
}

/// The file text of `key` as PuTTY would write it.
pub fn to_ppk(key: &PrivateKey, o: &Options<'_>) -> String {
    let nl = if o.crlf { "\r\n" } else { "\n" };
    let alg = key.algorithm().as_str().to_owned();
    let public = key.public_key().to_bytes().unwrap();
    let mut private = private_blob(key);
    let encryption = if o.passphrase.is_some() {
        "aes256-cbc"
    } else {
        "none"
    };
    if o.passphrase.is_some() {
        // Any padding: the reader takes only the fields it needs.
        while !private.len().is_multiple_of(16) {
            private.push(0x5a);
        }
    }
    let salt: Vec<u8> = (0u8..16)
        .map(|i| i.wrapping_mul(37).wrapping_add(11))
        .collect();
    let (aes_key, iv, mac_key) = keys(o, &salt);

    let mut mac_data = Vec::new();
    string(&mut mac_data, alg.as_bytes());
    string(&mut mac_data, encryption.as_bytes());
    string(&mut mac_data, o.comment.as_bytes());
    string(&mut mac_data, &public);
    string(&mut mac_data, &private);
    let mac = if o.version == 2 {
        let mut m = hmac::Hmac::<Sha1>::new_from_slice(&mac_key).unwrap();
        m.update(&mac_data);
        m.finalize().into_bytes().to_vec()
    } else {
        let mut m = hmac::Hmac::<Sha256>::new_from_slice(&mac_key).unwrap();
        m.update(&mac_data);
        m.finalize().into_bytes().to_vec()
    };

    if o.passphrase.is_some() {
        Cipher::Aes256Cbc
            .encrypt(&aes_key, &iv, &mut private)
            .unwrap();
    }

    let mut s = format!("PuTTY-User-Key-File-{}: {alg}{nl}", o.version);
    s += &format!("Encryption: {encryption}{nl}");
    s += &format!("Comment: {}{nl}", o.comment);
    s += &format!("Public-Lines: {}", lines(&BASE64.encode(&public), nl));
    if o.version == 3 && o.passphrase.is_some() {
        let a = &o.argon;
        s += &format!("Key-Derivation: {}{nl}", a.variant);
        s += &format!("Argon2-Memory: {}{nl}", a.memory);
        s += &format!("Argon2-Passes: {}{nl}", a.passes);
        s += &format!("Argon2-Parallelism: {}{nl}", a.parallelism);
        s += &format!("Argon2-Salt: {}{nl}", HEXLOWER.encode(&salt));
    }
    s += &format!("Private-Lines: {}", lines(&BASE64.encode(&private), nl));
    s += &format!("Private-MAC: {}{nl}", HEXLOWER.encode(&mac));
    s
}
