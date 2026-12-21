//! The menu entry of the desktop (freedesktop.org): a desktop file and the icons below the user's
//! data folder (`$XDG_DATA_HOME`, else `~/.local/share`). Created only when the user asks for it
//! (settings, section "System"); removing deletes exactly the files this module writes, never a
//! folder and never another file.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use tangram_config::{APP_NAME, PRODUCT_NAME};
use tangram_i18n::{Lang, t};

/// Icon sizes written as `icons/hicolor/<n>x<n>/apps/tangram.png` (the sizes the hicolor theme knows).
pub(crate) const PNG_ICONS: [(u32, &[u8]); 7] = [
    (16, include_bytes!("../../assets/logo/tangram-16.png")),
    (24, include_bytes!("../../assets/logo/tangram-24.png")),
    (32, include_bytes!("../../assets/logo/tangram-32.png")),
    (48, include_bytes!("../../assets/logo/tangram-48.png")),
    (64, include_bytes!("../../assets/logo/tangram-64.png")),
    (128, include_bytes!("../../assets/logo/tangram-128.png")),
    (256, include_bytes!("../../assets/logo/tangram-256.png")),
];
const SVG_ICON: &[u8] = include_bytes!("../../assets/logo/tangram-logo.svg");

/// State of the menu entry on disk, compared with what this program would write now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Status {
    /// No desktop file.
    Missing,
    /// Desktop file and all icons are there and as they would be written now.
    Current,
    /// There, but different (another program path, another version) or incomplete. `exec` is the
    /// `Exec=` value found, if any.
    Outdated { exec: Option<String> },
}

/// Why the entry cannot be written or removed.
#[derive(Debug)]
pub(crate) enum Error {
    /// The program path is not valid UTF-8 or holds control characters.
    UnusablePath(PathBuf),
    Io(io::Error),
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl Error {
    pub(crate) fn text(&self) -> tangram_i18n::Text {
        match self {
            Self::UnusablePath(p) => t::menuentry::unusable_path(p.display()),
            Self::Io(e) => t::menuentry::failed(e),
        }
    }
}

/// The user's data folder after the XDG rules: `XDG_DATA_HOME` if it is an absolute path, else
/// `$HOME/.local/share`.
pub(crate) fn data_home_in(env: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let absolute = |k: &str| {
        env(k)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && p.as_os_str().len() > 1)
    };
    absolute("XDG_DATA_HOME").or_else(|| absolute("HOME").map(|h| h.join(".local/share")))
}

/// [`data_home_in`] for the real environment.
pub(crate) fn data_home() -> Option<PathBuf> {
    data_home_in(&|k| std::env::var_os(k))
}

/// Every file the entry consists of, relative to the data folder.
fn relative_files() -> Vec<PathBuf> {
    let mut files = vec![PathBuf::from(format!("applications/{APP_NAME}.desktop"))];
    for (size, _) in PNG_ICONS {
        files.push(PathBuf::from(format!(
            "icons/hicolor/{size}x{size}/apps/{APP_NAME}.png"
        )));
    }
    files.push(PathBuf::from(format!(
        "icons/hicolor/scalable/apps/{APP_NAME}.svg"
    )));
    files
}

/// The files of the entry below `data_home`.
pub(crate) fn files(data_home: &Path) -> Vec<PathBuf> {
    relative_files()
        .into_iter()
        .map(|f| data_home.join(f))
        .collect()
}

/// Whether the icon theme knows the program's icon by name: the scalable icon of the menu entry exists in the
/// user's data folder (the first place of the theme lookup).
pub(crate) fn theme_icon_installed() -> bool {
    data_home().is_some_and(|d| {
        d.join(format!("icons/hicolor/scalable/apps/{APP_NAME}.svg"))
            .is_file()
    })
}

fn desktop_path(data_home: &Path) -> PathBuf {
    data_home.join(format!("applications/{APP_NAME}.desktop"))
}

/// One argument of `Exec=` as the desktop entry specification wants it: quoted when it holds
/// one of the reserved characters, inside quotes `"`, `` ` ``, `$` and `\` with a backslash, then
/// every `\` doubled again for the string level of the file; `%` is `%%` (field codes).
pub(crate) fn exec_arg(arg: &str) -> String {
    const RESERVED: &str = " \t\n\"'\\><~|&;$*?#()`";
    let arg = arg.replace('%', "%%");
    if !arg.chars().any(|c| RESERVED.contains(c)) {
        return arg;
    }
    let mut quoted = String::with_capacity(arg.len() + 2);
    quoted.push('"');
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' => {
                // Quoting level: backslash; string level doubles that backslash.
                quoted.push_str("\\\\");
                quoted.push(c);
            }
            '\\' => quoted.push_str("\\\\\\\\"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// The text of the desktop file for a program started with `exec`.
pub(crate) fn desktop_file_text(exec: &str) -> String {
    let comment = |lang| t::menuentry::desktop_comment().resolve_in(lang);
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.0\n\
         Name={PRODUCT_NAME}\n\
         Comment={}\n\
         Comment[de]={}\n\
         Exec={exec}\n\
         Icon={APP_NAME}\n\
         Terminal=false\n\
         Categories=System;TerminalEmulator;\n\
         StartupWMClass={APP_NAME}\n",
        comment(Lang::En),
        comment(Lang::De),
    )
}

