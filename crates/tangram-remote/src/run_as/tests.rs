#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Condvar;

use tangram_ssh::StderrUpdate;

use super::*;

const N: &str = "0123abcd";

fn stage() -> String {
    format!("TANGRAM-RUNAS-STAGE {N}\n")
}

fn prompt() -> String {
    format!("TANGRAM-RUNAS-PW-{N}:")
}

fn fed(m: &mut Machine, ev: Event<'_>, now: Instant) -> Action {
    m.feed(ev, now)
}

// -------------------------------------------------------------------------------------------------------------
// Matcher

#[test]
fn matcher_finds_marks_across_chunks_once() {
    let mut x = Matcher::new("ABCD");
    assert_eq!(x.feed(b"xxAB"), Vec::<usize>::new());
    assert_eq!(x.feed(b"CDyyABCDAB"), vec![2, 8]);
    assert_eq!(x.feed(b"C"), Vec::<usize>::new());
    assert_eq!(x.feed(b"D"), vec![1]);
    // A match is never counted again with the next chunk.
    assert_eq!(x.feed(b"zz"), Vec::<usize>::new());
    let mut z = Matcher::new("ABCD");
    let total: usize = b"ABCDABCD".iter().map(|b| z.feed(&[*b]).len()).sum();
    assert_eq!(total, 2);
}

// -------------------------------------------------------------------------------------------------------------
// Machine: sudo

#[test]
fn sudo_sends_the_password_only_on_our_prompt_after_the_stage() {
    let t = Instant::now();
    let mut m = Machine::new(Mode::Sudo, N);
    assert_eq!(fed(&mut m, Event::TargetUid(0), t), Action::Nothing);
    // Login noise and even our prompt text before the stage marker: nothing is sent.
    assert_eq!(
        fed(
            &mut m,
            Event::Stderr(format!("motd\n{}", prompt()).as_bytes()),
            t
        ),
        Action::Nothing
    );
    // Another prompt (not ours) after the stage: nothing.
    let s = stage();
    assert_eq!(
        fed(
            &mut m,
            Event::Stderr(format!("{s}[sudo] password for x: ").as_bytes()),
            t
        ),
        Action::Nothing
    );
    // Our prompt, split across two chunks: sent once.
    let p = prompt();
    assert_eq!(
        fed(&mut m, Event::Stderr(&p.as_bytes()[..5]), t),
        Action::Nothing
    );
    assert_eq!(
        fed(&mut m, Event::Stderr(&p.as_bytes()[5..]), t),
        Action::SendPassword
    );
    assert!(m.password_sent);
    assert_eq!(fed(&mut m, Event::Ready(Some(0)), t), Action::SendGo(0));
}

#[test]
fn sudo_second_prompt_fails_at_once() {
    let t = Instant::now();
    let mut m = Machine::new(Mode::Sudo, N);
    let first = format!("{}{}", stage(), prompt());
    assert_eq!(
        fed(&mut m, Event::Stderr(first.as_bytes()), t),
        Action::SendPassword
    );
    let again = format!("\nSorry, try again.\n{}", prompt());
    assert_eq!(
        fed(&mut m, Event::Stderr(again.as_bytes()), t),
        Action::Fail(RunAsError::WrongPassword, None)
    );
}

#[test]
fn sudo_two_prompts_before_any_answer_is_unexpected() {
    let t = Instant::now();
    let mut m = Machine::new(Mode::Sudo, N);
    let both = format!("{}{}{}", stage(), prompt(), prompt());
    assert_eq!(
        fed(&mut m, Event::Stderr(both.as_bytes()), t),
        Action::Fail(RunAsError::Unexpected, None)
    );
    assert!(!m.password_sent);
}

