//! Removing the helper leaves nothing of this program on the target, against the OpenSSH test server in WSL: no
//! session daemon that nobody knew of (it would make `~/.tangram/run` again), none of a deleted file or another
//! generation, no helper as another user, no folders under `/tmp`; and nothing of others is touched.
//!
//! The helper lives in `$HOME/.tangram` of an own `HOME` under `/tmp` for each run. The folders of starts as another
//! user are per account, not per `HOME`: these tests use the account `tangramtty`, which other tests hardly use.
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1 -HelperB
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-remote --test wsl_remove -- --ignored --test-threads=1 --nocapture
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Stop
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{HomeExec, settle, sh, wait_for};

use std::sync::Arc;
use std::time::Duration;

use tangram_proto::session::{CreateSession, DEFAULT_RING};
use tangram_proto::{Reply, Request};
use tangram_remote::exec::{self, Exec};
use tangram_remote::script::{self, HelperDir};
use tangram_remote::{
    Catalog, HelperBinary, HelperKey, HelperPolicy, HelperState, Helpers, InstallPolicy,
    ManageError, Options, RemoveKind, RunAs, RunAsState, SessionLinks, UpdatePolicy, Via,
};
use tangram_secrets::{MemoryStore, SecretStore};
use tangram_ssh::{ConnectionKey, SshManager};

const WAIT: Duration = Duration::from_secs(30);
/// Account of the removals, and one whose things must stay.
const USER: &str = "tangramtty";
const OTHER: &str = "tangramlimit";

/// A login with an own `HOME` and the helper installed there; cleans up after itself.
struct Target {
    m: Arc<SshManager>,
    key: ConnectionKey,
    home: String,
    dir: String,
    helpers: Helpers,
    links: SessionLinks,
}

impl Target {
    fn new(user: &str, name: &str) -> Target {
        let (m, key) = common::connect_with(&common::params_for("tangram-remove-wsl-", user));
        let home = format!("/tmp/tangram-remove-{}-{name}", std::process::id());
        let dir = format!("{home}/.tangram");
        sh(&m, &key, &format!("mkdir -p -m 700 \"{home}\""));
        let helpers = Helpers::with(
            Arc::new(HomeExec::new(&m, home.clone())),
            Arc::new(|| {}),
            Catalog::embedded(),
            HelperDir::absolute(&dir).unwrap(),
            Options::default(),
        );
        let links = SessionLinks::new(helpers.clone());
        let t = Target {
            m,
            key,
            home,
            dir,
            helpers,
            links,
        };
        t.connect();
        assert_eq!(settle(&t.helpers, &t.key), HelperState::Idle);
        t
    }

    fn connect(&self) {
        self.helpers.connected(
            &self.key,
            HelperPolicy {
                install: InstallPolicy::Allowed,
                update: UpdatePolicy::Auto,
            },
        );
    }

    fn sh(&self, line: &str) -> String {
        sh(&self.m, &self.key, line)
    }

    /// A running login shell and an ended session nobody read; then this program lets go of the target.
    fn leave_sessions(&self) {
        let c = self.links.connection(&self.key, WAIT).unwrap();
        for (id, command) in [
            ("a", None),
            (
                "b",
                Some(vec!["/bin/sh".into(), "-c".into(), "exit 3".into()]),
            ),
        ] {
            let r = c.request(&Request::SessionCreate(CreateSession {
                id: id.repeat(32),
                command,
                cwd: None,
                env: vec![("TERM".into(), "xterm-256color".into())],
                cols: 100,
                rows: 30,
                ring_limit: DEFAULT_RING,
                orphan_timeout_s: None,
            }));
            assert!(matches!(r, Ok(Reply::Pid(_))), "{r:?}");
        }
        drop(c);
        self.links.disconnected(&self.key);
        self.helpers.disconnected(&self.key);
        wait_for("only the daemon runs", || self.processes().len() == 1);
    }

    /// PIDs that run this target's helper (also a deleted file).
    fn processes(&self) -> Vec<String> {
        self.processes_at(&self.dir)
    }

