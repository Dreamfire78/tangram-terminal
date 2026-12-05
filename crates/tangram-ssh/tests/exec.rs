//! Exec channels against the built-in russh test server on 127.0.0.1 (the WSL tests in `wsl_sshd.rs` cover a
//! real OpenSSH server with stdin, stderr and parallel channels).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::io::{Read, Write};
use std::time::Duration;

use common::*;
use tangram_ssh::*;

fn connected(srv: &TestServer, m: &SshManager) -> ConnectionKey {
    connected_params(srv, m).0
}

fn connected_params(
    srv: &TestServer,
    m: &SshManager,
) -> (ConnectionKey, tangram_ssh::params::HostParams) {
    let dir = temp_dir("exec");
    trust(&dir, srv.port, &srv.host_key);
    let mut p = params(srv.port, &dir);
    p.preferred_auth = vec![AuthMethod::Password];
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    wait_prompt(m, &mut log).answer_secret(PASSWORD);
    assert_eq!(wait_state(m, &key, is_settled), ConnState::Connected);
    (key, p)
}

fn read_all(r: &mut ExecReader) -> Vec<u8> {
    let mut v = Vec::new();
    r.read_to_end(&mut v).unwrap();
    v
}

#[test]
fn without_connection_it_ends_at_once() {
    let m = manager();
    let ex = m.open_exec(
        &ConnectionKey::new("none", "u", "127.0.0.1", 1),
        ExecOptions::new("true"),
    );
    assert!(
        matches!(ex.exit(), Some(ShellExit::OpenFailed(_))),
        "{:?}",
        ex.status()
    );
    let (mut r, mut w) = ex.take_io().unwrap();
    assert!(ex.take_io().is_none(), "io can be taken once");
    assert!(read_all(&mut r).is_empty());
    let e = w.write(b"x").unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::BrokenPipe);
}

#[test]
fn output_and_exit_status_on_one_shared_connection() {
    let mut cfg = ServerConfig::new();
    cfg.password = Some(PASSWORD.into());
    let srv = TestServer::start(cfg);
    let m = manager();
    let key = connected(&srv, &m);

    let big = m.open_exec(&key, ExecOptions::new("big 300000"));
    let code = m.open_exec(&key, ExecOptions::new("exit 5"));
    let (mut r, _w) = big.take_io().unwrap();
    let out = read_all(&mut r);
    assert_eq!(out.iter().filter(|b| **b == b'x').count(), 300_000);
    assert!(out.ends_with(b"END\r\n"));
    // The status is set before stdout ends.
    assert_eq!(big.exit(), Some(ShellExit::Code(0)));
    assert_eq!(
        code.wait_exit(Duration::from_secs(10)),
        Some(ShellExit::Code(5))
    );
    assert_eq!(srv.connections(), 1, "exec channels reuse the connection");
    assert!(srv.sessions() >= 2);
}

#[test]
fn lost_connection_is_reported() {
    let mut cfg = ServerConfig::new();
    cfg.password = Some(PASSWORD.into());
    let srv = TestServer::start(cfg);
    let m = manager();
    let key = connected(&srv, &m);
    let ex = m.open_exec(&key, ExecOptions::new("kill"));
    let (mut r, _w) = ex.take_io().unwrap();
    assert!(read_all(&mut r).is_empty());
    assert!(
        matches!(ex.exit(), Some(ShellExit::Disconnected(_))),
        "{:?}",
        ex.status()
    );
    // A later exec on the dead connection ends at once with the reason.
    wait_state(&m, &key, |s| !s.is_live());
    let late = m.open_exec(&key, ExecOptions::new("user"));
    assert!(
        matches!(late.exit(), Some(ShellExit::Disconnected(_))),
        "{:?}",
        late.status()
    );
}

