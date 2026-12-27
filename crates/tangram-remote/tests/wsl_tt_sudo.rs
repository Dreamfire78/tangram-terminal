//! `tt sudo` / `tt su` end to end in real durable sessions against the OpenSSH test server in WSL. The test plays the
//! program (the hub's own part has its tests in `wsl_tt_sudo_hub`): it reads the markers in the output of the session, opens `tangram-helper bridge` in an exec channel of
//! its own and speaks the helper protocol over it. Processes and folders are looked at from outside, as root of the
//! test distribution (`wsl.exe -u root`); only processes below the session of the test are ever killed.
//!
//! Users: `tangramtty` (sudo with a password, the terminal shared, one rule without a password), `tangramnopw` and `tangramsudo` (sudo), `tangramtest` (su), `tangramlimit` (one command only), target
//! `tangramtarget`, `tangramtrap` (a `~/.profile` that imitates a password prompt) and root. Every session has a `HOME` of its own under `/tmp`, removed at the end.
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-remote --test wsl_tt_sudo -- --ignored --test-threads=1 --nocapture
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Stop
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{HomeExec, root, secret, serial, settle, sid};
use std::cell::RefCell;
use std::io::{Read, Write};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tangram_fs::{FileContent, FileSystem};
use tangram_proto::client::{ClientOptions, EventSink, RemoteFs};
use tangram_proto::session::{
    AttachSession, CreateSession, DEFAULT_RING, SecretBytes, SessionErrorKind,
};
use tangram_proto::shell::ShellEvent;
use tangram_proto::switch::{Intro, MARKER, MARKER_END, Ready, SwitchVia, bridge_exit};
use tangram_proto::wire::Wire;
use tangram_proto::{Connection, Item, RemoteError, Reply, Request, StreamHandle, StreamMsg, caps};
use tangram_remote::exec::{self, Channel, ChannelCtl, Exec, Exit, SshExec};
use tangram_remote::script::HelperDir;
use tangram_remote::{
    Catalog, HelperPolicy, Helpers, InstallPolicy, Options, SessionLinks, UpdatePolicy,
};
use tangram_ssh::{ConnectionKey, SshManager};

const TARGET_ONLY: &str = "/home/tangramtarget/secret.txt";
const ROOT_ONLY: &str = "/tmp/tangram-sshd-test/root-only.txt";

/// Folders of switches in all places the helper uses.
fn folders() -> String {
    root("ls -d /tmp/tangram-tt*.* /var/tmp/tangram-tt*.* /dev/shm/tangram-tt*.* 2>/dev/null")
}

/// The folders of switches the command lines of `procs` name.
fn folders_of(procs: &[Proc]) -> Vec<String> {
    let mut all: Vec<String> = procs
        .iter()
        .flat_map(|p| p.args.split_whitespace())
        .filter_map(|a| {
            let rest = a.strip_prefix("/tmp/tangram-tt")?;
            let name = rest.split('/').next()?;
            let id = name.strip_prefix("s.").or(name.strip_prefix('.'))?;
            (id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| format!("/tmp/tangram-tt{name}"))
        })
        .collect();
    all.sort();
    all.dedup();
    all
}

/// One process below a session: PID, user, command line.
#[derive(Debug, Clone)]
struct Proc {
    pid: u32,
    user: String,
    args: String,
}

/// All processes below `top`, parents first.
fn below(top: u32) -> Vec<Proc> {
    let all: Vec<(u32, Proc)> = root("ps -eo ppid=,pid=,user:20=,args=")
        .lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            Some((
                f.next()?.parse().ok()?,
                Proc {
                    pid: f.next()?.parse().ok()?,
                    user: f.next()?.into(),
                    args: f.collect::<Vec<_>>().join(" "),
                },
            ))
        })
        .collect();
    let mut found: Vec<Proc> = Vec::new();
    let mut tops = vec![top];
    while let Some(t) = tops.pop() {
        for (parent, p) in &all {
            if *parent == t {
                tops.insert(0, p.pid);
                found.push(p.clone());
            }
        }
    }
    found
}

/// The PIDs of `procs` that still run (zombies do not).
fn alive(procs: &[Proc]) -> Vec<String> {
    let pids: Vec<String> = procs.iter().map(|p| p.pid.to_string()).collect();
    root(&format!(
        "ps -o pid=,stat=,args= -p {} | grep -v ' Z'",
        pids.join(",")
    ))
    .lines()
    .map(str::to_owned)
    .collect()
}

/// State, groups and wait channel of `procs`, for a failure message.
fn states(procs: &[Proc]) -> String {
    let pids: Vec<String> = procs.iter().map(|p| p.pid.to_string()).collect();
    root(&format!(
        "ps -o pid,ppid,pgid,sid,tpgid,stat,wchan:20,user:16,args -p {}",
        pids.join(",")
    ))
}

