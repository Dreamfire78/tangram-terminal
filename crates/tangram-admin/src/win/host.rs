//! The helper (`tangram.exe --admin-host <pipe id> <pid> <secret>`): connects as a **client** to the pipe
//! of the Tangram process that started it, checks that process, proves the secret and runs one shell in a ConPTY.
//! It offers nothing itself (no pipe server, no port, no file), writes no logs and ends with the shell, with
//! Tangram, or when the pipe breaks or a message is wrong – the shell first.

use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tangram_pty::{CommandSpec, Pty, PtySize};
use windows_sys::Win32::Foundation::{
    ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{GetNamedPipeServerProcessId, WaitNamedPipeW};
use windows_sys::Win32::System::Threading::INFINITE;
use zeroize::Zeroizing;

use super::{Owned, Pipe, Process, last_error, own_image_identity, wide};
use crate::proto::{
    FromHost, HostArgs, OUTPUT_CHUNK, PipeId, Secret, StartSpec, ToHost, VERSION, exit,
};
use crate::win::server::HANDSHAKE_LIMIT;

/// How long the helper tries to open a busy pipe (another client is being turned away).
const CONNECT_LIMIT: Duration = Duration::from_secs(10);
/// How long it waits for the shell's exit code after its output ended.
const EXIT_WAIT: Duration = Duration::from_secs(2);

/// Runs the helper with the arguments after `--admin-host`; returns the process exit code ([`exit`]). Never returns
/// while the shell runs: the end of the session ends the process.
pub fn run(args: &[String]) -> i32 {
    let Some(args) = HostArgs::parse(args) else {
        return exit::USAGE;
    };
    // The process that started us, held from now on (its id cannot be reused while we hold it).
    let Some(parent) = Process::open(args.parent) else {
        return exit::SERVER;
    };
    let pipe = match connect(&args.id) {
        Some(p) => p,
        None => return exit::CONNECT,
    };
    if !server_is(&pipe, &parent) {
        return exit::SERVER;
    }
    let Some(spec) = handshake(&pipe, &args.secret) else {
        return exit::HANDSHAKE;
    };
    drop(args);
    serve(pipe, parent, &spec)
}

/// Opens the pipe as a client, with an identification token only (a server cannot act as the elevated helper).
fn connect(id: &PipeId) -> Option<Pipe> {
    let name = wide(&id.pipe_name());
    let deadline = Instant::now() + CONNECT_LIMIT;
    loop {
        // SAFETY: NUL-terminated name.
        let h = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                std::ptr::null_mut(),
            )
        };
        if h != INVALID_HANDLE_VALUE {
            return Some(Pipe(Owned(h)));
        }
        // Busy: Tangram is turning another client away. Anything else (gone, denied): give up.
        if last_error() != ERROR_PIPE_BUSY {
            return None;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        let ms = u32::try_from(left.as_millis()).unwrap_or(INFINITE - 1);
        // SAFETY: NUL-terminated name.
        unsafe { WaitNamedPipeW(name.as_ptr(), ms) };
    }
}

