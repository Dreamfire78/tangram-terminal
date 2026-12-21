//! `tt` in durable sessions only, end to end against the OpenSSH test server in WSL (user `tangramtest`,
//! login shell bash): the session's shell finds `tt` without a path even when the user's login and interactive
//! start files set `PATH` anew (`~/.profile`, `~/.bashrc`; on Debian and Kali `/etc/profile` does the same outside
//! WSL). A login shell without the helper's launcher (what a normal SSH shell is) has no `tt`, and the user's files
//! are not changed.
//!
//! Everything runs with an own `HOME` under `/tmp` (helper in `$HOME/.tangram`, daemon socket and log there), so
//! the test user's real home and a daemon of the GUI are neither used nor touched. Everything is removed at the end.
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1 -Target x86_64-unknown-linux-musl
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-remote --test wsl_tt_path -- --ignored --test-threads=1 --nocapture
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Stop
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{HomeExec, settle, wait_connected};

use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tangram_proto::session::{AttachSession, CreateSession, DEFAULT_RING};
use tangram_proto::{Connection, Item, Reply, Request, StreamHandle, StreamMsg};
use tangram_remote::script::HelperDir;
use tangram_remote::{
    Catalog, HelperPolicy, HelperState, Helpers, InstallPolicy, Options, SessionLinks, UpdatePolicy,
};
use tangram_ssh::{ConnState, ConnectionKey, HostParams, PromptPolicy, SshManager};

fn params() -> HostParams {
    common::params("tangram-ttpath-wsl-")
}

/// Runs `line` with `HOME` = [`test_home`].
fn sh(m: &Arc<SshManager>, key: &ConnectionKey, line: &str) -> String {
    common::sh_home(m, key, line, &test_home())
}

/// This run's own `HOME` on the target; the helper goes to `$HOME/.tangram` like on a real target (its shell
/// launcher only uses its start files there).
fn test_home() -> String {
    format!("/tmp/tangram-ttpath-{}-home", std::process::id())
}

/// Kills the helpers and daemon of this run and removes its home, also after a failure.
struct Cleanup {
    m: Arc<SshManager>,
    params: HostParams,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let key = self.m.connect(&self.params, PromptPolicy::NoPrompts);
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.m.state(&key) != Some(ConnState::Connected) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let home = test_home();
        let _ = sh(
            &self.m,
            &key,
            &format!(
                "for p in /proc/[0-9]*; do [ \"$(readlink $p/exe 2>/dev/null)\" = \"{home}/.tangram/bin/tangram-helper\" ] \
                 && kill -9 ${{p#/proc/}}; done; rm -rf \"{home}\"; true"
            ),
        );
    }
}

