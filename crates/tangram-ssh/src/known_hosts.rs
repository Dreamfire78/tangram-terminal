//! `known_hosts` handling compatible with OpenSSH.
//!
//! Supported: plain and hashed (`|1|salt|hash`) host names, patterns with `*`, `?` and `!`
//! negation, several patterns per line, non-standard ports (`[host]:port`), `@revoked` lines.
//! `@cert-authority` lines are skipped (host certificates are not supported).
//!
//! New entries are appended with a single write (an existing file is never rewritten for that);
//! removing an entry writes a temporary file next to the original and renames it over the
//! original, so the file is never left half-written.
//!
//! Files can be marked read-only ([`HostsFile::read_only`]): they are checked like the others but
//! never changed (the user's shared `~/.ssh/known_hosts` while the program keeps its own file, as
//! in portable mode). An entry of such a file that the user explicitly replaced is not removed;
//! instead a replacement record ([`record_replaced`]) is appended to a changeable file. The
//! record is a comment line for OpenSSH (`#@tangram-replaced <host> <key>`) and hides exactly
//! this host name with exactly this key in the read-only files. Records are only honoured in
//! changeable files and only applied to read-only files. In addition, a changeable file that has
//! an entry for the host with the presented key type decides alone for that type (see
//! [`check_files`]). Without read-only files nothing changes compared to plain OpenSSH
//! semantics.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use data_encoding::BASE64;
use hmac::{KeyInit, Mac};
use russh::keys::{Algorithm, HashAlg, PublicKey};

type HmacSha1 = hmac::Hmac<sha1::Sha1>;

/// Start of a replacement record line (a comment for OpenSSH).
const REPLACED_MARKER: &str = "#@tangram-replaced";

/// A known_hosts file to check, and whether it may be changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostsFile {
    /// The file.
    pub path: PathBuf,
    /// Only read, never changed. Replacement records in the changeable files hide single
    /// entries of it.
    pub read_only: bool,
}

impl HostsFile {
    /// A file that may be changed.
    pub fn changeable(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            read_only: false,
        }
    }

    /// A file that is only read.
    pub fn read_only(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            read_only: true,
        }
    }
}

/// Result of looking up a server key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostKeyStatus {
    /// The key is known for this host.
    Known {
        /// File with the matching entry.
        file: PathBuf,
        /// 1-based line number.
        line: usize,
    },
    /// The host has no key of this type. `other_types` lists key types that are known for
    /// the host (OpenSSH warns about that, too).
    Unknown {
        /// Known key types of the host, e.g. `ecdsa-sha2-nistp256`.
        other_types: Vec<String>,
    },
    /// A different key of the same type is stored for the host: possible man-in-the-middle
    /// attack or reinstalled server.
    Changed {
        /// File with the old entry.
        file: PathBuf,
        /// 1-based line number of the old entry.
        line: usize,
        /// The stored (old) key.
        old_key: Box<PublicKey>,
    },
    /// The key is marked `@revoked`.
    Revoked {
        /// File with the `@revoked` line.
        file: PathBuf,
        /// 1-based line number.
        line: usize,
    },
}

/// Errors when changing a known_hosts file.
#[derive(Debug)]
pub enum KnownHostsError {
    /// Reading or writing the file failed.
    Io(io::Error),
    /// The line does not exist or no longer contains the expected host and key (the file was
    /// changed in the meantime). Nothing was changed.
    EntryNotFound,
    /// The key could not be encoded.
    Encode(String),
    /// The entry is in a read-only file and there is no changeable file to record the
    /// replacement in. Nothing was changed.
    ReadOnly,
}

impl std::fmt::Display for KnownHostsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KnownHostsError::Io(e) => write!(f, "known_hosts: file error: {e}"),
            KnownHostsError::EntryNotFound => write!(
                f,
                "known_hosts: entry not found (the file was changed in the meantime); nothing removed"
            ),
            KnownHostsError::Encode(e) => write!(f, "known_hosts: invalid key: {e}"),
            KnownHostsError::ReadOnly => write!(
                f,
                "known_hosts: the entry is in a read-only file and there is no own file to record the replacement in; nothing changed"
            ),
        }
    }
}

impl std::error::Error for KnownHostsError {}

impl From<io::Error> for KnownHostsError {
    fn from(e: io::Error) -> Self {
        KnownHostsError::Io(e)
    }
}

/// The name under which a host is stored: `host` for port 22, otherwise `[host]:port`.
/// Host names are compared case-insensitively, so the name is lower-cased.
pub fn lookup_name(host: &str, port: u16) -> String {
    let host = host.to_ascii_lowercase();
    if port == 22 {
        host
    } else {
        format!("[{host}]:{port}")
    }
}

/// SHA256 fingerprint as OpenSSH prints it (`SHA256:…`).
pub fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

/// Key type name as used in known_hosts (`ssh-ed25519`, `ssh-rsa`, …).
pub fn key_type(key: &PublicKey) -> String {
    normalize_algorithm(key.algorithm()).as_str().to_owned()
}

/// RSA keys are stored as `ssh-rsa` regardless of the signature hash.
fn normalize_algorithm(alg: Algorithm) -> Algorithm {
    match alg {
        Algorithm::Rsa { .. } => Algorithm::Rsa { hash: None },
        other => other,
    }
}

/// Checks `key` for the host `name` (see [`lookup_name`]) against all `files` (all
/// changeable). Missing or unreadable files count as empty.
pub fn check(files: &[PathBuf], name: &str, key: &PublicKey) -> HostKeyStatus {
    check_files(&changeable_files(files), name, key)
}

