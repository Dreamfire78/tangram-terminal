//! `tt sudo` / `tt su` with the program's real parts against the OpenSSH test server in WSL: the output of durable
//! sessions goes through [`MarkFilter`], the markers to [`Helpers::shell_switched`], and what `tt` does in the shell of
//! the other user arrives as events of that user. The helper's side alone: `wsl_tt_sudo`.
//!
//! Users: `tangramnopw`, `tangramsudo` (sudo), `tangramtest` (su), target `tangramtarget` and root. Every run has a
//! `HOME` of its own under `/tmp`, removed at the end.
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-remote --test wsl_tt_sudo_hub -- --ignored --test-threads=1 --nocapture
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{HomeExec, attach, input, root, secret, serial, settle, sid, wait_for};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tangram_fs::FileContent;
use tangram_proto::session::{CreateSession, DEFAULT_RING};
use tangram_proto::shell::{PanelKind, ShellEvent};
use tangram_proto::switch::{MARKER, MARKER_END, Ready, SwitchVia};
use tangram_proto::{Connection, Item, Reply, Request, StreamMsg};
use tangram_remote::script::HelperDir;
use tangram_remote::{
    Catalog, HelperEvent, HelperKey, HelperPolicy, Helpers, InstallPolicy, MarkFilter, Options,
    RunAs, RunAsState, SessionLinks, TargetShell, TargetShellChange, UpdatePolicy, Via,
};
use tangram_ssh::{ConnectionKey, PromptPolicy, SshManager};

const TARGET_ONLY: &str = "/home/tangramtarget/secret.txt";
const TARGET_TEXT: &str = "tangram-runas-target";
const ROOT_ONLY: &str = "/tmp/tangram-sshd-test/root-only.txt";
const ROOT_TEXT: &str = "tangram-runas-root";

/// What a block shows of a session, and the output as it came.
#[derive(Default)]
struct Output {
    shown: Vec<u8>,
    raw: Vec<u8>,
}

struct Program {
    m: Arc<SshManager>,
    key: ConnectionKey,
    helpers: Helpers,
    links: SessionLinks,
    c: Connection,
    home: String,
    outs: [Arc<Mutex<Output>>; 2],
    /// Markers are handed to the hub.
    follows: Arc<AtomicBool>,
    seen: RefCell<Vec<HelperEvent>>,
}

fn target(via: Via) -> RunAs {
    RunAs::new("tangramtarget", via)
}

impl Program {
    fn new(user: &str) -> Program {
        let p = Self::start(user);
        p.create(1);
        p.show(1);
        p
    }

    fn start(user: &str) -> Program {
        let home = format!("/tmp/tangram-ttsudo-hub-{}-{user}", std::process::id());
        let (m, key) = common::connect_with(&common::params_for("tangram-ttsudo-hub-wsl-", user));
        common::sh(&m, &key, &format!("mkdir -p -m 700 {home}"));
        let helpers = Helpers::with(
            Arc::new(HomeExec::new(&m, home.clone())),
            Arc::new(|| {}),
            Catalog::embedded(),
            HelperDir::absolute(&format!("{home}/.tangram")).unwrap(),
            Options::default(),
        );
        let links = SessionLinks::new(helpers.clone());
        let c = up(&helpers, &links, &key);
        Program {
            m,
            key,
            helpers,
            links,
            c,
            home,
            outs: Default::default(),
            follows: Arc::new(AtomicBool::new(true)),
            seen: RefCell::default(),
        }
    }

    fn create(&self, n: u8) {
        self.c
            .request(&Request::SessionCreate(CreateSession {
                id: sid(n),
                command: None,
                cwd: None,
                env: vec![
                    ("TERM".into(), "xterm-256color".into()),
                    ("LC_ALL".into(), "C.UTF-8".into()),
                ],
                cols: 200,
                rows: 50,
                ring_limit: DEFAULT_RING,
                orphan_timeout_s: None,
            }))
            .unwrap();
    }