/// The `Exec=` value for the program at `program`, or why it cannot be written.
fn exec_value(program: &Path) -> Result<String, Error> {
    match program.to_str() {
        Some(s) if !s.chars().any(char::is_control) => Ok(exec_arg(s)),
        _ => Err(Error::UnusablePath(program.to_path_buf())),
    }
}

/// The `Exec=` value of a desktop file's text.
fn exec_of(text: &str) -> Option<String> {
    let mut in_entry = false;
    for line in text.lines() {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
        } else if in_entry && let Some(v) = line.strip_prefix("Exec=") {
            return Some(v.to_owned());
        }
    }
    None
}

/// Compares the files below `data_home` with what [`install`] would write for `program`.
pub(crate) fn status(data_home: &Path, program: &Path) -> Result<Status, Error> {
    let found = match std::fs::read_to_string(desktop_path(data_home)) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Status::Missing),
        Err(e) => return Err(e.into()),
    };
    let wanted = desktop_file_text(&exec_value(program)?);
    let complete = files(data_home).iter().all(|f| f.is_file());
    if found == wanted && complete {
        Ok(Status::Current)
    } else {
        Ok(Status::Outdated {
            exec: exec_of(&found),
        })
    }
}

fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // Through a temporary file next to the target: a desktop environment reading the folder never sees half a file.
    // Not private: desktop files and icons must stay readable, and the shared folders (`~/.local/share/...`) keep
    // the usual rights.
    let opts = tangram_base::ReplaceOptions {
        private: false,
        ..tangram_base::ReplaceOptions::private()
    };
    tangram_base::replace_file(path, bytes, opts).map(|_| ())
}

/// Writes the desktop file (starting `program`) and the icons below `data_home`; existing files
/// of the entry are replaced.
pub(crate) fn install(data_home: &Path, program: &Path) -> Result<(), Error> {
    let text = desktop_file_text(&exec_value(program)?);
    for (size, bytes) in PNG_ICONS {
        let path = data_home.join(format!("icons/hicolor/{size}x{size}/apps/{APP_NAME}.png"));
        write_file(&path, bytes)?;
    }
    write_file(
        &data_home.join(format!("icons/hicolor/scalable/apps/{APP_NAME}.svg")),
        SVG_ICON,
    )?;
    // The desktop file last: it is what makes the entry appear, with all icons already there.
    write_file(&desktop_path(data_home), text.as_bytes())?;
    Ok(())
}

