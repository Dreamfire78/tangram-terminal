//! RDS license cache (MS-RDPELE): licenses a server issued to this client, so it is not asked for a new one on
//! every connection. Stored in the state folder as `rdp_licenses.toml`:
//!
//! ```toml
//! hardware_id = "<32 hex digits>"   # random per installation, licenses are bound to it
//! [[license]]
//! version = 393216
//! scope = "microsoft.com"
//! company = "Microsoft Corporation"
//! product_id = "A02"
//! data = "<hex>"
//! ```
//!
//! A license is no secret (the server signs it for the client's hardware id); it holds the server's license
//! server data. Errors never fail a connection: without a cache the server just issues a new license.

use std::fmt;
use std::fs;
use std::io;
use std::panic::RefUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ironrdp_connector::{ConnectorResult, LicenseCache};
use ironrdp_pdu::rdp::server_license::LicenseInformation;
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, value};

use crate::known_hosts::write_atomically;
use tangram_base::hex::{decode as hex_decode, encode as hex_encode};

/// At most this many licenses are kept (the oldest go first).
const MAX_LICENSES: usize = 32;

/// The license cache file. Cheap to clone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseStore {
    path: PathBuf,
}

/// One stored license.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    version: u32,
    scope: String,
    company: String,
    product_id: String,
    data: Vec<u8>,
}

#[derive(Debug, Default)]
struct Contents {
    hardware_id: Option<[u32; 4]>,
    licenses: Vec<Entry>,
}

static LOCK: Mutex<()> = Mutex::new(());

impl LicenseStore {
    /// Recommended file name (in the state folder).
    pub const FILE_NAME: &'static str = "rdp_licenses.toml";

    /// A store in the file `path`; the file is created when the first license is stored.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Path of the file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The client hardware id the licenses are bound to: read from the file, or created randomly and stored.
    /// All zero if the file cannot be read or written (the server then simply issues a new license).
    pub(crate) fn hardware_id(&self) -> [u32; 4] {
        let _g = tangram_base::lock(&LOCK);
        let mut c = match self.read() {
            Ok(c) => c,
            Err(_) => return [0; 4],
        };
        if let Some(id) = c.hardware_id {
            return id;
        }
        let mut bytes = [0u8; 16];
        if getrandom::fill(&mut bytes).is_err() {
            return [0; 4];
        }
        let mut id = [0u32; 4];
        for (w, chunk) in id.iter_mut().zip(bytes.as_chunks::<4>().0) {
            *w = u32::from_le_bytes(*chunk);
        }
        c.hardware_id = Some(id);
        match self.write(&c) {
            Ok(()) => id,
            Err(_) => [0; 4],
        }
    }

    fn get(&self, info: &LicenseInformation) -> Option<Vec<u8>> {
        let _g = tangram_base::lock(&LOCK);
        let c = self.read().ok()?;
        c.licenses
            .into_iter()
            .find(|e| matches(e, info))
            .map(|e| e.data)
    }

    fn store(&self, info: LicenseInformation) -> io::Result<()> {
        let _g = tangram_base::lock(&LOCK);
        let mut c = self.read()?;
        c.licenses.retain(|e| !matches(e, &info));
        c.licenses.push(Entry {
            version: info.version,
            scope: info.scope,
            company: info.company_name,
            product_id: info.product_id,
            data: info.license_info,
        });
        if c.licenses.len() > MAX_LICENSES {
            let excess = c.licenses.len() - MAX_LICENSES;
            c.licenses.drain(..excess);
        }
        self.write(&c)
    }

    fn read(&self) -> io::Result<Contents> {
        let text = match fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Contents::default()),
            Err(e) => return Err(e),
        };
        let doc: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| {
            io::Error::new(io::ErrorKind::InvalidData, e.to_string())
        })?;
        let mut c = Contents {
            hardware_id: doc
                .get("hardware_id")
                .and_then(Item::as_str)
                .and_then(parse_hardware_id),
            licenses: Vec::new(),
        };
        if let Some(arr) = doc.get("license").and_then(Item::as_array_of_tables) {
            for t in arr.iter() {
                let s = |k: &str| t.get(k).and_then(Item::as_str).map(str::to_owned);
                let (Some(scope), Some(company), Some(product_id), Some(data)) =
                    (s("scope"), s("company"), s("product_id"), s("data"))
                else {
                    continue;
                };
                let Some(version) = t
                    .get("version")
                    .and_then(Item::as_integer)
                    .and_then(|v| u32::try_from(v).ok())
                else {
                    continue;
                };
                let Some(data) = hex_decode(&data) else {
                    continue;
                };
                c.licenses.push(Entry {
                    version,
                    scope,
                    company,
                    product_id,
                    data,
                });
            }
        }
        Ok(c)
    }

    fn write(&self, c: &Contents) -> io::Result<()> {
        let mut doc = DocumentMut::new();
        doc.decor_mut().set_prefix(
            "# Tangram Terminal: RDS licenses issued to this client by RDP servers. Safe to delete.\n",
        );
        if let Some(id) = c.hardware_id {
            let hex: String = id.iter().map(|w| format!("{w:08x}")).collect();
            doc.insert("hardware_id", value(hex));
        }
        let mut arr = ArrayOfTables::new();
        for e in &c.licenses {
            let mut t = Table::new();
            t.insert("version", value(i64::from(e.version)));
            t.insert("scope", value(e.scope.clone()));
            t.insert("company", value(e.company.clone()));
            t.insert("product_id", value(e.product_id.clone()));
            t.insert("data", value(hex_encode(&e.data)));
            arr.push(t);
        }
        if !arr.is_empty() {
            doc.insert("license", Item::ArrayOfTables(arr));
        }
        write_atomically(&self.path, doc.to_string().as_bytes())
    }
}