#[test]
fn sudo_end_without_ready_is_classified() {
    let t = Instant::now();
    // No prompt at all (requiretty, ...).
    let mut m = Machine::new(Mode::Sudo, N);
    let _ = fed(&mut m, Event::Stderr(stage().as_bytes()), t);
    let _ = fed(&mut m, Event::Stderr(b"sudo: you must have a tty\n"), t);
    let _ = fed(&mut m, Event::StdoutEnd, t);
    assert_eq!(
        fed(&mut m, Event::End(End::Code(1)), t),
        Action::Fail(RunAsError::RefusedWithoutPrompt, Some(1))
    );
    // Prompt, password, then the end: refused (no rights / other commands only).
    let mut m = Machine::new(Mode::Sudo, N);
    let first = format!("{}{}", stage(), prompt());
    assert_eq!(
        fed(&mut m, Event::Stderr(first.as_bytes()), t),
        Action::SendPassword
    );
    assert_eq!(
        fed(&mut m, Event::End(End::Code(1)), t),
        Action::Fail(RunAsError::Refused, Some(1))
    );
    // A prompt that shows up only after stdout ended is not answered.
    let mut m = Machine::new(Mode::Sudo, N);
    let _ = fed(&mut m, Event::Stderr(stage().as_bytes()), t);
    let _ = fed(&mut m, Event::StdoutEnd, t);
    assert_eq!(
        fed(&mut m, Event::Stderr(prompt().as_bytes()), t),
        Action::Nothing
    );
}

#[test]
fn sudo_n_never_sends_and_ends_as_password_needed() {
    let t = Instant::now();
    let mut m = Machine::new(Mode::SudoNoPassword, N);
    let s = format!("{}{}", stage(), prompt());
    assert_eq!(fed(&mut m, Event::Stderr(s.as_bytes()), t), Action::Nothing);
    assert_eq!(
        fed(&mut m, Event::Tick, t + Duration::from_secs(5)),
        Action::Nothing
    );
    assert_eq!(
        fed(&mut m, Event::End(End::Code(1)), t),
        Action::Fail(RunAsError::PasswordNeeded, Some(1))
    );
}

// -------------------------------------------------------------------------------------------------------------
// Machine: su

#[test]
fn su_answers_a_quiet_prompt_without_line_end() {
    let t = Instant::now();
    let mut m = Machine::new(Mode::Su, N);
    // Login noise before the stage marker does not count.
    assert_eq!(
        fed(&mut m, Event::Stderr(b"Password: "), t),
        Action::Nothing
    );
    assert_eq!(m.next_tick(), None);
    let s = format!("{}Passwort: ", stage());
    assert_eq!(fed(&mut m, Event::Stderr(s.as_bytes()), t), Action::Nothing);
    assert_eq!(m.next_tick(), Some(t + SU_PROMPT_SETTLE));
    // Not yet quiet long enough.
    assert_eq!(
        fed(&mut m, Event::Tick, t + SU_PROMPT_SETTLE / 2),
        Action::Nothing
    );
    assert_eq!(
        fed(&mut m, Event::Tick, t + SU_PROMPT_SETTLE),
        Action::SendPassword
    );
    // Only once.
    assert_eq!(
        fed(&mut m, Event::Tick, t + SU_PROMPT_SETTLE * 3),
        Action::Nothing
    );
    assert_eq!(m.next_tick(), None);
    let _ = fed(&mut m, Event::Stderr(b"su: Authentication failure\n"), t);
    let _ = fed(&mut m, Event::StdoutEnd, t);
    assert_eq!(
        fed(&mut m, Event::End(End::Code(1)), t),
        Action::Fail(RunAsError::AuthFailed, Some(1))
    );
}

#[test]
fn su_that_needs_a_terminal_never_gets_the_password() {
    let t = Instant::now();
    let mut m = Machine::new(Mode::Su, N);
    let _ = fed(&mut m, Event::Stderr(stage().as_bytes()), t);
    // The message arrives in two chunks; the first one ends without a line end.
    assert_eq!(
        fed(&mut m, Event::Stderr(b"su: must be run "), t),
        Action::Nothing
    );
    let t2 = t + Duration::from_millis(10);
    assert_eq!(
        fed(&mut m, Event::Stderr(b"from a terminal\n"), t2),
        Action::Nothing
    );
    assert_eq!(m.next_tick(), None);
    assert_eq!(
        fed(&mut m, Event::Tick, t + Duration::from_secs(5)),
        Action::Nothing
    );
    let _ = fed(&mut m, Event::StdoutEnd, t);
    assert_eq!(
        fed(&mut m, Event::End(End::Code(1)), t),
        Action::Fail(RunAsError::SuWithoutPrompt, Some(1))
    );
    // A prompt-like ending, but stdout ended before it settled: nothing is sent.
    let mut m = Machine::new(Mode::Su, N);
    let s = format!("{}su: ", stage());
    let _ = fed(&mut m, Event::Stderr(s.as_bytes()), t);
    let _ = fed(&mut m, Event::StdoutEnd, t);
    assert_eq!(
        fed(&mut m, Event::Tick, t + Duration::from_secs(1)),
        Action::Nothing
    );
    assert!(!m.password_sent);
}

