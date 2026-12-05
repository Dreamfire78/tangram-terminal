//! Git information for the build script. No dependency: the `git` program is asked; without it (no
//! Git, no repository, source archive) the commit is "unknown" and the build still works.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Placeholder when the commit cannot be determined.
pub const UNKNOWN: &str = "unknown";

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Short commit hash of `HEAD` in `dir`, with `-dirty` appended when the working tree has changes;
/// [`UNKNOWN`] if Git is missing or `dir` is no repository.
pub fn commit(dir: &Path) -> String {
    let Some(hash) = git(dir, &["rev-parse", "--short", "HEAD"]).filter(|h| !h.is_empty()) else {
        return UNKNOWN.to_owned();
    };
    // Untracked files do not count: only changes to tracked files make a build "dirty".
    let dirty =
        git(dir, &["status", "--porcelain", "--untracked-files=no"]).is_some_and(|s| !s.is_empty());
    if dirty { format!("{hash}-dirty") } else { hash }
}

/// Files whose change means the commit changed (`HEAD`, the branch reference, `packed-refs`, the index), as
/// absolute or `dir`-relative paths; empty without Git. Also correct in linked worktrees.
pub fn watched_files(dir: &Path) -> Vec<PathBuf> {
    let path = |what: &str| {
        git(dir, &["rev-parse", "--git-path", what]).map(|p| {
            let p = PathBuf::from(p);
            if p.is_absolute() { p } else { dir.join(p) }
        })
    };
    let mut v: Vec<PathBuf> = ["HEAD", "packed-refs", "index"]
        .iter()
        .filter_map(|w| path(w))
        .collect();
    if let Some(r) = git(dir, &["symbolic-ref", "-q", "HEAD"]).filter(|r| !r.is_empty()) {
        v.extend(path(&r));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_git_gives_unknown() {
        // A folder that does not exist: starting git fails.
        let missing = Path::new("this-folder-does-not-exist-here");
        assert_eq!(commit(missing), UNKNOWN);
        assert!(watched_files(missing).is_empty());
    }

    #[test]
    fn not_a_repository_gives_unknown() {
        let dir = std::env::temp_dir();
        // The temp folder is normally outside any repository; if it is not, there is nothing to check.
        if git(&dir, &["rev-parse", "--git-dir"]).is_none() {
            assert_eq!(commit(&dir), UNKNOWN);
        }
    }
}
