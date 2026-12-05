//! Pinned RDP server certificates: `rdp_known_hosts.toml` (like `known_hosts` for SSH).
//!
//! RDP servers almost always use self-signed certificates, so Tangram pins the SHA-256 over the DER
//! certificate per `host:port`. Format:
//!
//! ```toml
//! [hosts."server.example:3389"]
//! sha256 = "<64 hex digits>"
//! added = "2026-12-03"
//! ```
//!
//! A server that only speaks the legacy Standard RDP Security has no certificate but an RSA key; its pin carries
//! `kind = "rdp-rsa"` (SHA-256 over the PKCS#1 DER of the key). An entry without `kind` is a certificate.
//! There is one entry per `host:port`: a host that switches between TLS and the legacy mode shows up as changed.
//!
//! Keys are the host as the user entered it, lower-cased, without a trailing dot; IPv6 literals in brackets
//! (`"[fe80::1]:3389"`). Every change re-reads the file under a process-wide lock and replaces it atomically
//! (temporary file + rename). A file that cannot be parsed is an error and is never overwritten.

use std::fmt;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use toml_edit::{DocumentMut, Item, Table, value};

use crate::cert::Fingerprint;

/// Serialises read-modify-write cycles of all pin files in this process.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

/// Errors reading or writing the pin file.
#[derive(Debug)]
pub enum KnownHostsError {
    Io(io::Error),
    /// The file is not valid (TOML syntax or an entry without a valid fingerprint).
    Invalid(String),
}

impl fmt::Display for KnownHostsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Invalid(e) => write!(f, "invalid file: {e}"),
        }
    }
}

impl std::error::Error for KnownHostsError {}

/// What a pin covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PinKind {
    /// The server's TLS certificate (SHA-256 over the DER certificate).
    #[default]
    Certificate,
    /// The server's RSA key of the legacy Standard RDP Security (SHA-256 over the PKCS#1 DER key).
    RsaKey,
}

impl PinKind {
    fn from_file(value: Option<&str>) -> Option<Self> {
        match value {
            None => Some(Self::Certificate),
            Some(KIND_RSA_KEY) => Some(Self::RsaKey),
            Some(_) => None,
        }
    }
}

const KIND_RSA_KEY: &str = "rdp-rsa";

/// A pinned certificate (or legacy RSA key, see [`KnownHost::kind`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownHost {
    /// Normalised host (see the module docs).
    pub host: String,
    pub port: u16,
    pub fingerprint: Fingerprint,
    /// Date the pin was stored (`YYYY-MM-DD`, UTC), empty if unknown.
    pub added: String,
    pub kind: PinKind,
}

/// Result of comparing a server certificate with the pin file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinStatus {
    /// Pinned and equal.
    Trusted,
    /// No pin for this host and port.
    Unknown,
    /// Pinned, but the server shows a different certificate.
    Changed { previous: Fingerprint },
}

/// Result of comparing a server key of a given [`PinKind`] with the pin file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyPinStatus {
    /// Pinned with the same kind and equal.
    Trusted,
    /// No pin for this host and port.
    Unknown,
    /// Pinned, but with another fingerprint or another kind (e.g. a TLS certificate where the server now offers
    /// only the legacy mode).
    Changed {
        previous: Fingerprint,
        previous_kind: PinKind,
    },
}

/// The pin file. Cheap to clone; every call reads the file again (it is small and rarely used).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownHosts {
    path: PathBuf,
}

impl KnownHosts {
    /// Recommended file name.
    pub const FILE_NAME: &'static str = "rdp_known_hosts.toml";

