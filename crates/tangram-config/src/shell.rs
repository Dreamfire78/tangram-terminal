//! Shell profiles: built-in ones detected at run time plus user profiles from `settings.toml`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use tangram_i18n::Text;
use tangram_i18n::t::config_shell as m;

use crate::settings::ShellProfileDef;

/// A shell the user can start in a terminal block.
///
/// The app converts this into whatever its PTY layer needs (`program`, `args`, `cwd`, `env`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellProfile {
    /// Unique ID (`powershell`, `pwsh`, `cmd`, `git-bash`, `login`, or user defined).
    pub id: String,
    /// Display name. For the built-in profiles with a generic name (`cmd`, `login`) it is the name in the language
    /// at detection time; [`ShellProfile::title`] follows a later language switch.
    pub name: String,
    /// Program (name in PATH or full path).
    pub program: String,
    pub args: Vec<String>,
    /// Start folder; `None` means the user's home folder.
    pub cwd: Option<PathBuf>,
    /// Additional environment variables.
    pub env: BTreeMap<String, String>,
    /// True for profiles detected by the program, false for profiles from the settings file.
    pub builtin: bool,
}

impl ShellProfile {
    /// The name to draw: built-in profiles with a generic name follow the language, every other name (product
    /// names, names from `settings.toml`) is shown as it is.
    pub fn title(&self) -> Text {
        match (self.builtin, self.id.as_str()) {
            (true, "cmd") => m::cmd(),
            (true, "login") => m::login(),
            _ => Text::data(self.name.clone()),
        }
    }
}

fn builtin(id: &str, name: &str, program: impl Into<String>, args: &[&str]) -> ShellProfile {
    ShellProfile {
        id: id.to_string(),
        name: name.to_string(),
        program: program.into(),
        args: args.iter().map(|s| s.to_string()).collect(),
        cwd: None,
        env: BTreeMap::new(),
        builtin: true,
    }
}

/// Detects the built-in profiles on this machine.
pub fn detect_builtin_profiles() -> Vec<ShellProfile> {
    detect_with(&|k| std::env::var_os(k), &|p| p.is_file())
}

/// Like [`detect_builtin_profiles`] with injectable environment and file check (for tests).
#[cfg(windows)]
pub fn detect_with(
    env: &dyn Fn(&str) -> Option<OsString>,
    exists: &dyn Fn(&Path) -> bool,
) -> Vec<ShellProfile> {
    let mut v = vec![builtin(
        "powershell",
        "Windows PowerShell",
        "powershell.exe",
        &["-NoLogo"],
    )];

    // PowerShell 7: PATH first, then the default installation folder.
    let mut pwsh = find_in_path(env, exists, "pwsh.exe");
    if pwsh.is_none() {
        pwsh = env("ProgramFiles")
            .map(|pf| {
                PathBuf::from(pf)
                    .join("PowerShell")
                    .join("7")
                    .join("pwsh.exe")
            })
            .filter(|p| exists(p));
    }
    if let Some(p) = pwsh {
        v.push(builtin(
            "pwsh",
            "PowerShell 7",
            p.to_string_lossy(),
            &["-NoLogo"],
        ));
    }

    v.push(builtin("cmd", &m::cmd().resolve(), "cmd.exe", &[]));

    // Git Bash from the usual Git for Windows locations (not WSL's bash.exe).
    let mut candidates = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(pf) = env(var) {
            candidates.push(PathBuf::from(pf).join("Git").join("bin").join("bash.exe"));
        }
    }
    if let Some(l) = env("LOCALAPPDATA") {
        candidates.push(
            PathBuf::from(l)
                .join("Programs")
                .join("Git")
                .join("bin")
                .join("bash.exe"),
        );
    }
    if let Some(p) = candidates.into_iter().find(|p| exists(p)) {
        v.push(builtin(
            "git-bash",
            "Git Bash",
            p.to_string_lossy(),
            &["--login", "-i"],
        ));
    }
    v
}

/// Like [`detect_builtin_profiles`] with injectable environment and file check (for tests).
#[cfg(unix)]
pub fn detect_with(
    env: &dyn Fn(&str) -> Option<OsString>,
    _exists: &dyn Fn(&Path) -> bool,
) -> Vec<ShellProfile> {
    let program = env("SHELL").filter(|s| !s.is_empty()).map_or_else(
        || "/bin/sh".to_string(),
        |s| s.to_string_lossy().into_owned(),
    );
    vec![builtin("login", &m::login().resolve(), program, &["-l"])]
}

