//! Exec channels (and the helper handshake over them) against a real OpenSSH `sshd` in WSL, with plain Linux
//! commands as the other end.
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-ssh --test wsl_exec -- --ignored --test-threads=1
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Stop
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use common::{is_settled, manager, temp_dir, wait_state};
use russh::keys::PublicKey;
use tangram_proto::{ClientOptions, ConnectError, Connection, TransportControl, TransportExit};
use tangram_ssh::known_hosts;
use tangram_ssh::*;

fn test_dir() -> PathBuf {
    std::env::var_os("TANGRAM_SSHD_TEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("tangram-sshd-test"))
}

fn port() -> u16 {
    let p = std::fs::read_to_string(test_dir().join("port.txt"))
        .expect("test sshd not set up: run scripts\\test-sshd-wsl.ps1 -Action Start");
    p.trim().parse().unwrap()
}

fn trust_all(dir: &Path) {
    let lookup = known_hosts::lookup_name("127.0.0.1", port());
    for t in ["ed25519", "ecdsa", "rsa"] {
        let text = std::fs::read_to_string(test_dir().join(format!("host_{t}.pub"))).unwrap();
        let key = PublicKey::from_openssh(text.trim()).unwrap();
        known_hosts::append(&dir.join("known_hosts"), &lookup, &key, false).unwrap();
    }
}

/// A connected manager (key login, private known_hosts, no agent, no default keys).
fn connect(tag: &str) -> (SshManager, ConnectionKey) {
    let dir = temp_dir(tag);
    trust_all(&dir);
    let mut p = common::params(port(), &dir);
    p.alias = "wsl-sshd".into();
    p.user = "tangramtest".into();
    p.preferred_auth = vec![AuthMethod::PublicKey];
    p.identity_files = vec![test_dir().join("id_ed25519")];
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    (m, key)
}

/// Joins `t`, failing if it takes longer than `limit` (a hanging thread).
fn join_within<T: Send + 'static>(t: JoinHandle<T>, limit: Duration) -> T {
    let (tx, rx) = mpsc::channel();
    let waiter = std::thread::spawn(move || {
        let _ = tx.send(t.join());
    });
    let r = rx
        .recv_timeout(limit)
        .expect("thread did not end in time")
        .expect("thread panicked");
    waiter.join().unwrap();
    r
}

fn read_all(mut r: ExecReader) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut v = Vec::new();
        r.read_to_end(&mut v).unwrap();
        v
    })
}

/// The helper's transport control on an exec channel (what the M5 glue will do).
struct ExecCtl<'a>(&'a ExecHandle);

