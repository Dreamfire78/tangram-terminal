//! Against the OpenSSH test server in WSL (user `tangramtest`): an incompatible helper update while durable
//! sessions run (two real helpers of session generations 1 and 2), and the typing latency in a durable shell while
//! a large file is read (own session link vs. the main helper connection).
//!
//! Everything runs with its own `HOME` under `/tmp` (every command is prefixed with `env HOME=…`), so the helper,
//! the daemons, their sockets and locks never touch the test user's real `~/.tangram` (other tests use it).
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1 -Target x86_64-unknown-linux-musl
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1 -HelperB
//!   (helper B: the same build with `--features test-next-session-generation`; TANGRAM_HELPER_B overrides
//!   its path)
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-remote --test wsl_generations -- --ignored --test-threads=1 --nocapture
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tangram_proto::session::{AttachSession, CreateSession, DEFAULT_RING};
use tangram_proto::{Connection, Item, Reply, Request, StreamHandle, StreamMsg};
use tangram_remote::exec::{self, Channel, Exec, SshExec};
use tangram_remote::script::{self, HelperDir};
use tangram_remote::{
    Catalog, HelperBinary, HelperEvent, HelperPolicy, HelperState, Helpers, InstallPolicy,
    NoticeKind, Options, SessionLinks, UpdatePolicy, sha256_hex,
};
use tangram_ssh::{
    AuthMethod, ConnState, ConnectionKey, HostParams, IdentityAgent, PromptPolicy, SshManager,
    StrictHostKeyChecking,
};

fn test_dir() -> PathBuf {
    std::env::var_os("TANGRAM_SSHD_TEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("tangram-sshd-test"))
}

fn params() -> HostParams {
    let port: u16 = std::fs::read_to_string(test_dir().join("port.txt"))
        .expect("run scripts\\test-sshd-wsl.ps1 -Action Start")
        .trim()
        .parse()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("tangram-gen-wsl-{}", std::process::id()));
    common::sweep_stale_dirs("tangram-gen-wsl-");
    std::fs::create_dir_all(&dir).unwrap();
    let mut known = String::new();
    for t in ["ed25519", "ecdsa", "rsa"] {
        let pubkey = std::fs::read_to_string(test_dir().join(format!("host_{t}.pub"))).unwrap();
        let mut parts = pubkey.split_whitespace();
        let (kind, b64) = (parts.next().unwrap(), parts.next().unwrap());
        known.push_str(&format!("[127.0.0.1]:{port} {kind} {b64}\n"));
    }
    std::fs::write(dir.join("known_hosts"), known).unwrap();
    let mut p = HostParams::new("127.0.0.1");
    p.alias = "wsl-sshd".into();
    p.user = "tangramtest".into();
    p.port = port;
    p.identity_files = vec![test_dir().join("id_ed25519")];
    p.default_identity_dir = Some(dir.join("no-default-keys"));
    p.identity_agent = IdentityAgent::None;
    p.user_known_hosts_files = vec![dir.join("known_hosts")];
    p.global_known_hosts_files = Vec::new();
    p.strict_host_key_checking = StrictHostKeyChecking::Ask;
    p.preferred_auth = vec![AuthMethod::PublicKey];
    p.connect_timeout = Duration::from_secs(10);
    p
}

/// Runs every command with `HOME` set to a folder of this test.
struct HomeExec {
    inner: SshExec,
    home: String,
}

impl Exec for HomeExec {
    fn exec(&self, key: &ConnectionKey, command: &str) -> Arc<dyn Channel> {
        self.inner
            .exec(key, &format!("env HOME={} {command}", self.home))
    }
}

