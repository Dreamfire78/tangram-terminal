//! `tt view -- befehl` on Windows finds the command the way cmd does: a name without a folder in
//! the current folder, then in each folder of `PATH`; a name without one of the extensions of
//! `PATHEXT` is tried with each of them (`npm` → `npm.cmd`). Starting the program itself is left to
//! the standard library: it starts a `.cmd`/`.bat` through `cmd.exe /c` with its arguments quoted
//! for cmd (and refuses arguments cmd could misread), so `tt view -- npm run build` works.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// `PATHEXT` when the variable is not set (the default of Windows).
const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

/// The file cmd would start for `prog`, or `None` (then the name is passed on as typed and the
/// error of starting it is shown). `is_file` checks a candidate (the file system in real use).
pub(crate) fn find(
    prog: &str,
    path: Option<&OsStr>,
    pathext: Option<&OsStr>,
    cwd: &Path,
    is_file: &dyn Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if prog.is_empty() {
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
    let has_ext = Path::new(prog)
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|e| exts.contains(&format!(".{}", e.to_ascii_lowercase())));
    let names = |dir: &Path| -> Vec<PathBuf> {
        let mut v = Vec::new();
        if has_ext {
            v.push(dir.join(prog));
        }
        for e in &exts {
            v.push(dir.join(format!("{prog}{e}")));
        }
        v
    };
    let with_folder = prog.contains(['/', '\\']) || prog.contains(':');
    let dirs: Vec<PathBuf> = if with_folder {
        // Relative to the current folder; `join` keeps an absolute path as it is.
        vec![cwd.to_path_buf()]
    } else {
        std::iter::once(cwd.to_path_buf())
            .chain(
                path.map(|p| std::env::split_paths(p).collect::<Vec<_>>())
                    .unwrap_or_default(),
            )
            .filter(|d| !d.as_os_str().is_empty())
            .collect()
    };
    dirs.iter().flat_map(|d| names(d)).find(|c| is_file(c))
}

/// [`find`] with this process's `PATH`, `PATHEXT` and current folder.
pub(crate) fn find_here(prog: &str) -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    find(
        prog,
        std::env::var_os("PATH").as_deref(),
        std::env::var_os("PATHEXT").as_deref(),
        &cwd,
        &|p: &Path| p.is_file(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn files(list: &[&str]) -> impl Fn(&Path) -> bool {
        let set: HashSet<String> = list.iter().map(|s| s.to_ascii_lowercase()).collect();
        move |p: &Path| set.contains(&p.to_string_lossy().to_ascii_lowercase())
    }

    #[test]
    fn names_are_found_like_cmd_finds_them() {
        let fs = files(&[
            r"C:\work\tool.bat",
            r"C:\bin\npm.cmd",
            r"C:\bin\npm",
            r"C:\bin\git.exe",
            r"C:\other\git.exe",
            r"C:\work\sub\run.cmd",
        ]);
        let path = OsStr::new(r"C:\bin;;C:\other");
        let cwd = Path::new(r"C:\work");
        let f = |p: &str, ext: Option<&str>| find(p, Some(path), ext.map(OsStr::new), cwd, &fs);
        // A shell script without extension next to it is not what cmd starts.
        assert_eq!(f("npm", None), Some(PathBuf::from(r"C:\bin\npm.cmd")));
        // The first folder of PATH wins; the current folder comes first.
        assert_eq!(f("git", None), Some(PathBuf::from(r"C:\bin\git.exe")));
        assert_eq!(f("tool", None), Some(PathBuf::from(r"C:\work\tool.bat")));
        // A name with an extension is taken as it is.
        assert_eq!(f("git.exe", None), Some(PathBuf::from(r"C:\bin\git.exe")));
        // With a folder: only there.
        assert_eq!(
            f(r"sub\run", None),
            Some(PathBuf::from(r"C:\work\sub\run.cmd"))
        );
        assert_eq!(
            f(r"C:\bin\npm", None),
            Some(PathBuf::from(r"C:\bin\npm.cmd"))
        );
        // PATHEXT decides which extensions count.
        assert_eq!(f("npm", Some(".EXE")), None);
        assert_eq!(f("missing", None), None);
        assert_eq!(f("", None), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_batch_file_runs_with_its_arguments() {
        let dir = std::env::temp_dir().join(format!("tangram-resolve-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hello.cmd"), "@echo [%~1] [%~2]\r\n@exit /b 4\r\n").unwrap();
        let found = find(
            "hello",
            Some(dir.as_os_str()),
            None,
            Path::new(r"C:\does-not-exist"),
            &|p: &Path| p.is_file(),
        )
        .unwrap();
        let out = std::process::Command::new(&found)
            .args(["a b", "c"])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "[a b] [c]");
        assert_eq!(out.status.code(), Some(4));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