    /// Shows session `n` as a block does.
    fn show(&self, n: u8) {
        let (h, rx) = attach(&self.c, n, None);
        let (helpers, key) = (self.helpers.clone(), self.key.clone());
        let (out, follows) = (
            Arc::clone(&self.outs[usize::from(n) - 1]),
            Arc::clone(&self.follows),
        );
        std::thread::spawn(move || {
            let mut marks = MarkFilter::default();
            while let Ok(m) = rx.recv() {
                match m {
                    StreamMsg::Item(Item::SessionStarted(s)) => marks.attached(s.start, s.written),
                    StreamMsg::Item(Item::SessionOutput { offset, bytes }) => {
                        out.lock().unwrap().raw.extend_from_slice(&bytes);
                        let f = marks.feed(offset, bytes);
                        for prompt in f.prompts {
                            helpers.password_asked(&key, &sid(n), prompt);
                        }
                        for ready in f.ready {
                            if follows.load(Ordering::SeqCst) {
                                helpers.shell_switched(&key, &sid(n), ready);
                            }
                        }
                        out.lock().unwrap().shown.extend(f.bytes);
                        h.credit(1);
                    }
                    StreamMsg::Item(_) => {}
                    StreamMsg::End(_) => return,
                }
            }
        });
        wait_for("the shell answers", || {
            input(&self.c, n, "PS1='login> '; echo up-$((40+2))\r");
            std::thread::sleep(Duration::from_millis(300));
            self.shown(n).contains("up-42")
        });
    }

    fn shown(&self, n: u8) -> String {
        let o = self.outs[usize::from(n) - 1].lock().unwrap();
        String::from_utf8_lossy(&o.shown).into_owned()
    }

    /// The markers in the output as it came.
    fn markers(&self, n: u8) -> Vec<Ready> {
        let o = self.outs[usize::from(n) - 1].lock().unwrap();
        String::from_utf8_lossy(&o.raw)
            .split(MARKER)
            .skip(1)
            .filter_map(|p| Ready::parse(p.split_once(MARKER_END)?.0))
            .collect()
    }

    fn line(&self, l: &str) {
        input(&self.c, 1, &format!("{l}\r"));
    }

    fn wait(&self, want: &str) {
        wait_for(want, || self.shown(1).contains(want));
    }

