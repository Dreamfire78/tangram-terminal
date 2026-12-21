//! The client side of `tt view|edit`: runs in `main` before anything else, sends
//! the request to the running instance or starts one, reports to the calling console and ends
//! with an exit code (0 ok, 1 error, 2 wrong use). Also the start of the program while an
//! instance runs ([`second_start`]).

use std::io::Write;

use tangram_config::SecondStart;

use super::transport::{self, SendError};
use super::{IpcError, Op, Request, Usage, UsageText, check_request, probe_limited, resolve};

pub(crate) const EXIT_OK: i32 = 0;
pub(crate) const EXIT_ERROR: i32 = 1;
pub(crate) const EXIT_USAGE: i32 = 2;

/// Writes a message for the caller: to the standard error or output handle if the caller gave
/// one (redirection, pipe, PowerShell wrapper), else to the console of the calling shell.
pub(crate) fn say(text: &str) {
    console::prepare();
    let line = format!("{text}\n");
    if console::has_stderr() {
        let _ = std::io::stderr().write_all(line.as_bytes());
    } else {
        let _ = std::io::stdout().write_all(line.as_bytes());
        let _ = std::io::stdout().flush();
    }
}

/// Writes a regular output (the help) to the standard output, else to the calling console.
pub(crate) fn print(text: &str) {
    console::prepare();
    let mut out = std::io::stdout();
    let _ = out.write_all(format!("{text}\n").as_bytes());
    let _ = out.flush();
}

/// The message for a failed command (`tt: …`).
fn fail(e: &IpcError) {
    say(&format!("tt: {}", e.text().resolve()));
}

/// The usage text for a wrong use (exit code 2).
pub(crate) fn say_usage(u: &Usage) {
    say(&u.text().resolve());
}

/// `tt view|edit <arg>`: returns the exit code.
pub(crate) fn run(op: Op, arg: &str) -> i32 {
    // Before this process opens any handle: a stale standard handle value from the caller
    // could otherwise match the pipe or a file opened here.
    console::prepare();
    if op.is_panel() {
        return run_panel(op);
    }
    let cwd = match std::env::current_dir() {
        Ok(d) => d.to_string_lossy().into_owned(),
        Err(e) => {
            fail(&IpcError::CwdUnknown(e.to_string()));
            return EXIT_ERROR;
        }
    };
    let home_var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let home = std::env::var(home_var).ok().filter(|h| !h.is_empty());
    let path = match resolve(arg, &cwd, home.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            fail(&e);
            return EXIT_ERROR;
        }
    };
    let req = Request::new(op, path);
    // The same checks as the server, so that mistakes show here even without an instance (with
    // the time limit: an unreachable server does not hang the shell).
    if let Err(e) = check_request(&req, &probe_limited) {
        fail(&e);
        return EXIT_ERROR;
    }
    let state = super::state_dir();
    match transport::send(&state, &req) {
        Ok(r) if r.ok => EXIT_OK,
        Ok(r) => {
            match r.error {
                Some(text) => say(&format!("tt: {text}")),
                None => fail(&IpcError::NoDescription),
            }
            EXIT_ERROR
        }
        Err(SendError::NoInstance) => match start_instance(op, &req.path) {
            Ok(()) => EXIT_OK,
            Err(e) => {
                fail(&IpcError::CannotStart(Box::new(e)));
                EXIT_ERROR
            }
        },
        Err(SendError::Failed(e)) => {
            fail(&e);
            EXIT_ERROR
        }
    }
}

/// `tt monitor|procs|ps`: no path to resolve or check.
fn run_panel(op: Op) -> i32 {
    let req = Request::new(op, String::new());
    match transport::send(&super::state_dir(), &req) {
        Ok(r) if r.ok => EXIT_OK,
        Ok(r) => {
            match r.error {
                Some(text) => say(&format!("tt: {text}")),
                None => fail(&IpcError::NoDescription),
            }
            EXIT_ERROR
        }
        Err(SendError::NoInstance) => match start_instance(op, "") {
            Ok(()) => EXIT_OK,
            Err(e) => {
                fail(&IpcError::CannotStart(Box::new(e)));
                EXIT_ERROR
            }
        },
        Err(SendError::Failed(e)) => {
            fail(&e);
            EXIT_ERROR
        }
    }
}

/// The request for a start of the program while an instance may run, from
/// `window.second_start`; `None`: start a second (read-only) instance.
pub(crate) fn second_start_request(mode: SecondStart) -> Option<Request> {
    let op = match mode {
        SecondStart::Focus => Op::Activate,
        SecondStart::NewWindow => Op::NewWindow,
        SecondStart::ReadOnly => return None,
    };
    Some(Request::new(op, String::new()))
}

/// `window.second_start` from `settings.toml`, without creating anything; a missing or broken
/// file is the default (as for the program).
fn configured_second_start() -> SecondStart {
    let Ok(paths) = tangram_config::Paths::detect() else {
        return SecondStart::default();
    };
    let file = paths.settings_file();
    let Ok(src) = std::fs::read_to_string(&file) else {
        return SecondStart::default();
    };
    tangram_config::Settings::parse(&src, &file)
        .map(|(s, _)| s.window.second_start)
        .unwrap_or_default()
}

/// The program is started without arguments (start menu, double click): if an instance runs,
/// it comes to the front or opens a window, as configured. `true`: the instance
/// answered, this process ends. Any failure (no instance, no answer in time, an older
/// instance that does not know the request) starts the program as before.
pub(crate) fn second_start() -> bool {
    let Some(req) = second_start_request(configured_second_start()) else {
        return false;
    };
    matches!(transport::send(&super::state_dir(), &req), Ok(r) if r.ok)
}