impl TransportControl for ExecCtl<'_> {
    fn shutdown(&self) {
        self.0.close();
    }
    fn exit(&self, wait: Duration) -> Option<TransportExit> {
        let code = match self.0.wait_exit(wait)? {
            ShellExit::Code(c) => Some(c),
            _ => None,
        };
        Some(TransportExit {
            code,
            stderr: self.0.stderr().text(),
        })
    }
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn cat_echoes_binary_data() {
    let (m, key) = connect("wsl-exec-cat");
    let ex = m.open_exec(&key, ExecOptions::new("cat"));
    let (r, mut w) = ex.take_io().unwrap();
    // 4 MiB with every byte value, in odd-sized writes.
    let data: Vec<u8> = (0..4 * 1024 * 1024u32)
        .map(|i| (i.wrapping_mul(7) % 256) as u8)
        .collect();
    let expect = data.clone();
    let writer = std::thread::spawn(move || {
        for chunk in data.chunks(100_003) {
            w.write_all(chunk).unwrap();
        }
        w.flush().unwrap();
        // Dropping the writer is end of input: `cat` ends.
    });
    let reader = read_all(r);
    join_within(writer, Duration::from_secs(60));
    let got = join_within(reader, Duration::from_secs(60));
    assert_eq!(got.len(), expect.len());
    assert!(got == expect, "data differs");
    assert_eq!(ex.exit(), Some(ShellExit::Code(0)));
    assert!(ex.stderr().bytes.is_empty());
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn stderr_and_exit_status_are_separate() {
    let (m, key) = connect("wsl-exec-err");
    let mut opts = ExecOptions::new("sh -c 'echo out; echo err >&2; echo \"$TANGRAM_X\"; exit 3'");
    opts.env = vec![("TANGRAM_X".into(), "env-ok".into())];
    let ex = m.open_exec(&key, opts);
    let (r, _w) = ex.take_io().unwrap();
    let out = join_within(read_all(r), Duration::from_secs(20));
    assert_eq!(String::from_utf8(out).unwrap(), "out\nenv-ok\n");
    // The status is set before stdout ends.
    assert_eq!(ex.exit(), Some(ShellExit::Code(3)));
    assert_eq!(ex.stderr().text(), "err\n");

    // stderr is bounded: only the last bytes are kept.
    let mut opts =
        ExecOptions::new("sh -c 'head -c 100000 /dev/zero | tr \"\\0\" a >&2; echo -n END >&2'");
    opts.stderr_limit = 1000;
    let ex = m.open_exec(&key, opts);
    assert_eq!(
        ex.wait_exit(Duration::from_secs(20)),
        Some(ShellExit::Code(0))
    );
    let err = ex.stderr();
    assert_eq!(err.bytes.len(), 1000);
    assert!(err.text().ends_with("aaaEND"));
    assert_eq!(err.dropped, 100_003 - 1000);
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn parallel_channels_share_one_session() {
    let (m, key) = connect("wsl-exec-par");
    let mut threads = Vec::new();
    let mut handles = Vec::new();
    // Three channels: with more full-duplex transfers the WSL relay sometimes stalls (see
    // `parallel_transfers_do_not_stall`).
    for i in 0..3u8 {
        let ex = m.open_exec(
            &key,
            ExecOptions::new("sh -c 'echo \"CONN=$SSH_CONNECTION\"; exec cat'"),
        );
        let (mut r, mut w) = ex.take_io().unwrap();
        handles.push(ex);
        threads.push(std::thread::spawn(move || {
            let payload: Vec<u8> = (0..300_000u32).map(|k| (k as u8) ^ i).collect();
            let expect = payload.clone();
            let writer = std::thread::spawn(move || {
                w.write_all(&payload).unwrap();
            });
            let mut v = Vec::new();
            r.read_to_end(&mut v).unwrap();
            writer.join().unwrap();
            let nl = v.iter().position(|b| *b == b'\n').unwrap();
            let conn = String::from_utf8(v[..nl].to_vec()).unwrap();
            assert!(v[nl + 1..] == expect[..], "channel {i}: data differs");
            conn
        }));
    }
    let conns: Vec<String> = threads
        .into_iter()
        .map(|t| join_within(t, Duration::from_secs(60)))
        .collect();
    assert!(conns[0].starts_with("CONN=127.0.0.1 "), "{conns:?}");
    assert!(
        conns.iter().all(|c| c == &conns[0]),
        "same TCP connection (same client port): {conns:?}"
    );
    assert_eq!(m.connections().len(), 1);
    for h in &handles {
        assert_eq!(h.exit(), Some(ShellExit::Code(0)));
    }
}

fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

/// One attempt of [`parallel_transfers_do_not_stall`]: `n` exec channels on a fresh connection. `true` if all
/// finished within 30 s.
fn parallel_attempt(n: usize, bytes: usize, mode: &str) -> bool {
    let (m, key) = connect("wsl-exec-par6");
    let (tx, rx) = mpsc::channel();
    let mut handles = Vec::new();
    for i in 0..n {
        let cmd = match mode {
            "down" => format!("head -c {bytes} /dev/zero"),
            "up" => "cat > /dev/null".to_string(),
            _ => "cat".to_string(),
        };
        let ex = m.open_exec(&key, ExecOptions::new(&cmd));
        let (mut r, mut w) = ex.take_io().unwrap();
        handles.push(ex);
        let send = if mode == "down" { 0 } else { bytes };
        let want = if mode == "up" { 0 } else { bytes };
        std::thread::spawn(move || {
            let payload: Vec<u8> = (0..send).map(|k| (k as u8) ^ (i as u8)).collect();
            for c in payload.chunks(64 * 1024) {
                if w.write_all(c).is_err() {
                    return;
                }
            }
        });
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut v = Vec::new();
            let _ = r.read_to_end(&mut v);
            let _ = tx.send(v.len() == want);
        });
    }
    drop(tx);
    let deadline = Instant::now() + Duration::from_secs(30);
    for _ in 0..n {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(true) => {}
            Ok(false) => panic!("a channel returned the wrong amount"),
            Err(_) => return false,
        }
    }
    true
}

