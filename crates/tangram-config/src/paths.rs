//! Locations of configuration and state files.
//!
//! Resolution order: `TANGRAM_HOME` (tests/development), portable mode (`portable.txt` next to
//! the executable), standard per-user folders.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use tangram_i18n::{Lang, Text, t};

/// Program name used for folder names, window class and application id (lower case, no spaces).
pub const APP_NAME: &str = "tangram";

/// Product name as shown to the user (window titles, questions, messages).
pub const PRODUCT_NAME: &str = "Tangram Terminal";

/// Environment variable that overrides all folders (`<value>/config`, `<value>/state`).
pub const HOME_ENV: &str = "TANGRAM_HOME";

/// Marker file next to the executable that switches to portable mode.
pub const PORTABLE_MARKER: &str = "portable.txt";

/// How the folders were determined.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathMode {
    /// `TANGRAM_HOME` was set.
    Override,
    /// `portable.txt` found next to the executable; data lives in `<exe folder>/data`.
    Portable,
    /// Per-user standard folders.
    Standard,
}

/// The folders used by the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// Configuration (settings.toml, themes/).
    pub config_dir: PathBuf,
    /// Data and state (window layout, logs, ...).
    pub state_dir: PathBuf,
    /// How the folders were determined.
    pub mode: PathMode,
}

/// The folders could not be determined: a needed environment variable is not set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathsError {
    /// Name of the missing environment variable (`APPDATA`, `HOME`, …).
    pub var: String,
}

impl PathsError {
    /// The explanation for the user.
    pub fn text(&self) -> Text {
        t::config_issue::env_not_set(&self.var)
    }
}

/// English, for log files; the UI uses [`PathsError::text`].
impl fmt::Display for PathsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text().resolve_in(Lang::En))
    }
}

impl std::error::Error for PathsError {}

impl Paths {
    /// Determines the folders from the real environment and the location of the executable.
    pub fn detect() -> Result<Self, PathsError> {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        Self::resolve(&|k| std::env::var_os(k), exe_dir.as_deref())
    }

    /// Like [`Paths::detect`], but with an injectable environment (for tests).
    pub fn resolve(
        env: &dyn Fn(&str) -> Option<OsString>,
        exe_dir: Option<&Path>,
    ) -> Result<Self, PathsError> {
        if let Some(home) = env(HOME_ENV).filter(|v| !v.is_empty()) {
            return Ok(Self::in_home(PathBuf::from(home)));
        }
        if let Some(dir) = exe_dir
            && dir.join(PORTABLE_MARKER).is_file()
        {
            let data = dir.join("data");
            return Ok(Self {
                config_dir: data.join("config"),
                state_dir: data.join("state"),
                mode: PathMode::Portable,
            });
        }
        standard_dirs(env)
    }

    /// In portable mode the data folder next to the executable (`config` and `state` live below it).
    pub fn portable_dir(&self) -> Option<&Path> {
        if self.mode == PathMode::Portable {
            self.config_dir.parent()
        } else {
            None
        }
    }

    /// Creates a `Paths` below an arbitrary base folder (like `TANGRAM_HOME`); handy in tests.
    pub fn in_home(home: impl AsRef<Path>) -> Self {
        let home = home.as_ref();
        Self {
            config_dir: home.join("config"),
            state_dir: home.join("state"),
            mode: PathMode::Override,
        }
    }

    /// `settings.toml`.
    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.toml")
    }

    /// `connections.toml` (own SSH/RDP connections and per-host overrides).
    pub fn connections_file(&self) -> PathBuf {
        self.config_dir.join("connections.toml")
    }

    /// `connection-files.toml`: the linked connection files (shared in a team) and the targets remembered
    /// passwords of their connections belong to. A file of its own, so older versions read `settings.toml` and
    /// `connections.toml` unchanged.
    pub fn linked_files_file(&self) -> PathBuf {
        self.config_dir.join("connection-files.toml")
    }

    /// `widgets.toml` (widgets of the sidebar).
    pub fn widgets_file(&self) -> PathBuf {
        self.config_dir.join("widgets.toml")
    }

    /// `logview.toml` (log view: file patterns and highlighting rules).
    pub fn log_view_file(&self) -> PathBuf {
        self.config_dir.join("logview.toml")
    }

    /// Folder with user colour schemes (`themes/<Name>.toml`).
    pub fn themes_dir(&self) -> PathBuf {
        self.config_dir.join("themes")
    }

    /// Folder with user app designs (`app-themes/<Name>.toml`, colours of the UI).
    pub fn app_themes_dir(&self) -> PathBuf {
        self.config_dir.join("app-themes")
    }

    /// `rdp_known_hosts.toml`: pinned RDP server certificates (configuration folder, so a
    /// pin can be seen and removed like an SSH host key). Handed to `tangram-rdp` by the app.
    pub fn rdp_known_hosts_file(&self) -> PathBuf {
        self.config_dir.join("rdp_known_hosts.toml")
    }

    /// `key_paths.toml`: key files on other computers the user agreed to open, and the key files written by an
    /// import (configuration folder: decisions of the user, like `rdp_known_hosts.toml`).
    pub fn key_paths_file(&self) -> PathBuf {
        self.config_dir.join("key_paths.toml")
    }

    /// `known_hosts`: the program's own SSH host keys in portable mode (OpenSSH format). It sits
    /// in the configuration folder next to `rdp_known_hosts.toml`: trusted keys are decisions of
    /// the user that belong with the configuration (copied and backed up with it), not state
    /// that can be rebuilt. Only used in portable mode; otherwise `~/.ssh/known_hosts` is used.
    pub fn ssh_known_hosts_file(&self) -> PathBuf {
        self.config_dir.join("known_hosts")
    }

    /// `rdp_licenses.toml`: cached RDS client licences (state folder). Handed to `tangram-rdp`.
    pub fn rdp_licenses_file(&self) -> PathBuf {
        self.state_dir.join("rdp_licenses.toml")
    }

    /// A file in the state folder.
    pub fn state_file(&self, name: &str) -> PathBuf {
        self.state_dir.join(name)
    }

    /// Creates both folders (and `themes/`) if missing; on Unix the folders created here are only for the user
    /// (0700; existing folders are left as they are).
    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        tangram_base::create_private_dirs(&self.themes_dir())?;
        tangram_base::create_private_dirs(&self.state_dir)
    }
}

