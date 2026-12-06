//! Opening a file or folder with the program of the desktop (Unix): `xdg-open`, or `gio open` where that is
//! missing. The program is started directly (no shell, the path is one argument), its exit code is awaited on a
//! helper thread so the UI never blocks, and a failure comes back as a notice ([`take_failures`]).

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

use eframe::egui::{Context, ViewportId};
use tangram_i18n::{Text, t};

/// The program that opens things and the arguments that come before the target.
#[derive(Debug, PartialEq, Eq)]
struct Opener {
    program: PathBuf,
    args: &'static [&'static str],
}

/// An executable file called `name` in one of the `PATH` folders.
fn find_in_path(name: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(path_var?)
        .map(|d| d.join(name))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

fn find_opener(path_var: Option<&OsStr>) -> Option<Opener> {
    if let Some(program) = find_in_path("xdg-open", path_var) {
        return Some(Opener { program, args: &[] });
    }
    find_in_path("gio", path_var).map(|program| Opener {
        program,
        args: &["open"],
    })
}

/// The target as one argument: a relative name starting with `-` must not look like an option.
fn target_arg(target: &Path) -> OsString {
    if target.is_relative() && target.as_os_str().as_encoded_bytes().first() == Some(&b'-') {
        return Path::new(".").join(target).into_os_string();
    }
    target.as_os_str().to_owned()
}

fn command(opener: &Opener, target: &Path) -> Command {
    let mut cmd = Command::new(&opener.program);
    cmd.args(opener.args)
        .arg(target_arg(target))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

/// Failures reported by the helper threads after the call returned.
static FAILURES: Mutex<Vec<Text>> = Mutex::new(Vec::new());
/// To ask for a frame when a failure arrived (the app may be idle).
static CONTEXT: OnceLock<Context> = OnceLock::new();

/// The failures of earlier [`open`] calls whose program ended with an error; call once per frame.
pub(crate) fn take_failures(ctx: &Context) -> Vec<Text> {
    CONTEXT.get_or_init(|| ctx.clone());
    std::mem::take(&mut *FAILURES.lock().unwrap_or_else(|e| e.into_inner()))
}

fn report(text: Text) {
    FAILURES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(text);
    if let Some(ctx) = CONTEXT.get() {
        ctx.request_repaint_of(ViewportId::ROOT);
    }
}

/// Starts the opening program. Errors that show at once (no program, cannot start) are returned; a program that
/// fails later is reported through [`take_failures`].
pub(crate) fn open(target: &Path) -> Result<(), Text> {
    open_with(std::env::var_os("PATH").as_deref(), target)
}

fn open_with(path_var: Option<&OsStr>, target: &Path) -> Result<(), Text> {
    let opener = find_opener(path_var).ok_or_else(|| t::menu::open_no_program(target.display()))?;
    let mut child = command(&opener, target)
        .spawn()
        .map_err(|e| t::menu::open_failed_because(e, target.display()))?;
    let shown = target.display().to_string();
    let spawned = std::thread::Builder::new()
        .name("tangram-open-wait".into())
        .spawn(move || match child.wait() {
            Ok(status) if status.success() => {}
            Ok(status) => report(match status.code() {
                Some(code) => t::menu::open_exit_failed(code, &shown),
                None => t::menu::open_killed(&shown),
            }),
            Err(e) => report(t::menu::open_failed_because(e, &shown)),
        });
    // Without the thread the child is still reaped when the program ends; only a failure goes unnoticed.
    drop(spawned);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tangram-opener-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn xdg_open_is_preferred_and_gio_is_the_fallback() {
        let dir = temp("find");
        let path = std::env::join_paths([&dir]).unwrap();
        assert_eq!(find_opener(Some(&path)), None);
        script(&dir, "gio", "exit 0");
        assert_eq!(
            find_opener(Some(&path)),
            Some(Opener {
                program: dir.join("gio"),
                args: &["open"]
            })
        );
        script(&dir, "xdg-open", "exit 0");
        assert_eq!(
            find_opener(Some(&path)).map(|o| o.program),
            Some(dir.join("xdg-open"))
        );
        // A file without the execute bit does not count.
        std::fs::set_permissions(dir.join("xdg-open"), std::fs::Permissions::from_mode(0o644))
            .unwrap();
        assert_eq!(
            find_opener(Some(&path)).map(|o| o.program),
            Some(dir.join("gio"))
        );
        assert_eq!(find_opener(None), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_target_is_one_argument_without_a_shell() {
        let dir = temp("args");
        let out = dir.join("args.txt");
        let opener = Opener {
            program: script(
                &dir,
                "fake-open",
                &format!(
                    r#"for a in "$@"; do printf '%s\n' "$a"; done > '{}'"#,
                    out.display()
                ),
            ),
            args: &["open"],
        };
        let nasty = dir.join("a b; touch pwned $(id) `x`.txt");
        let status = command(&opener, &nasty).status().unwrap();
        assert!(status.success());
        let got = std::fs::read_to_string(&out).unwrap();
        assert_eq!(got, format!("open\n{}\n", nasty.display()));
        assert!(!dir.join("pwned").exists());
        // A relative name that looks like an option gets a folder in front.
        assert_eq!(target_arg(Path::new("-rf")), OsString::from("./-rf"));
        assert_eq!(target_arg(Path::new("/-rf")), OsString::from("/-rf"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exit_codes_come_back_as_failures() {
        let dir = temp("exit");
        script(&dir, "xdg-open", "exit 4");
        let r = open_with(Some(dir.as_os_str()), Path::new("/tmp/x"));
        assert!(r.is_ok(), "the start itself works");
        let ctx = Context::default();
        let mut failures = Vec::new();
        for _ in 0..200 {
            failures = take_failures(&ctx);
            if !failures.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert_eq!(failures.len(), 1);
        let none = open_with(Some(OsStr::new("/nonexistent-folder")), Path::new("/tmp/x"));
        assert!(none.is_err(), "no program, no start");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