    /// The next event that `f` takes; the ones before it are dropped.
    fn event<T>(&self, what: &str, f: impl Fn(&HelperEvent) -> Option<T>) -> T {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            self.seen.borrow_mut().extend(self.helpers.drain_events());
            while !self.seen.borrow().is_empty() {
                let e = self.seen.borrow_mut().remove(0);
                if let Some(t) = f(&e) {
                    return t;
                }
            }
            assert!(Instant::now() < until, "no event: {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn change(&self, want: TargetShellChange) -> TargetShell {
        self.event(&format!("{want:?}"), |e| match e {
            HelperEvent::Target { key, shell, change } if *change == want => {
                assert_eq!(*key, self.key);
                Some(shell.clone())
            }
            _ => None,
        })
    }

    /// The next command of a shell and the shell of the other user it came from.
    fn command(&self) -> (ShellEvent, Option<TargetShell>) {
        self.event("a command", |e| match e {
            HelperEvent::Shell { event, target, .. } => Some((event.clone(), target.clone())),
            _ => None,
        })
    }

    /// No event but notices for a while.
    fn nothing_happens(&self, d: Duration) {
        std::thread::sleep(d);
        self.seen.borrow_mut().extend(self.helpers.drain_events());
        for e in self.seen.borrow().iter() {
            assert!(matches!(e, HelperEvent::Notice { .. }), "{e:?}");
        }
        assert!(self.helpers.target_shells(&self.key).is_empty());
    }

    /// `tt view path` in the current shell: the view of `shell`'s user reads `text`.
    fn views(&self, shell: &TargetShell, path: &str, text: &str) {
        self.line(&format!("tt view {path}; echo rc-$?-"));
        let (event, from) = self.command();
        assert!(
            matches!(&event, ShellEvent::Open { path: p, .. } if p == path),
            "{event:?}"
        );
        assert_eq!(from.as_ref(), Some(shell));
        assert_eq!(self.read_as(&shell.run_as, path).as_deref(), Some(text));
    }

    fn read_as(&self, user: &RunAs, path: &str) -> Option<String> {
        let key = HelperKey::as_user(self.key.clone(), user.clone());
        match self.helpers.file_system_of(&key).read_file(path, 1 << 20) {
            Ok(FileContent::Text { text, .. }) => Some(text.trim().to_owned()),
            _ => None,
        }
    }

    fn state(&self, user: &RunAs) -> RunAsState {
        self.helpers
            .run_as_state(&HelperKey::as_user(self.key.clone(), user.clone()))
    }

    /// Waits for the password prompt and types the password of `user`.
    fn password(&self, user: &str) {
        self.wait("assword");
        std::thread::sleep(Duration::from_millis(500));
        self.line(secret(user).expose());
    }

    /// No marker was ever shown.
    fn end(self) {
        for n in 1..=2 {
            assert!(!self.shown(n).contains(MARKER), "a marker is visible");
        }
        for n in 1..=2 {
            let _ = self.c.request(&Request::SessionClose { id: sid(n) });
        }
    }
}

fn up(helpers: &Helpers, links: &SessionLinks, key: &ConnectionKey) -> Connection {
    helpers.connected(
        key,
        HelperPolicy {
            install: InstallPolicy::Allowed,
            update: UpdatePolicy::Auto,
        },
    );
    let _state = settle(helpers, key);
    let c = links.connection(key, Duration::from_secs(30)).unwrap();
    helpers.connection(key, Duration::from_secs(10)).unwrap();
    // The main helper takes the name of the `tt` socket over right after its handshake.
    std::thread::sleep(Duration::from_millis(300));
    c
}

/// Ends the helpers and daemons of this run and removes their homes.
struct Cleanup;

impl Drop for Cleanup {
    fn drop(&mut self) {
        root(&format!(
            "for h in /tmp/tangram-ttsudo-hub-{pid}-*; do for p in /proc/[0-9]*; do case \"$(readlink $p/exe)\" in \
             $h/*) kill -9 ${{p#/proc/}};; esac; done; rm -rf $h; done",
            pid = std::process::id()
        ));
    }
}

#[test]
#[ignore = "needs the test sshd"]
fn commands_of_a_sudo_shell_arrive_as_its_user() {
    let _s = serial();
    let _c = Cleanup;
    let p = Program::new("tangramnopw");
    let user = target(Via::Sudo);
    p.line("tt sudo -u tangramtarget");
    let shell = p.change(TargetShellChange::Up);
    assert_eq!(
        (shell.session.as_str(), &shell.run_as),
        (sid(1).as_str(), &user)
    );
    assert_eq!(
        p.helpers.target_shells(&p.key),
        std::slice::from_ref(&shell)
    );
    p.views(&shell, TARGET_ONLY, TARGET_TEXT);
    p.wait("rc-0-");
    // Over the bridge, not over a helper started with sudo.
    assert!(p.state(&user).is_ready());
    let key = HelperKey::as_user(p.key.clone(), user.clone());
    let pid = p.helpers.helper_pid_of(&key).unwrap();
    assert!(root(&format!("tr '\\0' ' ' < /proc/{pid}/cmdline")).contains(" tt-shell "));
    assert_eq!(
        p.helpers.home_of(&key).as_deref(),
        Some("/home/tangramtarget")
    );
    let login = p.helpers.file_system(&p.key);
    assert!(login.read_file(TARGET_ONLY, 100).is_err());

    p.line("cd /; tt edit /tmp/tangram-ttsudo-new.txt; tt monitor");
    let (e, from) = p.command();
    assert!(matches!(e, ShellEvent::OpenNew { .. }) && from.as_ref() == Some(&shell));
    let (e, from) = p.command();
    let system = ShellEvent::Panel {
        kind: PanelKind::System,
    };
    assert!(e == system && from.as_ref() == Some(&shell));

    p.line("seq 1 20000 | tt view; echo pipe-$?-");
    let (ShellEvent::Stream { stream, .. }, Some(from)) = p.command() else {
        panic!("no stream")
    };
    let c = p
        .helpers
        .target_connection(&p.key, from.id, Duration::from_secs(5))
        .unwrap();
    let (h, rx) = c
        .stream_channel(&Request::ShellStream { stream, window: 8 })
        .unwrap();
    let mut n = 0;
    loop {
        match rx.recv_timeout(Duration::from_secs(15)).unwrap() {
            StreamMsg::Item(Item::ShellData { bytes, .. }) => {
                n += bytes.len();
                h.credit(1);
            }
            StreamMsg::Item(_) => {}
            StreamMsg::End(r) => {
                assert!(matches!(r, Ok(Reply::ShellEnd(_))), "{r:?}");
                break;
            }
        }
    }
    assert_eq!(n, 108_894);
    p.wait("pipe-0-");

    // The shell ends: its views go on as "run as" (here sudo asks for nothing).
    p.line("exit");
    assert_eq!(p.change(TargetShellChange::Ended), shell);
    assert!(p.helpers.target_shells(&p.key).is_empty());
    assert!(
        p.helpers
            .target_connection(&p.key, shell.id, Duration::from_secs(5))
            .is_none()
    );
    assert_eq!(p.read_as(&user, TARGET_ONLY).as_deref(), Some(TARGET_TEXT));
    let own = p.helpers.helper_pid_of(&key).unwrap();
    assert_ne!(own, pid);
    // The login shell is the login user's again.
    p.line("tt view /tmp; echo back-$?-");
    assert_eq!(p.command().1, None);
    p.wait("back-0-");
    p.end();
}

#[test]
#[ignore = "needs the test sshd"]
fn after_the_shell_the_views_ask_for_the_password() {
    let _s = serial();
    let _c = Cleanup;
    for (login, command, password, user, file, text) in [
        (
            "tangramtest",
            "tt su tangramtarget",
            "tangramtarget",
            target(Via::Su),
            TARGET_ONLY,
            TARGET_TEXT,
        ),
        (
            "tangramsudo",
            "tt sudo",
            "tangramsudo",
            RunAs::new("root", Via::Sudo),
            ROOT_ONLY,
            ROOT_TEXT,
        ),
    ] {
        let p = Program::new(login);
        p.line(command);
        let asked = p.event("prompt", |e| match e {
            HelperEvent::Prompt {
                session, prompt, ..
            } => Some((session.clone(), prompt.via, prompt.target.clone())),
            _ => None,
        });
        let via = match user.via {
            Via::Su => SwitchVia::Su,
            Via::Sudo => SwitchVia::Sudo,
        };
        assert_eq!(asked, (sid(1), via, user.user.clone()));
        p.password(password);
        let shell = p.change(TargetShellChange::Up);
        assert_eq!(shell.run_as, user);
        p.views(&shell, file, text);
        let RunAsState::Ready { generation } = p.state(&user) else {
            panic!("{:?}", p.state(&user))
        };
        p.line("exit");
        p.change(TargetShellChange::Ended);
        assert_eq!(p.read_as(&user, file), None);
        assert_eq!(p.state(&user), RunAsState::NeedsPassword);
        // The next shell of that user serves the waiting views again; they see that it is another helper.
        p.outs[0].lock().unwrap().shown.clear();
        p.line(command);
        if login == "tangramtest" {
            p.password(password);
        }
        let next = p.change(TargetShellChange::Up);
        assert_ne!(next.id, shell.id);
        assert!(matches!(p.state(&user), RunAsState::Ready { generation: g } if g != generation));
        assert_eq!(p.read_as(&user, file).as_deref(), Some(text));
        p.end();
    }
}

#[test]
#[ignore = "needs the test sshd"]
fn nested_shells_are_told_apart() {
    let _s = serial();
    let _c = Cleanup;
    let p = Program::new("tangramnopw");
    p.line("tt sudo");
    let outer = p.change(TargetShellChange::Up);
    assert_eq!(outer.run_as, RunAs::new("root", Via::Sudo));
    p.line("tt su tangramtarget");
    let inner = p.change(TargetShellChange::Up);
    // Reached with su here, but from the login user only the outermost way is known to work.
    assert_eq!(inner.run_as, target(Via::Sudo));
    assert_eq!(
        p.helpers.target_shells(&p.key),
        [outer.clone(), inner.clone()]
    );
    p.views(&inner, TARGET_ONLY, TARGET_TEXT);
    p.line("exit");
    assert_eq!(p.change(TargetShellChange::Ended), inner);
    p.views(&outer, ROOT_ONLY, ROOT_TEXT);
    // The end of the session ends them both.
    p.line("tt sudo -u tangramtarget");
    let inner = p.change(TargetShellChange::Up);
    p.c.request(&Request::SessionClose { id: sid(1) }).unwrap();
    let mut ended = [
        p.change(TargetShellChange::Ended),
        p.change(TargetShellChange::Ended),
    ];
    ended.sort_by_key(|s| s.id != outer.id);
    assert_eq!(ended, [outer, inner]);
    p.end();
}

#[test]
#[ignore = "needs the test sshd"]
fn the_next_command_brings_the_bridge_back() {
    let _s = serial();
    let _c = Cleanup;
    let p = Program::new("tangramnopw");
    p.line("tt sudo -u tangramtarget");
    let shell = p.change(TargetShellChange::Up);
    p.views(&shell, TARGET_ONLY, TARGET_TEXT);

    // Lost without a word: the helper misses the acknowledgement and writes a new marker.
    let hung = root(&format!(
        "for p in /proc/[0-9]*; do [ \"$(readlink $p/exe)\" = {h}/.tangram/bin/tangram-helper ] && \
         tr '\\0' ' ' < $p/cmdline | grep -q ' bridge ' && echo ${{p#/proc/}}; done",
        h = p.home
    ));
    let hung = hung.replace('\n', " ");
    root(&format!("kill -STOP {hung}"));
    p.views(&shell, TARGET_ONLY, TARGET_TEXT);
    root(&format!("kill -KILL {hung}"));
    p.views(&shell, TARGET_ONLY, TARGET_TEXT);
    assert_eq!(p.markers(1).len(), 2);

    // The connection drops and comes back: the same shell, only with the next command.
    p.links.disconnected(&p.key);
    p.helpers.disconnected(&p.key);
    assert_eq!(p.change(TargetShellChange::Lost), shell);
    p.m.disconnect(&p.key);
    let params = common::params_for("tangram-ttsudo-hub-wsl-", "tangramnopw");
    p.m.connect(&params, PromptPolicy::NoPrompts);
    common::wait_connected(&p.m, &p.key);
    let c = up(&p.helpers, &p.links, &p.key);
    let p = Program {
        c,
        outs: Default::default(),
        ..p
    };
    p.show(1);
    assert_eq!(p.markers(1).len(), 2, "the ring replays the markers");
    p.nothing_happens(Duration::from_secs(1));
    p.views(&shell, TARGET_ONLY, TARGET_TEXT);

    // The program starts again: it knows nothing of the shell until the next command.
    p.links.disconnected(&p.key);
    p.helpers.disconnected(&p.key);
    p.m.disconnect(&p.key);
    drop(p);
    let p = Program::start("tangramnopw");
    p.show(1);
    assert_eq!(p.markers(1).len(), 3);
    p.nothing_happens(Duration::from_secs(1));
    let t = Instant::now();
    p.line(&format!("tt view {TARGET_ONLY}; echo again-$?-"));
    let up = p.change(TargetShellChange::Up);
    assert_eq!(up.run_as, shell.run_as);
    let (_, from) = p.command();
    assert_eq!(from, Some(up));
    p.wait("again-0-");
    eprintln!("command after the restart: {:?}", t.elapsed());
    p.end();
}

#[test]
#[ignore = "needs the test sshd"]
fn made_up_old_and_foreign_markers_have_no_effect() {
    let _s = serial();
    let _c = Cleanup;
    let p = Program::new("tangramnopw");
    p.create(2);
    // A real marker nobody used yet, of session 1.
    p.follows.store(false, Ordering::SeqCst);
    p.line("tt sudo -u tangramtarget");
    wait_for("marker", || p.markers(1).len() == 1);
    let ready = p.markers(1).remove(0);
    p.follows.store(true, Ordering::SeqCst);

    // It shows up in session 2, as if a file with it was displayed; with other fields, too.
    p.show(2);
    let show = |text: &str| {
        let escaped = text
            .replace('\x1b', "\\033")
            .replace('\x07', "\\007")
            .replace('%', "%%");
        input(&p.c, 2, &format!("printf '{escaped}'\r"));
    };
    show(&ready.to_marker());
    let mut made_up = ready.clone();
    made_up.uid = 0;
    show(&made_up.to_marker());
    made_up.socket = "/tmp/tangram-tts.0123456789abcdef/b.sock".into();
    show(&made_up.to_marker());
    show(&format!(
        "{MARKER}READY;/tmp/$(id)/b.sock;0;{}{MARKER_END}",
        ready.secret
    ));
    wait_for("three of the right form", || p.markers(2).len() == 3);
    p.nothing_happens(Duration::from_secs(3));

    // It was shown to nobody: it still works where it belongs, once.
    p.helpers.shell_switched(&p.key, &sid(1), ready.clone());
    let shell = p.change(TargetShellChange::Up);
    p.helpers.shell_switched(&p.key, &sid(1), ready);
    p.views(&shell, TARGET_ONLY, TARGET_TEXT);
    assert_eq!(p.helpers.target_shells(&p.key), [shell]);
    p.end();
}
