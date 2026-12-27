//! `tangram-helper`: remote helper of Tangram. Started by the program over an SSH exec channel; speaks
//! the protocol on stdin/stdout, writes diagnostics to stderr, exits when stdin ends. No ports, no other I/O.

use std::process::ExitCode;
use std::sync::Arc;
use tangram_fs::LocalFs;
use tangram_helper::{ServeError, ServeOptions, serve};
use tangram_sys::LocalSystem;

/// `tt` (the link `~/.tangram/bin/tt`), `tangram-helper tt …`, and the shell launcher stages.
#[cfg(unix)]
fn shell_command(first: Option<&str>, rest: &[String]) -> Option<ExitCode> {
    use tangram_helper::tt::unix;
    let invoked_as_tt = std::env::args_os()
        .next()
        .and_then(|a| {
            std::path::Path::new(&a)
                .file_name()
                .map(|n| n == std::ffi::OsStr::new("tt"))
        })
        .unwrap_or(false);
    if invoked_as_tt {
        let all: Vec<String> = std::env::args().skip(1).collect();
        return Some(unix::run_tt(&all));
    }
    match first? {
        "tt" => Some(unix::run_tt(rest)),
        // `tt sudo` / `tt su`: the helper of the other user's shell, and the way to it.
        "tt-shell" => Some(tangram_helper::tt::target::main(rest)),
        "bridge" => Some(tangram_helper::tt::bridge::main(rest)),
        "shell" => Some(unix::launch_shell()),
        "shell-env" => Some(unix::launch_shell_env()),
        _ => None,
    }
}

#[cfg(not(unix))]
fn shell_command(first: Option<&str>, _rest: &[String]) -> Option<ExitCode> {
    matches!(first, Some("tt" | "shell" | "shell-env")).then(|| {
        eprintln!("tangram-helper: tt and shell exist only on Unix");
        ExitCode::from(2)
    })
}

fn main() -> ExitCode {
    let all: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = shell_command(all.first().map(String::as_str), all.get(1..).unwrap_or(&[]))
    {
        return code;
    }
    // `--run-as`: the helper of a block that runs as another user. Files and system data
    // only; it must leave nothing under `$HOME` (no daemon lookup, no `tt` socket), so it takes its own path.
    if all.first().map(String::as_str) == Some("--run-as") {
        return if all.len() == 1 {
            run(ServeOptions::run_as())
        } else {
            eprintln!("usage: tangram-helper --run-as  (takes no further arguments)");
            ExitCode::from(2)
        };
    }
    let mut args = std::env::args().skip(1);
    // `--sessions`: the program's second helper per connection, only for durable sessions. It does not
    // take the `tt` socket (that stays with the main helper, whose events the program reads).
    let sessions_only = all.first().map(String::as_str) == Some("--sessions");
    if let Some(arg) = args.next().filter(|_| !sessions_only) {
        return match arg.as_str() {
            // For the installer (M5): which helper is on the target.
            "--version" => {
                println!("{}", tangram_proto::helper_version_line());
                ExitCode::SUCCESS
            }
            // The session daemon, started by the helper itself when a durable session is needed.
            #[cfg(unix)]
            "session-daemon" => tangram_helper::durable::unix::daemon_main(),
            _ => {
                eprintln!(
                    "usage: tangram-helper [--version | --run-as]  (speaks the Tangram Terminal helper protocol on stdin/stdout)"
                );
                ExitCode::from(2)
            }
        };
    }

    run(ServeOptions {
        sessions: sessions(),
        shell_commands: cfg!(unix) && !sessions_only,
        ..ServeOptions::default()
    })
}

/// Serve one connection on stdin/stdout with the local file system and system source.
fn run(options: ServeOptions) -> ExitCode {
    // `Stdin`/`Stdout` are `Send`: a reader thread owns stdin (silence is noticed apart from it), the writer
    // thread owns stdout. Rust writes raw bytes to a pipe on every platform.
    let input = std::io::stdin();
    let output = std::io::stdout();
    let result = serve(
        input,
        output,
        Arc::new(LocalFs::new()),
        Arc::new(LocalSystem::new()),
        options,
    );
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e @ ServeError::Rejected { .. }) => {
            eprintln!("tangram-helper: {e}");
            ExitCode::from(3)
        }
        Err(e) => {
            eprintln!("tangram-helper: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Durable sessions where a PTY can be opened (Unix only).
#[cfg(unix)]
fn sessions() -> Option<tangram_helper::SessionSupport> {
    use tangram_helper::durable::unix;
    if !unix::pty_available() {
        return None;
    }
    Some(tangram_helper::SessionSupport {
        connector: Arc::new(unix::UnixConnector),
        daemon_version: unix::running_daemon_version(env!("CARGO_PKG_VERSION")),
        warning: unix::logind_warning(),
        // The environment of this SSH login: new sessions get it, not the one of the login that started the daemon.
        base_env: std::env::vars().collect(),
    })
}

#[cfg(not(unix))]
fn sessions() -> Option<tangram_helper::SessionSupport> {
    None
}