#[test]
fn su_without_prompt_goes_straight_to_ready() {
    let t = Instant::now();
    let mut m = Machine::new(Mode::Su, N);
    let _ = fed(&mut m, Event::TargetUid(1001), t);
    let _ = fed(&mut m, Event::Stderr(stage().as_bytes()), t);
    assert_eq!(
        fed(&mut m, Event::Ready(Some(1001)), t),
        Action::SendGo(1001)
    );
    assert!(!m.password_sent);
}

// -------------------------------------------------------------------------------------------------------------
// Machine: ready line and stages

#[test]
fn ready_line_must_carry_the_target_uid() {
    let t = Instant::now();
    let mut m = Machine::new(Mode::SudoNoPassword, N);
    let _ = fed(&mut m, Event::TargetUid(0), t);
    assert_eq!(
        fed(&mut m, Event::Ready(Some(1000)), t),
        Action::Fail(RunAsError::WrongUser, None)
    );
    let mut m = Machine::new(Mode::SudoNoPassword, N);
    let _ = fed(&mut m, Event::TargetUid(0), t);
    assert_eq!(
        fed(&mut m, Event::Ready(None), t),
        Action::Fail(RunAsError::Unexpected, None)
    );
    // Without the target's uid from the script, nothing is started.
    let mut m = Machine::new(Mode::SudoNoPassword, N);
    assert_eq!(
        fed(&mut m, Event::Ready(Some(0)), t),
        Action::Fail(RunAsError::Unexpected, None)
    );
}

#[test]
fn stage_errors_need_line_and_exit_code() {
    let t = Instant::now();
    for (e, code, want) in [
        (StageError::Helper, 92, RunAsError::NoHelper),
        (StageError::Tool, 90, RunAsError::NoTool),
        (StageError::User, 91, RunAsError::NoSuchUser),
        (StageError::ExecDir, 93, RunAsError::NoExecDir),
    ] {
        let mut m = Machine::new(Mode::Sudo, N);
        let _ = fed(&mut m, Event::StageError(e), t);
        assert_eq!(
            fed(&mut m, Event::End(End::Code(code)), t),
            Action::Fail(want, Some(code))
        );
        // The code alone (e.g. a sudo'ed command that exits 91) means nothing.
        let mut m = Machine::new(Mode::Sudo, N);
        assert_eq!(
            fed(&mut m, Event::End(End::Code(code)), t),
            Action::Fail(RunAsError::Failed, Some(code))
        );
    }
    let mut m = Machine::new(Mode::Sudo, N);
    let _ = fed(&mut m, Event::Stderr(stage().as_bytes()), t);
    assert_eq!(
        fed(&mut m, Event::End(End::Code(94)), t),
        Action::Fail(RunAsError::Unexpected, Some(94))
    );
    let mut m = Machine::new(Mode::Su, N);
    assert_eq!(
        fed(&mut m, Event::End(End::NoCode), t),
        Action::Fail(RunAsError::ChannelLost, None)
    );
}

// -------------------------------------------------------------------------------------------------------------
// Command line

fn opts() -> LaunchOptions {
    LaunchOptions::default()
}

#[test]
fn command_is_one_safe_line() {
    for mode in [Mode::Sudo, Mode::SudoNoPassword, Mode::Su] {
        let c = command(mode, "root", N, &opts()).unwrap();
        let inner = c
            .strip_prefix("sh -c '")
            .and_then(|c| c.strip_suffix('\''))
            .unwrap();
        assert!(!inner.contains(['\'', '!', '\n', '\r']), "{inner}");
        assert!(inner.contains("H=\"$HOME/.tangram\"/bin/tangram-helper"));
        assert!(inner.contains("--run-as"));
        assert!(inner.contains("TANGRAM-RUNAS-STAGE $n\" >&2"));
        assert!(inner.contains("for b in /tmp /var/tmp /dev/shm;"));
    }
    let c = command(Mode::Sudo, "root", N, &opts()).unwrap();
    assert!(c.contains("-S -p \"TANGRAM-RUNAS-PW-$n:\""));
    let c = command(Mode::SudoNoPassword, "root", N, &opts()).unwrap();
    assert!(c.contains("\"$T\" -n -u") && !c.contains(" -S "));
    let c = command(Mode::Su, "www-data", N, &opts()).unwrap();
    assert!(c.contains("T=su;") && c.contains("t=\"www-data\";"));
}

