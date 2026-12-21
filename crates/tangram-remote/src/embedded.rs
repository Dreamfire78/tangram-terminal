//! The helper binaries this program carries (embedded by `build.rs`) and their identity (SHA-256).

use std::sync::OnceLock;

use sha2::{Digest, Sha256};

mod generated {
    include!(concat!(env!("OUT_DIR"), "/embedded.rs"));
}

/// One helper binary for one architecture.
#[derive(Debug)]
pub struct HelperBinary {
    /// Architecture as `uname -m` prints it (`x86_64`, `aarch64`).
    pub arch: &'static str,
    /// The executable file, as embedded in this program.
    pub bytes: &'static [u8],
    /// Session protocol generation of this helper: the embedded ones are built from this
    /// workspace, so [`tangram_proto::session::SESSION_GENERATION`]; tests set another one.
    pub session_generation: u16,
    sha: OnceLock<String>,
}

impl HelperBinary {
    /// A binary for `arch` with the session protocol generation of this build.
    pub const fn new(arch: &'static str, bytes: &'static [u8]) -> Self {
        Self {
            arch,
            bytes,
            session_generation: tangram_proto::session::SESSION_GENERATION,
            sha: OnceLock::new(),
        }
    }

    /// The same binary with another session protocol generation (tests of an incompatible update).
    #[must_use]
    pub const fn with_session_generation(mut self, generation: u16) -> Self {
        self.session_generation = generation;
        self
    }

    /// SHA-256 of the bytes, lower-case hex (computed once).
    pub fn sha256(&self) -> &str {
        self.sha.get_or_init(|| sha256_hex(self.bytes))
    }

    /// Size in bytes.
    pub fn len(&self) -> u64 {
        self.bytes.len() as u64
    }

    /// Whether the binary has no byte.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

/// SHA-256 of `bytes` as lower-case hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    tangram_base::hex::encode(&Sha256::digest(bytes))
}

/// The binaries a hub can install. The program uses [`Catalog::embedded`]; tests make their own.
#[derive(Debug, Default)]
pub struct Catalog {
    items: Vec<HelperBinary>,
}

impl Catalog {
    /// What `build.rs` embedded (may be empty: "helper not included").
    pub fn embedded() -> &'static Catalog {
        static C: OnceLock<Catalog> = OnceLock::new();
        C.get_or_init(|| Catalog {
            items: generated::EMBEDDED
                .iter()
                .map(|(arch, bytes)| HelperBinary::new(arch, bytes))
                .collect(),
        })
    }

    /// A set of the given binaries, one per architecture.
    pub fn new(items: Vec<HelperBinary>) -> Self {
        Self { items }
    }

    /// The binary for an architecture as `uname -m` prints it. `amd64` and `arm64` are accepted as aliases.
    pub fn for_arch(&self, uname_m: &str) -> Option<&HelperBinary> {
        let arch = normalize_arch(uname_m)?;
        self.items.iter().find(|b| b.arch == arch)
    }

    /// Whether any helper is included.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Architectures included (`x86_64`, `aarch64`).
    pub fn arches(&self) -> Vec<&'static str> {
        self.items.iter().map(|b| b.arch).collect()
    }
}

/// `uname -m` → the architecture name of the helper builds; `None` for architectures without a build.
pub fn normalize_arch(uname_m: &str) -> Option<&'static str> {
    match uname_m.trim() {
        "x86_64" | "amd64" => Some("x86_64"),
        "aarch64" | "arm64" | "aarch64_be" => {
            // Big-endian ARM has no build.
            (uname_m.trim() != "aarch64_be").then_some("aarch64")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_of_known_input() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let b = HelperBinary::new("x86_64", b"abc");
        assert_eq!(b.sha256(), sha256_hex(b"abc"));
        assert_eq!(b.len(), 3);
    }

    #[test]
    fn arch_names() {
        assert_eq!(normalize_arch("x86_64\n"), Some("x86_64"));
        assert_eq!(normalize_arch("amd64"), Some("x86_64"));
        assert_eq!(normalize_arch("aarch64"), Some("aarch64"));
        assert_eq!(normalize_arch("arm64"), Some("aarch64"));
        assert_eq!(normalize_arch("aarch64_be"), None);
        assert_eq!(normalize_arch("armv7l"), None);
        assert_eq!(normalize_arch("riscv64"), None);
        let c = Catalog::new(vec![HelperBinary::new("aarch64", b"a")]);
        assert!(c.for_arch("arm64").is_some());
        assert!(c.for_arch("x86_64").is_none());
    }

    #[test]
    fn embedded_catalog_is_consistent() {
        // Whatever build.rs found: every entry is a known architecture and not empty.
        for a in Catalog::embedded().arches() {
            assert!(normalize_arch(a).is_some(), "{a}");
            assert!(
                Catalog::embedded()
                    .for_arch(a)
                    .is_some_and(|b| !b.is_empty())
            );
        }
    }
}
