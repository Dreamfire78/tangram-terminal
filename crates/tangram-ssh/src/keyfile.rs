//! Encrypted PEM key files: which kind of encryption a file uses and whether the SSH library can
//! decrypt it. Only the PEM text is looked at here; all decryption is done by russh.

use russh::keys::PrivateKey;

/// The encryption a PEM key file announces.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PemEncryption {
    /// Not encrypted, or not a PEM key file at all.
    None,
    /// PKCS#8 (`BEGIN ENCRYPTED PRIVATE KEY`). Which scheme it uses shows only when decrypting
    /// ([`probe_pkcs8`]).
    Pkcs8,
    /// Legacy PEM encryption (`Proc-Type: 4,ENCRYPTED`) that russh decrypts: RSA with AES-128-CBC.
    Legacy,
    /// Legacy PEM encryption that russh cannot decrypt (the key kind and cipher as written in
    /// the file).
    LegacyUnsupported {
        /// `EC`, `DSA`, … (`?` when the label names none).
        kind: String,
        /// The cipher of the `DEK-Info` line (`?` when missing).
        cipher: String,
    },
}

/// Longest kind or cipher name taken over from a file (they end up in a message).
const MAX_NAME: usize = 32;

fn name(s: &str) -> String {
    let s = s.trim();
    if s.is_empty() {
        return "?".to_owned();
    }
    s.chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME)
        .collect()
}

/// Reads the encryption from the first PEM private key block of `text`.
pub(crate) fn pem_encryption(text: &str) -> PemEncryption {
    let mut lines = text.lines().map(str::trim_end);
    let label = loop {
        let Some(l) = lines.next() else {
            return PemEncryption::None;
        };
        if let Some(rest) = l.strip_prefix("-----BEGIN ")
            && let Some(label) = rest.strip_suffix("PRIVATE KEY-----")
        {
            break label.trim();
        }
    };
    if label == "ENCRYPTED" {
        return PemEncryption::Pkcs8;
    }
    // Header lines ("Name: value") come right after the BEGIN line.
    let mut encrypted = false;
    let mut cipher = None;
    for l in lines {
        let Some((key, value)) = l.split_once(':') else {
            break;
        };
        match key.trim() {
            "Proc-Type" => encrypted = value.contains("ENCRYPTED"),
            "DEK-Info" => cipher = Some(value.split(',').next().unwrap_or_default()),
            _ => break,
        }
    }
    if !encrypted {
        return PemEncryption::None;
    }
    let cipher = cipher.unwrap_or_default().trim();
    if label == "RSA" && cipher == "AES-128-CBC" {
        PemEncryption::Legacy
    } else {
        PemEncryption::LegacyUnsupported {
            kind: name(label),
            cipher: name(cipher),
        }
    }
}

/// What trying an encrypted PKCS#8 file without the passphrase found out.
pub(crate) enum Probe {
    /// The file is encrypted with an empty passphrase: the key, without asking.
    Key(Box<PrivateKey>),
    /// The scheme is supported, the passphrase is needed.
    NeedsPassphrase,
    /// The file cannot be decrypted with any passphrase (scheme not supported, damaged); the
    /// SSH library's error.
    Unsupported(String),
}

/// Passphrases tried before asking. The empty one first (as OpenSSH does); with a wrong one a
/// supported scheme reports a decryption failure. A wrong passphrase still yields valid padding
/// now and then (about 1 in 256) and then a format error: several tries make a supported file
/// look unsupported practically never.
const PROBES: [&str; 3] = ["", "\u{1}probe-1", "\u{1}probe-2"];

/// Tries an encrypted PKCS#8 file with [`PROBES`]. Runs the key derivation up to three times:
/// call it on a blocking thread.
pub(crate) fn probe_pkcs8(text: &str) -> Probe {
    let mut last = String::new();
    for p in PROBES {
        match russh::keys::decode_secret_key(text, Some(p)) {
            Ok(k) => return Probe::Key(Box::new(k)),
            Err(e) if is_wrong_passphrase(&e) => return Probe::NeedsPassphrase,
            Err(e) => last = e.to_string(),
        }
    }
    Probe::Unsupported(last)
}

/// A supported PKCS#8 scheme with a wrong passphrase: PKCS#5 reports a failed decryption
/// (padding). Other errors (unknown algorithm, unsupported PRF or cipher, PBES1, damaged file)
/// do not depend on the passphrase.
fn is_wrong_passphrase(e: &russh::keys::Error) -> bool {
    matches!(e, russh::keys::Error::Pkcs8(_)) && e.to_string().ends_with("decryption failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy(label: &str, header: &str) -> String {
        format!(
            "-----BEGIN {label}PRIVATE KEY-----\r\n{header}\r\nMIIB\r\n-----END {label}PRIVATE KEY-----\r\n"
        )
    }

    #[test]
    fn pem_headers() {
        assert_eq!(pem_encryption(""), PemEncryption::None);
        assert_eq!(
            pem_encryption("-----BEGIN OPENSSH PRIVATE KEY-----\nb3Bl\n"),
            PemEncryption::None
        );
        assert_eq!(
            pem_encryption("-----BEGIN PRIVATE KEY-----\nMIIB\n"),
            PemEncryption::None
        );
        assert_eq!(
            pem_encryption("-----BEGIN RSA PRIVATE KEY-----\nMIIB\n"),
            PemEncryption::None
        );
        assert_eq!(
            pem_encryption("x\n-----BEGIN ENCRYPTED PRIVATE KEY-----\nMIIB\n"),
            PemEncryption::Pkcs8
        );
        let enc =
            "Proc-Type: 4,ENCRYPTED\r\nDEK-Info: AES-128-CBC,00112233445566778899AABBCCDDEEFF\r\n";
        assert_eq!(pem_encryption(&legacy("RSA ", enc)), PemEncryption::Legacy);
        assert_eq!(
            pem_encryption(&legacy("EC ", enc)),
            PemEncryption::LegacyUnsupported {
                kind: "EC".into(),
                cipher: "AES-128-CBC".into()
            }
        );
        let des = "Proc-Type: 4,ENCRYPTED\nDEK-Info: DES-EDE3-CBC,0011223344556677\n";
        assert_eq!(
            pem_encryption(&legacy("RSA ", des)),
            PemEncryption::LegacyUnsupported {
                kind: "RSA".into(),
                cipher: "DES-EDE3-CBC".into()
            }
        );
        assert_eq!(
            pem_encryption(&legacy("", "Proc-Type: 4,ENCRYPTED")),
            PemEncryption::LegacyUnsupported {
                kind: "?".into(),
                cipher: "?".into()
            }
        );
        // Names from the file are bounded.
        let long = format!("Proc-Type: 4,ENCRYPTED\nDEK-Info: {},00\n", "A".repeat(100));
        let PemEncryption::LegacyUnsupported { cipher, .. } =
            pem_encryption(&legacy("DSA ", &long))
        else {
            panic!("not recognised");
        };
        assert_eq!(cipher.len(), MAX_NAME);
    }
}