    fn processes_at(&self, dir: &str) -> Vec<String> {
        self.sh(&format!(
            "for p in /proc/[0-9]*; do case \"$(readlink $p/exe 2>/dev/null)\" in \"{}/bin/tangram-helper\"*) \
             echo ${{p#/proc/}};; esac; done",
            dir
        ))
        .split_whitespace()
        .map(str::to_owned)
        .collect()
    }

    /// Runs the removal script without knowing any process.
    fn remove(&self) -> Result<(), tangram_remote::RemoveError> {
        let dir = HelperDir::absolute(&self.dir).unwrap();
        let ch = HomeExec::new(&self.m, self.home.clone())
            .exec(&self.key, &script::remove_command(&dir, &[]));
        let out = exec::run(&ch, None, Duration::from_secs(60)).unwrap();
        script::parse_remove(&out, "wsl", &self.dir).map(drop)
    }

    fn exists(&self, path: &str) -> bool {
        self.sh(&format!("test -e \"{path}\" && echo yes")).trim() == "yes"
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        let (home, dir) = (&self.home, &self.dir);
        let _ = common::sh_code(
            &self.m,
            &self.key,
            &format!(
                "for p in /proc/[0-9]*; do case \"$(readlink $p/exe 2>/dev/null)\" in \"{dir}/bin/tangram-helper\"*|\"{home}/\"*) \
                 kill -9 ${{p#/proc/}};; esac; done; rm -rf \"{home}\" /tmp/tangram-runas.*{}; true",
                std::process::id()
            ),
            20,
        );
    }
}

/// A daemon with sessions that the program does not know of ends with the removal, and its folder does not come
/// back. A program of the same name elsewhere and another account's daemon and folder stay.
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn an_unknown_daemon_does_not_survive() {
    let _one = common::serial();
    let other = Target::new(OTHER, "other");
    other.leave_sessions();
    let foreign = format!("/tmp/tangram-runas.rm{}", std::process::id());
    other.sh(&format!("mkdir {foreign}"));

    let t = Target::new(USER, "orphan");
    t.leave_sessions();
    let namesake = format!("{}/x/bin/tangram-helper", t.home);
    t.sh(&format!(
        "mkdir -p {0}/x/bin && cp /bin/sleep {namesake} && (setsid {namesake} 300 >/dev/null 2>&1 </dev/null &)",
        t.home
    ));
    let own = format!("/tmp/tangram-runas.my{}", std::process::id());
    t.sh(&format!("mkdir {own}"));

    t.remove().unwrap();
    assert_eq!(t.processes(), Vec::<String>::new());
    assert!(!t.exists(&t.dir) && !t.exists(&own));
    // The daemon would look at its socket again and end only a minute after its last session.
    std::thread::sleep(Duration::from_secs(70));
    assert_eq!(t.processes(), Vec::<String>::new());
    assert!(!t.exists(&t.dir), "the folder came back");

    let left = t.sh(&format!("pgrep -f '^{namesake} 300'"));
    assert_eq!(left.split_whitespace().count(), 1, "the namesake was ended");
    assert_eq!(other.processes().len(), 1, "another account's daemon");
    assert!(other.exists(&foreign) && other.exists(&other.dir));
}

/// The state an earlier removal left: the daemon runs from a deleted file.
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn a_daemon_of_a_deleted_file_ends_too() {
    let _one = common::serial();
    let t = Target::new(USER, "deleted");
    t.leave_sessions();
    t.sh(&format!("rm -rf {}", t.dir));
    wait_for("the daemon binds its socket again", || {
        t.exists(&format!("{}/run", t.dir))
    });
    t.remove().unwrap();
    assert_eq!(t.processes(), Vec::<String>::new());
    assert!(!t.exists(&t.dir));
}