/// `TANGRAM_WSL_CHANNELS` (default 6) exec channels on one connection transferring at once, `TANGRAM_WSL_BYTES`
/// (default 300 000) each, `TANGRAM_WSL_RUNS` attempts (default 3). `TANGRAM_WSL_MODES` is a comma list of `echo`
/// (`cat`, both directions), `down` and `up`, used in turn (default `down,up`). Prints the stalls per mode.
/// `echo` through the WSL relay still stalls now and then in the relay itself (1 of 15 with read-ahead), so it
/// is not in the default.
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn parallel_transfers_do_not_stall() {
    let n = env_or("TANGRAM_WSL_CHANNELS", 6usize);
    let bytes = env_or("TANGRAM_WSL_BYTES", 300_000usize);
    let runs = env_or("TANGRAM_WSL_RUNS", 3usize);
    let modes: Vec<String> = env_or("TANGRAM_WSL_MODES", "down,up".to_string())
        .split(',')
        .map(str::to_string)
        .collect();
    let mut stats: std::collections::BTreeMap<String, (usize, usize)> = Default::default();
    for run in 0..runs {
        let mode = &modes[run % modes.len()];
        let ok = parallel_attempt(n, bytes, mode);
        let e = stats.entry(mode.clone()).or_default();
        e.0 += 1;
        e.1 += usize::from(!ok);
    }
    eprintln!("{n} channels x {bytes} bytes, (runs, stalled) per mode: {stats:?}");
    assert!(stats.values().all(|s| s.1 == 0), "{stats:?}");
}

/// Checks that the session still works after a close: a new channel runs a command.
fn session_still_works(m: &SshManager, key: &ConnectionKey) {
    let ok = m.open_exec(key, ExecOptions::new("echo still-here"));
    let (r, _w) = ok.take_io().unwrap();
    let out = join_within(read_all(r), Duration::from_secs(20));
    assert_eq!(out, b"still-here\n");
    assert_eq!(m.state(key), Some(ConnState::Connected));
}

