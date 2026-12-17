//! PuTTY private key files (`.ppk`, format versions 2 and 3).
//!
//! The decoding itself (key derivation, AES-256-CBC, checksum, key blobs) is `ssh-key`'s
//! `PrivateKey::from_ppk` (built through russh's `key-encryption` feature). This module checks the
//! file first, so that a file we cannot use gets a clear reason instead of being skipped, the public
//! key is known before the passphrase is asked (the server is asked first whether it would take the
//! key), and a file cannot make the key derivation use unbounded memory or time.
//!
//! Format: <https://the.earth.li/~sgtatham/putty/latest/htmldoc/AppendixC.html>. SHA-1 and CBC are
//! only used to read the file (as the format demands); they play no part in the connection.

use std::str::FromStr;

use data_encoding::{BASE64, HEXLOWER_PERMISSIVE};
use russh::keys::{Algorithm, PrivateKey, PublicKey};
use zeroize::Zeroizing;

use crate::error::KeyFileProblem;

const HEADER: &str = "PuTTY-User-Key-File-";

/// Upper bounds for the Argon2 settings of a version 3 file. PuTTY writes 8 MiB, one lane and as
/// many passes as take about 0.1 s (`puttygen` can be told more). `ssh-key` itself allows 1 GiB and
/// 1024 passes, which would take minutes: these are tighter.
pub(crate) const MAX_ARGON2_MEMORY_KIB: u32 = 256 * 1024;
pub(crate) const MAX_ARGON2_PASSES: u32 = 1024;
pub(crate) const MAX_ARGON2_PARALLELISM: u32 = 16;
/// Memory × passes (KiB): the time of one derivation grows with it. 4 GiB passes are a few
/// seconds; PuTTY's default is well below 1/10 of it.
pub(crate) const MAX_ARGON2_WORK_KIB: u64 = 4 * 1024 * 1024;

/// More lines than a key of any supported type needs (RSA 16384 bits: about 50).
const MAX_BLOB_LINES: usize = 1000;

/// Whether the file content is a PuTTY key file (by content, not by name).
pub(crate) fn is_ppk(text: &str) -> bool {
    normalized(text).starts_with(HEADER)
}

/// Without a byte order mark and surrounding white space (trailing empty lines would be a syntax
/// error for `ssh-key`).
fn normalized(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text).trim()
}

/// A checked PuTTY key file.
pub(crate) struct PpkFile {
    /// The normalised file text (the private part is encrypted, or wiped when dropped).
    text: Zeroizing<String>,
    /// The public key from the file (readable without the passphrase).
    pub(crate) public: PublicKey,
    /// Whether the private part needs a passphrase.
    pub(crate) encrypted: bool,
}

impl std::fmt::Debug for PpkFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PpkFile")
            .field("public", &self.public.algorithm())
            .field("encrypted", &self.encrypted)
            .finish_non_exhaustive()
    }
}

/// A PuTTY key file, read: usable at once, or waiting for the passphrase.
pub(crate) enum Ppk {
    Plain(Box<PrivateKey>),
    Encrypted(PpkFile),
}

/// Reads a PuTTY key file. `Err`: why it cannot be used.
pub(crate) fn read(text: &str) -> Result<Ppk, KeyFileProblem> {
    let file = check(text)?;
    if file.encrypted {
        return Ok(Ppk::Encrypted(file));
    }
    let key = file.decode(None).ok_or(KeyFileProblem::PpkDamaged)?;
    Ok(Ppk::Plain(Box::new(key)))
}

impl PpkFile {
    /// Decrypts with `passphrase` (`None` for an unencrypted file). `None`: wrong passphrase, or
    /// (unencrypted) the checksum does not match. Runs the key derivation: for an encrypted file
    /// call it where blocking is fine.
    pub(crate) fn decode(&self, passphrase: Option<&str>) -> Option<PrivateKey> {
        let key = PrivateKey::from_ppk(self.text.as_str(), passphrase.map(str::to_owned)).ok()?;
        // The checksum covers the public key too; still, use only what the server was asked about.
        (key.public_key().key_data() == self.public.key_data()).then_some(key)
    }
}