fn wait_connected(m: &SshManager, key: &ConnectionKey) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while m.state(key) != Some(ConnState::Connected) {
        assert!(Instant::now() < deadline, "{:?}", m.state(key));
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn sh(m: &Arc<SshManager>, key: &ConnectionKey, line: &str) -> (Option<u32>, String) {
    let ch = SshExec(Arc::clone(m)).exec(key, line);
    let out = exec::run(&ch, None, Duration::from_secs(60)).unwrap();
    (
        out.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

fn settle(h: &Helpers, key: &ConnectionKey) -> HelperState {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let s = h.state(key);
        if !s.is_busy() || Instant::now() > deadline {
            return s;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn wait_for(what: &str, f: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Kills every process whose binary lies under our home or whose environment has our `HOME`, then removes it.
struct Cleanup {
    m: Arc<SshManager>,
    params: HostParams,
    home: String,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let key = self.m.connect(&self.params, PromptPolicy::NoPrompts);
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.m.state(&key) != Some(ConnState::Connected) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let home = &self.home;
        let _ = sh(
            &self.m,
            &key,
            &format!(
                "for p in /proc/[0-9]*; do if tr \"\\0\" \"\\n\" < $p/environ 2>/dev/null | grep -qx \"HOME={home}\"; \
                 then kill -9 ${{p#/proc/}} 2>/dev/null; fi; done; sleep 0.2; rm -rf \"{home}\"; true"
            ),
        );
    }
}

/// Helper B: `TANGRAM_HELPER_B`, else what `scripts\build-helper.ps1 -HelperB` built.
fn helper_b() -> &'static [u8] {
    let path = std::env::var_os("TANGRAM_HELPER_B")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/helper-b/x86_64-unknown-linux-musl/tangram-helper")
        });
    let bytes = std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "helper B ({}): {e}; run scripts\\build-helper.ps1 -HelperB (or set TANGRAM_HELPER_B)",
            path.display()
        )
    });
    Box::leak(bytes.into_boxed_slice())
}

fn sid(n: u8) -> String {
    format!("{n:x}").repeat(32)
}

