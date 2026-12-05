//! Test helper: a self-deleting temporary folder (shared guard from `tangram-testutil`).

use std::path::Path;

pub(crate) struct TempDir(tangram_testutil::TestDir);

impl TempDir {
    pub(crate) fn new() -> Self {
        Self(tangram_testutil::TestDir::new("state"))
    }

    pub(crate) fn path(&self) -> &Path {
        self.0.path()
    }
}