fn matches(e: &Entry, info: &LicenseInformation) -> bool {
    e.version == info.version
        && e.scope == info.scope
        && e.company == info.company_name
        && e.product_id == info.product_id
}

fn parse_hardware_id(s: &str) -> Option<[u32; 4]> {
    if s.len() != 32 {
        return None;
    }
    let mut id = [0u32; 4];
    for (i, w) in id.iter_mut().enumerate() {
        *w = u32::from_str_radix(s.get(i * 8..i * 8 + 8)?, 16).ok()?;
    }
    Some(id)
}

/// Adapter to IronRDP's `LicenseCache` (errors are swallowed: a failing cache must not fail the connection).
pub(crate) struct Cache(pub(crate) LicenseStore);

impl fmt::Debug for Cache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Cache").field(&self.0.path).finish()
    }
}

impl RefUnwindSafe for Cache {}

impl LicenseCache for Cache {
    fn get_license(&self, info: LicenseInformation) -> ConnectorResult<Option<Vec<u8>>> {
        Ok(self.0.get(&info))
    }

    fn store_license(&self, info: LicenseInformation) -> ConnectorResult<()> {
        let _ = self.0.store(info);
        Ok(())
    }
}

pub(crate) fn cache(store: &LicenseStore) -> Arc<dyn LicenseCache> {
    Arc::new(Cache(store.clone()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn info(scope: &str, data: &[u8]) -> LicenseInformation {
        LicenseInformation {
            version: 0x0006_0000,
            scope: scope.into(),
            company_name: "Microsoft Corporation".into(),
            product_id: "A02".into(),
            license_info: data.to_vec(),
        }
    }

    #[test]
    fn store_get_replace_and_hardware_id() {
        let dir = tangram_testutil::TestDir::new("rdp-lic");
        let store = LicenseStore::new(dir.join(LicenseStore::FILE_NAME));
        let cache = cache(&store);
        assert_eq!(cache.get_license(info("microsoft.com", &[])).unwrap(), None);
        let id = store.hardware_id();
        assert_ne!(id, [0; 4]);
        assert_eq!(store.hardware_id(), id, "stable");
        cache
            .store_license(info("microsoft.com", &[1, 2, 3]))
            .unwrap();
        cache.store_license(info("other", &[9])).unwrap();
        cache.store_license(info("microsoft.com", &[4, 5])).unwrap();
        let again = LicenseStore::new(store.path());
        assert_eq!(again.get(&info("microsoft.com", &[])), Some(vec![4, 5]));
        assert_eq!(again.get(&info("other", &[])), Some(vec![9]));
        assert_eq!(again.hardware_id(), id, "kept when licenses are written");
        assert_eq!(again.read().unwrap().licenses.len(), 2);
    }

    #[test]
    fn bounded_and_broken_file() {
        let dir = tangram_testutil::TestDir::new("rdp-lic2");
        let store = LicenseStore::new(dir.join(LicenseStore::FILE_NAME));
        for i in 0..40u8 {
            store.store(info(&format!("s{i}"), &[i])).unwrap();
        }
        let c = store.read().unwrap();
        assert_eq!(c.licenses.len(), MAX_LICENSES);
        assert_eq!(c.licenses[0].scope, "s8");
        fs::write(store.path(), "not [ toml").unwrap();
        let cache = cache(&store);
        assert_eq!(cache.get_license(info("s8", &[])).unwrap(), None);
        assert!(cache.store_license(info("x", &[1])).is_ok());
        assert_eq!(store.hardware_id(), [0; 4]);
    }

    /// Linux: the licences (hardware id plus client licences, together reusable elsewhere) are only for the
    /// user (SC-07); a folder created for them is 0700.
    #[cfg(unix)]
    #[test]
    fn the_licence_file_is_only_for_the_user() {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let dir = tangram_testutil::TestDir::new("rdp-lic-mode");
        let file = dir.join("state").join(LicenseStore::FILE_NAME);
        let store = LicenseStore::new(&file);
        store.store(info("s", &[1])).unwrap();
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(&dir.join("state")), 0o700);
    }

    #[test]
    fn hex() {
        assert_eq!(
            hex_decode(&hex_encode(&[0, 255, 16])),
            Some(vec![0, 255, 16])
        );
        assert_eq!(hex_decode("abc"), None);
        assert_eq!(parse_hardware_id(&"0".repeat(32)), Some([0; 4]));
        assert_eq!(parse_hardware_id("12"), None);
    }
}