/// One attempt: `n` exec `cat` channels on one connection, each echoing `bytes` while they are still being
/// written. `true` if all finished within 20 s.
fn parallel_cats(n: usize, bytes: usize, jump: bool) -> bool {
    let mut cfg = ServerConfig::new();
    cfg.password = Some(PASSWORD.into());
    let srv = TestServer::start(cfg.clone());
    let m = manager();
    let mut _jump_srv = None;
    let key = if jump {
        cfg.allow_direct_tcpip = true;
        cfg.host_key = new_key(russh::keys::Algorithm::Ed25519);
        let j = TestServer::start(cfg);
        let dir = temp_dir("exec-jump");
        trust(&dir, srv.port, &srv.host_key);
        trust(&dir, j.port, &j.host_key);
        let mut p = params(srv.port, &dir);
        p.preferred_auth = vec![AuthMethod::Password];
        let mut jp = params(j.port, &dir);
        jp.preferred_auth = vec![AuthMethod::Password];
        p.proxy_jump = vec![jp];
        let key = m.connect(&p, PromptPolicy::Interactive);
        let mut log = Vec::new();
        for _ in 0..2 {
            wait_prompt(&m, &mut log).answer_secret(PASSWORD);
        }
        assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
        _jump_srv = Some(j);
        key
    } else {
        connected(&srv, &m)
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let mut handles = Vec::new();
    for i in 0..n {
        let ex = m.open_exec(&key, ExecOptions::new("cat"));
        let (mut r, mut w) = ex.take_io().unwrap();
        let payload: Vec<u8> = (0..bytes).map(|k| (k as u8) ^ (i as u8)).collect();
        let expected = payload.clone();
        std::thread::spawn(move || {
            for c in payload.chunks(64 * 1024) {
                if w.write_all(c).is_err() {
                    return;
                }
            }
            // Dropping the writer sends EOF.
        });
        let tx = tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(read_all(&mut r) == expected);
        });
        handles.push(ex);
    }
    drop(tx);
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    for _ in 0..n {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(left) {
            Ok(true) => {}
            Ok(false) => panic!("a channel returned wrong data"),
            Err(_) => return false,
        }
    }
    true
}

/// Several channels transferring in both directions at once must not stall the connection: russh does not
/// read while it writes, and neither does the russh test server, so without reading ahead both ends block in
/// writing. `TANGRAM_STALL_RUNS` sets the number of attempts (default 3).
#[test]
fn parallel_transfers_in_both_directions_do_not_stall() {
    let runs: usize = std::env::var("TANGRAM_STALL_RUNS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3);
    let stalled = (0..runs)
        .filter(|_| !parallel_cats(6, 300_000, false))
        .count();
    assert_eq!(stalled, 0, "{stalled} of {runs} runs stalled");
}

/// The same through a ProxyJump hop (the inner session reads ahead on a channel stream of the outer one). This
/// also passed without reading ahead: the test server's direct-tcpip relay always reads; it guards the
/// channel-stream path.
#[test]
fn parallel_transfers_through_a_jump_host_do_not_stall() {
    let runs: usize = std::env::var("TANGRAM_STALL_RUNS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3);
    let stalled = (0..runs)
        .filter(|_| !parallel_cats(6, 300_000, true))
        .count();
    assert_eq!(stalled, 0, "{stalled} of {runs} runs stalled");
}

/// The M5 shape against the built-in server: a channel with a large output (drained) and, at the same time, an
/// exec `cat` echoing 4 MiB. `TANGRAM_STALL_RUNS` attempts (default 3).
#[test]
fn exec_beside_a_busy_channel_does_not_stall() {
    let runs: usize = std::env::var("TANGRAM_STALL_RUNS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3);
    let mut stalled = 0;
    for _ in 0..runs {
        let mut cfg = ServerConfig::new();
        cfg.password = Some(PASSWORD.into());
        let srv = TestServer::start(cfg);
        let m = manager();
        let (key, p) = connected_params(&srv, &m);
        let mut opts = ShellOptions::new(PtySize::cells(24, 80));
        opts.command = Some("big 8000000".into());
        let sh = m.open_shell(&p, opts, PromptPolicy::NoPrompts);
        assert_eq!(sh.connection(), &key);
        let mut sr = sh.take_reader().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let shell_tx = tx.clone();
        std::thread::spawn(move || {
            let mut v = Vec::new();
            let _ = sr.read_to_end(&mut v);
            let _ = shell_tx.send(v.iter().filter(|b| **b == b'x').count() == 8_000_000);
        });
        let ex = m.open_exec(&key, ExecOptions::new("cat"));
        let (mut r, mut w) = ex.take_io().unwrap();
        let data: Vec<u8> = (0..4 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
        let expect = data.clone();
        std::thread::spawn(move || {
            let _ = w.write_all(&data);
        });
        std::thread::spawn(move || {
            let _ = tx.send(read_all(&mut r) == expect);
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        let mut ok = true;
        for _ in 0..2 {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match rx.recv_timeout(left) {
                Ok(true) => {}
                Ok(false) => panic!("wrong data"),
                Err(_) => ok = false,
            }
        }
        if !ok {
            stalled += 1;
        }
        drop(ex);
        drop(sh);
    }
    assert_eq!(stalled, 0, "{stalled} of {runs} runs stalled");
}
