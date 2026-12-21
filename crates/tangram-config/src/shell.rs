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
    /// Arguments of the program.
    pub args: Vec<String>,
    /// Start folder; `None` means the user's home folder.
    pub cwd: Option<PathBuf>,
    /// Additional environment variables.
    pub env: BTreeMap<String, String>,
    /// True for profiles detected by the program, false for profiles from the settings file.
    pub builtin: bool,
    /// Always started as administrator (`admin = true`; Windows).
    pub admin: bool,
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
        admin: false,
    }
}

/// Detects the built-in profiles on this machine.
#[cfg(windows)]
pub fn detect_builtin_profiles() -> Vec<ShellProfile> {
    detect_with(&|k| std::env::var_os(k), &|p| p.is_file())
}

/// Detects the built-in profiles on this machine: the login shell (`SHELL`, the user database,
/// `/bin/sh`) and the installed shells of `/etc/shells`.
#[cfg(unix)]
pub fn detect_builtin_profiles() -> Vec<ShellProfile> {
    let listed = std::fs::read_to_string("/etc/shells").unwrap_or_default();
    detect_with(
        std::env::var_os("SHELL"),
        passwd_shell(),
        &listed,
        &installed_shell,
    )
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

/// Like [`detect_builtin_profiles`] with injected inputs (for tests): the value of `SHELL`, the
/// shell of the user database, the text of `/etc/shells` and a check that returns the real
/// (canonical) path of an executable file, `None` for anything else.
///
/// The login shell comes first (the default profile), then one profile per installed shell in
/// the order of the file: without duplicates (`/bin/bash` and `/usr/bin/bash` are one file),
/// without entries that refuse logins (`nologin`, `false`) and without terminal multiplexers
/// (`tmux`, `screen`), which the file lists as login shells too. All start with `-l`, like the
/// login shell.
#[cfg(unix)]
pub fn detect_with(
    env_shell: Option<OsString>,
    passwd_shell: Option<OsString>,
    listed: &str,
    installed: &dyn Fn(&Path) -> Option<PathBuf>,
) -> Vec<ShellProfile> {
    let login = login_shell(env_shell, passwd_shell);
    let mut v = vec![builtin("login", &m::login().resolve(), login, &["-l"])];
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for line in listed.lines() {
        let entry = line.split('#').next().unwrap_or("").trim();
        let path = Path::new(entry);
        if !path.is_absolute() {
            continue;
        }
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if NOT_SHELLS.contains(&name.as_str()) {
            continue;
        }
        let Some(real) = installed(path) else {
            continue;
        };
        if seen.contains(&real) {
            continue;
        }
        seen.push(real);
        found.push((name, path.to_path_buf()));
    }
    for (i, (name, path)) in found.iter().enumerate() {
        let same_name = found.iter().filter(|(n, _)| n == name).count();
        let rank = found[..i].iter().filter(|(n, _)| n == name).count();
        let id = if rank == 0 {
            name.clone()
        } else {
            format!("{name}-{}", rank + 1)
        };
        // Two shells of the same name (`/bin/bash`, `/usr/local/bin/bash`): the folder tells
        // them apart.
        let shown = if same_name > 1 {
            let folder = path.parent().unwrap_or(path).display().to_string();
            m::installed_at(folder, name).resolve()
        } else {
            name.clone()
        };
        v.push(builtin(&id, &shown, path.to_string_lossy(), &["-l"]));
    }
    v
}

/// Entries of `/etc/shells` that are no shells for a terminal block.
#[cfg(unix)]
const NOT_SHELLS: &[&str] = &["nologin", "false", "true", "git-shell", "tmux", "screen"];

/// The login shell: `SHELL`, else the shell of the user database (unless it refuses logins),
/// else `/bin/sh`.
#[cfg(unix)]
fn login_shell(env_shell: Option<OsString>, passwd_shell: Option<OsString>) -> String {
    env_shell
        .filter(|s| !s.is_empty())
        .or_else(|| {
            passwd_shell.filter(|s| {
                let name = Path::new(s).file_name().unwrap_or_default();
                !s.is_empty() && name != "nologin" && name != "false"
            })
        })
        .map_or_else(
            || "/bin/sh".to_string(),
            |s| s.to_string_lossy().into_owned(),
        )
}

/// The canonical path of `path` if it is an executable file.
#[cfg(unix)]
fn installed_shell(path: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let real = std::fs::canonicalize(path).ok()?;
    let md = std::fs::metadata(&real).ok()?;
    (md.is_file() && md.permissions().mode() & 0o111 != 0).then_some(real)
}

/// The shell of the current user in the user database (`getpwuid_r`).
#[cfg(unix)]
fn passwd_shell() -> Option<OsString> {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;

    let mut buf = vec![0u8; 1024];
    loop {
        // SAFETY: `passwd` is plain data; all-zero is a valid value that getpwuid_r overwrites.
        let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: the pointers are valid for the call; the strings it stores point into `buf`
        // and are copied below before `buf` changes.
        let rc = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                &mut pwd,
                buf.as_mut_ptr().cast(),
                buf.len(),
                &mut result,
            )
        };
        if rc == libc::ERANGE && buf.len() < 1 << 20 {
            let n = buf.len() * 2;
            buf.resize(n, 0);
            continue;
        }
        if rc != 0 || result.is_null() || pwd.pw_shell.is_null() {
            return None;
        }
        // SAFETY: on success `pw_shell` points to a NUL-terminated string inside `buf`.
        let shell = unsafe { CStr::from_ptr(pwd.pw_shell) }.to_bytes();
        return (!shell.is_empty()).then(|| OsStr::from_bytes(shell).to_owned());
    }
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
            admin: d.admin,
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
    #[cfg(windows)]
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
            admin: false,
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
        let s = |v: &str| Some(OsString::from(v));
        let none = |_: &Path| None;
        let v = detect_with(s("/bin/zsh"), s("/bin/bash"), "", &none);
        assert_eq!(v.len(), 1);
        assert_eq!(
            (v[0].id.as_str(), v[0].program.as_str()),
            ("login", "/bin/zsh")
        );
        assert_eq!(v[0].args, ["-l"]);
        // Without SHELL: the user database, unless it refuses logins; then /bin/sh.
        assert_eq!(
            detect_with(None, s("/usr/bin/fish"), "", &none)[0].program,
            "/usr/bin/fish"
        );
        assert_eq!(
            detect_with(s(""), s("/bin/bash"), "", &none)[0].program,
            "/bin/bash"
        );
        assert_eq!(
            detect_with(None, s("/usr/sbin/nologin"), "", &none)[0].program,
            "/bin/sh"
        );
        assert_eq!(detect_with(None, None, "", &none)[0].program, "/bin/sh");
    }

    #[cfg(unix)]
    #[test]
    fn unix_installed_shells_from_etc_shells() {
        // Ubuntu 22.04 with usrmerge: /bin -> usr/bin, sh -> dash, rbash -> bash.
        let listed = "# /etc/shells: valid login shells\n/bin/sh\n/bin/bash\n/usr/bin/bash\n\
            /bin/rbash\n/usr/bin/rbash\n/usr/bin/sh\n/bin/dash\n/usr/bin/dash\n/usr/bin/tmux\n\
            /usr/bin/screen\n/bin/zsh\n/usr/bin/zsh\n  /usr/sbin/nologin \nrelative/fish\n\
            /usr/local/bin/bash # own build\n/opt/gone/ksh\n/bin/false\n/usr/bin/git-shell\n";
        let installed = |p: &Path| -> Option<PathBuf> {
            let real = match p.to_str()? {
                "/bin/sh" | "/usr/bin/sh" | "/bin/dash" | "/usr/bin/dash" => "/usr/bin/dash",
                "/bin/bash" | "/usr/bin/bash" | "/bin/rbash" | "/usr/bin/rbash" => "/usr/bin/bash",
                "/bin/zsh" | "/usr/bin/zsh" => "/usr/bin/zsh",
                "/usr/bin/tmux" | "/usr/bin/screen" | "/usr/sbin/nologin" | "/bin/false"
                | "/usr/bin/git-shell" => p.to_str()?,
                "/usr/local/bin/bash" => "/usr/local/bin/bash",
                _ => return None,
            };
            Some(PathBuf::from(real))
        };
        let v = detect_with(Some("/bin/bash".into()), None, listed, &installed);
        let got: Vec<(&str, &str, &str)> = v
            .iter()
            .map(|p| (p.id.as_str(), p.name.as_str(), p.program.as_str()))
            .collect();
        assert_eq!(got[0].0, "login");
        assert_eq!(
            got[1..],
            [
                ("sh", "sh", "/bin/sh"),
                ("bash", "bash (/bin)", "/bin/bash"),
                ("zsh", "zsh", "/bin/zsh"),
                ("bash-2", "bash (/usr/local/bin)", "/usr/local/bin/bash"),
            ]
        );
        assert!(v.iter().all(|p| p.builtin && p.args == ["-l"]));
        // Product names are shown as they are; only the login shell has a translated name.
        assert_eq!(v[3].title().resolve_in(Lang::De), "zsh");
        // No /etc/shells: only the login shell.
        assert_eq!(detect_with(None, None, "", &installed).len(), 1);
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