fn create(c: &Connection, n: u8) {
    match c
        .request(&Request::SessionCreate(CreateSession {
            id: sid(n),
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
}

fn attach(c: &Connection, n: u8) -> (StreamHandle, mpsc::Receiver<StreamMsg>) {
    c.stream_channel(&Request::SessionAttach(AttachSession {
        id: sid(n),
        from: None,
        cols: 100,
        rows: 30,
        window: 8,
        orphan_timeout_s: Some(600),
    }))
    .unwrap()
}

fn input(c: &Connection, n: u8, text: &str) {
    c.request(&Request::SessionInput {
        id: sid(n),
        bytes: text.as_bytes().to_vec(),
    })
    .unwrap();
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
            Ok(StreamMsg::Item(_)) => {}
            Ok(other) => panic!("unexpected {other:?}"),
            Err(_) => panic!("no {want:?} in {:?}", String::from_utf8_lossy(&got)),
        }
    }
    String::from_utf8_lossy(&got).into_owned()
}

fn status(c: &Connection) -> Option<tangram_proto::session::DaemonStatus> {
    match c.request(&Request::SessionStatus).unwrap() {
        Reply::SessionStatus(s) => s,
        r => panic!("{r:?}"),
    }
}

fn auto() -> HelperPolicy {
    HelperPolicy {
        install: InstallPolicy::Allowed,
        update: UpdatePolicy::Auto,
    }
}

fn installed_sha(m: &Arc<SshManager>, key: &ConnectionKey, home: &str) -> String {
    let (_, out) = sh(
        m,
        key,
        &format!("sha256sum {home}/.tangram/bin/tangram-helper | cut -d \" \" -f 1"),
    );
    out.trim().to_owned()
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start, scripts/build-helper.ps1 and its -HelperB run"]
fn incompatible_update_waits_for_running_sessions() {
    let a = Catalog::embedded();
    let bin_a = a
        .for_arch("x86_64")
        .expect("no x86_64 helper embedded: run scripts\\build-helper.ps1 first");
    let bytes_b = helper_b();
    let b: &'static Catalog = Box::leak(Box::new(Catalog::new(vec![
        HelperBinary::new("x86_64", bytes_b).with_session_generation(3),
    ])));
    assert_ne!(bin_a.sha256(), sha256_hex(bytes_b), "two different helpers");

    let p = params();
    let m = Arc::new(SshManager::new(Arc::new(|| {})).unwrap());
    let key = m.connect(&p, PromptPolicy::NoPrompts);
    wait_connected(&m, &key);
    let home = format!("/tmp/tangram-gen-home-{}", std::process::id());
    let _clean = Cleanup {
        m: Arc::clone(&m),
        params: p.clone(),
        home: home.clone(),
    };
    sh(&m, &key, &format!("mkdir -m 700 {home}"));
    let exec = || -> Arc<dyn Exec> {
        Arc::new(HomeExec {
            inner: SshExec(Arc::clone(&m)),
            home: home.clone(),
        })
    };

    // 1. Helper A (generation 2): installed, a durable session with some output.
    let ha = Helpers::with(
        exec(),
        Arc::new(|| {}),
        a,
        HelperDir::default(),
        Options::default(),
    );
    ha.connected(&key, auto());
    assert_eq!(settle(&ha, &key), HelperState::Idle);
    let links = SessionLinks::new(ha.clone());
    let c = links.connection(&key, Duration::from_secs(30)).unwrap();
    create(&c, 1);
    let (h, rx) = attach(&c, 1);
    input(&c, 1, "echo before-update-$((6*7))\r");
    read_until(&h, &rx, "before-update-42");
    let st = status(&c).expect("the daemon runs");
    assert_eq!((st.sessions, st.version), (1, 2));
    let daemon_a = st.pid;
    eprintln!("daemon of generation 2: pid {daemon_a}");
    drop(h);
    let (_, sockets) = sh(&m, &key, &format!("ls {home}/.tangram/run/*/"));
    eprintln!("run folder: {}", sockets.replace('\n', " "));
    assert!(sockets.contains("sessions-v2.sock") && sockets.contains("daemon-v2.lock"));

    // 2. The program with helper B connects: the update waits, helper A stays, the session is still reachable.
    let hb = Helpers::with(
        exec(),
        Arc::new(|| {}),
        b,
        HelperDir::default(),
        Options::default(),
    );
    let t0 = Instant::now();
    hb.connected(&key, auto());
    assert_eq!(settle(&hb, &key), HelperState::Idle);
    eprintln!("probe with deferral: {:?}", t0.elapsed());
    let notices: Vec<NoticeKind> = hb
        .drain_events()
        .into_iter()
        .filter_map(|e| match e {
            HelperEvent::Notice {
                kind: kind @ NoticeKind::Deferred { .. },
                error: false,
                ..
            } => Some(kind),
            _ => None,
        })
        .collect();
    assert!(!notices.is_empty(), "{notices:?}");
    assert_eq!(
        installed_sha(&m, &key, &home),
        bin_a.sha256(),
        "helper A stays"
    );
    let links_b = SessionLinks::new(hb.clone());
    let c2 = links_b.connection(&key, Duration::from_secs(30)).unwrap();
    let (h, rx) = attach(&c2, 1);
    read_until(&h, &rx, "before-update-42");
    input(&c2, 1, "echo still-there-$((7*8))\r");
    read_until(&h, &rx, "still-there-56");
    drop(h);

    // 3. The install script itself refuses while the daemon of generation 2 listens (nothing changes).
    let cmd = script::install_command_for(
        &HelperDir::default(),
        &sha256_hex(bytes_b),
        bytes_b.len() as u64,
        0x85,
        3,
    );
    let ch = exec().exec(&key, &cmd);
    let out = exec::run(&ch, Some(bytes_b.to_vec()), Duration::from_secs(60)).unwrap();
    assert_eq!(
        script::parse_install(&out),
        Err(script::InstallError::Deferred {
            generation: Some(2)
        }),
        "{out:?}"
    );
    assert_eq!(installed_sha(&m, &key, &home), bin_a.sha256());

    // 4. Helper B started by hand next to it: its own daemon (generation 3, own socket and lock) runs beside
    //    the old one.
    let bdir = format!("{home}/b");
    sh(&m, &key, &format!("mkdir -m 700 {bdir} {bdir}/bin"));
    let ch = exec().exec(
        &key,
        &format!("cat > {bdir}/bin/tangram-helper && chmod 700 {bdir}/bin/tangram-helper"),
    );
    exec::run(&ch, Some(bytes_b.to_vec()), Duration::from_secs(60)).unwrap();
    let ch = exec().exec(
        &key,
        &script::start_sessions_command(&HelperDir::absolute(&bdir).unwrap()),
    );
    let (r, w) = ch.take_io().unwrap();
    let cb = Connection::connect_with(
        r,
        w,
        tangram_proto::ClientOptions::default(),
        &tangram_remote::exec::ChannelCtl(Arc::clone(&ch)),
    )
    .unwrap();
    assert_eq!(status(&cb), None, "no daemon of generation 3 yet");
    create(&cb, 2);
    let st2 = status(&cb).unwrap();
    assert_eq!((st2.sessions, st2.version), (1, 3));
    assert_ne!(st2.pid, daemon_a);
    let (_, sockets) = sh(&m, &key, &format!("ls {home}/.tangram/run/*/"));
    eprintln!("run folder with both: {}", sockets.replace('\n', " "));
    assert!(sockets.contains("sessions-v3.sock") && sockets.contains("daemon-v3.lock"));
    assert_eq!(status(&c2).unwrap().pid, daemon_a, "the old one serves on");
    cb.request(&Request::SessionClose { id: sid(2) }).unwrap();
    ch.close();

    // 5. The old sessions end: once their daemon is gone, the next connect updates to helper B.
    c2.request(&Request::SessionClose { id: sid(1) }).unwrap();
    links_b.disconnected(&key);
    links.disconnected(&key);
    // The daemons end 60 s after their last session; here they are stopped right away.
    sh(&m, &key, &format!("kill {daemon_a} {}", st2.pid));
    wait_for("daemons gone", || {
        let (_, out) = sh(
            &m,
            &key,
            &format!("kill -0 {daemon_a} 2>/dev/null && echo alive"),
        );
        !out.contains("alive")
    });
    let t0 = Instant::now();
    hb.connected(&key, auto());
    assert_eq!(settle(&hb, &key), HelperState::Idle);
    eprintln!("probe + update to helper B: {:?}", t0.elapsed());
    assert_eq!(
        installed_sha(&m, &key, &home),
        sha256_hex(bytes_b),
        "updated now"
    );
    let links_b = SessionLinks::new(hb.clone());
    let c3 = links_b.connection(&key, Duration::from_secs(30)).unwrap();
    create(&c3, 3);
    assert_eq!(status(&c3).unwrap().version, 3);
    c3.request(&Request::SessionClose { id: sid(3) }).unwrap();
}

