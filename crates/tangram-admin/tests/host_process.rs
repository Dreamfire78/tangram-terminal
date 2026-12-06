//! The helper as a real separate process, started **without** elevation against a test pipe: protocol,
//! the checks of both sides and the lifetime. The helper checks that the pipe's server runs the same program file,
//! so this test binary is both: started with `--admin-host …` it is the helper (the same `host::run` that
//! `tangram.exe` calls), otherwise it runs the tests as the server.

// A test binary with its own `main` (no `#[test]` functions): panics are the failures here, as in any test.
#![allow(clippy::unwrap_used, clippy::expect_used)]

fn main() {
    #[cfg(windows)]
    win::main();
}

#[cfg(windows)]
mod win {
    use std::io::{BufRead, BufReader};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use tangram_admin::proto::{HOST_ARG, HostArgs, PipeId, Secret, StartSpec, exit};
    use tangram_admin::win::server::{self, AdminError, Launch, LinkEvent, Listener};
    use tangram_admin::win::{Process, host};

    /// Mode of the child that plays Tangram and is then killed.
    const SERVER_ARG: &str = "--test-server";

    pub fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        match args.first().map(String::as_str) {
            Some(HOST_ARG) => std::process::exit(host::run(&args[1..])),
            Some(SERVER_ARG) => test_server(),
            _ => {}
        }
        let filter: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
        let tests: &[(&str, fn())] = &[
            (
                "shell_runs_and_its_end_ends_the_helper",
                shell_runs_and_its_end_ends_the_helper,
            ),
            ("input_reaches_the_shell", input_reaches_the_shell),
            ("kill_ends_shell_and_helper", kill_ends_shell_and_helper),
            (
                "tangram_gone_ends_shell_and_helper",
                tangram_gone_ends_shell_and_helper,
            ),
            (
                "wrong_parent_pid_gets_nothing",
                wrong_parent_pid_gets_nothing,
            ),
            (
                "another_program_file_gets_nothing",
                another_program_file_gets_nothing,
            ),
            ("wrong_secret_gets_nothing", wrong_secret_gets_nothing),
            ("bad_arguments_end_at_once", bad_arguments_end_at_once),
            ("the_folder_falls_back", the_folder_falls_back),
        ];
        for (name, f) in tests {
            if !filter.is_empty() && !filter.iter().any(|w| name.contains(w.as_str())) {
                continue;
            }
            println!("test {name} ...");
            f();
            println!("test {name} ... ok");
        }
    }

    fn me() -> PathBuf {
        std::env::current_exe().unwrap()
    }

    fn cmd(line: &str) -> StartSpec {
        StartSpec {
            program: "cmd.exe".into(),
            args: vec!["/d".into(), "/c".into(), line.into()],
            rows: 24,
            cols: 80,
            ..StartSpec::default()
        }
    }

    /// ConPTY asks for the cursor position at the start (`ESC[6n`) and waits for the answer, like a terminal gives it.
    const DSR: &[u8] = b"\x1b[6n";

    fn answer_dsr(link: &server::Link, chunk: &[u8]) {
        if chunk.windows(DSR.len()).any(|w| w == DSR) {
            assert!(link.input(b"\x1b[1;1R"));
        }
    }

    /// Output until the end (answering ConPTY's question); the end event.
    fn drain(link: &server::Link) -> (String, LinkEvent) {
        let mut out = Vec::new();
        loop {
            match link.next_event() {
                LinkEvent::Output(d) => {
                    answer_dsr(link, &d);
                    out.extend(d);
                }
                e => return (String::from_utf8_lossy(&out).into_owned(), e),
            }
        }
    }

    /// Output until ConPTY's question was answered.
    fn until_ready(link: &server::Link) {
        loop {
            match link.next_event() {
                LinkEvent::Output(d) if d.windows(DSR.len()).any(|w| w == DSR) => {
                    answer_dsr(link, &d);
                    return;
                }
                LinkEvent::Output(_) => {}
                e => panic!("ended before the start: {e:?}"),
            }
        }
    }

    fn ends_within(pid: u32, limit: Duration) -> bool {
        match Process::open(pid) {
            Some(p) => p.wait(limit),
            None => true,
        }
    }

    fn shell_runs_and_its_end_ends_the_helper() {
        let link = server::open(&me(), Launch::Direct, || cmd("echo admin-ok& exit 3")).unwrap();
        assert_ne!(link.shell_pid(), 0);
        let helper = Process::open(link.helper_pid()).unwrap();
        let (out, end) = drain(&link);
        assert!(out.contains("admin-ok"), "{out:?}");
        assert_eq!(end, LinkEvent::Exit(Some(3)));
        assert!(helper.wait(Duration::from_secs(10)));
        assert_eq!(helper.exit_code(), Some(exit::OK as u32));
    }

    fn input_reaches_the_shell() {
        let mut spec = cmd("");
        spec.args = vec!["/d".into(), "/q".into(), "/k".into()];
        let link = server::open(&me(), Launch::Direct, || spec).unwrap();
        until_ready(&link);
        link.resize(30, 100);
        assert!(link.input(b"echo typed-%ComSpec:~-7%\r"));
        assert!(link.input(b"exit 5\r"));
        let (out, end) = drain(&link);
        assert!(out.contains("typed-cmd.exe"), "{out:?}");
        assert_eq!(end, LinkEvent::Exit(Some(5)));
    }

    fn kill_ends_shell_and_helper() {
        let mut spec = cmd("");
        spec.args = vec!["/d".into(), "/k".into()];
        let link = server::open(&me(), Launch::Direct, || spec).unwrap();
        until_ready(&link);
        let (shell, helper) = (link.shell_pid(), link.helper_pid());
        link.kill();
        // The helper reports the killed shell's end, or the pipe is gone after the grace time.
        let (_, end) = drain(&link);
        assert!(
            matches!(end, LinkEvent::Exit(_) | LinkEvent::Lost),
            "{end:?}"
        );
        assert!(
            ends_within(helper, Duration::from_secs(10)),
            "helper still runs"
        );
        assert!(
            ends_within(shell, Duration::from_secs(10)),
            "shell still runs"
        );
    }

    /// The child of [`tangram_gone_ends_shell_and_helper`]: opens a session, prints the pids, waits to be killed.
    fn test_server() -> ! {
        let mut spec = cmd("");
        spec.args = vec!["/d".into(), "/k".into()];
        let link = server::open(&me(), Launch::Direct, || spec).unwrap();
        until_ready(&link);
        println!("{} {}", link.helper_pid(), link.shell_pid());
        std::thread::sleep(Duration::from_secs(60));
        std::process::exit(1)
    }

    fn tangram_gone_ends_shell_and_helper() {
        let mut tangram = Command::new(me())
            .arg(SERVER_ARG)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(tangram.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let pids: Vec<u32> = line
            .split_whitespace()
            .map(|p| p.parse().unwrap())
            .collect();
        let (helper, shell) = (
            Process::open(pids[0]).unwrap(),
            Process::open(pids[1]).unwrap(),
        );
        // Tangram crashes (no orderly end of the pipe).
        tangram.kill().unwrap();
        let _ = tangram.wait();
        assert!(helper.wait(Duration::from_secs(10)), "helper still runs");
        assert!(shell.wait(Duration::from_secs(10)), "shell still runs");
    }

    /// Starts the helper `exe` directly with `args` against a fresh listener; returns the listener's handshake
    /// result and the helper's exit code.
    fn session_with(
        exe: &Path,
        args: &HostArgs,
        expected: &Secret,
    ) -> (Result<(), AdminError>, Option<u32>) {
        let l = Listener::create(args.id).unwrap();
        let helper = server::launch(exe, args, Launch::Direct).unwrap();
        let pid = helper.pid();
        let watch = Process::open(pid).unwrap();
        let r = l
            .accept(&helper, Instant::now() + Duration::from_secs(10))
            .and_then(|()| {
                l.handshake(helper, expected, || cmd("echo never"))
                    .map(|_| ())
            });
        assert!(watch.wait(Duration::from_secs(10)), "helper still runs");
        (r, watch.exit_code())
    }

    fn other_process() -> std::process::Child {
        Command::new("cmd.exe")
            .args(["/d", "/c", "ping -n 20 127.0.0.1 >nul"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn wrong_parent_pid_gets_nothing() {
        let mut other = other_process();
        let secret = Secret::random().unwrap();
        let args = HostArgs {
            id: PipeId::random().unwrap(),
            parent: other.id(),
            secret: secret.clone(),
        };
        let (r, code) = session_with(&me(), &args, &secret);
        let _ = other.kill();
        let _ = other.wait();
        // The helper sent nothing and ended: the server saw only the closed pipe.
        assert!(matches!(r, Err(AdminError::Lost(_))), "{r:?}");
        assert_eq!(code, Some(exit::SERVER as u32));
    }

    fn another_program_file_gets_nothing() {
        // A copy of this program is another file: as the helper it refuses this server.
        let dir = std::env::temp_dir().join(format!("tangram-admin-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let copy = dir.join("copy.exe");
        std::fs::copy(me(), &copy).unwrap();
        let secret = Secret::random().unwrap();
        let args = HostArgs {
            id: PipeId::random().unwrap(),
            parent: std::process::id(),
            secret: secret.clone(),
        };
        let (r, code) = session_with(&copy, &args, &secret);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(r, Err(AdminError::Lost(_))), "{r:?}");
        assert_eq!(code, Some(exit::SERVER as u32));
    }

    fn wrong_secret_gets_nothing() {
        let args = HostArgs {
            id: PipeId::random().unwrap(),
            parent: std::process::id(),
            secret: Secret::random().unwrap(),
        };
        let (r, code) = session_with(&me(), &args, &Secret::random().unwrap());
        assert_eq!(r, Err(AdminError::Refused));
        assert_eq!(code, Some(exit::HANDSHAKE as u32));
    }

    fn bad_arguments_end_at_once() {
        let id = PipeId::random().unwrap().to_hex();
        let secret = Secret::random().unwrap().to_hex();
        let pid = std::process::id().to_string();
        for (args, code) in [
            (vec![], exit::USAGE),
            (vec![id.clone(), pid.clone()], exit::USAGE),
            (
                vec![id.clone(), pid.clone(), secret.to_string(), "x".into()],
                exit::USAGE,
            ),
            (
                vec![r"\\host\pipe\x".into(), pid.clone(), secret.to_string()],
                exit::USAGE,
            ),
            // Well formed, but there is no such pipe.
            (
                vec![id.clone(), pid.clone(), secret.to_string()],
                exit::CONNECT,
            ),
        ] {
            let started = Instant::now();
            let status = Command::new(me())
                .arg(HOST_ARG)
                .args(&args)
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(code), "{args:?}");
            assert!(started.elapsed() < Duration::from_secs(5));
        }
    }

    fn the_folder_falls_back() {
        let mut spec = cmd("cd");
        spec.cwd = Some(r"C:\does\not\exist\tangram-admin".into());
        let alt = std::env::temp_dir();
        spec.alt_cwd = Some(alt.display().to_string());
        let link = server::open(&me(), Launch::Direct, || spec).unwrap();
        let (out, end) = drain(&link);
        assert_eq!(end, LinkEvent::Exit(Some(0)));
        let want = alt.display().to_string();
        let want = want.trim_end_matches('\\');
        assert!(
            out.to_lowercase().contains(&want.to_lowercase()),
            "{out:?} {want:?}"
        );
    }
}