/// Like [`check`], with read-only files:
///
/// * An entry of a read-only file that a replacement record of a changeable file names (same
///   host name, same key) does not count.
/// * If a changeable file has an entry for the host with the type of `key`, the changeable files
///   decide for that type: entries of that type in read-only files do not count, so a key that
///   only a read-only file knows is a change. The program's own file is the trusted source;
///   a shared file (e.g. of a foreign computer in portable mode) must not vouch for another key.
///
/// Everything else is the same: a key known in any counted entry is accepted, otherwise a
/// different key of the same type is a change, and `@revoked` in any file always rejects.
/// Without read-only files the result equals plain OpenSSH semantics.
pub fn check_files(files: &[HostsFile], name: &str, key: &PublicKey) -> HostKeyStatus {
    let key_alg = normalize_algorithm(key.algorithm());
    let mut known: Option<HostKeyStatus> = None;
    let mut changed: Option<HostKeyStatus> = None;
    let mut other_types: Vec<String> = Vec::new();

    let loaded = load_files(files);
    let replaced = replaced_keys(&loaded, name);
    let own_decides = own_has_type(&loaded, name, &key_alg);
    for (hf, text) in &loaded {
        let file = &hf.path;
        for (idx, raw) in text.lines().enumerate() {
            let Some(entry) = parse_line(raw) else {
                continue;
            };
            let line = idx + 1;
            match entry.marker {
                Marker::Revoked => {
                    // A revoked key is never accepted, whatever host the line names.
                    if entry.key.key_data() == key.key_data() {
                        return HostKeyStatus::Revoked {
                            file: file.clone(),
                            line,
                        };
                    }
                }
                Marker::CertAuthority => {}
                Marker::None => {
                    if !hosts_match(entry.hosts, name) || is_replaced(&replaced, hf, &entry) {
                        continue;
                    }
                    let entry_alg = normalize_algorithm(entry.key.algorithm());
                    if own_decides && hf.read_only && entry_alg == key_alg {
                        continue;
                    }
                    if entry.key.key_data() == key.key_data() {
                        if known.is_none() {
                            known = Some(HostKeyStatus::Known {
                                file: file.clone(),
                                line,
                            });
                        }
                    } else if entry_alg == key_alg {
                        if changed.is_none() {
                            changed = Some(HostKeyStatus::Changed {
                                file: file.clone(),
                                line,
                                old_key: Box::new(entry.key),
                            });
                        }
                    } else {
                        let t = entry_alg.as_str().to_owned();
                        if !other_types.contains(&t) {
                            other_types.push(t);
                        }
                    }
                }
            }
        }
    }
    known
        .or(changed)
        .unwrap_or(HostKeyStatus::Unknown { other_types })
}

/// Key algorithms stored for the host `name`, in file order (used to prefer these algorithms
/// in the key exchange, as OpenSSH does).
pub fn known_algorithms(files: &[PathBuf], name: &str) -> Vec<Algorithm> {
    known_algorithms_files(&changeable_files(files), name)
}

/// Like [`known_algorithms`], with read-only files; replaced entries (see [`check_files`]) do
/// not count.
pub fn known_algorithms_files(files: &[HostsFile], name: &str) -> Vec<Algorithm> {
    let mut out = Vec::new();
    let loaded = load_files(files);
    let replaced = replaced_keys(&loaded, name);
    for (hf, text) in &loaded {
        for raw in text.lines() {
            let Some(entry) = parse_line(raw) else {
                continue;
            };
            if entry.marker == Marker::None
                && hosts_match(entry.hosts, name)
                && !is_replaced(&replaced, hf, &entry)
            {
                let alg = normalize_algorithm(entry.key.algorithm());
                if !out.contains(&alg) {
                    out.push(alg);
                }
            }
        }
    }
    out
}

fn changeable_files(files: &[PathBuf]) -> Vec<HostsFile> {
    files.iter().cloned().map(HostsFile::changeable).collect()
}

/// The readable files with their text (missing or unreadable files are left out).
fn load_files(files: &[HostsFile]) -> Vec<(&HostsFile, String)> {
    files
        .iter()
        .filter_map(|f| fs::read_to_string(&f.path).ok().map(|t| (f, t)))
        .collect()
}

/// Keys that replacement records of the changeable files name for host `name`.
fn replaced_keys(loaded: &[(&HostsFile, String)], name: &str) -> Vec<PublicKey> {
    let mut out = Vec::new();
    for (hf, text) in loaded {
        if hf.read_only {
            continue;
        }
        for raw in text.lines() {
            if let Some(entry) = parse_record(raw)
                && hosts_match(entry.hosts, name)
            {
                out.push(entry.key);
            }
        }
    }
    out
}

/// Whether a changeable file has an entry for host `name` with key type `alg`.
fn own_has_type(loaded: &[(&HostsFile, String)], name: &str, alg: &Algorithm) -> bool {
    loaded
        .iter()
        .filter(|(hf, _)| !hf.read_only)
        .any(|(_, text)| {
            text.lines().filter_map(parse_line).any(|e| {
                e.marker == Marker::None
                    && hosts_match(e.hosts, name)
                    && normalize_algorithm(e.key.algorithm()) == *alg
            })
        })
}

/// Whether `entry` of `file` is hidden by a replacement record (only entries of read-only files
/// can be).
fn is_replaced(replaced: &[PublicKey], file: &HostsFile, entry: &Entry<'_>) -> bool {
    file.read_only
        && replaced
            .iter()
            .any(|k| k.key_data() == entry.key.key_data())
}