/// Closes `h` and checks that it ends quickly.
fn close_quickly(h: &ExecHandle) {
    let t0 = Instant::now();
    h.close();
    assert!(
        h.wait_exit(Duration::from_secs(5)).is_some(),
        "{:?}",
        h.status()
    );
    assert!(t0.elapsed() < Duration::from_secs(5));
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn close_during_transfer_ends_everything() {
    let (m, key) = connect("wsl-exec-close");

    // 1. Endless output, read by a thread: the read returns end of input.
    let ex = m.open_exec(&key, ExecOptions::new("cat /dev/zero"));
    let (mut r, _w) = ex.take_io().unwrap();
    let reader = std::thread::spawn(move || {
        let mut buf = vec![0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            match r.read(&mut buf) {
                Ok(0) => return total,
                Ok(n) => total += n as u64,
                Err(e) => panic!("{e}"),
            }
        }
    });
    std::thread::sleep(Duration::from_secs(1));
    assert!(!reader.is_finished());
    close_quickly(&ex);
    let total = join_within(reader, Duration::from_secs(5));
    assert!(total > 1024 * 1024, "read {total} bytes");
    assert_eq!(ex.exit(), Some(ShellExit::Closed));
    session_still_works(&m, &key);

    // 2. Endless output nobody reads: the queues are full and the channel task waits; close still ends it
    // (and frees russh's buffer, which holds up the whole session while it is full).
    let ex = m.open_exec(&key, ExecOptions::new("cat /dev/zero"));
    let (_r, _w) = ex.take_io().unwrap();
    std::thread::sleep(Duration::from_secs(1));
    close_quickly(&ex);
    session_still_works(&m, &key);

    // 3. Input the remote program never reads: the writer blocks, and fails with BrokenPipe on close.
    let ex = m.open_exec(&key, ExecOptions::new("sleep 60"));
    let (_r, mut w) = ex.take_io().unwrap();
    let writer = std::thread::spawn(move || {
        let chunk = vec![7u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            match w.write(&chunk) {
                Ok(n) => total += n as u64,
                Err(e) => return (total, e.kind()),
            }
        }
    });
    std::thread::sleep(Duration::from_secs(2));
    assert!(!writer.is_finished());
    close_quickly(&ex);
    let (written, kind) = join_within(writer, Duration::from_secs(5));
    assert_eq!(kind, std::io::ErrorKind::BrokenPipe);
    assert!(written > 0);
    session_still_works(&m, &key);

    // 4. Dropping the handle closes as well.
    let ex = m.open_exec(&key, ExecOptions::new("cat /dev/zero"));
    let (mut r, _w) = ex.take_io().unwrap();
    let reader = std::thread::spawn(move || {
        let mut buf = vec![0u8; 64 * 1024];
        while r.read(&mut buf).unwrap() > 0 {}
    });
    std::thread::sleep(Duration::from_millis(500));
    drop(ex);
    join_within(reader, Duration::from_secs(5));
    session_still_works(&m, &key);
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn helper_handshake_diagnosis_over_exec() {
    let (m, key) = connect("wsl-exec-helper");
    let handshake =
        |cmd: &str, timeout: Duration| -> (Result<Connection, ConnectError>, Duration) {
            let ex = m.open_exec(&key, ExecOptions::new(cmd));
            let (r, w) = ex.take_io().unwrap();
            let opts = ClientOptions {
                handshake_timeout: timeout,
                ..ClientOptions::default()
            };
            let t0 = Instant::now();
            let res = Connection::connect_with(r, w, opts, &ExecCtl(&ex));
            let took = t0.elapsed();
            // The transport is closed after a failure.
            assert!(ex.wait_exit(Duration::from_secs(5)).is_some(), "{cmd}");
            (res, took)
        };

    // Not installed: the shell says "not found", exit status 127.
    let (res, took) = handshake(
        "/home/tangramtest/.tangram/bin/tangram-helper-missing --stdio",
        Duration::from_secs(10),
    );
    let e = res.unwrap_err();
    match &e {
        ConnectError::NotInstalled { detail } => {
            assert!(detail.contains("No such file"), "{detail}")
        }
        e => panic!("{e:?}"),
    }
    assert!(matches!(
        e.fault(),
        tangram_proto::HandshakeFault::NotInstalled { .. }
    ));
    assert!(took < Duration::from_secs(3), "took {took:?}");

    // An echo (`cat`) is an unexpected answer, at once.
    let (res, took) = handshake("cat", Duration::from_secs(10));
    let e = res.unwrap_err();
    assert!(
        matches!(&e, ConnectError::Unexpected { output } if output.contains("echo")),
        "{e:?}"
    );
    assert!(took < Duration::from_secs(3), "took {took:?}");

    // Text on stdout, then the program ends.
    let (res, took) = handshake("echo 'Hallo Welt'", Duration::from_secs(10));
    let e = res.unwrap_err();
    assert!(
        matches!(&e, ConnectError::Unexpected { output } if output == "Hallo Welt"),
        "{e:?}"
    );
    assert!(took < Duration::from_secs(3), "took {took:?}");

    // A silent program: the deadline.
    let (res, took) = handshake("sleep 60", Duration::from_secs(1));
    let e = res.unwrap_err();
    assert!(matches!(e, ConnectError::Timeout(_)), "{e:?}");
    assert!(
        took >= Duration::from_secs(1) && took < Duration::from_secs(4),
        "took {took:?}"
    );
    assert_eq!(m.state(&key), Some(ConnState::Connected));
}

/// The M5 shape: a shell with continuous output (drained) on the connection, then a helper-like exec channel
/// opens and echoes `TANGRAM_BUSY_BYTES` (default 4 MiB). `TANGRAM_WSL_RUNS` attempts (default 1), each on a new
/// connection; prints how many stalled. Before reading ahead, 21 of 25 runs stalled (russh does not read while it
/// writes, plus the WSL relay). Since tangram-ssh reads ahead the remaining stalls (11 of 30) are all in the WSL
/// localhost relay (`wslrelay.exe`, NAT mode), which stops forwarding under full-duplex load; with the built-in
/// server the same shape never stalls (`exec.rs`). So it only runs with `TANGRAM_KNOWN_STALLS=1`.
#[test]
#[ignore = "WSL relay stalls under full-duplex load, needs TANGRAM_KNOWN_STALLS=1 and scripts/test-sshd-wsl.ps1 -Action Start"]
fn exec_beside_a_busy_shell() {
    if std::env::var_os("TANGRAM_KNOWN_STALLS").is_none() {
        eprintln!(
            "skipped: set TANGRAM_KNOWN_STALLS=1 (the WSL relay stalls under full-duplex load)"
        );
        return;
    }
    let runs = env_or("TANGRAM_WSL_RUNS", 1usize);
    let stalled = (0..runs).filter(|_| !busy_shell_attempt()).count();
    eprintln!("{stalled} of {runs} runs stalled");
    assert_eq!(stalled, 0, "{stalled} of {runs} runs stalled");
}

/// One attempt of [`exec_beside_a_busy_shell`]; `false` if the echo did not finish within 30 s.
fn busy_shell_attempt() -> bool {
    let (m, key) = connect("wsl-exec-busy");
    let dir = temp_dir("wsl-exec-busy-sh");
    trust_all(&dir);
    let mut p = common::params(port(), &dir);
    p.alias = "wsl-sshd".into();
    p.user = "tangramtest".into();
    p.preferred_auth = vec![AuthMethod::PublicKey];
    p.identity_files = vec![test_dir().join("id_ed25519")];
    assert_eq!(ConnectionKey::of(&p), key);
    let mut opts = ShellOptions::new(PtySize::cells(24, 80));
    opts.command = Some("while :; do echo 0123456789abcdefghijklmnopqrstuvwxyz; done".into());
    let sh = m.open_shell(&p, opts, PromptPolicy::Interactive);
    let mut sr = sh.take_reader().unwrap();
    let shell_reader = std::thread::spawn(move || {
        let mut buf = vec![0u8; 64 * 1024];
        let mut total = 0u64;
        while let Ok(n) = sr.read(&mut buf) {
            if n == 0 {
                break;
            }
            total += n as u64;
        }
        total
    });
    std::thread::sleep(Duration::from_millis(500));

    let ex = m.open_exec(&key, ExecOptions::new("cat"));
    let (r, mut w) = ex.take_io().unwrap();
    let size: u32 = std::env::var("TANGRAM_BUSY_BYTES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(4 * 1024 * 1024);
    let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
    let expect = data.clone();
    let writer = std::thread::spawn(move || {
        let _ = w.write_all(&data);
    });
    let (tx, rx) = mpsc::channel();
    let reader = read_all(r);
    std::thread::spawn(move || {
        let _ = tx.send(reader.join());
    });
    let Ok(got) = rx.recv_timeout(Duration::from_secs(30)) else {
        return false;
    };
    let got = got.expect("reader panicked");
    join_within(writer, Duration::from_secs(5));
    assert!(got == expect, "data differs ({} bytes)", got.len());
    sh.close();
    let shell_total = join_within(shell_reader, Duration::from_secs(10));
    assert!(shell_total > 100_000, "shell output {shell_total}");
    true
}

/// The M2 shape: `TANGRAM_M2_SHELLS` (default 2) PTY shells on one connection, each printing
/// `TANGRAM_M2_BYTES` (default 50 MB) with `yes | head -c …`, all drained at once. Every shell must get all its
/// output; prints the time taken.
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn busy_shells_share_one_connection() {
    let shells: usize = std::env::var("TANGRAM_M2_SHELLS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(2);
    let bytes: u64 = std::env::var("TANGRAM_M2_BYTES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(50_000_000);
    let dir = temp_dir("wsl-m2-shells");
    trust_all(&dir);
    let mut p = common::params(port(), &dir);
    p.alias = "wsl-sshd".into();
    p.user = "tangramtest".into();
    p.preferred_auth = vec![AuthMethod::PublicKey];
    p.identity_files = vec![test_dir().join("id_ed25519")];
    let m = manager();
    let started = Instant::now();
    let mut handles = Vec::new();
    let mut readers = Vec::new();
    for _ in 0..shells {
        let mut opts = ShellOptions::new(PtySize::cells(24, 80));
        opts.command = Some(format!("yes | head -c {bytes}"));
        let sh = m.open_shell(&p, opts, PromptPolicy::Interactive);
        let mut r = sh.take_reader().unwrap();
        readers.push(std::thread::spawn(move || {
            let mut buf = vec![0u8; 64 * 1024];
            let mut total = 0u64;
            while let Ok(n) = r.read(&mut buf) {
                if n == 0 {
                    break;
                }
                total += n as u64;
            }
            total
        }));
        handles.push(sh);
    }
    let key = handles[0].connection().clone();
    let mut totals = Vec::new();
    for r in readers {
        totals.push(join_within(r, Duration::from_secs(180)));
    }
    eprintln!(
        "{shells} shells x {bytes} bytes: {:?} in {:?}",
        totals,
        started.elapsed()
    );
    // The PTY turns "y\n" into "y\r\n": at least the payload arrives.
    assert!(totals.iter().all(|t| *t >= bytes), "{totals:?}");
    for sh in &handles {
        assert_eq!(sh.connection(), &key, "one shared connection");
    }
    assert_eq!(m.state(&key), Some(ConnState::Connected));
}