    /// Uses `path` (created on the first [`KnownHosts::trust`]).
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Compares the certificate `fingerprint` with the pin for `host:port` (a legacy RSA key pin counts as
    /// changed).
    pub fn check(
        &self,
        host: &str,
        port: u16,
        fingerprint: &Fingerprint,
    ) -> Result<PinStatus, KnownHostsError> {
        Ok(
            match self.check_key(host, port, PinKind::Certificate, fingerprint)? {
                KeyPinStatus::Trusted => PinStatus::Trusted,
                KeyPinStatus::Unknown => PinStatus::Unknown,
                KeyPinStatus::Changed { previous, .. } => PinStatus::Changed { previous },
            },
        )
    }

    /// Compares `fingerprint` of the given kind with the pin for `host:port`.
    pub fn check_key(
        &self,
        host: &str,
        port: u16,
        kind: PinKind,
        fingerprint: &Fingerprint,
    ) -> Result<KeyPinStatus, KnownHostsError> {
        Ok(match self.get(host, port)? {
            None => KeyPinStatus::Unknown,
            Some(k) if k.kind == kind && k.fingerprint == *fingerprint => KeyPinStatus::Trusted,
            Some(k) => KeyPinStatus::Changed {
                previous: k.fingerprint,
                previous_kind: k.kind,
            },
        })
    }

    /// The pin for `host:port`, if any.
    pub fn get(&self, host: &str, port: u16) -> Result<Option<KnownHost>, KnownHostsError> {
        let key = host_key(host, port);
        Ok(self
            .list()?
            .into_iter()
            .find(|k| host_key(&k.host, k.port) == key))
    }

    /// All pins, in file order.
    pub fn list(&self) -> Result<Vec<KnownHost>, KnownHostsError> {
        let doc = self.read()?;
        let Some(hosts) = doc.get("hosts") else {
            return Ok(Vec::new());
        };
        let hosts = hosts
            .as_table_like()
            .ok_or_else(|| KnownHostsError::Invalid("`hosts` is not a table".into()))?;
        let mut out = Vec::new();
        for (key, item) in hosts.iter() {
            let (host, port) = split_key(key)
                .ok_or_else(|| KnownHostsError::Invalid(format!("bad key `{key}`")))?;
            let fp = item
                .get("sha256")
                .and_then(Item::as_str)
                .and_then(Fingerprint::from_hex)
                .ok_or_else(|| KnownHostsError::Invalid(format!("`{key}`: no valid sha256")))?;
            let added = item
                .get("added")
                .and_then(Item::as_str)
                .unwrap_or_default()
                .to_owned();
            let kind = PinKind::from_file(item.get("kind").and_then(Item::as_str))
                .ok_or_else(|| KnownHostsError::Invalid(format!("`{key}`: unknown kind")))?;
            out.push(KnownHost {
                host,
                port,
                fingerprint: fp,
                added,
                kind,
            });
        }
        Ok(out)
    }

    /// Pins the certificate `fingerprint` for `host:port` (replaces an existing pin).
    pub fn trust(
        &self,
        host: &str,
        port: u16,
        fingerprint: &Fingerprint,
    ) -> Result<(), KnownHostsError> {
        self.trust_key(host, port, PinKind::Certificate, fingerprint)
    }

    /// Pins `fingerprint` of the given kind for `host:port` (replaces an existing pin of any kind).
    pub fn trust_key(
        &self,
        host: &str,
        port: u16,
        kind: PinKind,
        fingerprint: &Fingerprint,
    ) -> Result<(), KnownHostsError> {
        let _guard = WRITE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let mut doc = self.read()?;
        // Validate the existing entries before touching anything.
        self.list()?;
        if doc.get("hosts").is_none() {
            let mut t = Table::new();
            t.set_implicit(true);
            doc.insert("hosts", Item::Table(t));
        }
        let hosts = doc
            .get_mut("hosts")
            .and_then(Item::as_table_mut)
            .ok_or_else(|| KnownHostsError::Invalid("`hosts` is not a table".into()))?;
        let key = host_key(host, port);
        let mut entry = Table::new();
        entry.insert("sha256", value(fingerprint.to_hex()));
        entry.insert("added", value(today()));
        if kind == PinKind::RsaKey {
            entry.insert("kind", value(KIND_RSA_KEY));
        }
        hosts.insert(&key, Item::Table(entry));
        self.write(&doc)
    }

    /// Removes the pin for `host:port`; `false` if there was none.
    pub fn remove(&self, host: &str, port: u16) -> Result<bool, KnownHostsError> {
        let _guard = WRITE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let mut doc = self.read()?;
        self.list()?;
        let key = host_key(host, port);
        let removed = doc
            .get_mut("hosts")
            .and_then(Item::as_table_mut)
            .and_then(|t| t.remove(&key))
            .is_some();
        if removed {
            self.write(&doc)?;
        }
        Ok(removed)
    }

    fn read(&self) -> Result<DocumentMut, KnownHostsError> {
        match fs::read_to_string(&self.path) {
            Ok(text) => text
                .parse::<DocumentMut>()
                .map_err(|e| KnownHostsError::Invalid(e.to_string())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(DocumentMut::new()),
            Err(e) => Err(KnownHostsError::Io(e)),
        }
    }

    fn write(&self, doc: &DocumentMut) -> Result<(), KnownHostsError> {
        let mut text = doc.to_string();
        // The header is part of the first entry's decoration; put it back if that entry was removed.
        if !text.starts_with('#') {
            text.insert_str(0, HEADER);
        }
        write_atomically(&self.path, text.as_bytes()).map_err(KnownHostsError::Io)
    }
}

const HEADER: &str = "# Tangram Terminal: trusted RDP server certificates (SHA-256 over the DER certificate), per host:port.\n\
                      # Remove an entry to be asked again on the next connection.\n";

/// `host:port` key: lower case, no trailing dot, IPv6 literal in brackets.
pub(crate) fn host_key(host: &str, port: u16) -> String {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let h = h.trim_start_matches('[').trim_end_matches(']');
    if h.contains(':') {
        format!("[{h}]:{port}")
    } else {
        format!("{h}:{port}")
    }
}

fn split_key(key: &str) -> Option<(String, u16)> {
    let (host, port) = key.rsplit_once(':')?;
    let port = port.parse().ok()?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() {
        return None;
    }
    Some((host.to_owned(), port))
}

/// Writes `data` to a temporary file next to `file`, flushes it and renames it over `file`.
pub(crate) fn write_atomically(file: &Path, data: &[u8]) -> io::Result<()> {
    let dir = file.parent().unwrap_or_else(|| Path::new("."));
    if !dir.as_os_str().is_empty() {
        fs::create_dir_all(dir)?;
    }
    let base = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "tangram-rdp".to_owned());
    let tmp = dir.join(format!(".{base}.tangram-tmp-{}", std::process::id()));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, file).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// Today's date (UTC) as `YYYY-MM-DD`.
fn today() -> String {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() / 86_400)
        .unwrap_or(0);
    civil_date(days)
}