/// Parses a replacement record line (`#@tangram-replaced <host> <key>`).
fn parse_record(raw: &str) -> Option<Entry<'_>> {
    let rest = raw.trim().strip_prefix(REPLACED_MARKER)?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    parse_line(rest).filter(|e| e.marker == Marker::None)
}

/// Appends an entry for `name` with `key` to `file` (created with its directory if missing).
/// With `hashed`, the host name is stored as `|1|salt|hash` like `HashKnownHosts yes`.
pub fn append(
    file: &Path,
    name: &str,
    key: &PublicKey,
    hashed: bool,
) -> Result<(), KnownHostsError> {
    append_line(file, None, name, key, hashed)
}

/// Records in the changeable `file` that the entry for `name` with `key` of a read-only file
/// was replaced: the entry no longer counts (see [`check_files`]), so the next connection asks
/// for the new key. Nothing is written if the same record is already there. With `hashed`, the
/// host name of the record is hashed like a hashed entry.
pub fn record_replaced(
    file: &Path,
    name: &str,
    key: &PublicKey,
    hashed: bool,
) -> Result<(), KnownHostsError> {
    let exists = match fs::read_to_string(file) {
        Ok(text) => text.lines().any(|raw| {
            parse_record(raw)
                .is_some_and(|e| hosts_match(e.hosts, name) && e.key.key_data() == key.key_data())
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
    };
    if exists {
        return Ok(());
    }
    append_line(file, Some(REPLACED_MARKER), name, key, hashed)
}

/// Appends `[prefix ]host key` to `file` (created with its directory if missing).
fn append_line(
    file: &Path,
    prefix: Option<&str>,
    name: &str,
    key: &PublicKey,
    hashed: bool,
) -> Result<(), KnownHostsError> {
    check_writable_name(name)?;
    let host_field = if hashed {
        hash_host_name(name)?
    } else {
        name.to_owned()
    };
    let mut key = key.clone();
    key.set_comment("");
    let key_text = key
        .to_openssh()
        .map_err(|e| KnownHostsError::Encode(e.to_string()))?;
    let mut line = String::new();
    if let Some(dir) = file.parent()
        && !dir.as_os_str().is_empty()
    {
        // A new `~/.ssh` is only for the user (Unix 0700), as OpenSSH wants it.
        tangram_base::create_private_dirs(dir)?;
    }
    if needs_leading_newline(file)? {
        line.push('\n');
    }
    if let Some(prefix) = prefix {
        line.push_str(prefix);
        line.push(' ');
    }
    line.push_str(&host_field);
    line.push(' ');
    line.push_str(key_text.trim());
    line.push('\n');
    let mut oo = fs::OpenOptions::new();
    oo.create(true).append(true);
    // A new file is only for the user (Unix 0600); an existing one keeps its mode.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut oo, 0o600);
    let mut f = oo.open(file)?;
    // One write call for the whole line keeps concurrent appends (e.g. by OpenSSH) intact.
    f.write_all(line.as_bytes())?;
    f.sync_all()?;
    Ok(())
}

/// Refuses host names that would mean something else in a known_hosts host field: a list (`,`), patterns (`*`,
/// `?`, `!`), a comment (`#`), a hashed name (`|`), a marker (`@`), brackets outside the `[host]:port` form, white
/// space (field separator) and control characters (line ends). Written unchecked, `*,web` would make the key
/// valid for every host, also for OpenSSH sharing the file. Other characters (IDN names, `%` of IPv6 zones) stay
/// allowed, as OpenSSH writes them too. `name` is the [`lookup_name`] form.
fn check_writable_name(name: &str) -> Result<(), KnownHostsError> {
    let host = match name.strip_prefix('[') {
        Some(rest) => match rest.rsplit_once("]:") {
            Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
                host
            }
            _ => "",
        },
        None => name,
    };
    let bad = |c: char| {
        c.is_whitespace()
            || c.is_control()
            || matches!(c, ',' | '*' | '?' | '!' | '#' | '|' | '@' | '[' | ']')
    };
    if host.is_empty() || host.contains(bad) {
        return Err(KnownHostsError::Encode(format!(
            "host name {name:?} cannot be stored in known_hosts"
        )));
    }
    Ok(())
}

fn needs_leading_newline(file: &Path) -> io::Result<bool> {
    match fs::read(file) {
        Ok(bytes) => Ok(bytes.last().is_some_and(|b| *b != b'\n')),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Removes the entry for host `name` with `key` in line `line` (1-based) of `file`.
///
/// Only call this after the user explicitly confirmed it. If the line lists several plain host
/// names, only `name` is removed from it; otherwise the whole line is removed. The line must
/// still match `name` and contain `key`, otherwise nothing is changed
/// ([`KnownHostsError::EntryNotFound`]).
pub fn remove_entry(
    file: &Path,
    line: usize,
    name: &str,
    key: &PublicKey,
) -> Result<(), KnownHostsError> {
    let text = fs::read_to_string(file)?;
    let mut out = String::with_capacity(text.len());
    let mut found = false;
    for (idx, raw_with_nl) in text.split_inclusive('\n').enumerate() {
        if idx + 1 != line {
            out.push_str(raw_with_nl);
            continue;
        }
        let raw = raw_with_nl.trim_end_matches(['\n', '\r']);
        let Some(entry) = parse_line(raw) else {
            return Err(KnownHostsError::EntryNotFound);
        };
        if entry.marker != Marker::None
            || entry.key.key_data() != key.key_data()
            || !hosts_match(entry.hosts, name)
        {
            return Err(KnownHostsError::EntryNotFound);
        }
        found = true;
        let patterns: Vec<&str> = entry.hosts.split(',').collect();
        let remaining: Vec<&str> = patterns
            .iter()
            .copied()
            .filter(|p| !p.eq_ignore_ascii_case(name))
            .collect();
        let only_plain_exact_removed = remaining.len() + 1 == patterns.len()
            && !remaining.is_empty()
            && !remaining.iter().any(|p| hosts_match(p, name));
        if only_plain_exact_removed {
            // Keep the line for the other host names.
            let rest = &raw[raw.find(entry.hosts).map_or(0, |i| i + entry.hosts.len())..];
            let prefix = &raw[..raw.find(entry.hosts).unwrap_or(0)];
            out.push_str(prefix);
            out.push_str(&remaining.join(","));
            out.push_str(rest);
            out.push_str(&raw_with_nl[raw.len()..]);
        }
    }
    if !found {
        return Err(KnownHostsError::EntryNotFound);
    }
    write_atomically(file, out.as_bytes())?;
    Ok(())
}

/// Removes the stale entry reported by [`crate::DisconnectReason::HostKeyChanged`]. Only call
/// this after the user explicitly confirmed it; see [`remove_entry`].
///
/// If the entry is in a read-only file ([`crate::HostKeyMismatch::read_only`]), that file is
/// not touched: the replacement is recorded in [`crate::HostKeyMismatch::record_in`] instead
/// ([`record_replaced`]); without such a file nothing is changed ([`KnownHostsError::ReadOnly`]).
pub fn remove_changed_entry(m: &crate::HostKeyMismatch) -> Result<(), KnownHostsError> {
    let old = PublicKey::from_openssh(&m.old_key_openssh)
        .map_err(|e| KnownHostsError::Encode(e.to_string()))?;
    if m.read_only {
        let Some(own) = &m.record_in else {
            return Err(KnownHostsError::ReadOnly);
        };
        return record_replaced(own, &m.lookup_name, &old, m.hash_known_hosts);
    }
    remove_entry(&m.file, m.line, &m.lookup_name, &old)
}

/// Replaces `file` with `data` atomically ([`tangram_base::replace_file`]). The file belongs to OpenSSH as much as
/// to us: it keeps its access rights (Unix: group and mode; Windows: its access list), it is not made private.
fn write_atomically(file: &Path, data: &[u8]) -> io::Result<()> {
    let opts = tangram_base::ReplaceOptions {
        private: false,
        ..tangram_base::ReplaceOptions::private()
    };
    tangram_base::replace_file(file, data, opts).map(|_| ())
}

fn hash_host_name(name: &str) -> Result<String, KnownHostsError> {
    let mut salt = [0u8; 20];
    getrandom::fill(&mut salt).map_err(|e| KnownHostsError::Io(io::Error::other(e.to_string())))?;
    let mut mac =
        HmacSha1::new_from_slice(&salt).map_err(|e| KnownHostsError::Encode(e.to_string()))?;
    mac.update(name.as_bytes());
    let hash = mac.finalize().into_bytes();
    Ok(format!(
        "|1|{}|{}",
        BASE64.encode(&salt),
        BASE64.encode(&hash)
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Marker {
    None,
    Revoked,
    CertAuthority,
}

struct Entry<'a> {
    marker: Marker,
    hosts: &'a str,
    key: PublicKey,
}

fn parse_line(raw: &str) -> Option<Entry<'_>> {
    let line = raw.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let mut fields = line.split_ascii_whitespace();
    let mut first = fields.next()?;
    let marker = if let Some(m) = first.strip_prefix('@') {
        first = fields.next()?;
        match m.to_ascii_lowercase().as_str() {
            "revoked" => Marker::Revoked,
            "cert-authority" => Marker::CertAuthority,
            _ => return None,
        }
    } else {
        Marker::None
    };
    let key_type = fields.next()?;
    let key_b64 = fields.next()?;
    let key = PublicKey::from_openssh(&format!("{key_type} {key_b64}")).ok()?;
    Some(Entry {
        marker,
        hosts: first,
        key,
    })
}

/// Whether the comma-separated host field matches `name`: at least one positive pattern
/// matches and no negated pattern does.
fn hosts_match(hosts: &str, name: &str) -> bool {
    let mut positive = false;
    for pattern in hosts.split(',') {
        if pattern.is_empty() {
            continue;
        }
        if let Some(neg) = pattern.strip_prefix('!') {
            if pattern_match(neg, name) {
                return false;
            }
        } else if pattern.starts_with("|1|") {
            if hashed_match(pattern, name) {
                positive = true;
            }
        } else if pattern_match(pattern, name) {
            positive = true;
        }
    }
    positive
}

fn hashed_match(pattern: &str, name: &str) -> bool {
    let mut parts = pattern[3..].split('|');
    let (Some(salt), Some(hash)) = (parts.next(), parts.next()) else {
        return false;
    };
    let (Ok(salt), Ok(hash)) = (
        BASE64.decode(salt.as_bytes()),
        BASE64.decode(hash.as_bytes()),
    ) else {
        return false;
    };
    let Ok(mut mac) = HmacSha1::new_from_slice(&salt) else {
        return false;
    };
    mac.update(name.as_bytes());
    mac.verify_slice(&hash).is_ok()
}

/// Glob match with `*` and `?`, case-insensitive (OpenSSH `match_pattern`).
fn pattern_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let s: Vec<char> = name.to_ascii_lowercase().chars().collect();
    let (mut pi, mut si) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut star_si = 0usize;
    while si < s.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            star_si = si;
            pi += 1;
        } else if let Some(sp) = star {
            pi = sp + 1;
            star_si += 1;
            si = star_si;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use russh::keys::{EcdsaCurve, PrivateKey};

    use super::*;

    fn gen_key(alg: Algorithm) -> PublicKey {
        PrivateKey::random(&mut rand::rng(), alg)
            .unwrap()
            .public_key()
            .clone()
    }

    static KEY_A: LazyLock<PublicKey> = LazyLock::new(|| gen_key(Algorithm::Ed25519));
    static KEY_B: LazyLock<PublicKey> = LazyLock::new(|| gen_key(Algorithm::Ed25519));

    fn text(k: &PublicKey) -> String {
        k.to_openssh().unwrap()
    }

    fn tmp_dir(tag: &str) -> tangram_testutil::TestDir {
        tangram_testutil::TestDir::new(&format!("ssh-kh-{tag}"))
    }

    #[test]
    fn glob_patterns() {
        assert!(pattern_match("*.example.com", "a.example.com"));
        assert!(pattern_match("host?", "host1"));
        assert!(!pattern_match("host?", "host12"));
        assert!(pattern_match("HOST", "host"));
        assert!(pattern_match("*", "anything"));
        assert!(pattern_match("a*b*c", "axxbyyc"));
        assert!(!pattern_match("a*b*c", "axxbyy"));
        assert!(pattern_match("[10.0.0.*]:2222", "[10.0.0.5]:2222"));
        assert!(!pattern_match("10.0.0.*", "[10.0.0.5]:2222"));
    }

    #[test]
    fn negation_and_lists() {
        assert!(hosts_match("a,b,c", "b"));
        assert!(!hosts_match("*.lan,!secret.lan", "secret.lan"));
        assert!(hosts_match("*.lan,!secret.lan", "open.lan"));
        assert!(!hosts_match("!x", "y"), "only negated patterns never match");
    }

    #[test]
    fn lookup_name_with_port() {
        assert_eq!(lookup_name("Host.Example", 22), "host.example");
        assert_eq!(lookup_name("10.0.0.1", 2222), "[10.0.0.1]:2222");
    }

    #[test]
    fn known_unknown_changed() {
        let d = tmp_dir("kuc");
        let f = d.join("known_hosts");
        fs::write(
            &f,
            format!(
                "# comment\n\nalpha,beta {}\n[gamma]:2222 {} comment text\n",
                text(&KEY_A),
                text(&KEY_B)
            ),
        )
        .unwrap();
        let files = vec![f.clone(), d.join("missing")];
        assert_eq!(
            check(&files, "beta", &KEY_A),
            HostKeyStatus::Known {
                file: f.clone(),
                line: 3
            }
        );
        assert_eq!(
            check(&files, "[gamma]:2222", &KEY_B),
            HostKeyStatus::Known {
                file: f.clone(),
                line: 4
            }
        );
        // Same host, port 22: unknown.
        assert_eq!(
            check(&files, "gamma", &KEY_B),
            HostKeyStatus::Unknown {
                other_types: vec![]
            }
        );
        match check(&files, "alpha", &KEY_B) {
            HostKeyStatus::Changed {
                file,
                line,
                old_key,
            } => {
                assert_eq!(file, f);
                assert_eq!(line, 3);
                assert_eq!(old_key.key_data(), KEY_A.key_data());
            }
            other => panic!("expected Changed, got {other:?}"),
        }
    }

    #[test]
    fn other_key_type_is_unknown_with_hint() {
        let d = tmp_dir("other");
        let f = d.join("known_hosts");
        let ecdsa = gen_key(Algorithm::Ecdsa {
            curve: EcdsaCurve::NistP256,
        });
        fs::write(&f, format!("host {}\n", text(&ecdsa))).unwrap();
        assert_eq!(
            check(std::slice::from_ref(&f), "host", &KEY_A),
            HostKeyStatus::Unknown {
                other_types: vec!["ecdsa-sha2-nistp256".into()]
            }
        );
        assert_eq!(
            known_algorithms(&[f], "host"),
            vec![Algorithm::Ecdsa {
                curve: EcdsaCurve::NistP256
            }]
        );
    }

    #[test]
    fn revoked_wins() {
        let d = tmp_dir("rev");
        let f = d.join("known_hosts");
        fs::write(&f, format!("host {0}\n@revoked * {0}\n", text(&KEY_A))).unwrap();
        assert_eq!(
            check(std::slice::from_ref(&f), "host", &KEY_A),
            HostKeyStatus::Revoked { file: f, line: 2 }
        );
    }

    #[test]
    fn cert_authority_lines_are_skipped() {
        let d = tmp_dir("ca");
        let f = d.join("known_hosts");
        fs::write(&f, format!("@cert-authority * {}\n", text(&KEY_A))).unwrap();
        assert_eq!(
            check(&[f], "host", &KEY_A),
            HostKeyStatus::Unknown {
                other_types: vec![]
            }
        );
    }

    #[test]
    fn hashed_entries() {
        let d = tmp_dir("hash");
        let f = d.join("known_hosts");
        append(&f, "[srv]:2200", &KEY_A, true).unwrap();
        let content = fs::read_to_string(&f).unwrap();
        assert!(content.starts_with("|1|"), "{content}");
        assert!(!content.contains("srv"));
        assert!(matches!(
            check(std::slice::from_ref(&f), "[srv]:2200", &KEY_A),
            HostKeyStatus::Known { line: 1, .. }
        ));
        assert!(matches!(
            check(&[f], "srv", &KEY_A),
            HostKeyStatus::Unknown { .. }
        ));
    }

    #[test]
    fn hashed_pattern_matching() {
        // OpenSSH format: |1|base64(salt)|base64(HMAC-SHA1(key = salt, data = host name)).
        let salt = [7u8; 20];
        let mut mac = HmacSha1::new_from_slice(&salt).unwrap();
        mac.update(b"example.com");
        let hash = mac.finalize().into_bytes();
        let pattern = format!("|1|{}|{}", BASE64.encode(&salt), BASE64.encode(&hash));
        assert!(hosts_match(&pattern, "example.com"));
        assert!(!hosts_match(&pattern, "example.org"));
        assert!(!hosts_match("|1|garbage", "example.com"));
    }

    #[test]
    fn append_adds_newline_and_creates_dirs() {
        let d = tmp_dir("append");
        let f = d.join("sub").join("known_hosts");
        append(&f, "h1", &KEY_A, false).unwrap();
        // File without trailing newline (edited by hand).
        let mut content = fs::read_to_string(&f).unwrap();
        content.push_str("# no newline");
        fs::write(&f, &content).unwrap();
        append(&f, "[h2]:2222", &KEY_B, false).unwrap();
        let content = fs::read_to_string(&f).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 3, "{content}");
        assert_eq!(lines[0], format!("h1 {}", text(&KEY_A)));
        assert_eq!(lines[1], "# no newline");
        assert_eq!(lines[2], format!("[h2]:2222 {}", text(&KEY_B)));
    }

    #[test]
    fn host_names_with_pattern_or_line_characters_are_not_written() {
        // SB-05: `*,web` would make the key valid for every host.
        let d = tmp_dir("badname");
        let f = d.join("known_hosts");
        for name in [
            "*,web",
            "web,other",
            "w?b",
            "!web",
            "web #x",
            "web host",
            "web\tx",
            "web\nother ssh-ed25519 AAAA",
            "web\r",
            "|1|abc|def",
            "@revoked",
            "[*]:2222",
            "[web]:22x",
            "[web]",
            "",
        ] {
            for hashed in [false, true] {
                let e = append(&f, name, &KEY_A, hashed).unwrap_err();
                assert!(matches!(e, KnownHostsError::Encode(_)), "{name:?}: {e:?}");
                let e = record_replaced(&f, name, &KEY_A, hashed).unwrap_err();
                assert!(matches!(e, KnownHostsError::Encode(_)), "{name:?}: {e:?}");
            }
        }
        assert!(!f.exists(), "nothing written");
        assert!(matches!(
            check(std::slice::from_ref(&f), "other", &KEY_A),
            HostKeyStatus::Unknown { .. }
        ));
        // Ordinary names still work: IPv4/IPv6 (zone too), ports, IDN.
        for name in [
            "web-1.example.org",
            "10.0.0.5",
            "::1",
            "[fe80::1%eth0]:2222",
            "[h2]:2222",
            "münchen.example",
        ] {
            append(&f, name, &KEY_A, false).unwrap();
        }
        assert_eq!(fs::read_to_string(&f).unwrap().lines().count(), 6);
    }

    /// Linux: a new known_hosts file is 0600 and a new `.ssh` folder 0700; removing an entry keeps the mode of an
    /// existing file (it is OpenSSH's file as much as ours).
    #[cfg(unix)]
    #[test]
    fn new_files_are_private_and_existing_ones_keep_their_mode() {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let d = tmp_dir("modes");
        let f = d.join(".ssh").join("known_hosts");
        append(&f, "h1", &KEY_A, false).unwrap();
        append(&f, "h2", &KEY_B, false).unwrap();
        assert_eq!(mode(&f), 0o600);
        assert_eq!(mode(&d.join(".ssh")), 0o700);
        fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();
        remove_entry(&f, 1, "h1", &KEY_A).unwrap();
        assert_eq!(mode(&f), 0o644);
        assert_eq!(fs::read_dir(d.join(".ssh")).unwrap().count(), 1);
    }

    #[test]
    fn remove_whole_line_and_single_name() {
        let d = tmp_dir("remove");
        let f = d.join("known_hosts");
        let (a, b) = (text(&KEY_A), text(&KEY_B));
        fs::write(&f, format!("keep {b}\r\nold {a}\r\nx,y,z {a} c\r\n")).unwrap();
        // Wrong key: nothing happens.
        assert!(matches!(
            remove_entry(&f, 2, "old", &KEY_B),
            Err(KnownHostsError::EntryNotFound)
        ));
        remove_entry(&f, 2, "old", &KEY_A).unwrap();
        assert_eq!(
            fs::read_to_string(&f).unwrap(),
            format!("keep {b}\r\nx,y,z {a} c\r\n")
        );
        remove_entry(&f, 2, "y", &KEY_A).unwrap();
        assert_eq!(
            fs::read_to_string(&f).unwrap(),
            format!("keep {b}\r\nx,z {a} c\r\n")
        );
        // Line out of range.
        assert!(matches!(
            remove_entry(&f, 9, "x", &KEY_A),
            Err(KnownHostsError::EntryNotFound)
        ));
        // No temporary files left behind.
        assert_eq!(fs::read_dir(&d).unwrap().count(), 1);
    }

    static KEY_C: LazyLock<PublicKey> = LazyLock::new(|| gen_key(Algorithm::Ed25519));

    /// Own (changeable) file and shared (read-only) file, as in portable mode.
    fn layered(own: &Path, shared: &Path) -> Vec<HostsFile> {
        vec![HostsFile::changeable(own), HostsFile::read_only(shared)]
    }

    #[test]
    fn read_only_file_is_checked_like_the_others() {
        let d = tmp_dir("ro-check");
        let (own, shared) = (d.join("own"), d.join("shared"));
        fs::write(&shared, format!("host {}\n", text(&KEY_B))).unwrap();
        let files = layered(&own, &shared);
        // Known only in the shared file: accepted without asking.
        assert_eq!(
            check_files(&files, "host", &KEY_B),
            HostKeyStatus::Known {
                file: shared.clone(),
                line: 1
            }
        );
        // A different key: a change, reported with the shared file.
        assert!(matches!(
            check_files(&files, "host", &KEY_C),
            HostKeyStatus::Changed { file, line: 1, .. } if file == shared
        ));
        assert!(!own.exists(), "checking writes nothing");
    }

    #[test]
    fn own_entry_of_the_same_type_decides_over_read_only_files() {
        // Own file has A, shared has B, nothing replaced: the own file is the trusted source,
        // so B (only vouched for by the shared file) is a change.
        let d = tmp_dir("ro-both");
        let (own, shared) = (d.join("own"), d.join("shared"));
        fs::write(&own, format!("host {}\n", text(&KEY_A))).unwrap();
        fs::write(&shared, format!("host {}\n", text(&KEY_B))).unwrap();
        let files = layered(&own, &shared);
        assert!(matches!(
            check_files(&files, "host", &KEY_A),
            HostKeyStatus::Known { file, .. } if file == own
        ));
        assert!(matches!(
            check_files(&files, "host", &KEY_B),
            HostKeyStatus::Changed { file, line: 1, old_key } if file == own && old_key.key_data() == KEY_A.key_data()
        ));
        assert!(matches!(
            check_files(&files, "host", &KEY_C),
            HostKeyStatus::Changed { file, .. } if file == own
        ));
        // Another host, or another key type in the own file: the shared file still counts.
        fs::write(
            &shared,
            format!("host {}\nother {}\n", text(&KEY_B), text(&KEY_B)),
        )
        .unwrap();
        assert!(matches!(
            check_files(&files, "other", &KEY_B),
            HostKeyStatus::Known { file, line: 2 } if file == shared
        ));
        let ecdsa = gen_key(Algorithm::Ecdsa {
            curve: EcdsaCurve::NistP256,
        });
        fs::write(&own, format!("host {}\n", text(&ecdsa))).unwrap();
        assert!(matches!(
            check_files(&files, "host", &KEY_B),
            HostKeyStatus::Known { file, line: 1 } if file == shared
        ));
        // Without read-only files (normal mode) both files count as before.
        fs::write(&own, format!("host {}\n", text(&KEY_A))).unwrap();
        assert!(matches!(
            check(&[own.clone(), shared.clone()], "host", &KEY_B),
            HostKeyStatus::Known { file, .. } if file == shared
        ));
    }

    #[test]
    fn record_hides_exactly_this_host_and_key_of_read_only_files() {
        let d = tmp_dir("ro-record");
        let (own, shared) = (d.join("own"), d.join("shared"));
        let shared_text = format!("host,other {}\n", text(&KEY_B));
        fs::write(&shared, &shared_text).unwrap();
        record_replaced(&own, "host", &KEY_B, false).unwrap();
        let files = layered(&own, &shared);
        // The replaced entry no longer counts: the new key is asked for.
        assert_eq!(
            check_files(&files, "host", &KEY_C),
            HostKeyStatus::Unknown {
                other_types: vec![]
            }
        );
        assert_eq!(check_files(&files, "host", &KEY_B), {
            HostKeyStatus::Unknown {
                other_types: vec![],
            }
        });
        assert!(known_algorithms_files(&files, "host").is_empty());
        // The other name of the same line is not affected.
        assert!(matches!(
            check_files(&files, "other", &KEY_B),
            HostKeyStatus::Known { .. }
        ));
        assert!(matches!(
            check_files(&files, "other", &KEY_C),
            HostKeyStatus::Changed { .. }
        ));
        // After the new key was saved, the old one is a change again (as after removing it).
        append(&own, "host", &KEY_C, false).unwrap();
        assert!(matches!(
            check_files(&files, "host", &KEY_C),
            HostKeyStatus::Known { file, line: 2 } if file == own
        ));
        assert!(matches!(
            check_files(&files, "host", &KEY_B),
            HostKeyStatus::Changed { file, .. } if file == own
        ));
        // A different key added to the shared file later is not hidden by the record, but the
        // own entry of the same type decides: it is a change.
        fs::write(&shared, format!("{shared_text}host {}\n", text(&KEY_A))).unwrap();
        assert!(matches!(
            check_files(&files, "host", &KEY_A),
            HostKeyStatus::Changed { file, .. } if file == own
        ));
        // The shared file was never written.
        assert_eq!(
            fs::read_to_string(&shared).unwrap(),
            format!("{shared_text}host {}\n", text(&KEY_A))
        );
    }

    #[test]
    fn record_never_hides_entries_of_its_own_or_changeable_files() {
        let d = tmp_dir("ro-own");
        let (own, shared) = (d.join("own"), d.join("shared"));
        fs::write(&shared, format!("host {}\n", text(&KEY_B))).unwrap();
        record_replaced(&own, "host", &KEY_B, false).unwrap();
        // The server goes back to B: the user trusts it again; it is saved to the own file and
        // must count (no endless question).
        append(&own, "host", &KEY_B, false).unwrap();
        assert!(matches!(
            check_files(&layered(&own, &shared), "host", &KEY_B),
            HostKeyStatus::Known { file, line: 2 } if file == own
        ));
        // Without read-only files (normal mode) records have no effect at all.
        let plain = d.join("plain");
        fs::write(&plain, format!("host {}\n", text(&KEY_A))).unwrap();
        record_replaced(&plain, "host", &KEY_A, false).unwrap();
        assert!(matches!(
            check(std::slice::from_ref(&plain), "host", &KEY_A),
            HostKeyStatus::Known { line: 1, .. }
        ));
    }

    #[test]
    fn record_in_a_read_only_file_is_ignored() {
        let d = tmp_dir("ro-ignored");
        let (own, shared) = (d.join("own"), d.join("shared"));
        let b = text(&KEY_B);
        fs::write(&shared, format!("{REPLACED_MARKER} host {b}\nhost {b}\n")).unwrap();
        assert!(matches!(
            check_files(&layered(&own, &shared), "host", &KEY_C),
            HostKeyStatus::Changed { line: 2, .. }
        ));
    }

    #[test]
    fn revoked_in_read_only_file_still_wins_over_record() {
        let d = tmp_dir("ro-revoked");
        let (own, shared) = (d.join("own"), d.join("shared"));
        fs::write(&shared, format!("@revoked * {}\n", text(&KEY_B))).unwrap();
        record_replaced(&own, "host", &KEY_B, false).unwrap();
        append(&own, "host", &KEY_B, false).unwrap();
        assert_eq!(
            check_files(&layered(&own, &shared), "host", &KEY_B),
            HostKeyStatus::Revoked {
                file: shared,
                line: 1
            }
        );
    }

    #[test]
    fn record_is_written_once_hashed_on_request_and_kept_by_remove_entry() {
        let d = tmp_dir("ro-write");
        let (own, shared) = (d.join("sub").join("own"), d.join("shared"));
        fs::write(&shared, format!("host {}\n", text(&KEY_B))).unwrap();
        record_replaced(&own, "host", &KEY_B, false).unwrap();
        record_replaced(&own, "host", &KEY_B, false).unwrap();
        let first = fs::read_to_string(&own).unwrap();
        assert_eq!(first, format!("{REPLACED_MARKER} host {}\n", text(&KEY_B)));
        // Removing an own entry keeps the record line.
        append(&own, "host", &KEY_C, false).unwrap();
        remove_entry(&own, 2, "host", &KEY_C).unwrap();
        assert_eq!(fs::read_to_string(&own).unwrap(), first);
        // Hashed records hide the entry, too, and do not show the host name.
        let hashed = d.join("hashed");
        record_replaced(&hashed, "host", &KEY_B, true).unwrap();
        let t = fs::read_to_string(&hashed).unwrap();
        assert!(t.starts_with(&format!("{REPLACED_MARKER} |1|")), "{t}");
        assert!(!t.contains(" host "), "{t}");
        assert!(matches!(
            check_files(&layered(&hashed, &shared), "host", &KEY_C),
            HostKeyStatus::Unknown { .. }
        ));
    }

    fn mismatch(
        file: &Path,
        read_only: bool,
        record_in: Option<PathBuf>,
    ) -> crate::HostKeyMismatch {
        crate::HostKeyMismatch {
            host: "u@host".into(),
            lookup_name: "host".into(),
            key_type: key_type(&KEY_C),
            new_fingerprint: fingerprint(&KEY_C),
            old_fingerprint: fingerprint(&KEY_B),
            old_key_openssh: text(&KEY_B),
            file: file.to_path_buf(),
            line: 1,
            read_only,
            record_in,
            hash_known_hosts: false,
        }
    }

    #[test]
    fn replacing_an_entry_of_a_read_only_file_records_it_instead() {
        let d = tmp_dir("ro-replace");
        let (own, shared) = (d.join("own"), d.join("shared"));
        let shared_text = format!("host {}\n", text(&KEY_B));
        fs::write(&shared, &shared_text).unwrap();
        // No own file: nothing changes anywhere.
        assert!(matches!(
            remove_changed_entry(&mismatch(&shared, true, None)),
            Err(KnownHostsError::ReadOnly)
        ));
        assert_eq!(fs::read_to_string(&shared).unwrap(), shared_text);
        assert!(!own.exists());
        remove_changed_entry(&mismatch(&shared, true, Some(own.clone()))).unwrap();
        assert_eq!(fs::read_to_string(&shared).unwrap(), shared_text);
        assert_eq!(fs::read_dir(&d).unwrap().count(), 2, "no temporary files");
        assert_eq!(
            check_files(&layered(&own, &shared), "host", &KEY_C),
            HostKeyStatus::Unknown {
                other_types: vec![]
            }
        );
        // A changeable file is still edited as before.
        remove_changed_entry(&mismatch(&shared, false, Some(own.clone()))).unwrap();
        assert_eq!(fs::read_to_string(&shared).unwrap(), "");
    }

    #[test]
    fn fingerprint_format() {
        let fp = fingerprint(&KEY_A);
        assert!(fp.starts_with("SHA256:"), "{fp}");
        assert!(!fp.ends_with('='));
        assert_eq!(key_type(&KEY_A), "ssh-ed25519");
    }
}