#[test]
fn command_refuses_unsafe_values() {
    for good in [
        "www-data",
        "root",
        "_x1",
        "Root",
        "first.last@corp.example.com",
        r"CORP\Admin",
        "a@b",
    ] {
        assert!(valid_user(good), "{good}");
        assert!(command(Mode::Su, good, N, &opts()).is_some(), "{good}");
    }
    assert_eq!(user_word("root").as_deref(), Some(r#""root""#));
    assert_eq!(
        user_word(r"CORP\Admin").as_deref(),
        Some(r#""CORP\\Admin""#)
    );
    let c = command(Mode::Sudo, r"CORP\Admin", N, &opts()).unwrap();
    assert!(c.contains(r#"t="CORP\\Admin";"#), "{c}");
    let long = "a".repeat(MAX_USER_LEN);
    assert!(valid_user(&long) && !valid_user(&format!("{long}b")));
    for bad in [
        "", "-x", "a b", "a;b", "a'b", "$x", "a/b", "a!b", "#0", "0", "1000", "a\"b", "a`b", "a$b",
        "@corp", "a@", "a@-x", "a@b@c", r"a\b\c", r"a@b\c", r"\a", r"a\", r"a\-x", "a\nb", "a\tb",
        "Ä", "a%b", "a+b", "a:b", "a*b",
    ] {
        assert!(user_word(bad).is_none(), "{bad}");
        assert!(!valid_user(bad), "{bad}");
        assert!(command(Mode::Sudo, bad, N, &opts()).is_none(), "{bad}");
    }
    assert!(command(Mode::Sudo, "root", "xyz", &opts()).is_none());
    assert!(command(Mode::Sudo, "root", "", &opts()).is_none());
    for dir in ["tmp", "/", "/tmp/a b", "/tmp/$x", "/tmp/../etc", "/tmp/\"x"] {
        let mut o = opts();
        o.exec_dirs = vec![dir.into()];
        assert!(command(Mode::Sudo, "root", N, &o).is_none(), "{dir}");
    }
    let mut o = opts();
    o.exec_dirs.clear();
    assert!(command(Mode::Sudo, "root", N, &o).is_none());
    for tool in ["", "-x", "su do", "s;u", "$T"] {
        let mut o = opts();
        o.tool = Some(tool.into());
        assert!(command(Mode::Sudo, "root", N, &o).is_none(), "{tool}");
    }
}

#[test]
fn nonces_are_hex_and_differ() {
    let a = nonce();
    let b = nonce();
    assert_eq!(a.len(), 24);
    assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(a, b);
}

#[test]
fn passwords_are_not_shown() {
    let a = Auth::Sudo(Secret::new("hunter2-xyz"));
    assert!(!format!("{a:?}").contains("hunter2"));
    let a = Auth::Su(Secret::new("hunter2-xyz"));
    assert!(!format!("{a:?}").contains("hunter2"));
}

// -------------------------------------------------------------------------------------------------------------
// Driver against a scripted fake channel

/// What the fake "server" side sees and does.
#[derive(Default)]
struct Remote {
    input: Mutex<Vec<u8>>,
    input_changed: Condvar,
    err: Mutex<(Vec<u8>, Option<Exit>)>,
    err_changed: Condvar,
    out: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    closed: AtomicBool,
}

impl Remote {
    fn out(&self, s: &str) {
        if let Some(tx) = self.out.lock().unwrap().as_ref() {
            let _ = tx.send(s.as_bytes().to_vec());
        }
    }

    fn err(&self, s: &str) {
        self.err.lock().unwrap().0.extend_from_slice(s.as_bytes());
        self.err_changed.notify_all();
    }

    fn exit(&self, code: u32) {
        self.err.lock().unwrap().1 = Some(Exit::Code(code));
        self.err_changed.notify_all();
        self.out.lock().unwrap().take();
    }

    /// Waits until the input holds `n` lines; returns it.
    fn wait_lines(&self, n: usize) -> Vec<u8> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut g = self.input.lock().unwrap();
        while g.iter().filter(|b| **b == b'\n').count() < n && Instant::now() < deadline {
            g = self
                .input_changed
                .wait_timeout(g, Duration::from_millis(50))
                .unwrap()
                .0;
        }
        g.clone()
    }

    fn input(&self) -> Vec<u8> {
        self.input.lock().unwrap().clone()
    }
}

struct FakeChannel {
    remote: Arc<Remote>,
    io: Mutex<Option<(mpsc::Receiver<Vec<u8>>,)>>,
}

struct PipeReader {
    rx: mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
}

impl Read for PipeReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.buf.is_empty() {
            match self.rx.recv() {
                Ok(v) => self.buf = v,
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len());
        out[..n].copy_from_slice(&self.buf[..n]);
        self.buf.drain(..n);
        Ok(n)
    }
}

struct InputWriter(Arc<Remote>);

impl Write for InputWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.0.closed.load(Ordering::Relaxed) {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        self.0.input.lock().unwrap().extend_from_slice(buf);
        self.0.input_changed.notify_all();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Channel for FakeChannel {
    fn take_io(&self) -> Option<crate::exec::Io> {
        let (rx,) = self.io.lock().unwrap().take()?;
        Some((
            Box::new(PipeReader {
                rx,
                buf: Vec::new(),
            }),
            Box::new(InputWriter(Arc::clone(&self.remote))),
        ))
    }

    fn close(&self) {
        self.remote.closed.store(true, Ordering::Relaxed);
        let mut g = self.remote.err.lock().unwrap();
        if g.1.is_none() {
            g.1 = Some(Exit::Other(crate::exec::ChannelEnd::Closed));
        }
        drop(g);
        self.remote.err_changed.notify_all();
        self.remote.out.lock().unwrap().take();
    }

    fn wait_exit(&self, timeout: Duration) -> Option<Exit> {
        let deadline = Instant::now() + timeout;
        let mut g = self.remote.err.lock().unwrap();
        loop {
            if let Some(e) = &g.1 {
                return Some(e.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            g = self.remote.err_changed.wait_timeout(g, left).unwrap().0;
        }
    }

    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.remote.err.lock().unwrap().0).into_owned()
    }

    fn wait_stderr(&self, seen: u64, timeout: Duration) -> StderrUpdate {
        let deadline = Instant::now() + timeout;
        let mut g = self.remote.err.lock().unwrap();
        loop {
            let total = g.0.len() as u64;
            let left = deadline.saturating_duration_since(Instant::now());
            if total > seen || g.1.is_some() || left.is_zero() {
                return StderrUpdate {
                    bytes: g.0[seen.min(total) as usize..].to_vec(),
                    lost: 0,
                    total: total.max(seen),
                    ended: g.1.is_some(),
                };
            }
            g = self.remote.err_changed.wait_timeout(g, left).unwrap().0;
        }
    }
}

type Scenario = Arc<dyn Fn(&Remote, &str) + Send + Sync>;

/// Runs `scenario(remote, nonce)` on its own thread for every exec.
struct FakeExec {
    scenario: Scenario,
    remotes: Mutex<Vec<Arc<Remote>>>,
}

impl Exec for FakeExec {
    fn exec(&self, _key: &ConnectionKey, command: &str) -> Arc<dyn Channel> {
        let nonce = command
            .split("; ")
            .find_map(|s| s.strip_prefix("n="))
            .unwrap_or_default()
            .to_owned();
        let (tx, rx) = mpsc::channel();
        let remote = Arc::new(Remote::default());
        *remote.out.lock().unwrap() = Some(tx);
        self.remotes.lock().unwrap().push(Arc::clone(&remote));
        let r = Arc::clone(&remote);
        let scenario = Arc::clone(&self.scenario);
        std::thread::spawn(move || scenario(&r, &nonce));
        Arc::new(FakeChannel {
            remote,
            io: Mutex::new(Some((rx,))),
        })
    }
}

fn fake(scenario: impl Fn(&Remote, &str) + Send + Sync + 'static) -> (Launcher, Arc<FakeExec>) {
    let exec = Arc::new(FakeExec {
        scenario: Arc::new(scenario),
        remotes: Mutex::new(Vec::new()),
    });
    (Launcher::new(exec.clone()), exec)
}

fn key() -> ConnectionKey {
    ConnectionKey {
        name: "t".into(),
        user: "login".into(),
        host: "h".into(),
        port: 22,
    }
}

fn quick() -> LaunchOptions {
    LaunchOptions {
        timeout: Duration::from_secs(5),
        ..LaunchOptions::default()
    }
}

#[test]
fn driver_sudo_sends_password_then_go() {
    let (l, exec) = fake(|r, n| {
        r.out("motd line\nTANGRAM-RUNAS-UID 0\n");
        r.err(&format!("TANGRAM-RUNAS-STAGE {n}\nTANGRAM-RUNAS-PW-{n}:"));
        let got = r.wait_lines(1);
        assert_eq!(got, b"secret-pw\n");
        r.out(&format!("TANGRAM-RUNAS-READY {n} 0\nMAGIC"));
    });
    let mut ok = l
        .launch(
            &key(),
            "root",
            Auth::Sudo(Secret::new("secret-pw")),
            &quick(),
        )
        .unwrap();
    assert_eq!(ok.uid, 0);
    assert!(ok.password_sent);
    // Nothing after the ready line was consumed.
    let mut magic = [0u8; 5];
    ok.reader.read_exact(&mut magic).unwrap();
    assert_eq!(&magic, b"MAGIC");
    let input = exec.remotes.lock().unwrap()[0].wait_lines(2);
    let text = String::from_utf8(input).unwrap();
    assert!(text.starts_with("secret-pw\nTANGRAM-RUNAS-GO "), "{text}");
}

#[test]
fn driver_sudo_wrong_password_closes_after_one_answer() {
    let (l, exec) = fake(|r, n| {
        r.out("TANGRAM-RUNAS-UID 0\n");
        r.err(&format!("TANGRAM-RUNAS-STAGE {n}\nTANGRAM-RUNAS-PW-{n}:"));
        r.wait_lines(1);
        r.err(&format!("\nSorry, try again.\nTANGRAM-RUNAS-PW-{n}:"));
    });
    let e = l
        .launch(
            &key(),
            "root",
            Auth::Sudo(Secret::new("wrong-pw")),
            &quick(),
        )
        .unwrap_err();
    assert_eq!(e.kind, RunAsError::WrongPassword);
    assert!(e.kind.password_rejected());
    let r = Arc::clone(&exec.remotes.lock().unwrap()[0]);
    assert!(r.closed.load(Ordering::Relaxed));
    assert_eq!(r.input(), b"wrong-pw\n");
    assert!(!e.details.contains("wrong-pw") && !format!("{e:?}").contains("wrong-pw"));
}

#[test]
fn driver_nopasswd_never_sends_the_password() {
    let (l, exec) = fake(|r, n| {
        r.out("TANGRAM-RUNAS-UID 0\n");
        r.err(&format!("TANGRAM-RUNAS-STAGE {n}\n"));
        r.out(&format!("TANGRAM-RUNAS-READY {n} 0\n"));
    });
    let ok = l
        .launch(
            &key(),
            "root",
            Auth::Sudo(Secret::new("unused-pw")),
            &quick(),
        )
        .unwrap();
    assert!(!ok.password_sent);
    let input = exec.remotes.lock().unwrap()[0].wait_lines(1);
    assert!(input.starts_with(b"TANGRAM-RUNAS-GO "));
    assert!(!String::from_utf8_lossy(&input).contains("unused-pw"));
}

#[test]
fn driver_su_needing_a_terminal_ends_without_sending() {
    let (l, exec) = fake(|r, n| {
        r.out("TANGRAM-RUNAS-UID 1001\n");
        r.err(&format!(
            "TANGRAM-RUNAS-STAGE {n}\nsu: must be run from a terminal\n"
        ));
        r.exit(1);
    });
    let e = l
        .launch(
            &key(),
            "tangramtarget",
            Auth::Su(Secret::new("target-pw")),
            &quick(),
        )
        .unwrap_err();
    assert_eq!(e.kind, RunAsError::SuWithoutPrompt);
    assert_eq!(e.code, Some(1));
    assert!(e.details.contains("must be run from a terminal"));
    assert!(exec.remotes.lock().unwrap()[0].input().is_empty());
}

#[test]
fn driver_su_answers_its_prompt() {
    let (l, _exec) = fake(|r, n| {
        r.out("TANGRAM-RUNAS-UID 1001\n");
        r.err(&format!("TANGRAM-RUNAS-STAGE {n}\nPassword: "));
        assert_eq!(r.wait_lines(1), b"target-pw\n");
        r.out(&format!("TANGRAM-RUNAS-READY {n} 1001\n"));
    });
    let ok = l
        .launch(
            &key(),
            "tangramtarget",
            Auth::Su(Secret::new("target-pw")),
            &quick(),
        )
        .unwrap();
    assert!(ok.password_sent);
    assert_eq!(ok.uid, 1001);
}

#[test]
fn driver_wrong_uid_sends_no_go_line() {
    let (l, exec) = fake(|r, n| {
        r.out("TANGRAM-RUNAS-UID 0\n");
        r.err(&format!("TANGRAM-RUNAS-STAGE {n}\n"));
        r.out(&format!("TANGRAM-RUNAS-READY {n} 1000\n"));
    });
    let e = l
        .launch(&key(), "root", Auth::SudoNoPassword, &quick())
        .unwrap_err();
    assert_eq!(e.kind, RunAsError::WrongUser);
    let r = Arc::clone(&exec.remotes.lock().unwrap()[0]);
    assert!(r.closed.load(Ordering::Relaxed));
    assert!(r.input().is_empty());
}

#[test]
fn driver_stage_error_and_timeout() {
    let (l, _exec) = fake(|r, _n| {
        r.out("TANGRAM-RUNAS-ERR no-user\n");
        r.exit(91);
    });
    let e = l
        .launch(&key(), "nobody-x", Auth::SudoNoPassword, &quick())
        .unwrap_err();
    assert_eq!((e.kind, e.code), (RunAsError::NoSuchUser, Some(91)));

    // A question that is not ours: nothing is sent, the deadline ends it.
    let (l, exec) = fake(|r, n| {
        r.out("TANGRAM-RUNAS-UID 0\n");
        r.err(&format!("TANGRAM-RUNAS-STAGE {n}\nVerification code: "));
    });
    let mut o = quick();
    o.timeout = Duration::from_millis(400);
    let e = l
        .launch(&key(), "root", Auth::Sudo(Secret::new("pw")), &o)
        .unwrap_err();
    assert_eq!(e.kind, RunAsError::Timeout);
    let r = Arc::clone(&exec.remotes.lock().unwrap()[0]);
    assert!(r.closed.load(Ordering::Relaxed) && r.input().is_empty());
}

#[test]
fn one_start_per_connection_and_target() {
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let g = Arc::clone(&gate);
    let (l, _exec) = fake(move |r, n| {
        r.out("TANGRAM-RUNAS-UID 0\n");
        r.err(&format!("TANGRAM-RUNAS-STAGE {n}\n"));
        let mut open = g.0.lock().unwrap();
        while !*open {
            open = g.1.wait(open).unwrap();
        }
        r.out(&format!("TANGRAM-RUNAS-READY {n} 0\n"));
    });
    let l = Arc::new(l);
    let l2 = Arc::clone(&l);
    let first = std::thread::spawn(move || {
        l2.launch(&key(), "root", Auth::SudoNoPassword, &quick())
            .map(|ok| ok.uid)
    });
    // Wait until the first start holds the slot.
    let deadline = Instant::now() + Duration::from_secs(5);
    while l.busy.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    let e = l
        .launch(&key(), "root", Auth::SudoNoPassword, &quick())
        .unwrap_err();
    assert_eq!(e.kind, RunAsError::Busy);
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    assert_eq!(first.join().unwrap().unwrap(), 0);
    assert!(l.busy.lock().unwrap().is_empty());
}
