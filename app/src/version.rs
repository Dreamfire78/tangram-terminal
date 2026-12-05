//! The program version as shown to the user: the semver of the workspace and the Git commit
//! of the build, e.g. `0.1.0-dev.1 (9737f74)`.

// The build script's helpers are tested here, where `cargo test` runs them.
#[cfg(test)]
#[path = "../build/git.rs"]
mod build_git;
#[cfg(test)]
#[path = "../build/versioninfo.rs"]
mod build_versioninfo;

/// Version text from the semver and the commit of the build (omitted when unknown).
pub(crate) fn format(version: &str, commit: &str) -> String {
    match commit.trim() {
        "" | "unknown" => version.to_owned(),
        c => format!("{version} ({c})"),
    }
}

/// `0.1.0-dev.1 (9737f74)` of this build.
pub(crate) fn current() -> String {
    format(env!("CARGO_PKG_VERSION"), env!("TANGRAM_GIT_COMMIT"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_and_without_commit() {
        assert_eq!(format("0.1.0-dev.1", "9737f74"), "0.1.0-dev.1 (9737f74)");
        assert_eq!(
            format("0.1.0-dev.1", "9737f74-dirty"),
            "0.1.0-dev.1 (9737f74-dirty)"
        );
        assert_eq!(format("0.1.0-dev.1", "unknown"), "0.1.0-dev.1");
        assert_eq!(format("0.1.0", ""), "0.1.0");
    }

    #[test]
    fn current_starts_with_the_package_version() {
        assert!(current().starts_with(env!("CARGO_PKG_VERSION")));
    }
}