/// Input-to-echo latency in a durable shell: idle, while the views read a 50 MB file over the main helper, and
/// with the session on that same helper connection (what the own session link avoids).
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn typing_latency_during_a_large_read() {
    let catalog = Catalog::embedded();
    assert!(
        catalog.for_arch("x86_64").is_some(),
        "run scripts\\build-helper.ps1 first"
    );
    let p = params();
    let m = Arc::new(SshManager::new(Arc::new(|| {})).unwrap());
    let key = m.connect(&p, PromptPolicy::NoPrompts);
    wait_connected(&m, &key);
    let home = format!("/tmp/tangram-gen-lat-{}", std::process::id());
    let _clean = Cleanup {
        m: Arc::clone(&m),
        params: p.clone(),
        home: home.clone(),
    };
    sh(
        &m,
        &key,
        &format!("mkdir -m 700 {home} && head -c 52428800 /dev/urandom > {home}/big.bin"),
    );
    let h = Helpers::with(
        Arc::new(HomeExec {
            inner: SshExec(Arc::clone(&m)),
            home: home.clone(),
        }),
        Arc::new(|| {}),
        catalog,
        HelperDir::default(),
        Options::default(),
    );
    h.connected(&key, auto());
    assert_eq!(settle(&h, &key), HelperState::Idle);
    let links = SessionLinks::new(h.clone());
    let own = links.connection(&key, Duration::from_secs(30)).unwrap();
    let main = h.connection(&key, Duration::from_secs(30)).unwrap();
    let fs = h.file_system(&key);
    create(&own, 1);

    // A second SSH connection (own manager) for the same reads: shows whether the delay sits in the one SSH
    // transport rather than in the helper connection.
    let m2 = Arc::new(SshManager::new(Arc::new(|| {})).unwrap());
    let key2 = m2.connect(&p, PromptPolicy::NoPrompts);
    wait_connected(&m2, &key2);
    let h2 = Helpers::with(
        Arc::new(HomeExec {
            inner: SshExec(Arc::clone(&m2)),
            home: home.clone(),
        }),
        Arc::new(|| {}),
        catalog,
        HelperDir::default(),
        Options::default(),
    );
    h2.connected(&key2, auto());
    assert_eq!(settle(&h2, &key2), HelperState::Idle);
    let fs2 = h2.file_system(&key2);

    let measure = |c: &Connection, label: &str, load: Option<&Arc<dyn tangram_fs::FileSystem>>| {
        let (hd, rx) = attach(c, 1);
        // `cat` in cooked mode: the terminal driver echoes each key at once.
        input(c, 1, "stty echo; cat\r");
        std::thread::sleep(Duration::from_millis(300));
        while let Ok(m) = rx.try_recv() {
            if matches!(m, StreamMsg::Item(Item::SessionOutput { .. })) {
                hd.credit(1);
            }
        }
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reads = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let loader = load.map(|fs| {
            let (fs, stop, reads, path) = (
                Arc::clone(fs),
                Arc::clone(&stop),
                Arc::clone(&reads),
                format!("{home}/big.bin"),
            );
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                    let b = fs.read_bytes(&path, 64 << 20).unwrap();
                    reads.fetch_add(b.len() as u64, std::sync::atomic::Ordering::SeqCst);
                }
            })
        });
        if load.is_some() {
            std::thread::sleep(Duration::from_millis(500));
        }
        let mut lat = Vec::new();
        let t_all = Instant::now();
        for i in 0..40u8 {
            let ch = char::from(b'a' + (i % 26));
            let t0 = Instant::now();
            input(c, 1, &ch.to_string());
            read_until(&hd, &rx, &ch.to_string());
            lat.push(t0.elapsed());
            std::thread::sleep(Duration::from_millis(50));
        }
        let secs = t_all.elapsed().as_secs_f64();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(l) = loader {
            l.join().unwrap();
        }
        input(c, 1, "\u{3}");
        drop(hd);
        lat.sort();
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let mb = reads.load(std::sync::atomic::Ordering::SeqCst) as f64 / 1e6;
        eprintln!(
            "LATENCY {label}: median {:.1} ms, p90 {:.1} ms, max {:.1} ms (n={}); read {mb:.0} MB in {secs:.1} s",
            ms(lat[lat.len() / 2]),
            ms(lat[lat.len() * 9 / 10]),
            ms(lat[lat.len() - 1]),
            lat.len()
        );
    };
    measure(&own, "idle, own session link", None);
    measure(
        &own,
        "50 MB reads on the main helper, session on its own link",
        Some(&fs),
    );
    measure(
        &main,
        "50 MB reads on the main helper, session on the same helper",
        Some(&fs),
    );
    measure(
        &own,
        "50 MB reads over a second SSH connection, session on its own link",
        Some(&fs2),
    );
    m2.disconnect(&key2);
    own.request(&Request::SessionClose { id: sid(1) }).unwrap();
    if let Some(s) = status(&own) {
        sh(&m, &key, &format!("kill {}", s.pid));
    }
}

