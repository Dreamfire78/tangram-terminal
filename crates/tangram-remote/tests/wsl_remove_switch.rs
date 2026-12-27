//! Removing the helper while shells of `tt sudo` / `tt su` run, against the OpenSSH test server in WSL.
//!
//! Only processes and folders of the own run are looked at: others use the same machine.
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-remote --test wsl_remove_switch -- --ignored --test-threads=1 --nocapture
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{HomeExec, attach, input, root, secret, serial, settle, sid, wait_for};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tangram_proto::session::{CreateSession, DEFAULT_RING};
use tangram_proto::switch::{MARKER, MARKER_END, Ready};
use tangram_proto::{Connection, Item, Request, StreamMsg};
use tangram_remote::script::HelperDir;
use tangram_remote::{
    Catalog, HelperPolicy, Helpers, InstallPolicy, MarkFilter, Options, Removed, SessionLinks,
    UpdatePolicy,
};
use tangram_ssh::ConnectionKey;

const WAIT: Duration = Duration::from_secs(30);

struct Program {
    key: ConnectionKey,
    helpers: Helpers,
    links: SessionLinks,
    c: Connection,
    home: String,
    raw: [Arc<Mutex<Vec<u8>>>; 2],
}

impl Program {
    fn new(user: &str, name: &str) -> Program {
        let home = format!("/tmp/tangram-rmsw-{}-{name}", std::process::id());
        let (m, key) = common::connect_with(&common::params_for("tangram-rmsw-wsl-", user));
        common::sh(&m, &key, &format!("mkdir -p -m 700 {home}"));
        let helpers = Helpers::with(
            Arc::new(HomeExec::new(&m, home.clone())),
            Arc::new(|| {}),
            Catalog::embedded(),
            HelperDir::absolute(&format!("{home}/.tangram")).unwrap(),
            Options::default(),
        );
        let links = SessionLinks::new(helpers.clone());
        helpers.connected(
            &key,
            HelperPolicy {
                install: InstallPolicy::Allowed,
                update: UpdatePolicy::Auto,
            },
        );
        let _state = settle(&helpers, &key);
        let c = links.connection(&key, WAIT).unwrap();
        helpers.connection(&key, WAIT).unwrap();
        // The main helper takes the name of the `tt` socket over right after its handshake.
        std::thread::sleep(Duration::from_millis(300));
        Program {
            key,
            helpers,
            links,
            c,
            home,
            raw: Default::default(),
        }
    }