#[cfg(windows)]
fn find_in_path(
    env: &dyn Fn(&str) -> Option<OsString>,
    exists: &dyn Fn(&Path) -> bool,
    exe: &str,
) -> Option<PathBuf> {
    let path = env("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(exe))
        .find(|p| exists(p))
}

/// Combines built-in profiles with user profiles. A user profile with the ID of a built-in one
/// replaces it (keeping its position); new IDs are appended.
pub fn merge_profiles(builtin: Vec<ShellProfile>, user: &[ShellProfileDef]) -> Vec<ShellProfile> {
    let mut out = builtin;
    for d in user {
        let p = ShellProfile {
            id: d.id.clone(),
            name: d.name.clone().unwrap_or_else(|| d.id.clone()),
            program: d.program.clone(),
            args: d.args.clone(),
            cwd: d.cwd.as_ref().map(PathBuf::from),
            env: d.env.clone(),
            builtin: false,
        };
        match out.iter_mut().find(|o| o.id == p.id) {
            Some(slot) => *slot = p,
            None => out.push(p),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use tangram_i18n::Lang;

    fn def(id: &str, program: &str) -> ShellProfileDef {
        ShellProfileDef {
            id: id.into(),
            name: None,
            program: program.into(),
            args: vec![],
            cwd: Some("C:/x".into()),
            env: BTreeMap::new(),
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_detection() {
        let present: HashSet<PathBuf> = [
            PathBuf::from("C:/Program Files/PowerShell/7/pwsh.exe"),
            PathBuf::from("C:/Program Files/Git/bin/bash.exe"),
        ]
        .into_iter()
        .collect();
        let env = |k: &str| match k {
            "ProgramFiles" => Some(OsString::from("C:/Program Files")),
            _ => None,
        };
        let v = detect_with(&env, &|p| present.contains(p));
        let ids: Vec<&str> = v.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["powershell", "pwsh", "cmd", "git-bash"]);
        let gb = &v[3];
        assert_eq!(gb.args, ["--login", "-i"]);
        assert!(gb.builtin);
    }

    #[cfg(windows)]
    #[test]
    fn windows_minimal_has_powershell_and_cmd_only() {
        let v = detect_with(&|_| None, &|_| false);
        let ids: Vec<&str> = v.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["powershell", "cmd"]);
    }

    #[cfg(windows)]
    #[test]
    fn pwsh_found_via_path() {
        let present: HashSet<PathBuf> = [PathBuf::from("D:/tools/pwsh.exe")].into_iter().collect();
        let env = |k: &str| (k == "PATH").then(|| OsString::from("C:/a;D:/tools"));
        let v = detect_with(&env, &|p| present.contains(p));
        assert!(v.iter().any(|p| p.id == "pwsh"));
    }

    #[cfg(unix)]
    #[test]
    fn unix_login_shell() {
        let v = detect_with(
            &|k| (k == "SHELL").then(|| OsString::from("/bin/zsh")),
            &|_| false,
        );
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].program, "/bin/zsh");
        let v = detect_with(&|_| None, &|_| false);
        assert_eq!(v[0].program, "/bin/sh");
    }

    #[test]
    fn user_profiles_override_and_extend() {
        let base = vec![
            builtin("a", "A", "a.exe", &[]),
            builtin("b", "B", "b.exe", &[]),
        ];
        let merged = merge_profiles(base, &[def("a", "mine.exe"), def("c", "c.exe")]);
        let ids: Vec<&str> = merged.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "c"]);
        assert_eq!(merged[0].program, "mine.exe");
        assert!(!merged[0].builtin);
        assert_eq!(merged[0].name, "a");
        assert_eq!(merged[0].cwd, Some(PathBuf::from("C:/x")));
        assert!(merged[1].builtin);
    }

    #[test]
    fn generic_builtin_names_follow_the_language() {
        let cmd = builtin("cmd", "x", "cmd.exe", &[]);
        assert_eq!(cmd.title().resolve_in(Lang::En), "Command Prompt");
        assert_eq!(cmd.title().resolve_in(Lang::De), "Eingabeaufforderung");
        let login = builtin("login", "x", "/bin/sh", &["-l"]);
        assert_eq!(login.title().resolve_in(Lang::En), "Login shell");
        assert_eq!(login.title().resolve_in(Lang::De), "Login-Shell");
        // product names and the names of the user stay as they are
        let pwsh = builtin("pwsh", "PowerShell 7", "pwsh.exe", &[]);
        assert_eq!(pwsh.title().resolve_in(Lang::De), "PowerShell 7");
        let mut own = builtin("cmd", "My cmd", "cmd.exe", &[]);
        own.builtin = false;
        assert_eq!(own.title().resolve_in(Lang::En), "My cmd");
    }
}