#[cfg(windows)]
fn standard_dirs(env: &dyn Fn(&str) -> Option<OsString>) -> Result<Paths, PathsError> {
    let get = |name: &str| {
        env(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| PathsError {
                var: name.to_owned(),
            })
    };
    Ok(Paths {
        config_dir: get("APPDATA")?.join(APP_NAME),
        state_dir: get("LOCALAPPDATA")?.join(APP_NAME),
        mode: PathMode::Standard,
    })
}

#[cfg(unix)]
fn standard_dirs(env: &dyn Fn(&str) -> Option<OsString>) -> Result<Paths, PathsError> {
    let non_empty = |name: &str| env(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let home = || {
        non_empty("HOME").ok_or_else(|| PathsError {
            var: "HOME".to_owned(),
        })
    };
    let config = match non_empty("XDG_CONFIG_HOME") {
        Some(p) => p,
        None => home()?.join(".config"),
    };
    let state = match non_empty("XDG_STATE_HOME") {
        Some(p) => p,
        None => home()?.join(".local").join("state"),
    };
    Ok(Paths {
        config_dir: config.join(APP_NAME),
        state_dir: state.join(APP_NAME),
        mode: PathMode::Standard,
    })
}

#[cfg(test)]
pub(crate) mod testutil {
    use std::path::PathBuf;

    /// Unique temporary directory (`.0`), removed on drop together with the guard.
    pub struct TempDir(pub PathBuf, #[allow(dead_code)] tangram_testutil::TestDir);

    impl TempDir {
        pub fn new(tag: &str) -> Self {
            let guard = tangram_testutil::TestDir::new(&format!("config-{tag}"));
            Self(guard.to_path_buf(), guard)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::TempDir;
    use super::*;
    use std::collections::HashMap;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), OsString::from(v)))
            .collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn home_override_wins_over_portable() {
        let dir = TempDir::new("override");
        std::fs::write(dir.0.join(PORTABLE_MARKER), "").unwrap();
        let env = env_of(&[(HOME_ENV, "X:/h")]);
        let p = Paths::resolve(&env, Some(&dir.0)).unwrap();
        assert_eq!(p.mode, PathMode::Override);
        assert_eq!(p.config_dir, PathBuf::from("X:/h").join("config"));
        assert_eq!(p.state_dir, PathBuf::from("X:/h").join("state"));
    }

    #[test]
    fn portable_mode_uses_data_folder() {
        let dir = TempDir::new("portable");
        std::fs::write(dir.0.join(PORTABLE_MARKER), "").unwrap();
        let p = Paths::resolve(&env_of(&[]), Some(&dir.0)).unwrap();
        assert_eq!(p.mode, PathMode::Portable);
        assert_eq!(p.portable_dir(), Some(dir.0.join("data").as_path()));
        assert_eq!(p.config_dir, dir.0.join("data").join("config"));
        assert_eq!(p.state_dir, dir.0.join("data").join("state"));
    }

    #[cfg(windows)]
    #[test]
    fn standard_windows_folders() {
        let dir = TempDir::new("std");
        let env = env_of(&[("APPDATA", "C:/A"), ("LOCALAPPDATA", "C:/L")]);
        let p = Paths::resolve(&env, Some(&dir.0)).unwrap();
        assert_eq!(p.mode, PathMode::Standard);
        assert_eq!(p.config_dir, PathBuf::from("C:/A").join(APP_NAME));
        assert_eq!(p.state_dir, PathBuf::from("C:/L").join(APP_NAME));
        assert!(Paths::resolve(&env_of(&[]), Some(&dir.0)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn standard_unix_folders() {
        let env = env_of(&[("HOME", "/home/u")]);
        let p = Paths::resolve(&env, None).unwrap();
        assert_eq!(p.config_dir, PathBuf::from("/home/u/.config/tangram"));
        assert_eq!(p.state_dir, PathBuf::from("/home/u/.local/state/tangram"));
        let env = env_of(&[("XDG_CONFIG_HOME", "/c"), ("XDG_STATE_HOME", "/s")]);
        let p = Paths::resolve(&env, None).unwrap();
        assert_eq!(p.config_dir, PathBuf::from("/c/tangram"));
        assert_eq!(p.state_dir, PathBuf::from("/s/tangram"));
    }

    #[test]
    fn file_locations() {
        let p = Paths::in_home("/h");
        assert!(p.settings_file().ends_with("settings.toml"));
        assert_eq!(
            p.rdp_known_hosts_file(),
            p.config_dir.join("rdp_known_hosts.toml")
        );
        assert_eq!(p.rdp_licenses_file(), p.state_dir.join("rdp_licenses.toml"));
        assert_eq!(p.ssh_known_hosts_file(), p.config_dir.join("known_hosts"));
        assert!(p.themes_dir().ends_with("themes"));
        assert!(p.state_file("layout.json").starts_with(&p.state_dir));
    }
}