/// A daemon of another generation with a running shell: the helper cannot list its sessions, so the removal
/// "without sessions" refuses and the question for it says "not known"; the agreed removal ends it.
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start, scripts/build-helper.ps1 and its -HelperB run"]
fn a_daemon_of_another_generation_is_asked_about_and_ended() {
    let _one = common::serial();
    let path = std::env::var_os("TANGRAM_HELPER_B").map_or_else(
        || {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/helper-b/x86_64-unknown-linux-musl/tangram-helper")
        },
        std::path::PathBuf::from,
    );
    let bytes: &'static [u8] = Box::leak(
        std::fs::read(path)
            .expect("run scripts\\build-helper.ps1 -HelperB")
            .into_boxed_slice(),
    );
    let t = Target::new(USER, "gen");
    t.leave_sessions();

    // Another program put helper B in place while the daemon of helper A runs.
    let bin = format!("{}/bin/tangram-helper", t.dir);
    let ch = HomeExec::new(&t.m, t.home.clone()).exec(
        &t.key,
        &format!("sh -c 'cat > {bin}.b && chmod 700 {bin}.b && mv {bin}.b {bin}'"),
    );
    let out = exec::run(&ch, Some(bytes.to_vec()), Duration::from_secs(60)).unwrap();
    assert_eq!(out.code(), Some(0), "{out:?}");
    let b: &'static Catalog = Box::leak(Box::new(Catalog::new(vec![
        HelperBinary::new("x86_64", bytes).with_session_generation(3),
    ])));
    let hb = Helpers::with(
        Arc::new(HomeExec::new(&t.m, t.home.clone())),
        Arc::new(|| {}),
        b,
        HelperDir::absolute(&t.dir).unwrap(),
        Options::default(),
    );
    hb.connected(
        &t.key,
        HelperPolicy {
            install: InstallPolicy::Allowed,
            update: UpdatePolicy::Ask,
        },
    );
    assert_eq!(settle(&hb, &t.key), HelperState::Idle);
    assert_eq!(hb.list_sessions(&t.key, WAIT).unwrap().len(), 0);
    assert_eq!(
        hb.list_sessions_for_removal(&t.key, WAIT),
        Err(ManageError::OtherDaemon)
    );
    let e = hb.remove_helper_when_idle(&t.key, WAIT).unwrap_err();
    assert_eq!(e.kind, RemoveKind::SessionsUnknown);
    assert!(t.exists(&t.dir) && t.processes().len() == 2);

    hb.remove_helper(&t.key).unwrap();
    assert_eq!(t.processes(), Vec::<String>::new());
    assert!(!t.exists(&t.dir));
    assert_eq!(
        hb.state(&t.key),
        HelperState::NeedsInstall { update: false }
    );
}