    /// A durable session, shown as a block does.
    fn session(&self, n: u8) {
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
        let (h, rx) = attach(&self.c, n, None);
        let (helpers, key) = (self.helpers.clone(), self.key.clone());
        let out = Arc::clone(&self.raw[usize::from(n) - 1]);
        std::thread::spawn(move || {
            let mut marks = MarkFilter::default();
            while let Ok(m) = rx.recv() {
                match m {
                    StreamMsg::Item(Item::SessionStarted(s)) => marks.attached(s.start, s.written),
                    StreamMsg::Item(Item::SessionOutput { offset, bytes }) => {
                        out.lock().unwrap().extend_from_slice(&bytes);
                        let f = marks.feed(offset, bytes);
                        for ready in f.ready {
                            helpers.shell_switched(&key, &sid(n), ready);
                        }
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
            self.text(n).contains("up-42")
        });
    }

    fn text(&self, n: u8) -> String {
        String::from_utf8_lossy(&self.raw[usize::from(n) - 1].lock().unwrap()).into_owned()
    }

    fn markers(&self, n: u8) -> Vec<Ready> {
        self.text(n)
            .split(MARKER)
            .skip(1)
            .filter_map(|p| Ready::parse(p.split_once(MARKER_END)?.0))
            .collect()
    }

    /// Types `command` into session `n` and waits for the shell of the other user (its first marker).
    fn switch(&self, n: u8, command: &str, password: Option<&str>) {
        let before = self.markers(n).len();
        let asked = self.text(n).matches("assword").count();
        input(&self.c, n, &format!("{command}\r"));
        if let Some(user) = password {
            wait_for("password prompt", || {
                self.text(n).matches("assword").count() > asked
            });
            std::thread::sleep(Duration::from_millis(500));
            input(&self.c, n, &format!("{}\r", secret(user).expose()));
        }
        wait_for(command, || self.markers(n).len() > before);
        // The bridge of the hub comes up.
        std::thread::sleep(Duration::from_millis(1500));
    }

    /// Everything of this run: processes of the helper, the switches and the shells below them.
    fn processes(&self) -> Vec<String> {
        let home = &self.home;
        root(&format!(
            "daemons=; for p in /proc/[0-9]*; do case \"$(readlink $p/exe 2>/dev/null)\" in {home}/*) \
             daemons=\"$daemons ${{p#/proc/}}\";; esac; done; \
             all=\"$daemons\"; todo=\"$daemons\"; while [ -n \"$todo\" ]; do next=; for t in $todo; do \
             for c in $(ps -o pid= --ppid $t 2>/dev/null); do all=\"$all $c\"; next=\"$next $c\"; done; done; \
             todo=$next; done; for q in $(echo $all | tr ' ' '\\n' | sort -un); do \
             ps -o pid=,user:14=,stat=,args= -p $q; done"
        ))
        .lines()
        .map(str::to_owned)
        .collect()
    }

    /// Folders of this run's switches: the copies (named on command lines) and those of the target (marker sockets).
    fn folders(&self) -> Vec<String> {
        let mut all: Vec<String> = self
            .processes()
            .iter()
            .flat_map(|p| p.split_whitespace())
            .filter_map(|a| a.strip_prefix("/tmp/tangram-tt."))
            .map(|r| format!("/tmp/tangram-tt.{}", r.split('/').next().unwrap()))
            .collect();
        for n in 1..=2 {
            for r in self.markers(n) {
                all.push(r.socket.trim_end_matches("/b.sock").to_owned());
            }
        }
        all.sort();
        all.dedup();
        all
    }

    /// As the program does it for "end all and remove", or for a removal when the sessions are not known.
    fn remove(&self, end_all: bool) -> Removed {
        let r = if end_all {
            self.helpers.remove_helper_ending_sessions(&self.key, WAIT)
        } else {
            self.links.disconnected(&self.key);
            self.helpers.remove_helper(&self.key)
        };
        self.links.disconnected(&self.key);
        r.unwrap()
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let home = &self.home;
        let folders: String = self.folders().iter().map(|f| format!(" {f}")).collect();
        let pids: Vec<String> = self.processes().iter().map(|l| pid(l)).collect();
        if !pids.is_empty() {
            root(&format!("kill -9 {} 2>/dev/null", pids.join(" ")));
        }
        root(&format!("rm -rf {home}{folders}"));
    }
}

fn pid(line: &str) -> String {
    line.split_whitespace().next().unwrap().to_owned()
}

/// Those of `folders` that are there.
fn existing(folders: &[String]) -> Vec<String> {
    root(&format!(
        "for f in {}; do [ -e \"$f\" ] && echo \"$f\"; done; true",
        folders.join(" ")
    ))
    .lines()
    .map(str::to_owned)
    .collect()
}

/// Those of `processes` that still run.
fn running(processes: &[String]) -> String {
    let pids: Vec<String> = processes.iter().map(|l| pid(l)).collect();
    root(&format!(
        "ps -o pid=,user:14=,stat=,args= -p {} | grep -v \" Z\"",
        pids.join(",")
    ))
}

/// Removes and checks that nothing of this run is left, neither processes nor folders.
fn removes_everything(p: &Program, end_all: bool, shells: usize) {
    let (before, folders) = (p.processes(), p.folders());
    assert_eq!(
        existing(&folders).len(),
        folders.len(),
        "{folders:?}\n{before:#?}"
    );
    let done = p.remove(end_all);
    assert_eq!(done.shells, shells, "{done:?}\n{before:#?}");
    assert_eq!(done.running, Vec::<u32>::new());
    let kept: Vec<&String> = done.kept.iter().filter(|k| folders.contains(k)).collect();
    assert!(kept.is_empty(), "{kept:?}");
    // At once: the removal waited for them.
    assert_eq!(existing(&folders), Vec::<String>::new());
    wait_for("no process is left", || running(&before).is_empty());
}

/// Shells over sudo and su, one inside another: all end with their sessions.
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn nested_shells_of_other_users_go_with_the_helper() {
    let _s = serial();
    for end_all in [true, false] {
        let p = Program::new("tangramnopw", &format!("sudo{}", u8::from(end_all)));
        p.session(1);
        p.session(2);
        p.switch(1, "tt sudo", None);
        p.switch(1, "tt su tangramtarget", None);
        p.switch(2, "tt sudo -u tangramtarget", None);
        removes_everything(&p, end_all, 3);
    }
}

/// `su` kills its command soon after a hangup; a program that ignores the hangup must not leave the folder of the
/// target shell behind. A suspended shell ends too.
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn suspended_and_stubborn_shells_go_too() {
    let _s = serial();
    for end_all in [true, false] {
        let p = Program::new("tangramtty", &format!("tty{}", u8::from(end_all)));
        p.session(1);
        p.session(2);
        p.switch(1, "tt sudo -u tangramtarget", Some("tangramtty"));
        input(&p.c, 1, "suspend -f\r");
        std::thread::sleep(Duration::from_secs(1));
        p.switch(2, "tt su tangramtarget", Some("tangramtarget"));
        input(&p.c, 2, "trap \"\" HUP; sleep 3\r");
        std::thread::sleep(Duration::from_millis(300));
        removes_everything(&p, end_all, 2);
    }
}

/// What an earlier hard kill of `tt sudo` left of the login user goes too, what somebody uses (the lock of its
/// owner) stays and is named; so do the shells of another installation on the same account.
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn leftovers_go_and_what_is_in_use_stays() {
    let _s = serial();
    let other = Program::new("tangramnopw", "other");
    other.session(1);
    other.switch(1, "tt sudo -u tangramtarget", None);
    let (other_processes, other_folders) = (other.processes(), other.folders());

    let p = Program::new("tangramnopw", "left");
    p.session(1);
    p.switch(1, "tt sudo -u tangramtarget", None);
    let tt = p
        .processes()
        .iter()
        .find(|l| l.ends_with(" tt sudo -u tangramtarget"))
        .map(|l| pid(l))
        .unwrap();
    let (before, folders) = (p.processes(), p.folders());
    root(&format!("kill -9 {tt}"));
    wait_for("the target shell ends", || {
        running(&before).matches("tt-shell").count() == 0
    });
    let copy = folders
        .iter()
        .find(|f| f.starts_with("/tmp/tangram-tt."))
        .unwrap();
    assert_eq!(existing(std::slice::from_ref(copy)).len(), 1);

    let done = p.remove(true);
    assert_eq!(done.shells, 0, "{done:?}");
    assert_eq!(existing(&folders), Vec::<String>::new());
    // The other installation: its copy is in use.
    let other_copy = other_folders
        .iter()
        .find(|f| f.starts_with("/tmp/tangram-tt."))
        .unwrap();
    assert!(done.kept.contains(other_copy), "{done:?}");
    assert_eq!(existing(&other_folders), other_folders);
    assert_eq!(
        running(&other_processes).matches("tt-shell").count(),
        other_processes
            .iter()
            .filter(|l| l.contains("tt-shell"))
            .count(),
        "a shell of another installation was ended"
    );
    removes_everything(&other, true, 1);
}