/// Checks everything that can be checked without the passphrase.
fn check(text: &str) -> Result<PpkFile, KeyFileProblem> {
    use KeyFileProblem::{PpkDamaged as Damaged, PpkEncryption, PpkKeyType, PpkVersion};
    let text = normalized(text);
    let mut lines = text.lines();
    let header = lines
        .next()
        .and_then(|l| l.strip_prefix(HEADER))
        .ok_or(Damaged)?;
    let (version, algorithm) = header.split_once(": ").ok_or(Damaged)?;
    let version = match version {
        "2" => 2,
        "3" => 3,
        other => return Err(PpkVersion(shorten(other))),
    };
    let algorithm = match Algorithm::from_str(algorithm) {
        Ok(a @ (Algorithm::Ed25519 | Algorithm::Ecdsa { .. } | Algorithm::Rsa { hash: None })) => a,
        _ => return Err(PpkKeyType(shorten(algorithm))),
    };

    let mut fields = Fields::default();
    while let Some(line) = lines.next() {
        let (key, value) = line.split_once(": ").ok_or(Damaged)?;
        if let Some(kind) = key.strip_suffix("-Lines") {
            let n: usize = value.parse().map_err(|_| Damaged)?;
            if n > MAX_BLOB_LINES {
                return Err(Damaged);
            }
            let mut b64 = String::new();
            for _ in 0..n {
                b64.push_str(lines.next().ok_or(Damaged)?.trim_end());
            }
            let blob = Zeroizing::new(BASE64.decode(b64.as_bytes()).map_err(|_| Damaged)?);
            match kind {
                "Public" if fields.public.is_none() => fields.public = Some(blob),
                "Private" if fields.private_len.is_none() => fields.private_len = Some(blob.len()),
                _ => return Err(Damaged),
            }
            continue;
        }
        let slot = match key {
            "Encryption" => &mut fields.encryption,
            "Comment" => &mut fields.comment,
            "Private-MAC" => &mut fields.mac,
            "Key-Derivation" if version == 3 => &mut fields.kdf,
            "Argon2-Memory" if version == 3 => &mut fields.memory,
            "Argon2-Passes" if version == 3 => &mut fields.passes,
            "Argon2-Parallelism" if version == 3 => &mut fields.parallelism,
            "Argon2-Salt" if version == 3 => &mut fields.salt,
            _ => return Err(Damaged),
        };
        if slot.replace(value).is_some() {
            return Err(Damaged);
        }
    }

    let encrypted = match fields.encryption.ok_or(Damaged)? {
        "none" => false,
        "aes256-cbc" => true,
        other => return Err(PpkEncryption(shorten(other))),
    };
    let mac = fields.mac.ok_or(Damaged)?;
    let mac_len = if version == 2 { 20 } else { 32 };
    if !HEXLOWER_PERMISSIVE
        .decode(mac.as_bytes())
        .is_ok_and(|m| m.len() == mac_len)
    {
        return Err(Damaged);
    }
    let private_len = fields.private_len.ok_or(Damaged)?;
    if private_len == 0 || (encrypted && !private_len.is_multiple_of(16)) {
        return Err(Damaged);
    }
    if encrypted && version == 3 {
        check_argon2(&fields)?;
    }
    let public = PublicKey::from_bytes(&fields.public.ok_or(Damaged)?).map_err(|_| Damaged)?;
    if public.algorithm() != algorithm {
        return Err(Damaged);
    }
    Ok(PpkFile {
        text: Zeroizing::new(text.to_owned()),
        public,
        encrypted,
    })
}

#[derive(Default)]
struct Fields<'a> {
    encryption: Option<&'a str>,
    comment: Option<&'a str>,
    mac: Option<&'a str>,
    kdf: Option<&'a str>,
    memory: Option<&'a str>,
    passes: Option<&'a str>,
    parallelism: Option<&'a str>,
    salt: Option<&'a str>,
    public: Option<Zeroizing<Vec<u8>>>,
    private_len: Option<usize>,
}

/// The Argon2 settings of an encrypted version 3 file: known variant, values within our bounds.
fn check_argon2(fields: &Fields<'_>) -> Result<(), KeyFileProblem> {
    use KeyFileProblem::{PpkDamaged as Damaged, PpkTooExpensive as TooExpensive};
    match fields.kdf.ok_or(Damaged)? {
        "Argon2id" | "Argon2i" | "Argon2d" => {}
        other => return Err(KeyFileProblem::PpkEncryption(shorten(other))),
    }
    let number = |v: Option<&str>| -> Result<u32, KeyFileProblem> {
        let v = v.ok_or(Damaged)?;
        if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Damaged);
        }
        // All digits: only too large a value fails to parse.
        v.parse().map_err(|_| TooExpensive)
    };
    let memory = number(fields.memory)?;
    let passes = number(fields.passes)?;
    let parallelism = number(fields.parallelism)?;
    if memory > MAX_ARGON2_MEMORY_KIB
        || passes > MAX_ARGON2_PASSES
        || parallelism > MAX_ARGON2_PARALLELISM
        || u64::from(memory) * u64::from(passes) > MAX_ARGON2_WORK_KIB
    {
        return Err(TooExpensive);
    }
    // Argon2's own minimums (8 KiB per lane, one pass, one lane).
    if passes == 0 || parallelism == 0 || memory < 8 * parallelism {
        return Err(Damaged);
    }
    let salt = fields.salt.ok_or(Damaged)?;
    match HEXLOWER_PERMISSIVE.decode(salt.as_bytes()) {
        Ok(s) if s.len() >= 8 => Ok(()),
        _ => Err(Damaged),
    }
}

/// A value from the file for a message: printable and short.
fn shorten(v: &str) -> String {
    v.chars()
        .filter(|c| !c.is_control())
        .take(40)
        .collect::<String>()
}

#[cfg(test)]
#[path = "../tests/common/ppk_writer.rs"]
pub(crate) mod writer;

#[cfg(test)]
#[path = "ppk_tests.rs"]
mod tests;