/// Helpers as another user, held by another program: they end and their folder goes.
fn helpers_as_another_user_end(user: &str, target: &str, via: Via) {
    let _one = common::serial();
    let t = Target::new(user, "runas");
    let folders = || {
        t.sh("find /tmp /var/tmp /dev/shm -maxdepth 1 -user \"$(id -u)\" -name tangram-runas.\\* 2>/dev/null")
    };
    assert_eq!(folders().trim(), "", "{user} is used by someone else");
    let store: Arc<dyn SecretStore> = Arc::new(MemoryStore::new());
    t.helpers.set_secret_store(Some(store));
    let k = HelperKey::as_user(t.key.clone(), RunAs::new(target, via));
    let state = || {
        wait_for("the helper as another user settles", || {
            !t.helpers.run_as_state(&k).is_busy()
        });
        t.helpers.run_as_state(&k)
    };
    t.helpers.ensure_key(&k);
    if state() == RunAsState::NeedsPassword {
        let owner = if via == Via::Su { target } else { user };
        t.helpers
            .submit_password(&k, common::secret(owner), false)
            .unwrap();
    }
    assert!(state().is_ready(), "{:?}", state());
    let folder = folders().trim().to_owned();
    assert!(folder.starts_with("/tmp/tangram-runas."), "{folder}");
    let running = || t.sh(&format!("pgrep -u {target} -f '^{folder}/tangram-helper'"));
    assert_eq!(running().split_whitespace().count(), 1);

    // As another program would: it does not know the processes and holds no channel of them.
    t.remove().unwrap();
    assert_eq!(running().trim(), "");
    assert_eq!(folders().trim(), "");
    assert_eq!(t.processes(), Vec::<String>::new());
    assert!(!t.exists(&t.dir));
    t.helpers.disconnected(&t.key);
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn helpers_over_su_end() {
    helpers_as_another_user_end(USER, "tangramtarget", Via::Su);
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn helpers_over_sudo_end() {
    helpers_as_another_user_end("tangramnopw", "root", Via::Sudo);
}

/// Root sees the processes of everybody: one of another account that runs the very same path stays.
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn root_ends_only_its_own_processes() {
    let _one = common::serial();
    let t = Target::new("tangramnopw", "root");
    t.leave_sessions();
    let dir = HelperDir::absolute(&t.dir).unwrap();
    let ch = common::HomeExec::new(&t.m, t.home.clone()).exec(&t.key, "sudo -n sh -s");
    let script = script::other_daemons_command(&dir, None);
    let out = exec::run(&ch, Some(script.into_bytes()), Duration::from_secs(60)).unwrap();
    assert_eq!(script::parse_other_daemons(&out), Some(Vec::new()));
    let ch = common::HomeExec::new(&t.m, t.home.clone()).exec(&t.key, "sudo -n sh -s");
    let script = script::remove_command(&dir, &[]);
    let out = exec::run(&ch, Some(script.into_bytes()), Duration::from_secs(60)).unwrap();
    let e = script::parse_remove(&out, "wsl", &t.dir).unwrap_err();
    assert!(matches!(e.kind, RemoveKind::NotOwn { .. }), "{e:?}");
    // The folder is gone (so nothing refuses), the daemon of the other account makes a new one.
    t.sh(&format!("mv {0}/.tangram {0}/away", t.home));
    let pid = t.processes_at(&format!("{}/away", t.home));
    assert_eq!(pid.len(), 1);
    let away = HelperDir::absolute(&format!("{}/away", t.home)).unwrap();
    let only = script::remove_command(&away, &[pid[0].parse().unwrap()]).replacen(
        "mydir \"$d\" || exit 42",
        ":",
        1,
    );
    let ch = common::HomeExec::new(&t.m, t.home.clone()).exec(&t.key, "sudo -n sh -s");
    let out = exec::run(&ch, Some(only.into_bytes()), Duration::from_secs(60)).unwrap();
    // The folder belongs to the account, so it stays as well.
    let e = script::parse_remove(&out, "wsl", &t.dir).unwrap_err();
    assert!(matches!(e.kind, RemoveKind::Left { .. }), "{e:?}");
    assert_eq!(t.processes_at(&format!("{}/away", t.home)), pid);
}

/// What cannot be ended is named, and then nothing is deleted.
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn a_process_that_stays_is_named() {
    let _one = common::serial();
    let t = Target::new("tangramnopw", "stays");
    let folder = format!("/tmp/tangram-runas.stay{}", std::process::id());
    // Another user's process that looks like a helper from our folder and that nothing of ours holds.
    t.sh(&format!(
        "mkdir {folder}; cd /; (setsid sudo -n -u tangramtarget bash -c \"exec -a {folder}/tangram-helper sleep 40\" \
         >/dev/null 2>&1 </dev/null &)"
    ));
    let find = format!("pgrep -u tangramtarget -f '^{folder}/tangram-helper'");
    wait_for("it runs", || !t.sh(&find).trim().is_empty());
    let pid: u32 = t.sh(&find).trim().parse().unwrap();
    let e = t.remove().unwrap_err();
    assert_eq!(e.kind, RemoveKind::Processes { pids: vec![pid] });
    assert!(t.exists(&t.dir) && t.exists(&folder));
    t.sh(&format!("sudo -n -u tangramtarget kill {pid}"));
    t.remove().unwrap();
    assert!(!t.exists(&t.dir) && !t.exists(&folder));
}