/// Sends a request given at start (`--open-view`) to an instance that started meanwhile
/// (the path is checked again there).
/// `Ok(true)`: delivered (this process can end), `Ok(false)`: no instance runs.
pub(crate) fn hand_over(op: Op, path: &str) -> Result<bool, IpcError> {
    let req = Request::new(op, path.to_owned());
    match transport::send(&super::state_dir(), &req) {
        Ok(r) if r.ok => Ok(true),
        Ok(r) => Err(IpcError::Os(r.error.unwrap_or_default())),
        Err(SendError::NoInstance) => Ok(false),
        Err(SendError::Failed(e)) => Err(e),
    }
}

/// Starts the program for `path` and returns at once: the calling shell never waits for the
/// window, and the new process gets none of this process' handles.
fn start_instance(op: Op, path: &str) -> Result<(), IpcError> {
    let exe = std::env::current_exe().map_err(|_| IpcError::OwnPathUnknown)?;
    let flag = match op {
        Op::View => "--open-view",
        Op::Edit => "--open-edit",
        Op::System => "--open-monitor",
        Op::Processes => "--open-procs",
        Op::Activate | Op::NewWindow | Op::Stream => return Err(IpcError::NoPath),
    };
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg(flag);
    if !path.is_empty() {
        cmd.arg(path);
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // Not in the caller's folder (it would stay in use while the program runs).
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    console::detach(&mut cmd);
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| IpcError::Os(e.to_string()))
}

/// The calling console for messages, before this process opens any handle (see [`run`]).
pub(crate) fn prepare_console() {
    console::prepare();
}

/// Whether standard input is a pipe or a file (`befehl | tt view`, `tt view < datei`), not a
/// console or nothing.
pub(crate) fn stdin_is_piped() -> bool {
    console::stdin_is_piped()
}

/// Whether the calling console is needed for output: as soon as the standard output or error
/// handle is missing or not usable (Windows: a GUI program, see `console::prepare`).
#[cfg_attr(not(windows), allow(dead_code))]
fn needs_console(stdout_usable: bool, stderr_usable: bool) -> bool {
    !(stdout_usable && stderr_usable)
}

#[cfg(windows)]
mod console {
    use std::sync::Once;

    use windows_sys::Win32::Foundation::{
        GetLastError, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, NO_ERROR,
        SetHandleInformation,
    };
    use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_UNKNOWN, GetFileType};
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_HANDLE,
        STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
    };

    fn std_handle(which: STD_HANDLE) -> HANDLE {
        // SAFETY: plain query.
        unsafe { GetStdHandle(which) }
    }

    fn valid(h: HANDLE) -> bool {
        !h.is_null() && h != INVALID_HANDLE_VALUE
    }

    /// A handle this process can write to: not null, and a file, pipe or character device.
    /// A GUI program started from Git Bash gets a null output handle and an error handle value
    /// that is not open in this process; `GetFileType` fails on such a value.
    fn usable(h: HANDLE) -> bool {
        if !valid(h) {
            return false;
        }
        // SAFETY: plain queries; `h` is only inspected.
        let kind = unsafe { GetFileType(h) };
        kind != FILE_TYPE_UNKNOWN || unsafe { GetLastError() } == NO_ERROR
    }

    pub(super) fn has_stderr() -> bool {
        usable(std_handle(STD_ERROR_HANDLE))
    }

    pub(super) fn stdin_is_piped() -> bool {
        use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_DISK, FILE_TYPE_PIPE};
        let h = std_handle(STD_INPUT_HANDLE);
        // SAFETY: plain query; `h` is only inspected.
        valid(h) && matches!(unsafe { GetFileType(h) }, FILE_TYPE_PIPE | FILE_TYPE_DISK)
    }

    /// A GUI program has no usable standard handles unless the caller redirected them; for the
    /// missing ones the console of the calling shell is used. Attaching may replace handles the
    /// caller gave (redirection, pipe), so those are put back afterwards.
    pub(super) fn prepare() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let given = [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(|w| (w, std_handle(w)));
            let usable = given.map(|(_, h)| usable(h));
            if !super::needs_console(usable[0], usable[1]) {
                return;
            }
            // SAFETY: plain call; fails harmlessly without a parent console.
            unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
            for ((which, h), ok) in given.into_iter().zip(usable) {
                if ok {
                    // SAFETY: `h` is an open handle of this process (checked above).
                    unsafe { SetStdHandle(which, h) };
                }
            }
        });
    }

    /// The new process: no console, own process group (Ctrl+C in the shell does not end it),
    /// and the standard handles of this process are not inherited (a waiting PowerShell would
    /// otherwise wait for the window).
    pub(super) fn detach(cmd: &mut std::process::Command) {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
        for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            let h = std_handle(which);
            if usable(h) {
                // SAFETY: valid handle of this process; only its inherit flag changes.
                unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0) };
            }
        }
    }
}

#[cfg(unix)]
mod console {
    pub(super) fn has_stderr() -> bool {
        true
    }

    pub(super) fn stdin_is_piped() -> bool {
        use std::io::IsTerminal;
        !std::io::stdin().is_terminal()
    }

    pub(super) fn prepare() {}

    pub(super) fn detach(cmd: &mut std::process::Command) {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
}

#[cfg(test)]
mod tests {
    use super::needs_console;

    #[test]
    fn console_only_when_a_handle_is_missing() {
        // PowerShell wrapper (pipes), redirection of both: no console.
        assert!(!needs_console(true, true));
        // cmd (no handles), Git Bash (no output, stale error value), one redirected.
        assert!(needs_console(false, false));
        assert!(needs_console(false, true));
        assert!(needs_console(true, false));
    }
}
