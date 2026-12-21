//! Which file a shell program name stands for (Windows), before it is started (SA-04).
//!
//! `portable-pty` searches `PATH` itself but passes a name it does not find on unchanged; `CreateProcessW`
//! then looks for it in the **current folder of this process** – which may be a download or share folder
//! with a planted `pwsh.exe`. So the program is resolved here, and never against the current folder:
//!
//! * a full path (`C:\…`, `\\server\…`) is taken as it is;
//! * any other name (`pwsh`, `powershell.exe`, also `Git\bin\bash.exe`) is looked up in the absolute
//!   folders of `PATH` of the new program's environment, then in the system folder (`System32`); a name
//!   without one of the extensions of `PATHEXT` is tried with each of them (`pwsh` → `pwsh.exe`);
//! * a path relative to a drive or to its root (`C:tool.exe`, `\tools\x.exe`) depends on the current
//!   folder and is not started;
//! * not found → `None` (the start fails with "file not found").

use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

/// `PATHEXT` when the variable is not set (the default of Windows).
const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

/// The file to start for `program`, or `None` if there is none. `path`/`pathext`: the variables of the new
/// program's environment; `system_dir`: `System32`; `is_file` checks a candidate (the file system in real use).
pub(crate) fn resolve(
    program: &OsStr,
    path: Option<&OsStr>,
    pathext: Option<&OsStr>,
    system_dir: Option<&Path>,
    is_file: &dyn Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let prog = Path::new(program);
    if program.is_empty() {
        return None;
    }
    if is_full_path(prog) {
        return Some(prog.to_path_buf());
    }
    if prog.has_root() || matches!(prog.components().next(), Some(Component::Prefix(_))) {
        // `\x.exe` or `C:x.exe`: relative to the current drive or folder.
        return None;
    }
    let exts: Vec<String> = pathext
        .and_then(OsStr::to_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_PATHEXT)
        .split(';')
        .map(str::trim)
        .filter(|e| e.starts_with('.') && e.len() > 1)
        .map(str::to_ascii_lowercase)
        .collect();
    let has_ext = prog.extension().is_some();
    let dirs = path
        .map(|p| std::env::split_paths(p).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        // A relative entry (`.`, empty) would bring the current folder back in.
        .filter(|d| is_full_path(d))
        .chain(system_dir.map(Path::to_path_buf));
    for dir in dirs {
        if has_ext {
            let c = dir.join(prog);
            if is_file(&c) {
                return Some(c);
            }
        }
        for e in &exts {
            let mut name = OsString::from(program);
            name.push(e);
            let c = dir.join(name);
            if is_file(&c) {
                return Some(c);
            }
        }
    }
    None
}

/// A path that does not depend on the current folder or drive: `C:\…` or `\\server\share\…`.
fn is_full_path(p: &Path) -> bool {
    matches!(p.components().next(), Some(Component::Prefix(_))) && p.has_root()
}

/// The value of `key` in `overrides` (last one wins, names compared without case as Windows does), else
/// in this process's environment.
pub(crate) fn env_value(overrides: &[(OsString, OsString)], key: &str) -> Option<OsString> {
    overrides
        .iter()
        .rev()
        .find(|(k, _)| k.to_str().is_some_and(|k| k.eq_ignore_ascii_case(key)))
        .map(|(_, v)| v.clone())
        .or_else(|| std::env::var_os(key))
}

/// The system folder (`C:\Windows\System32`), if Windows names it.
#[cfg(windows)]
pub(crate) fn system_dir() -> Option<PathBuf> {
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = [0u16; 260];
    // SAFETY: the buffer and its length match; the call writes at most `len` characters.
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    (n > 0 && n < buf.len()).then(|| PathBuf::from(tangram_base::wide::from_wide_os(&buf[..n])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn files(list: &[&str]) -> impl Fn(&Path) -> bool {
        let set: HashSet<String> = list.iter().map(|s| s.to_ascii_lowercase()).collect();
        move |p: &Path| set.contains(&p.to_string_lossy().to_ascii_lowercase())
    }

    fn run(prog: &str, path: &str, fs: &[&str]) -> Option<String> {
        resolve(
            OsStr::new(prog),
            Some(OsStr::new(path)),
            None,
            Some(Path::new(r"C:\Windows\System32")),
            &files(fs),
        )
        .map(|p| p.to_string_lossy().into_owned())
    }

    #[test]
    fn a_name_is_found_in_path_with_and_without_extension() {
        let fs = [r"C:\pw\pwsh.exe", r"C:\Program Files\Git\bin\bash.exe"];
        let path = r"C:\none;C:\pw;C:\Program Files\Git\bin";
        assert_eq!(run("pwsh", path, &fs).as_deref(), Some(r"C:\pw\pwsh.exe"));
        assert_eq!(
            run("pwsh.exe", path, &fs).as_deref(),
            Some(r"C:\pw\pwsh.exe")
        );
        assert_eq!(
            run("bash", path, &fs).as_deref(),
            Some(r"C:\Program Files\Git\bin\bash.exe")
        );
        // The first folder of PATH wins.
        let fs2 = [r"C:\a\x.exe", r"C:\b\x.exe"];
        assert_eq!(run("x", r"C:\a;C:\b", &fs2).as_deref(), Some(r"C:\a\x.exe"));
        // A name with a folder part is looked up in the PATH folders too (as before).
        assert_eq!(
            run(r"Git\bin\bash.exe", r"C:\Program Files", &fs).as_deref(),
            Some(r"C:\Program Files\Git\bin\bash.exe")
        );
    }

    #[test]
    fn the_system_folder_is_the_last_resort() {
        let fs = [r"C:\Windows\System32\cmd.exe"];
        assert_eq!(
            run("cmd.exe", "", &fs).as_deref(),
            Some(r"C:\Windows\System32\cmd.exe")
        );
        assert_eq!(
            run("cmd", r"C:\other", &fs).as_deref(),
            Some(r"C:\Windows\System32\cmd.exe")
        );
    }

    #[test]
    fn a_missing_program_is_not_found_and_never_looked_up_in_the_current_folder() {
        // `.\pwsh.exe` (the current folder) and relative PATH entries are never tried.
        let fs = [r"pwsh.exe", r".\pwsh.exe", r"tools\pwsh.exe"];
        assert_eq!(run("pwsh.exe", "", &fs), None);
        assert_eq!(run("pwsh", r".;tools;;", &fs), None);
        assert_eq!(run("tangram-nope.exe", r"C:\Windows", &[]), None);
        assert_eq!(run("", r"C:\x", &[r"C:\x\.exe"]), None);
        // Relative to the current drive or its root: not started.
        assert_eq!(run(r"\tools\x.exe", r"C:\", &[r"C:\tools\x.exe"]), None);
        assert_eq!(run(r"C:x.exe", r"C:\", &[r"C:\x.exe"]), None);
    }

    #[test]
    fn full_paths_are_taken_as_they_are() {
        // Not checked here: a missing file gives the usual start error.
        assert_eq!(
            run(r"C:\Tools\shell.exe", "", &[]).as_deref(),
            Some(r"C:\Tools\shell.exe")
        );
        assert_eq!(
            run(r"\\server\share\sh.exe", "", &[]).as_deref(),
            Some(r"\\server\share\sh.exe")
        );
    }

    #[test]
    fn pathext_of_the_environment_is_used() {
        let fs = [r"C:\b\build.cmd"];
        let found = resolve(
            OsStr::new("build"),
            Some(OsStr::new(r"C:\b")),
            Some(OsStr::new(".EXE;.CMD")),
            None,
            &files(&fs),
        );
        assert_eq!(found, Some(PathBuf::from(r"C:\b\build.cmd")));
        let none = resolve(
            OsStr::new("build"),
            Some(OsStr::new(r"C:\b")),
            Some(OsStr::new(".EXE")),
            None,
            &files(&fs),
        );
        assert_eq!(none, None);
    }

    #[test]
    fn the_environment_of_the_new_program_overrides_path() {
        let over = vec![("Path".into(), OsString::from(r"C:\mine"))];
        assert_eq!(env_value(&over, "PATH"), Some(OsString::from(r"C:\mine")));
        let over = vec![
            ("PATH".into(), OsString::from(r"C:\a")),
            ("path".into(), OsString::from(r"C:\b")),
        ];
        assert_eq!(env_value(&over, "PATH"), Some(OsString::from(r"C:\b")));
    }
}