/// Deletes exactly the files of the entry (those that exist); folders stay.
pub(crate) fn remove(data_home: &Path) -> Result<(), Error> {
    // The desktop file first: the entry disappears from the menu before the icons.
    for file in files(data_home) {
        match std::fs::remove_file(&file) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Asks `update-desktop-database` (if the system has it) to refresh its cache of the
/// `applications` folder. Fire and forget: without the program, or when it fails, nothing is lost,
/// the desktops find the file anyway.
pub(crate) fn refresh_database(data_home: &Path) {
    let dir = data_home.join("applications");
    let Some(path_var) = std::env::var_os("PATH") else {
        return;
    };
    let Some(tool) = std::env::split_paths(&path_var)
        .map(|p| p.join("update-desktop-database"))
        .find(|p| p.is_file())
    else {
        return;
    };
    let mut cmd = std::process::Command::new(tool);
    cmd.arg(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Ok(mut child) = cmd.spawn() {
        // Reaped in the background; the settings page does not wait for it.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tangram-menu-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// All regular files below `dir`, sorted, relative.
    fn tree(dir: &Path) -> Vec<String> {
        fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
            let Ok(rd) = std::fs::read_dir(dir) else {
                return;
            };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, base, out);
                } else {
                    out.push(p.strip_prefix(base).unwrap().display().to_string());
                }
            }
        }
        let mut out = Vec::new();
        walk(dir, dir, &mut out);
        out.sort();
        out
    }

    #[test]
    fn plain_paths_stay_bare() {
        assert_eq!(exec_arg("/opt/tangram/tangram"), "/opt/tangram/tangram");
        assert_eq!(exec_arg("/home/a-b_c/x.y"), "/home/a-b_c/x.y");
    }

    #[test]
    fn reserved_characters_are_quoted() {
        assert_eq!(
            exec_arg("/home/my user/Tangram"),
            "\"/home/my user/Tangram\""
        );
        assert_eq!(exec_arg("/a&b/t"), "\"/a&b/t\"");
        assert_eq!(exec_arg("/a'b/t"), "\"/a'b/t\"");
        // Inside quotes: backslash before " ` $ (quoting level), doubled for the string level.
        assert_eq!(exec_arg("/a\"b c"), "\"/a\\\\\"b c\"");
        assert_eq!(exec_arg("/a$b c"), "\"/a\\\\$b c\"");
        assert_eq!(exec_arg("/a`b c"), "\"/a\\\\`b c\"");
        // A literal backslash needs four in the file.
        assert_eq!(exec_arg("/a\\b"), "\"/a\\\\\\\\b\"");
    }

    #[test]
    fn percent_is_not_a_field_code() {
        assert_eq!(exec_arg("/a%b"), "/a%%b");
        assert_eq!(exec_arg("/a %U"), "\"/a %%U\"");
    }

    #[test]
    fn desktop_file_has_the_required_keys() {
        let text = desktop_file_text("/x/tangram");
        for line in [
            "[Desktop Entry]",
            "Type=Application",
            "Name=Tangram Terminal",
            "Exec=/x/tangram",
            "Icon=tangram",
            "Terminal=false",
            "Categories=System;TerminalEmulator;",
            "StartupWMClass=tangram",
        ] {
            assert!(text.lines().any(|l| l == line), "missing {line}: {text}");
        }
        assert!(text.lines().any(|l| l.starts_with("Comment[de]=")));
        assert!(text.ends_with('\n'));
        assert_eq!(exec_of(&text).as_deref(), Some("/x/tangram"));
    }

    #[test]
    fn unusable_paths_are_refused() {
        assert!(matches!(
            exec_value(Path::new("/a\nb")),
            Err(Error::UnusablePath(_))
        ));
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let bad = Path::new(std::ffi::OsStr::from_bytes(b"/a\xffb"));
            assert!(matches!(exec_value(bad), Err(Error::UnusablePath(_))));
        }
    }

    #[test]
    fn data_home_follows_the_xdg_rules() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            let map: HashMap<_, _> = pairs.iter().copied().collect();
            move |k: &str| map.get(k).map(OsString::from)
        };
        assert_eq!(
            data_home_in(&env(&[("XDG_DATA_HOME", "/d"), ("HOME", "/h")])),
            Some(PathBuf::from("/d"))
        );
        // A relative XDG_DATA_HOME must be ignored (specification).
        assert_eq!(
            data_home_in(&env(&[("XDG_DATA_HOME", "rel"), ("HOME", "/h")])),
            Some(PathBuf::from("/h/.local/share"))
        );
        assert_eq!(
            data_home_in(&env(&[("HOME", "/h")])),
            Some(PathBuf::from("/h/.local/share"))
        );
        assert_eq!(data_home_in(&env(&[])), None);
    }

    #[test]
    fn install_status_update_and_remove() {
        let home = temp("cycle");
        // Files that are not ours stay, also in the same folders.
        let foreign = [
            home.join("applications/other.desktop"),
            home.join("icons/hicolor/48x48/apps/other.png"),
        ];
        for f in &foreign {
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, b"mine").unwrap();
        }
        let one = Path::new("/opt/one dir/tangram");
        let two = Path::new("/opt/two/tangram");

        assert_eq!(status(&home, one).unwrap(), Status::Missing);
        install(&home, one).unwrap();
        assert_eq!(status(&home, one).unwrap(), Status::Current);
        let ours: Vec<String> = tree(&home)
            .into_iter()
            .filter(|f| !f.contains("other"))
            .collect();
        assert_eq!(ours.len(), 1 + PNG_ICONS.len() + 1, "{ours:?}");
        for f in files(&home) {
            assert!(f.is_file(), "{}", f.display());
        }
        assert!(
            !tree(&home)
                .iter()
                .any(|f| f.ends_with(".tmp") || f.ends_with(".tangram-tmp"))
        );

        // Another program path: outdated, with the Exec of the file.
        assert_eq!(
            status(&home, two).unwrap(),
            Status::Outdated {
                exec: Some("\"/opt/one dir/tangram\"".to_owned())
            }
        );
        install(&home, two).unwrap();
        assert_eq!(status(&home, two).unwrap(), Status::Current);

        // A missing icon: outdated, fixed by installing again.
        std::fs::remove_file(&files(&home)[3]).unwrap();
        assert!(matches!(
            status(&home, two).unwrap(),
            Status::Outdated { .. }
        ));
        install(&home, two).unwrap();
        assert_eq!(status(&home, two).unwrap(), Status::Current);

        remove(&home).unwrap();
        assert_eq!(status(&home, two).unwrap(), Status::Missing);
        for f in files(&home) {
            assert!(!f.exists());
        }
        for f in &foreign {
            assert_eq!(std::fs::read(f).unwrap(), b"mine");
        }
        // Removing again is not an error.
        remove(&home).unwrap();
        let _ = std::fs::remove_dir_all(&home);
    }
}