/// The daemon carries the helper's name (not "exe"), and it ends by itself once its socket is gone and it holds no
/// sessions. With sessions it binds its name again, so a request after the
/// deletion reaches it although the session helper let go of its daemon link (earlier the request
/// found no socket and started a new, empty daemon).
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn daemon_name_and_lost_socket() {
    let catalog = Catalog::embedded();
    assert!(
        catalog.for_arch("x86_64").is_some(),
        "run scripts/build-helper.ps1 first"
    );
    let p = params();
    let m = Arc::new(SshManager::new(Arc::new(|| {})).unwrap());
    let key = m.connect(&p, PromptPolicy::NoPrompts);
    wait_connected(&m, &key);
    let home = format!("/tmp/tangram-gen-sock-{}", std::process::id());
    let _clean = Cleanup {
        m: Arc::clone(&m),
        params: p.clone(),
        home: home.clone(),
    };
    sh(&m, &key, &format!("mkdir -m 700 {home}"));
    let h = Helpers::with(
        Arc::new(HomeExec {
            inner: SshExec(Arc::clone(&m)),
            home: home.clone(),
        }),
        Arc::new(|| {}),
        catalog,
        HelperDir::default(),
        Options::default(),
    );
    h.connected(&key, auto());
    assert_eq!(settle(&h, &key), HelperState::Idle);
    let links = SessionLinks::new(h.clone());
    let c = links.connection(&key, Duration::from_secs(30)).unwrap();
    create(&c, 1);
    let pid = status(&c).unwrap().pid;
    let (_, comm) = sh(&m, &key, &format!("cat /proc/{pid}/comm"));
    assert_eq!(comm.trim(), "tangram-helper");
    let alive = |m: &Arc<SshManager>| {
        sh(m, &key, &format!("kill -0 {pid} 2>/dev/null && echo alive"))
            .1
            .contains("alive")
    };
    let sock = format!("{home}/.tangram/run/*/sessions-v2.sock");
    // The socket folder (socket and lock) is deleted while the session is not attached (the helper lets go
    // of its daemon link then). The daemon keeps its session and binds its name again within a tick, so
    // the next request reaches the same daemon and finds the session (before, it started a new, empty daemon).
    sh(&m, &key, &format!("rm -rf {home}/.tangram/run"));
    std::thread::sleep(Duration::from_millis(2500));
    assert!(alive(&m), "keeps its session");
    let (rc, _) = sh(&m, &key, &format!("test -S {sock}"));
    assert_eq!(rc, Some(0), "socket bound again");
    let st = status(&c).expect("the daemon is reachable again");
    assert_eq!(
        (st.pid, st.sessions),
        (pid, 1),
        "the same daemon, the session"
    );
    let (attached, _rx) = attach(&c, 1);
    assert_eq!(status(&c).unwrap().pid, pid, "the same daemon");
    // Only the socket file deleted while attached: bound again as well.
    sh(&m, &key, &format!("rm -f {sock}"));
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(sh(&m, &key, &format!("test -S {sock}")).0, Some(0));
    // Without sessions and without its name it ends at once (not after the 60 s of the idle end).
    c.request(&Request::SessionClose { id: sid(1) }).unwrap();
    drop(attached);
    sh(&m, &key, &format!("rm -rf {home}/.tangram/run"));
    let t0 = Instant::now();
    wait_for("the daemon ends", || !alive(&m));
    eprintln!("daemon without socket ended after {:?}", t0.elapsed());
}