/// The pipe's server is `parent` (the process id from the command line) and runs the same program file as this
/// helper.
pub fn server_is(pipe: &Pipe, parent: &Process) -> bool {
    let mut pid = 0u32;
    // SAFETY: valid pipe handle, plain out parameter.
    if unsafe { GetNamedPipeServerProcessId(pipe.0.0, &mut pid) } == 0 || pid != parent.pid() {
        return false;
    }
    match (parent.image_identity(), own_image_identity()) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// `HELLO` with the secret, `WELCOME` with the same secret back, then `START`.
fn handshake(pipe: &Pipe, secret: &Secret) -> Option<StartSpec> {
    let hello = FromHost::Hello {
        version: VERSION,
        secret: secret.clone(),
    };
    pipe.write_all(&hello.encode(), Some(HANDSHAKE_LIMIT))
        .ok()?;
    let (kind, payload) = pipe.read_frame(Some(HANDSHAKE_LIMIT)).ok()?;
    let payload = Zeroizing::new(payload);
    match ToHost::decode(kind, &payload) {
        Ok(ToHost::Welcome(s)) if s.matches(secret) => {}
        _ => return None,
    }
    let (kind, payload) = pipe.read_frame(Some(HANDSHAKE_LIMIT)).ok()?;
    match ToHost::decode(kind, &payload) {
        Ok(ToHost::Start(spec)) => Some(spec),
        _ => None,
    }
}

fn command(spec: &StartSpec, cwd: Option<&str>) -> CommandSpec {
    let mut c = CommandSpec::new(&spec.program);
    c.args = spec.args.iter().map(Into::into).collect();
    c.env = spec.env.iter().map(|(k, v)| (k.into(), v.into())).collect();
    c.cwd = cwd.map(Into::into);
    c
}

/// Starts the shell in the first of the wanted and the alternative folder that exists **in this session** (an
/// elevated session often does not see the user's network drives); without one in the user's profile folder.
fn start_shell(spec: &StartSpec) -> Result<Pty, String> {
    let size = PtySize::new(spec.rows.max(1), spec.cols.max(1));
    let cwd = [spec.cwd.as_deref(), spec.alt_cwd.as_deref()]
        .into_iter()
        .flatten()
        .find(|d| std::path::Path::new(d).is_dir());
    tangram_pty::spawn(&command(spec, cwd), size).map_err(|e| e.to_string())
}

/// Runs the shell and passes everything through until the session ends; returns the exit code of the helper.
fn serve(pipe: Pipe, parent: Process, spec: &StartSpec) -> i32 {
    let pty = match start_shell(spec) {
        Ok(p) => Arc::new(p),
        Err(reason) => {
            let _ = pipe.write_all(&FromHost::Failed { reason }.encode(), Some(HANDSHAKE_LIMIT));
            return exit::SHELL;
        }
    };
    let reader = match pty.take_reader() {
        Ok(r) => r,
        Err(e) => {
            let _ = pty.kill();
            let reason = e.to_string();
            let _ = pipe.write_all(&FromHost::Failed { reason }.encode(), Some(HANDSHAKE_LIMIT));
            return exit::SHELL;
        }
    };
    let pid = pty.process_id().unwrap_or(0);
    if pipe
        .write_all(&FromHost::Started { pid }.encode(), Some(HANDSHAKE_LIMIT))
        .is_err()
    {
        let _ = pty.kill();
        return exit::HANDSHAKE;
    }
    let pipe = Arc::new(pipe);

    // Tangram ended (even without closing the pipe): the shell goes, then the helper.
    let watched = Arc::clone(&pty);
    let spawned = std::thread::Builder::new()
        .name("admin-host-parent".into())
        .spawn(move || {
            parent.wait(Duration::from_millis(u64::from(INFINITE)));
            let _ = watched.kill();
            std::process::exit(exit::OK);
        });
    if spawned.is_err() {
        let _ = pty.kill();
        return exit::SHELL;
    }

    // The shell's output; at its end `EXIT` and the end of the helper.
    let out_pipe = Arc::clone(&pipe);
    let out_pty = Arc::clone(&pty);
    let spawned = std::thread::Builder::new()
        .name("admin-host-output".into())
        .spawn(move || pump_output(reader, &out_pipe, &out_pty));
    if spawned.is_err() {
        let _ = pty.kill();
        return exit::SHELL;
    }

    // Tangram's messages. Any end or error of the pipe ends the shell and the helper.
    while let Ok((kind, payload)) = pipe.read_frame(None) {
        match ToHost::decode(kind, &payload) {
            Ok(ToHost::Input(d)) => {
                let _ = pty.write(&d);
            }
            Ok(ToHost::Resize { rows, cols }) => {
                let _ = pty.resize(PtySize::new(rows.max(1), cols.max(1)));
            }
            Ok(ToHost::Kill) => {
                let _ = pty.kill();
            }
            // A second handshake or anything unknown: not a session this helper takes part in.
            _ => break,
        }
    }
    let _ = pty.kill();
    pipe.cancel();
    exit::OK
}

fn pump_output(mut reader: Box<dyn Read + Send>, pipe: &Pipe, pty: &Pty) {
    let mut buf = vec![0u8; OUTPUT_CHUNK];
    loop {
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if pipe
                    .write_all(&FromHost::Output(buf[..n].to_vec()).encode(), None)
                    .is_err()
                {
                    let _ = pty.kill();
                    std::process::exit(exit::OK);
                }
            }
        }
    }
    let code = pty.wait_timeout(EXIT_WAIT).filter(|c| *c != u32::MAX);
    let _ = pipe.write_all(&FromHost::Exit { code }.encode(), Some(HANDSHAKE_LIMIT));
    // The data stays readable for Tangram after this process is gone.
    std::process::exit(exit::OK);
}