/// Days since 1970-01-01 → `YYYY-MM-DD` (proleptic Gregorian calendar, H. Hinnant's algorithm).
fn civil_date(days: u64) -> String {
    let z = i64::try_from(days).unwrap_or(0) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// Path of the pin file in a fresh test folder (the folder `sub` below it does not exist yet).
    fn temp_file(name: &str) -> (tangram_testutil::TestDir, PathBuf) {
        let dir = tangram_testutil::TestDir::new(&format!("rdp-kh-{name}"));
        let path = dir.join("sub").join(KnownHosts::FILE_NAME);
        (dir, path)
    }

    #[test]
    fn dates() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(19_723), "2024-01-01");
        assert_eq!(civil_date(20_425), "2025-12-03");
        assert_eq!(civil_date(11_016), "2000-02-29");
    }

    #[test]
    fn keys() {
        assert_eq!(host_key("Server.Example.", 3389), "server.example:3389");
        assert_eq!(host_key("::1", 3391), "[::1]:3391");
        assert_eq!(host_key("[FE80::1]", 3389), "[fe80::1]:3389");
        assert_eq!(split_key("[fe80::1]:3389"), Some(("fe80::1".into(), 3389)));
        assert_eq!(split_key("a:b"), None);
        assert_eq!(split_key(":3389"), None);
    }

    #[test]
    fn trust_check_change_remove() {
        let (_dir, path) = temp_file("cycle");
        let kh = KnownHosts::new(&path);
        let a = Fingerprint::of(b"a");
        let b = Fingerprint::of(b"b");
        assert_eq!(kh.check("Host", 3389, &a).unwrap(), PinStatus::Unknown);
        kh.trust("Host", 3389, &a).unwrap();
        kh.trust("::1", 3391, &b).unwrap();
        assert_eq!(kh.check("host", 3389, &a).unwrap(), PinStatus::Trusted);
        assert_eq!(kh.check("HOST.", 3389, &a).unwrap(), PinStatus::Trusted);
        assert_eq!(kh.check("host", 3390, &a).unwrap(), PinStatus::Unknown);
        assert_eq!(
            kh.check("host", 3389, &b).unwrap(),
            PinStatus::Changed { previous: a }
        );
        assert_eq!(kh.check("[::1]", 3391, &b).unwrap(), PinStatus::Trusted);
        // Replace and survive a reload.
        kh.trust("host", 3389, &b).unwrap();
        let list = KnownHosts::new(&path).list().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].host, "host");
        assert_eq!(list[1].host, "::1");
        assert_eq!(list[0].fingerprint, b);
        assert_eq!(list[0].added.len(), 10);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# Tangram Terminal"), "{text}");
        assert!(text.contains("[hosts.\"host:3389\"]"), "{text}");
        assert!(kh.remove("host", 3389).unwrap());
        assert!(!kh.remove("host", 3389).unwrap());
        assert_eq!(kh.list().unwrap().len(), 1);
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .starts_with("# Tangram Terminal")
        );
        // No temporary files left.
        let dir = path.parent().unwrap();
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    }

    #[test]
    fn legacy_key_pins_and_kind_changes() {
        let (_dir, path) = temp_file("kinds");
        let kh = KnownHosts::new(&path);
        let cert = Fingerprint::of(b"cert");
        let key = Fingerprint::of(b"key");
        kh.trust("old", 3389, &cert).unwrap();
        // TLS before, legacy now: a change with the certificate as the previous pin (possible downgrade).
        assert_eq!(
            kh.check_key("old", 3389, PinKind::RsaKey, &key).unwrap(),
            KeyPinStatus::Changed {
                previous: cert,
                previous_kind: PinKind::Certificate
            }
        );
        kh.trust_key("old", 3389, PinKind::RsaKey, &key).unwrap();
        assert_eq!(
            kh.check_key("old", 3389, PinKind::RsaKey, &key).unwrap(),
            KeyPinStatus::Trusted
        );
        // The same bytes as a certificate are not trusted, and the TLS check sees a change.
        assert_eq!(
            kh.check("old", 3389, &key).unwrap(),
            PinStatus::Changed { previous: key }
        );
        let list = kh.list().unwrap();
        assert_eq!(list[0].kind, PinKind::RsaKey);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("kind = \"rdp-rsa\""), "{text}");
        // Back to TLS: the kind line goes away.
        kh.trust("old", 3389, &cert).unwrap();
        assert_eq!(kh.list().unwrap()[0].kind, PinKind::Certificate);
        assert!(!fs::read_to_string(&path).unwrap().contains("kind"));
        // Unknown kinds are an error (never overwritten).
        fs::write(
            &path,
            "[hosts.\"x:1\"]\nsha256 = \"".to_owned() + &cert.to_hex() + "\"\nkind = \"new\"\n",
        )
        .unwrap();
        assert!(matches!(kh.list(), Err(KnownHostsError::Invalid(_))));
    }

    #[test]
    fn broken_file_is_an_error_and_kept() {
        let (_dir, path) = temp_file("broken");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "[hosts.\"x:1\"]\nsha256 = \"zz\"\n").unwrap();
        let kh = KnownHosts::new(&path);
        assert!(matches!(
            kh.check("x", 1, &Fingerprint::of(b"a")),
            Err(KnownHostsError::Invalid(_))
        ));
        assert!(kh.trust("y", 2, &Fingerprint::of(b"a")).is_err());
        fs::write(&path, "this is not toml [").unwrap();
        assert!(kh.trust("y", 2, &Fingerprint::of(b"a")).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "this is not toml [");
    }

    #[test]
    fn keeps_unrelated_content_and_comments() {
        let (_dir, path) = temp_file("keep");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let fp = Fingerprint::of(b"x");
        fs::write(
            &path,
            format!("# my note\n[hosts.\"a:1\"]\nsha256 = \"{}\"\n", fp.to_hex()),
        )
        .unwrap();
        let kh = KnownHosts::new(&path);
        kh.trust("b", 2, &fp).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("# my note"), "{text}");
        assert_eq!(kh.list().unwrap().len(), 2);
    }
}