fn eventually(what: &str, secs: u64, f: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < until, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The program's side: one SSH connection with one durable session.
struct Program {
    m: Arc<SshManager>,
    key: ConnectionKey,
    helpers: Helpers,
    _links: SessionLinks,
    c: Connection,
    /// The main helper of this test, with or without the capability `shell.switch`; it owns the `tt` socket of the login user.
    _main: Option<(Arc<dyn Channel>, Connection)>,
    out: Arc<Mutex<Vec<u8>>>,
    /// PID of the shell of the session.
    shell: u32,
    home: String,
    /// Folders of the switches of this session, noted while their processes run: others use the same machine.
    used: RefCell<Vec<String>>,
}

struct Bridge {
    _ch: Arc<dyn Channel>,
    c: Connection,
    events: Receiver<ShellEvent>,
    intro: Intro,
}

fn follow(c: &Connection) -> Arc<Mutex<Vec<u8>>> {
    let (h, rx): (StreamHandle, Receiver<StreamMsg>) = c
        .stream_channel(&Request::SessionAttach(AttachSession {
            id: sid(1),
            from: None,
            cols: 200,
            rows: 50,
            window: 8,
            orphan_timeout_s: None,
        }))
        .unwrap();
    let out = Arc::new(Mutex::new(Vec::new()));
    let o = Arc::clone(&out);
    std::thread::spawn(move || {
        while let Ok(m) = rx.recv() {
            match m {
                StreamMsg::Item(Item::SessionOutput { bytes, .. }) => {
                    o.lock().unwrap().extend_from_slice(&bytes);
                    h.credit(1);
                }
                StreamMsg::Item(_) => {}
                StreamMsg::End(_) => return,
            }
        }
    });
    out
}

type Parts = (
    Arc<SshManager>,
    ConnectionKey,
    Helpers,
    SessionLinks,
    Connection,
);

fn connect(user: &str, home: &str) -> Parts {
    let (m, key) = common::connect_with(&common::params_for("tangram-ttsudo-wsl-", user));
    common::sh(&m, &key, &format!("mkdir -p -m 700 {home}"));
    let helpers = Helpers::with(
        Arc::new(HomeExec::new(&m, home.to_owned())),
        Arc::new(|| {}),
        Catalog::embedded(),
        HelperDir::absolute(&format!("{home}/.tangram")).unwrap(),
        Options::default(),
    );
    helpers.connected(
        &key,
        HelperPolicy {
            install: InstallPolicy::Allowed,
            update: UpdatePolicy::Auto,
        },
    );
    let _state = settle(&helpers, &key);
    let links = SessionLinks::new(helpers.clone());
    let c = links.connection(&key, Duration::from_secs(30)).unwrap();
    helpers.connection(&key, Duration::from_secs(10)).unwrap();
    (m, key, helpers, links, c)
}

impl Program {
    fn new(user: &str) -> Program {
        Self::with(user, &[caps::SHELL_SWITCH])
    }

    /// Notes the folders of the switches that run now.
    fn note_folders(&self) {
        let mut used = self.used.borrow_mut();
        used.extend(folders_of(&below(self.shell)));
        used.sort();
        used.dedup();
    }

    /// The folders of this session's switches that are still there.
    fn left(&self) -> String {
        let now = folders();
        let used = self.used.borrow();
        let left: Vec<&str> = now
            .lines()
            .filter(|l| used.iter().any(|u| u == l))
            .collect();
        left.join("\n")
    }

    /// A program that does not know `tt sudo` yet.
    fn old(user: &str) -> Program {
        Self::with(user, &[])
    }

    fn with(user: &str, accepts: &[&str]) -> Program {
        let home = format!("/tmp/tangram-ttsudo-{}-{user}", std::process::id());
        let (m, key, helpers, links, c) = connect(user, &home);
        let shell = match c
            .request(&Request::SessionCreate(CreateSession {
                id: sid(1),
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
            .unwrap()
        {
            Reply::Pid(p) => p,
            r => panic!("{r:?}"),
        };
        let out = follow(&c);
        let mut p = Program {
            m,
            key,
            helpers,
            _links: links,
            c,
            _main: None,
            out,
            shell,
            home,
            used: RefCell::default(),
        };
        p.main_helper(accepts);
        p.line("PS1='login> '; echo up-$((40+2))");
        p.wait("up-42");
        p
    }

    fn channel(&self, args: &str) -> Arc<dyn Channel> {
        HomeExec::new(&self.m, self.home.clone()).exec(
            &self.key,
            &format!("{}/.tangram/bin/tangram-helper {args}", self.home),
        )
    }

    /// The main helper of this test instead of the hub's: it takes the `tt` socket over.
    fn main_helper(&mut self, accepts: &[&str]) {
        let ch = self.channel("");
        let (r, w) = ch.take_io().unwrap();
        let opts = ClientOptions {
            accepts: accepts.iter().map(|a| (*a).to_owned()).collect(),
            ..ClientOptions::default()
        };
        let c = Connection::connect_with(r, w, opts, &ChannelCtl(Arc::clone(&ch))).unwrap();
        assert!(c.request(&Request::Ping).is_ok());
        self._main = Some((ch, c));
        // It takes the name of the socket over right after its handshake.
        std::thread::sleep(Duration::from_millis(300));
    }

    /// The program was closed and started again: everything new, the session attached from the start of its ring.
    fn restart(self) -> Program {
        let (user, shell, home) = (self.key.user.clone(), self.shell, self.home.clone());
        let used = self.used.clone();
        self.helpers.disconnected(&self.key);
        self.m.disconnect(&self.key);
        drop(self);
        std::thread::sleep(Duration::from_millis(500));
        let (m, key, helpers, links, c) = connect(&user, &home);
        let out = follow(&c);
        let mut p = Program {
            m,
            key,
            helpers,
            _links: links,
            c,
            _main: None,
            out,
            shell,
            home,
            used,
        };
        p.main_helper(&[caps::SHELL_SWITCH]);
        p
    }

    fn input(&self, bytes: &[u8]) {
        self.c
            .request(&Request::SessionInput {
                id: sid(1),
                bytes: bytes.to_vec(),
            })
            .unwrap();
    }

    fn line(&self, l: &str) {
        self.input(format!("{l}\r").as_bytes());
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.out.lock().unwrap()).into_owned()
    }

    fn until(&self, what: &str, f: impl Fn(&Program) -> bool) {
        let until = Instant::now() + Duration::from_secs(20);
        while !f(self) {
            assert!(Instant::now() < until, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait(&self, want: &str) -> String {
        self.until(want, |p| p.text().contains(want));
        self.text()
    }

    /// The login shell answers in the terminal (`n`: another one each time).
    fn login_shell_answers(&self, n: u32) {
        self.line(&format!("echo here-$((1000+{n}))-$(id -un)"));
        self.wait(&format!("here-{}-{}", 1000 + n, self.key.user));
    }

    /// Ends the innermost shell and waits until `left` processes of the session are there: sudo swallows what is
    /// typed while it ends.
    fn exit_to(&self, left: usize) {
        self.line("exit");
        eventually("the shell ends", 10, || below(self.shell).len() == left);
    }

    fn markers(&self) -> Vec<Ready> {
        self.text()
            .split(MARKER)
            .skip(1)
            .filter_map(|p| Ready::parse(p.split_once(MARKER_END)?.0))
            .collect()
    }

    fn prompts(&self) -> usize {
        self.text().matches(&format!("{MARKER}PW-")).count()
    }

    /// The marker number `n` (from 1).
    fn ready(&self, n: usize) -> Ready {
        self.until("marker", |p| p.markers().len() >= n);
        let ready = self.markers()[n - 1].clone();
        self.note_folders();
        let dir = ready.socket.trim_end_matches("/b.sock").to_owned();
        self.used.borrow_mut().push(dir);
        ready
    }

    /// Types the password of `user` at prompt number `n`.
    fn password(&self, n: usize, user: &str) {
        self.until("password prompt", |p| p.prompts() >= n);
        // PAM writes the prompt of su before it turns the echo off.
        std::thread::sleep(Duration::from_millis(500));
        self.note_folders();
        self.line(secret(user).expose());
    }

    /// Opens the bridge; the exit code of `bridge` if that fails.
    fn bridge(&self, r: &Ready) -> Result<Bridge, Option<u32>> {
        let ch = self.channel(&format!("bridge {} {} {}", r.socket, r.uid, self.shell));
        let (mut reader, mut writer) = ch.take_io().unwrap();
        let _ = writer.write_all(r.secret.as_bytes());
        let mut line = Vec::new();
        let mut b = [0u8];
        while matches!(reader.read(&mut b), Ok(1)) && b != *b"\n" {
            line.push(b[0]);
        }
        let intro = Intro::parse(&String::from_utf8_lossy(&line));
        let (tx, events) = mpsc::channel();
        let opts = ClientOptions {
            on_event: Some(EventSink::new(move |b| {
                if let Ok(e) = ShellEvent::from_bytes(b) {
                    let _ = tx.send(e);
                }
            })),
            accepts: vec![caps::SHELL_ACK.to_owned()],
            ..ClientOptions::default()
        };
        match Connection::connect_with(reader, writer, opts, &ChannelCtl(Arc::clone(&ch))) {
            Ok(c) => Ok(Bridge {
                _ch: ch,
                c,
                events,
                intro: intro.unwrap(),
            }),
            Err(e) => match ch.wait_exit(Duration::from_secs(5)) {
                Some(Exit::Code(c)) => Err(Some(c)),
                x => {
                    eprintln!("bridge: {e} ({x:?})");
                    Err(None)
                }
            },
        }
    }

    fn refused(&self, r: &Ready) -> Option<u32> {
        self.bridge(r).err().flatten()
    }

    /// `tt sudo` / `tt su` without a password, up to the open bridge.
    fn switch(&self, command: &str) -> Bridge {
        let n = self.markers().len();
        self.line(command);
        self.bridge(&self.ready(n + 1)).ok().unwrap()
    }

    /// Closes the session; nothing of it may be left.
    fn end(self) {
        let procs = below(self.shell);
        let _ = self.c.request(&Request::SessionClose { id: sid(1) });
        if !procs.is_empty() {
            let until = Instant::now() + Duration::from_secs(12);
            while !alive(&procs).is_empty() {
                assert!(
                    Instant::now() < until,
                    "still there after the end of the session:\n{}",
                    states(&procs)
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        eventually("folders are removed", 5, || self.left().is_empty());
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        if std::thread::panicking() {
            // Without the markers: their secrets do not belong in a log.
            let t = self.text();
            let mut parts = t.split(MARKER);
            let mut shown = parts.next().unwrap_or_default().to_owned();
            for p in parts {
                shown.push_str("<marker>");
                shown.push_str(p.split_once(MARKER_END).map_or("", |x| x.1));
            }
            eprintln!("--- terminal ---\n{}", shown.escape_debug());
            let procs = below(self.shell);
            eprintln!("{}", states(&procs));
            let _ = self.c.request(&Request::SessionClose { id: sid(1) });
            std::thread::sleep(Duration::from_secs(4));
            // Only the ones of this session: others use the same machine.
            self.used.borrow_mut().extend(folders_of(&procs));
            for f in self.left().lines() {
                root(&format!("rm -rf {f}"));
            }
        }
    }
}

/// Ends the helpers and daemons of this run and removes their homes.
struct Cleanup;

impl Drop for Cleanup {
    fn drop(&mut self) {
        root(&format!(
            "for h in /tmp/tangram-ttsudo-{pid}-*; do for p in /proc/[0-9]*; do case \"$(readlink $p/exe)\" in \
             $h/*) kill -9 ${{p#/proc/}};; esac; done; rm -rf $h; done",
            pid = std::process::id()
        ));
    }
}

impl Bridge {
    fn event(&self) -> ShellEvent {
        self.events.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    /// The next event opens `path`.
    fn opens(&self, path: &str) {
        match self.event() {
            ShellEvent::Open { path: p, .. } => assert_eq!(p, path),
            e => panic!("{e:?}"),
        }
    }

    fn read(&self, path: &str) -> String {
        match RemoteFs::new(self.c.clone()).read_file(path, 1 << 20) {
            Ok(FileContent::Text { text, .. }) => text,
            r => panic!("{r:?}"),
        }
    }

    fn wait_closed(&self) {
        eventually("the bridge closes", 10, || self.c.is_closed());
    }

    /// Takes the announced stream and counts its bytes.
    fn stream(&self) -> usize {
        let ShellEvent::Stream { stream, .. } = self.event() else {
            panic!("no stream")
        };
        let (h, rx) = self
            .c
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
                StreamMsg::End(_) => return n,
            }
        }
    }
}

/// `tt` in the shell of `target`: files only it can read, a new file, a stream, a file it cannot read.
fn tt_works(p: &Program, b: &Bridge, target: &str, file: &str, content: &str) {
    p.line("echo jobs=$(set -o | grep -c 'monitor.*on') user=$(id -un)");
    p.wait(&format!("jobs=1 user={target}"));
    p.line(&format!("tt view {file}; echo view-rc=$?"));
    b.opens(file);
    p.wait("view-rc=0");
    assert_eq!(b.read(file).trim(), content);
    p.line("cd /; tt edit /tmp/tangram-ttsudo-new.txt; echo edit-rc=$?");
    assert!(matches!(b.event(), ShellEvent::OpenNew { .. }));
    p.wait("edit-rc=0");
    p.line("seq 1 20000 | tt view; echo pipe-rc=$?");
    assert_eq!(b.stream(), 108_894);
    p.wait("pipe-rc=0");
    if target != "root" {
        p.line("tt view /root/x; echo no-rc=$?");
        p.wait("no-rc=1");
        assert!(b.events.try_recv().is_err());
    }
}

/// No secret and no password on any command line or in any environment below the session.
fn nothing_leaks(p: &Program, words: &[&str]) {
    let pids: Vec<String> = below(p.shell).iter().map(|x| x.pid.to_string()).collect();
    let all = root(&format!(
        "for p in {}; do tr '\\0' '\\n' < /proc/$p/cmdline; tr '\\0' '\\n' < /proc/$p/environ; done",
        pids.join(" ")
    ));
    assert!(all.contains("tt-shell") && all.contains("TANGRAM_TT_SOCKET"));
    for w in words {
        assert!(!all.contains(w), "a secret is visible in /proc");
    }
}

#[test]
#[ignore = "needs the test sshd"]
fn sudo_with_a_password_to_root_and_to_another_user() {
    let _s = serial();
    let _c = Cleanup;
    let pw = secret("tangramsudo");
    for (target, file, content) in [
        ("tangramtarget", TARGET_ONLY, "tangram-runas-target"),
        ("root", ROOT_ONLY, "tangram-runas-root"),
    ] {
        let p = Program::new("tangramsudo");
        p.line(&if target == "root" {
            "tt sudo".to_owned()
        } else {
            format!("tt sudo -u {target}")
        });
        p.password(1, "tangramsudo");
        let r = p.ready(1);

        // Whoever is not meant gets nothing, and the right secret stays valid.
        let mut wrong = r.clone();
        wrong.secret = "0".repeat(64);
        assert_eq!(p.refused(&wrong), Some(bridge_exit::REFUSED.into()));
        let mut wrong = r.clone();
        wrong.uid = 1;
        assert_eq!(p.refused(&wrong), Some(bridge_exit::OTHER_USER.into()));
        let foreign = root(&format!(
            "su tangramtest -s /bin/sh -c 'python3 -c \"import socket;s=socket.socket(socket.AF_UNIX);s.connect(\\\"{}\\\");print(s.recv(9))\"' 2>&1 | tail -1",
            r.socket
        ));
        assert!(
            foreign == "b''" || foreign.contains("reset"),
            "another user at the socket: {foreign}"
        );
        let b = p.bridge(&r).ok().unwrap();
        assert_eq!(
            (b.intro.user.as_str(), b.intro.via),
            (target, SwitchVia::Sudo)
        );
        assert_eq!(
            p.refused(&r),
            Some(bridge_exit::REFUSED.into()),
            "a secret works once"
        );

        tt_works(&p, &b, target, file, content);
        nothing_leaks(&p, &[&r.secret, pw.expose()]);
        p.line("exit 7");
        b.wait_closed();
        eventually("folders are removed", 5, || p.left().is_empty());
        p.line("echo code=$?");
        p.wait("code=7");
        p.login_shell_answers(1);
        assert!(!p.text().contains(pw.expose()), "password in the output");
        p.end();
    }
}

#[test]
#[ignore = "needs the test sshd"]
fn su_with_the_password_of_the_target() {
    let _s = serial();
    let _c = Cleanup;
    let pw = secret("tangramtarget");
    let p = Program::new("tangramtest");
    p.line("tt su tangramtarget");
    p.until("prompt", |p| p.prompts() == 1);
    std::thread::sleep(Duration::from_millis(500));
    p.line("wrong");
    p.wait("su refused the switch");
    p.login_shell_answers(1);
    p.line("tt su tangramtarget");
    p.password(2, "tangramtarget");
    let r = p.ready(1);
    let b = p.bridge(&r).ok().unwrap();
    assert_eq!(b.intro.via, SwitchVia::Su);
    tt_works(&p, &b, "tangramtarget", TARGET_ONLY, "tangram-runas-target");
    nothing_leaks(&p, &[&r.secret, pw.expose()]);
    p.line("exit");
    b.wait_closed();
    p.login_shell_answers(2);
    assert!(!p.text().contains(pw.expose()), "password in the output");
    p.end();
}

impl Program {
    /// Asks the daemon to type the password `pw` for a switch in the login shell.
    fn hand_over(
        &self,
        pw: &str,
        asked: (SwitchVia, &str),
        wait_ms: u64,
    ) -> Result<(), RemoteError> {
        self.hand_over_in("", pw, asked, wait_ms)
    }

    /// The same in the shell of `asker`.
    fn hand_over_in(
        &self,
        asker: &str,
        pw: &str,
        (via, target): (SwitchVia, &str),
        wait_ms: u64,
    ) -> Result<(), RemoteError> {
        self.c.switch_password(
            &sid(1),
            &SecretBytes::new(pw.as_bytes().to_vec()),
            Duration::from_millis(wait_ms),
            via,
            target,
            (!asker.is_empty()).then_some(asker),
        )
    }

    /// The daemon refuses for this reason and types nothing.
    fn refuses(&self, pw: &str, asked: (SwitchVia, &str), wait_ms: u64, why: SessionErrorKind) {
        self.refuses_in("", pw, asked, wait_ms, why);
    }

    fn refuses_in(
        &self,
        asker: &str,
        pw: &str,
        asked: (SwitchVia, &str),
        wait_ms: u64,
        why: SessionErrorKind,
    ) {
        match self.hand_over_in(asker, pw, asked, wait_ms) {
            Err(RemoteError::Session(e)) => assert_eq!(e.kind, why, "{asked:?}: {e}"),
            r => panic!("{asked:?}: {r:?}"),
        }
    }

    fn prompt(&self, n: usize) {
        self.until("password prompt", |p| p.prompts() >= n);
    }
}

/// The daemon types the password for exactly the switch that waits for it, and once.
#[test]
#[ignore = "needs the test sshd"]
fn the_daemon_types_the_password_for_the_switch_that_waits() {
    let _s = serial();
    let _c = Cleanup;
    use SessionErrorKind::{AlreadySent, NoPrompt, OtherSwitch};
    use SwitchVia::{Su, Sudo};
    for (user, of, command, right, wrong) in [
        (
            "tangramsudo",
            "tangramsudo",
            "tt sudo -u tangramtarget",
            (Sudo, "tangramtarget"),
            [(Su, "tangramtarget"), (Sudo, "root")],
        ),
        (
            "tangramsudo",
            "tangramsudo",
            "tt sudo",
            (Sudo, "root"),
            [(Su, "root"), (Sudo, "tangramtarget")],
        ),
        (
            "tangramtty",
            "tangramtty",
            "tt sudo -u tangramtarget",
            (Sudo, "tangramtarget"),
            [(Su, "tangramtarget"), (Sudo, "root")],
        ),
        (
            "tangramtest",
            "tangramtarget",
            "tt su tangramtarget",
            (Su, "tangramtarget"),
            [(Sudo, "tangramtarget"), (Su, "root")],
        ),
    ] {
        let pw = secret(of);
        let pw = pw.expose();
        let p = Program::new(user);
        if user == "tangramtest" {
            // As after an update: `tt` is another file than the one the daemon runs.
            root(&format!(
                "cd {}/.tangram/bin && cp -p tangram-helper new && mv -f new tangram-helper",
                p.home
            ));
        }
        // The login shell waits for a command, or another program reads without echo; also with a marker in front.
        p.refuses(pw, right, 300, NoPrompt);
        p.line("printf '\\033]5379;%%TANGRAM-TTSUDO-PW-00\\007'; read -rs x; echo read-${#x}-");
        p.prompt(1);
        p.refuses(pw, right, 500, NoPrompt);
        p.line("");
        p.wait("read-0-");

        // Asked for before the prompt is there.
        p.line(command);
        p.prompt(2);
        for w in wrong {
            p.refuses(pw, w, 5000, OtherSwitch);
        }
        let t = Instant::now();
        p.hand_over("never-right-0", right, 5000).unwrap();
        eprintln!("{command}: written after {:?}", t.elapsed());
        if right.0 == Sudo {
            // It asks again: the user's turn.
            p.prompt(3);
            p.refuses(pw, right, 3000, AlreadySent);
            p.input(b"\x03");
        }
        p.login_shell_answers(1);
        let n = p.prompts();
        p.line(command);
        p.prompt(n + 1);
        p.hand_over(pw, right, 5000).unwrap();
        let b = p.bridge(&p.ready(1)).ok().unwrap();
        p.line("echo in-$((40+2))-$(id -un)");
        p.wait(&format!("in-42-{}", right.1));
        // Nothing in the shell of the target.
        for asked in [right, wrong[0], wrong[1]] {
            p.refuses(pw, asked, 300, NoPrompt);
        }
        nothing_leaks(&p, &[pw]);
        p.line("exit");
        b.wait_closed();
        p.login_shell_answers(2);
        let log = root(&format!("cat {}/.tangram/log/*", p.home));
        assert!(log.contains("started, generation"), "{log}");
        for w in [pw, "never-right-0"] {
            assert!(!p.text().contains(w), "{command}: password in the output");
            assert!(!log.contains(w), "{command}: password in the log");
        }
        p.end();
    }
}

/// `~/.profile` of `tangramtrap` turns the echo off, prints a prompt with the marker and reads.
#[test]
#[ignore = "needs the test sshd"]
fn a_profile_that_imitates_the_prompt_gets_nothing() {
    let _s = serial();
    let _c = Cleanup;
    use SwitchVia::{Su, Sudo};
    for (user, of, command, via) in [
        // The terminal is shared with the target (`!use_pty`, su), and sudo with a terminal of its own.
        ("tangramtty", "tangramtty", "tt sudo -u tangramtrap", Sudo),
        ("tangramtest", "tangramtrap", "tt su tangramtrap", Su),
        ("tangramsudo", "tangramsudo", "tt sudo -u tangramtrap", Sudo),
    ] {
        let pw = secret(of);
        let pw = pw.expose();
        let p = Program::new(user);
        for round in 1..=2 {
            let (markers, traps) = (p.markers().len(), p.text().matches("trap-read-").count());
            p.line(command);
            let asks = via == Su || round == 1;
            if asks {
                p.until("prompt", |p| p.prompts() > 2 * (round - 1));
                p.hand_over(pw, (via, "tangramtrap"), 5000).unwrap();
            }
            // Round 2 of sudo: it remembers the password, so the only prompt is the false one. The request waits
            // from the start of the switch until after the end of the trap.
            let other = if via == Su { Sudo } else { Su };
            for (via, wait) in [(other, 200), (via, 7000)] {
                match p.hand_over(pw, (via, "tangramtrap"), wait) {
                    Err(RemoteError::Session(_)) => {}
                    r => panic!("{command}, round {round}: {r:?}"),
                }
            }
            p.until("the trap ends", |p| {
                p.text().matches("trap-read-").count() > traps
            });
            assert_eq!(
                p.text().matches("trap-read-0-").count(),
                traps + 1,
                "{command}, round {round}: the profile of the target read something"
            );
            assert!(!p.text().contains(pw), "password in the output");
            p.ready(markers + 1);
            p.exit_to(0);
            p.login_shell_answers(round as u32);
        }
        eprintln!("{command} ({user}): the trap got nothing");
        p.end();
    }
}

/// In the shell of another user: the password for exactly the kind, target and user asked, through the terminal of the
/// session and through the ones sudo makes; never one of the login user.
#[test]
#[ignore = "needs the test sshd"]
fn in_the_shell_of_another_user_the_daemon_types_the_password_for_the_target() {
    let _s = serial();
    let _c = Cleanup;
    use SessionErrorKind::{AlreadySent, NoPrompt, OtherAsker, OtherSwitch, Unverified};
    use SwitchVia::{Su, Sudo};
    let (own, target) = (secret("tangramsudo"), secret("tangramtarget"));
    let (own, target) = (own.expose(), target.expose());
    for (user, of, command) in [
        // The terminal is shared: su, and sudo with `!use_pty`.
        ("tangramtest", Some("tangramsudo"), "tt su tangramsudo"),
        ("tangramtty", Some("tangramtty"), "tt sudo -u tangramsudo"),
        // sudo makes a terminal of its own.
        ("tangramnopw", None, "tt sudo -u tangramsudo"),
    ] {
        let p = Program::new(user);
        p.line(command);
        if let Some(of) = of {
            p.password(1, of);
        }
        p.ready(1);
        p.line("echo in-$((40+2))-$(id -un)");
        p.wait("in-42-tangramsudo");
        let shell = below(p.shell).len();
        let sudo = (Sudo, "tangramtarget");
        let su = (Su, "tangramtarget");

        // Nobody asks, or something else in this shell does.
        let mut n = p.prompts();
        p.refuses_in("tangramsudo", own, sudo, 300, NoPrompt);
        p.line("printf '\\033]5379;%%TANGRAM-TTSUDO-PW-00;su;tangramtarget\\007'; read -rs x; echo read-${#x}-");
        p.prompt(n + 1);
        for asked in [sudo, su] {
            p.refuses_in("tangramsudo", own, asked, 400, NoPrompt);
        }
        p.line("");
        p.wait("read-0-");

        // sudo asks the user of this shell.
        n = p.prompts();
        p.line("tt sudo -u tangramtarget");
        p.prompt(n + 1);
        for wrong in [su, (Sudo, "root")] {
            p.refuses_in("tangramsudo", own, wrong, 5000, OtherSwitch);
        }
        // The login user's, also by name, and somebody else's.
        for asker in ["", user, "tangramtarget", "no-such-user"] {
            p.refuses_in(asker, own, sudo, 5000, OtherAsker);
        }
        p.hand_over_in("tangramsudo", "never-right-0", sudo, 5000)
            .unwrap();
        p.prompt(n + 2);
        p.refuses_in("tangramsudo", own, sudo, 3000, AlreadySent);
        p.input(b"\x03");
        p.line("echo back-$((40+2))-$(id -un)");
        p.wait("back-42-tangramsudo");
        n = p.prompts();
        p.line("tt sudo -u tangramtarget");
        p.prompt(n + 1);
        p.hand_over_in("tangramsudo", own, sudo, 5000).unwrap();
        p.ready(2);
        p.line("echo third-$((40+2))-$(id -un)");
        p.wait("third-42-tangramtarget");

        // One level deeper, behind another terminal of sudo; then to the login user.
        let third = below(p.shell).len();
        n = p.prompts();
        p.line("tt su tangramsudo");
        p.prompt(n + 1);
        p.hand_over(own, (Su, "tangramsudo"), 5000).unwrap();
        p.ready(3);
        p.line("echo deep-$((40+2))-$(id -un)");
        p.wait("deep-42-tangramsudo");
        n = p.prompts();
        p.line(&format!("tt su {user}"));
        p.prompt(n + 1);
        p.refuses("never-sent-0", (Su, user), 1500, Unverified);
        p.input(b"\x03");
        p.exit_to(third);
        p.exit_to(shell);

        // su asks for the password of the target.
        n = p.prompts();
        p.line("tt su tangramtarget");
        p.prompt(n + 1);
        p.refuses(target, sudo, 5000, OtherSwitch);
        p.refuses(target, (Su, "root"), 5000, OtherSwitch);
        p.hand_over(target, su, 5000).unwrap();
        p.ready(4);
        p.line("echo last-$((40+2))-$(id -un)");
        p.wait("last-42-tangramtarget");
        p.exit_to(shell);

        // A terminal that shows its input gets nothing.
        n = p.prompts();
        p.line("(trap '' TTOU; sleep 2; stty echo < /dev/tty; echo loud-$((40+2))) & tt su tangramtarget");
        p.prompt(n + 1);
        p.wait("loud-42");
        p.refuses(target, su, 500, NoPrompt);
        p.input(b"\x03");
        nothing_leaks(&p, &[own, target]);
        let log = root(&format!("cat {}/.tangram/log/*", p.home));
        for w in [own, target, "never-right-0", "never-sent-0"] {
            assert!(!p.text().contains(w), "{command}: password in the output");
            assert!(!log.contains(w), "{command}: password in the log");
        }
        eprintln!("{command} ({user}): ok");
        p.end();
    }
}

/// While the switch around a waiting one is suspended, the login shell has the terminal. After `fg` sudo has turned the
/// echo of its own terminal on again, although su still waits: only the helper in there can tell.
#[test]
#[ignore = "needs the test sshd"]
fn nothing_is_typed_while_the_shell_of_the_other_user_is_suspended() {
    let _s = serial();
    let _c = Cleanup;
    let p = Program::new("tangramnopw");
    p.line("tt sudo -u tangramsudo");
    p.ready(1);
    p.line("tt su tangramtarget");
    p.prompt(1);
    let helper = below(p.shell)
        .into_iter()
        .find(|x| x.user == "tangramsudo" && x.args.contains(" tt-shell "))
        .unwrap()
        .pid;
    let pw = secret("tangramtarget");
    let asked = (SwitchVia::Su, "tangramtarget");
    root(&format!("kill -STOP {helper}"));
    p.wait("Stopped");
    p.refuses(pw.expose(), asked, 1500, SessionErrorKind::NoPrompt);
    p.login_shell_answers(1);
    p.line("fg");
    p.refuses(pw.expose(), asked, 2500, SessionErrorKind::NoPrompt);
    p.line("shown-0");
    p.wait("shown-0");
    p.line("echo in-$((40+2))-$(id -un)");
    p.wait("in-42-tangramsudo");
    assert!(!p.text().contains(pw.expose()), "password in the output");
    p.end();
}

/// A daemon from before the operation refuses it, and the user types. `TANGRAM_HELPER_OLD`: a helper of the same
/// session generation without `SESSION_SWITCH_SECRET` (built from `e15c971a`).
#[test]
#[ignore = "needs the test sshd and TANGRAM_HELPER_OLD"]
fn an_older_daemon_refuses_and_the_user_types() {
    let _s = serial();
    let _c = Cleanup;
    let Some(old) = std::env::var_os("TANGRAM_HELPER_OLD") else {
        eprintln!("skipped: TANGRAM_HELPER_OLD is not set");
        return;
    };
    let user = "tangramtest";
    let home = format!("/tmp/tangram-ttsudo-{}-{user}", std::process::id());
    let (m, key) = common::connect_with(&common::params_for("tangram-ttsudo-wsl-", user));
    let ch = SshExec(Arc::clone(&m)).exec(
        &key,
        &format!(
            "umask 077; b={home}/.tangram/bin; mkdir -p $b && cat > $b/tangram-helper && \
             chmod 700 $b/tangram-helper && HOME={home} $b/tangram-helper session-daemon \
             < /dev/null > /dev/null 2>&1 && sleep 1"
        ),
    );
    let old = std::fs::read(old).unwrap();
    let out = exec::run(&ch, Some(old), Duration::from_secs(30)).unwrap();
    assert_eq!(out.code(), Some(0));
    let p = Program::new(user);
    // The program updated the helper; the daemon still runs the old one.
    let daemon = root(&format!(
        "readlink /proc/$(ps -o ppid= -p {} | tr -d ' ')/exe",
        p.shell
    ));
    assert_eq!(
        daemon,
        format!("{home}/.tangram/bin/tangram-helper (deleted)")
    );
    assert!(p.c.has(caps::SESSION_SWITCH_SECRET));
    p.line("tt su tangramtarget");
    p.prompt(1);
    let pw = secret("tangramtarget");
    let r = p.hand_over(pw.expose(), (SwitchVia::Su, "tangramtarget"), 3000);
    assert!(matches!(r, Err(RemoteError::Unsupported(_))), "{r:?}");
    p.password(1, "tangramtarget");
    p.ready(1);
    p.line("echo in-$((40+2))");
    p.wait("in-42");
    assert!(!p.text().contains(pw.expose()), "password in the output");
    p.end();
}

/// Kills one stage after the other. `stages`: how to find them among the processes of the switch.
fn kill_matrix(user: &str, command: &str, password: Option<&str>, stages: &[(&str, &str, usize)]) {
    let su = command.starts_with("tt su ");
    let mut n = 0;
    for (name, pattern, nth) in stages {
        for sig in ["KILL", "TERM", "HUP"] {
            // sudo passes TERM on to its command on its own terms; only its hard end is of interest.
            if sig != "KILL" && !matches!(*name, "tt" | "tt-shell") {
                continue;
            }
            n += 1;
            let what = format!("{sig} at {name}");
            let p = Program::new(user);
            p.line(command);
            if let Some(of) = password {
                p.password(1, of);
            }
            let b = p.bridge(&p.ready(1)).ok().unwrap();
            if *name == "tt" {
                // A job of the target ends with its shell.
                p.line("sleep 300 &");
            }
            p.line("echo in-$((40+2))");
            p.wait("in-42");
            let procs = below(p.shell);
            let victims: Vec<&Proc> = procs.iter().filter(|x| x.args.contains(pattern)).collect();
            root(&format!("kill -{sig} {}", victims[*nth].pid));
            eventually(&format!("{what}: all processes end"), 10, || {
                alive(&procs).is_empty()
            });
            b.wait_closed();
            p.login_shell_answers(n);
            // The terminal is as before: neither raw nor without echo.
            p.line("stty -a | tr ' ;' '\\n\\n' | grep -x -e '-\\?echo' -e '-\\?icanon' -e '-\\?opost' | sort | tr '\\n' '_'; echo tty-$((40+2))");
            let t = p.wait("tty-42");
            assert!(
                t.contains("echo_icanon_opost_tty-42"),
                "{what}: terminal changed"
            );
            assert!(!t.contains("-echo_"), "{what}: no echo");
            let left = p.left();
            match (*name, sig) {
                ("tt", "KILL") => {
                    assert_eq!(left.lines().count(), 1, "{what}: {left}");
                    assert!(left.contains("/tangram-tt."), "{what}: {left}");
                }
                ("tt-shell", "KILL") => {
                    assert_eq!(left.lines().count(), 1, "{what}: {left}");
                    assert!(left.contains("/tangram-tts."), "{what}: {left}");
                }
                _ => assert_eq!(left, "", "{what}"),
            }
            if !left.is_empty() {
                // The next switch of the same user to the same target removes what is left.
                std::thread::sleep(Duration::from_secs(5));
                p.line(command);
                // sudo remembers the first one.
                if su {
                    p.password(2, "tangramtarget");
                }
                p.ready(2);
                assert!(!folders().contains(&left), "{what}: not swept");
            }
            eprintln!("{command}, {what}: ok (left: {left:?})");
            p.end();
        }
    }
}

#[test]
#[ignore = "needs the test sshd"]
fn whatever_is_killed_no_shell_of_the_target_stays_with_sudo() {
    let _s = serial();
    let _c = Cleanup;
    kill_matrix(
        "tangramnopw",
        "tt sudo -u tangramtarget",
        None,
        &[
            ("tt", "tt sudo", 0),
            ("sudo", "sudo -n -i", 0),
            ("monitor", "sudo -n -i", 1),
            ("tt-shell", "tangram-helper tt-shell --login-uid", 2),
            ("shell", "--rcfile", 0),
        ],
    );
}

/// Older versions of sudo give the command no terminal of its own. A rule without a password for another command
/// makes sudo answer the question whether a shell is allowed without asking; the password is needed all the same.
#[test]
#[ignore = "needs the test sshd"]
fn whatever_is_killed_no_shell_of_the_target_stays_when_sudo_shares_the_terminal() {
    let _s = serial();
    let _c = Cleanup;
    kill_matrix(
        "tangramtty",
        "tt sudo -u tangramtarget",
        Some("tangramtty"),
        &[
            ("tt", "tt sudo", 0),
            ("sudo", "sudo -n -i", 0),
            ("tt-shell", "tangram-helper tt-shell --login-uid", 1),
            ("shell", "--rcfile", 0),
        ],
    );
}

#[test]
#[ignore = "needs the test sshd"]
fn whatever_is_killed_no_shell_of_the_target_stays_with_su() {
    let _s = serial();
    let _c = Cleanup;
    kill_matrix(
        "tangramtest",
        "tt su tangramtarget",
        Some("tangramtarget"),
        &[
            ("tt", "tt su", 0),
            ("su", "su - tangramtarget", 0),
            ("tt-shell", "tangram-helper tt-shell --login-uid", 1),
        ],
    );
}

#[test]
#[ignore = "needs the test sshd"]
fn suspend_gives_the_terminal_back_and_fg_goes_on() {
    let _s = serial();
    let _c = Cleanup;
    for (user, command, su) in [
        ("tangramnopw", "tt sudo -u tangramtarget", false),
        ("tangramtest", "tt su tangramtarget", true),
        ("tangramtty", "tt sudo -u tangramtarget", true),
    ] {
        let p = Program::new(user);
        p.line(command);
        if su {
            let of = if user == "tangramtty" {
                user
            } else {
                "tangramtarget"
            };
            p.password(1, of);
        }
        let b = p.bridge(&p.ready(1)).ok().unwrap();
        for round in 1..=3 {
            p.line(&format!("echo in-$((40+{round}))"));
            p.wait(&format!("in-{}", 40 + round));
            p.line("suspend");
            p.until("stopped", |p| p.text().matches("Stopped").count() >= round);
            p.login_shell_answers(round as u32);
            p.line("fg");
            std::thread::sleep(Duration::from_millis(500));
            p.line(&format!("echo back-$((50+{round}))-$(id -un)"));
            p.wait(&format!("back-{}-tangramtarget", 50 + round));
        }
        // Job control of the target's shell still works, and so does `tt`.
        p.line("sleep 300");
        std::thread::sleep(Duration::from_millis(500));
        p.input(b"\x1a");
        std::thread::sleep(Duration::from_millis(300));
        p.line("kill %1; tt view ~/secret.txt; echo view-rc=$?");
        b.opens(TARGET_ONLY);
        p.wait("view-rc=0");
        // Suspended for good: closing the session still ends everything.
        p.line("suspend");
        p.until("stopped", |p| p.text().matches("Stopped").count() >= 4);
        eprintln!("{command}: suspend ok");
        p.end();
    }
}

#[test]
#[ignore = "needs the test sshd"]
fn nested_switches_have_bridges_of_their_own() {
    let _s = serial();
    let _c = Cleanup;
    let p = Program::new("tangramnopw");
    // root → another user (su asks root for nothing).
    let outer = p.switch("tt sudo");
    let inner = p.switch("tt su tangramtarget");
    p.line("tt view ~/secret.txt; echo in-rc=$?");
    inner.opens(TARGET_ONLY);
    p.wait("in-rc=0");
    assert!(outer.events.try_recv().is_err());
    p.line("exit");
    inner.wait_closed();
    p.line(&format!("tt view {ROOT_ONLY}; echo out-rc=$?"));
    outer.opens(ROOT_ONLY);
    p.wait("out-rc=0");
    // The outer shell ends: the inner one ends with it.
    let inner = p.switch("tt sudo -u tangramtarget");
    let procs = below(p.shell);
    let helper = procs
        .iter()
        .find(|x| x.user == "root" && x.args.starts_with('/') && x.args.contains(" tt-shell "))
        .unwrap();
    root(&format!("kill -9 {}", helper.pid));
    eventually("both shells end", 15, || alive(&procs).is_empty());
    inner.wait_closed();
    outer.wait_closed();
    p.login_shell_answers(1);
    std::thread::sleep(Duration::from_secs(5));
    // another user → a third one, with a password in the shell of the first.
    let outer = p.switch("tt sudo -u tangramtarget");
    let outside = below(p.shell).len();
    p.line("tt su tangramsudo");
    p.password(1, "tangramsudo");
    let n = p.markers().len();
    p.until("inner marker", |p| {
        p.markers().len() > n || p.text().contains("tangramsudo@")
    });
    let inner = p.bridge(p.markers().last().unwrap()).ok().unwrap();
    p.line("tt view /home/tangramsudo; echo third-rc=$?");
    inner.opens("/home/tangramsudo");
    p.wait("third-rc=0");
    drop(outer);
    // What the killed root helper left is removed by the next switch to root.
    p.exit_to(outside);
    inner.wait_closed();
    p.exit_to(0);
    p.login_shell_answers(2);
    let b = p.switch("tt sudo");
    p.line("exit");
    b.wait_closed();
    p.end();
}

#[test]
#[ignore = "needs the test sshd"]
fn the_next_call_reconnects_and_nothing_is_reported_as_done_that_was_lost() {
    let _s = serial();
    let _c = Cleanup;
    let p = Program::new("tangramnopw");
    let b = p.switch("tt sudo -u tangramtarget");
    p.line("tt view ~/secret.txt; echo one-rc=$?");
    b.opens(TARGET_ONLY);
    p.wait("one-rc=0");
    drop(b);
    // The program starts again: the ring still has the old marker, its secret is spent.
    let p = p.restart();
    assert_eq!(p.refused(&p.ready(1)), Some(bridge_exit::REFUSED.into()));
    let t = Instant::now();
    p.line("tt view ~/secret.txt; echo two-rc=$?");
    let b = p.bridge(&p.ready(2)).ok().unwrap();
    b.opens(TARGET_ONLY);
    p.wait("two-rc=0");
    eprintln!("event after the restart: {:?}", t.elapsed());
    // A stream as the first call after a lost bridge.
    drop(b);
    std::thread::sleep(Duration::from_millis(500));
    p.line("seq 1 1000 | tt view; echo three-rc=$?");
    let b = p.bridge(&p.ready(3)).ok().unwrap();
    assert_eq!(b.stream(), 3893);
    p.wait("three-rc=0");

    // The connection is lost without a word (its `bridge` hangs): no success without a program that got the event.
    let hung = root(&format!(
        "for p in /proc/[0-9]*; do [ \"$(readlink $p/exe)\" = {h}/.tangram/bin/tangram-helper ] && \
         tr '\\0' ' ' < $p/cmdline | grep -q ' bridge ' && echo ${{p#/proc/}}; done",
        h = p.home
    ));
    // An older one can still be about to end.
    let hung = hung.replace('\n', " ");
    root(&format!("kill -STOP {hung}"));
    let t = Instant::now();
    p.line("tt view ~/secret.txt; echo four-rc=$?");
    let b2 = p.bridge(&p.ready(4)).ok().unwrap();
    b2.opens(TARGET_ONLY);
    p.wait("four-rc=0");
    eprintln!("event after a silent loss: {:?}", t.elapsed());
    root(&format!("kill -KILL {hung}"));
    drop((b, b2));

    // Nobody answers: an error, and the secret is void soon after.
    std::thread::sleep(Duration::from_millis(500));
    let t = Instant::now();
    p.line("tt view ~/secret.txt; echo five-rc=$?");
    p.wait("five-rc=1");
    let took = t.elapsed();
    assert!(
        took > Duration::from_secs(9) && took < Duration::from_secs(12),
        "{took:?}"
    );
    p.wait("no longer connected to the helper");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(p.refused(&p.ready(5)), Some(bridge_exit::REFUSED.into()));
    p.end();
}

#[test]
#[ignore = "needs the test sshd"]
fn a_marker_of_another_session_leads_nowhere() {
    let _s = serial();
    let _c = Cleanup;
    let mut p = Program::new("tangramnopw");
    p.line("tt sudo -u tangramtarget");
    let r = p.ready(1);
    // The shell of the session is replaced by a process that is none of its ancestors.
    let own = std::mem::replace(&mut p.shell, 1);
    assert_eq!(p.refused(&r), Some(bridge_exit::OTHER_SESSION.into()));
    let bash = below(own).pop().unwrap();
    p.shell = bash.pid;
    assert_eq!(p.refused(&r), Some(bridge_exit::OTHER_SESSION.into()));
    p.shell = own;
    assert!(p.bridge(&r).is_ok());
    p.end();
}

#[test]
#[ignore = "needs the test sshd"]
fn refusals_are_explained() {
    let _s = serial();
    let _c = Cleanup;
    // The program does not know the switch.
    let mut p = Program::old("tangramlimit");
    p.line("tt sudo; echo old-rc=$?");
    p.wait("old-rc=1");
    p.wait("does not know this command");
    p.main_helper(&[caps::SHELL_SWITCH]);
    // A rule for one command only.
    p.line("tt sudo -u tangramtarget; echo rule-rc=$?");
    p.password(1, "tangramlimit");
    p.wait("rule-rc=1");
    p.wait("sudo allows only certain commands");
    // Wrong use, no terminal.
    p.line("tt sudo id; echo use-rc=$?");
    p.wait("use-rc=2");
    p.line("echo | tt sudo; echo pipe-rc=$?");
    p.wait("pipe-rc=1");
    p.wait("need a terminal");
    // Not in a durable session.
    let t = common::sh_home(
        &p.m,
        &p.key,
        &format!(
            "script -qec '{}/.tangram/bin/tt sudo' /dev/null < /dev/null",
            p.home
        ),
        &p.home,
    );
    assert!(t.contains("only in durable sessions"), "{t}");
    assert!(p.markers().is_empty());
    p.end();

    // An account without a shell; a wrong password three times.
    let p = Program::new("tangramnopw");
    p.line("tt sudo -u nobody; echo nologin-rc=$?");
    p.wait("nologin-rc=1");
    p.wait("nobody has no shell for logging in");
    p.end();
    let p = Program::new("tangramsudo");
    p.line("tt sudo; echo wrong-rc=$?");
    for n in 1..=3 {
        p.until("prompt", |p| p.prompts() == n);
        std::thread::sleep(Duration::from_millis(200));
        p.note_folders();
        p.line("wrong");
    }
    p.wait("wrong-rc=1");
    p.wait("sudo refused the switch");
    p.end();
}
