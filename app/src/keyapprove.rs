//! The key files on other computers the user agreed to open: the [`tangram_ssh::KeyApprovals`] of the
//! SSH manager, kept in `key_paths.toml` of the configuration folder (also in portable mode, where that folder is
//! the portable one). A path is remembered in one spelling ([`tangram_base::netpath::compare_key`]), so `//srv/x`
//! and `\\srv\x` are the same answer and a changed path asks again.

use std::path::Path;

use tangram_config::{KeyPaths, Paths, approve_key_path};

/// The answers in `key_paths.toml` of `paths`. The file is read at every check (rare: only key files of linked
/// connection files and imports that are not on this computer), so a removed line counts at once.
pub(crate) struct KeyApprovalFile {
    paths: Paths,
}

impl KeyApprovalFile {
    pub(crate) fn new(paths: Paths) -> Self {
        Self { paths }
    }
}

fn key_of(path: &Path) -> String {
    tangram_base::netpath::compare_key(&path.to_string_lossy())
}

impl tangram_ssh::KeyApprovals for KeyApprovalFile {
    fn is_approved(&self, path: &Path) -> bool {
        KeyPaths::load(&self.paths).is_approved(&key_of(path))
    }

    fn approve(&self, path: &Path) {
        if let Err(e) = approve_key_path(&self.paths, &key_of(path)) {
            // The question just comes again next time.
            eprintln!(
                "key file approval not saved: {}",
                e.message.resolve_in(tangram_i18n::Lang::En)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_ssh::KeyApprovals;

    #[test]
    fn an_approval_holds_for_its_path_in_any_spelling_and_survives_a_restart() {
        let dir = tangram_testutil::TestDir::new("keyapprove");
        let paths = Paths::in_home(dir.path());
        let store = KeyApprovalFile::new(paths.clone());
        let p = Path::new(r"\\srv\share\k");
        assert!(!store.is_approved(p));
        store.approve(p);
        // A new store reads the file again (a restart of the program).
        let again = KeyApprovalFile::new(paths);
        assert!(again.is_approved(p));
        #[cfg(windows)]
        assert!(again.is_approved(Path::new("//SRV/share/k")));
        assert!(
            !again.is_approved(Path::new(r"\\srv\share\k2")),
            "a changed path asks again"
        );
    }
}