/// Output until `want` appears (credited as it comes).
fn read_until(h: &StreamHandle, rx: &mpsc::Receiver<StreamMsg>, want: &str) -> String {
    let mut got = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !String::from_utf8_lossy(&got).contains(want) {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(StreamMsg::Item(Item::SessionOutput { bytes, .. })) => {
                got.extend_from_slice(&bytes);
                h.credit(1);
            }
            Ok(StreamMsg::Item(Item::SessionStarted(_))) => {}
            Ok(other) => panic!("unexpected {other:?}"),
            Err(_) => panic!(
                "no {want:?} in {:?}",
                String::from_utf8_lossy(&got).into_owned()
            ),
        }
    }
    String::from_utf8_lossy(&got).into_owned()
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn tt_is_on_path_in_a_durable_session_only() {
    let catalog = Catalog::embedded();
    assert!(
        catalog.for_arch("x86_64").is_some(),
        "no x86_64 helper embedded: run scripts\\build-helper.ps1 first"
    );
    let p = params();
    let m = Arc::new(SshManager::new(Arc::new(|| {})).unwrap());
    let key = m.connect(&p, PromptPolicy::NoPrompts);
    wait_connected(&m, &key);
    let _clean = Cleanup {
        m: Arc::clone(&m),
        params: p.clone(),
    };
    let home = test_home();
    // The user's start files set PATH anew, in the login files and in the interactive one (as `/etc/profile`
    // of Debian does for login shells outside WSL, and as some `~/.bashrc` do).
    let reset = "PATH=/usr/bin:/bin; export PATH";
    sh(
        &m,
        &key,
        &format!(
            "mkdir -p -m 700 \"$HOME\" && echo '{reset}' > \"$HOME/.profile\" && \
             printf '%s\\n' '{reset}' 'TT_PATH_RC=ran' > \"$HOME/.bashrc\" && \
             cat \"$HOME/.profile\" \"$HOME/.bashrc\" | md5sum > \"$HOME/sum\""
        ),
    );
    let helpers = Helpers::with(
        Arc::new(HomeExec::new(&m, test_home())),
        Arc::new(|| {}),
        catalog,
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
    assert_eq!(settle(&helpers, &key), HelperState::Idle);
    let links = SessionLinks::new(helpers.clone());
    let c: Connection = links.connection(&key, Duration::from_secs(30)).unwrap();
    let id = "89".repeat(16);
    match c
        .request(&Request::SessionCreate(CreateSession {
            id: id.clone(),
            command: None,
            cwd: None,
            env: vec![("TERM".into(), "xterm-256color".into())],
            cols: 100,
            rows: 30,
            ring_limit: DEFAULT_RING,
            orphan_timeout_s: Some(600),
        }))
        .unwrap()
    {
        Reply::Pid(_) => {}
        r => panic!("{r:?}"),
    }
    let (h, rx) = c
        .stream_channel(&Request::SessionAttach(AttachSession {
            id: id.clone(),
            from: None,
            cols: 100,
            rows: 30,
            window: 8,
            orphan_timeout_s: Some(600),
        }))
        .unwrap();
    c.request(&Request::SessionInput {
        id: id.clone(),
        bytes: b"echo rc=$TT_PATH_RC where=$(command -v tt || echo none) path=$PATH; echo done-$((40+49))\r"
            .to_vec(),
    })
    .unwrap();
    let out = read_until(&h, &rx, "done-89");
    let line = out
        .lines()
        .find(|l| l.contains("rc=") && !l.contains("$TT_PATH"))
        .map(|l| &l[l.find("rc=").unwrap_or(0)..])
        .map(str::trim_end)
        .unwrap_or_else(|| panic!("{out}"));
    // The user's ~/.bashrc ran, and still `tt` is found without a path.
    assert!(line.starts_with("rc=ran "), "{line}");
    assert!(
        line.contains(&format!("where={home}/.tangram/bin/tt ")),
        "{line}"
    );
    assert!(
        line.ends_with(&format!("path=/usr/bin:/bin:{home}/.tangram/bin")),
        "{line}"
    );
    // The shared grammar: `tt /?` is the help here too (exit code 0); after a command `/?`
    // gives the short usage (exit code 2), a wrong panel call names the command as typed, an unknown command
    // gives the line and the usage.
    c.request(&Request::SessionInput {
        id: id.clone(),
        bytes: b"tt '/?' > \"$HOME/help.txt\"; echo slash-rc=$?; grep -q '^  tt edit <' \"$HOME/help.txt\" && echo help-ok; tt mon '/?' > \"$HOME/mon.txt\" 2>&1; echo mon-rc=$?; grep -q 'tt help' \"$HOME/mon.txt\" && echo mon-usage; tt view '/?' > \"$HOME/view.txt\" 2>&1; echo view-rc=$?; grep -q 'tt help' \"$HOME/view.txt\" && echo view-usage; tt mon x > \"$HOME/monx.txt\" 2>&1; echo monx-rc=$?; grep -q 'tt mon:' \"$HOME/monx.txt\" && echo monx-typed; tt foo > \"$HOME/foo.txt\" 2>&1; echo foo-rc=$?; grep -q 'foo' \"$HOME/foo.txt\" && grep -q 'tt view <' \"$HOME/foo.txt\" && grep -q 'tt help' \"$HOME/foo.txt\" && echo foo-usage; echo done-$((40+50))\r"
            .to_vec(),
    })
    .unwrap();
    let out = read_until(&h, &rx, "done-90");
    let rows: Vec<&str> = out.split(['\r', '\n']).collect();
    assert!(rows.contains(&"help-ok"), "the help lists `tt edit`: {out}");
    assert!(rows.contains(&"slash-rc=0"), "{out}");
    // The same as the local `tt`.
    for row in [
        "mon-rc=2",
        "mon-usage",
        "view-rc=2",
        "view-usage",
        "monx-rc=2",
        "monx-typed",
        "foo-rc=2",
        "foo-usage",
    ] {
        assert!(rows.contains(&row), "{row}: {out}");
    }
    let _ = c.request(&Request::SessionClose { id });

    // A login shell as sshd starts it for a normal SSH shell (no launcher): no `tt`, the helper is there though.
    let plain = sh(
        &m,
        &key,
        "bash -lic 'echo where=$(command -v tt || echo none)' 2>/dev/null",
    );
    assert!(plain.contains("where=none"), "{plain}");
    assert!(sh(&m, &key, "ls \"$HOME/.tangram/bin\"").contains("tt"));
    // The user's files are unchanged; the helper's own start file lives in ~/.tangram/shell.
    assert_eq!(
        sh(
            &m,
            &key,
            "cat \"$HOME/.profile\" \"$HOME/.bashrc\" | md5sum | cmp - \"$HOME/sum\" && echo same"
        )
        .trim(),
        "same"
    );
    assert!(sh(&m, &key, "cat \"$HOME/.tangram/shell/bashrc\"").contains(". \"$HOME/.bashrc\""));
}
