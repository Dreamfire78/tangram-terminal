//! Reproduction of a stall with plain russh 0.65 (no tangram-ssh code): several exec channels with `cat` on one
//! session, all transferring at the same time, against the OpenSSH test server in WSL. With 6 channels about one
//! run in three stalls for good (no channel makes progress, new channels are never opened); with 2 none was seen.
//! Kept to re-check after a russh update.
//!
//! Causes: russh does not read while it writes, and the WSL localhost relay
//! (`wslrelay.exe`) stops reading when it cannot write. tangram-ssh avoids the first one by reading ahead on the
//! transport (`src/read_ahead.rs`), which this test deliberately does not use; the relay can still wedge under
//! full-duplex load. The tangram-ssh versions are `exec.rs` (built-in server) and `wsl_exec.rs`
//! `parallel_transfers_do_not_stall`.
//!
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-ssh --test russh_parallel_channels -- --ignored --nocapture
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Stop
//!
//! Environment: `TANGRAM_RUSSH_CHANNELS` channels (default 6), `TANGRAM_RUSSH_RUNS` attempts (default 10),
//! `TANGRAM_RUSSH_BYTES` bytes per channel (default 300 000), `TANGRAM_RUSSH_WINDOW` / `TANGRAM_RUSSH_BUFFER` override
//! `client::Config::window_size` / `channel_buffer_size`. Measured: a 32 MiB window avoids the stall only while no
//! window adjustment is needed (300 KB per channel: 0/10), with 20 MB per channel it stalls again (6/6); a larger
//! channel buffer does not help (8/10).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use russh::ChannelMsg;
use russh::client;
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate, load_secret_key};

/// Accepts any host key: only ever used against the local test server on 127.0.0.1.
struct AnyHostKey;

impl client::Handler for AnyHostKey {
    type Error = russh::Error;
    async fn check_server_key(
        &mut self,
        _key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

fn test_dir() -> PathBuf {
    std::env::var_os("TANGRAM_SSHD_TEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("tangram-sshd-test"))
}

fn env_num(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

/// One attempt: `n` channels each echo 300 KB through `cat`. `true` if all finished within 8 s.
async fn attempt(n: usize, bytes: usize) -> bool {
    let port: u16 = std::fs::read_to_string(test_dir().join("port.txt"))
        .expect("test sshd not set up")
        .trim()
        .parse()
        .unwrap();
    let mut cfg = client::Config::default();
    if let Some(b) = std::env::var("TANGRAM_RUSSH_BUFFER")
        .ok()
        .and_then(|s| s.parse().ok())
    {
        cfg.channel_buffer_size = b;
    }
    if let Some(w) = std::env::var("TANGRAM_RUSSH_WINDOW")
        .ok()
        .and_then(|s| s.parse().ok())
    {
        cfg.window_size = w;
    }
    let cfg = Arc::new(cfg);
    let mut h = client::connect(cfg, ("127.0.0.1", port), AnyHostKey)
        .await
        .unwrap();
    let key = load_secret_key(test_dir().join("id_ed25519"), None).unwrap();
    let hash = h.best_supported_rsa_hash().await.unwrap().flatten();
    let auth = h
        .authenticate_publickey(
            "tangramtest",
            PrivateKeyWithHashAlg::new(Arc::new(key), hash),
        )
        .await
        .unwrap();
    assert!(auth.success());
    let h = Arc::new(h);
    let mut tasks = Vec::new();
    for i in 0..n {
        let h = h.clone();
        tasks.push(tokio::spawn(async move {
            let ch = h.channel_open_session().await.unwrap();
            ch.exec(true, "cat").await.unwrap();
            let (mut rd, wr) = ch.split();
            let writer = tokio::spawn(async move {
                let payload: Vec<u8> = (0..bytes as u32).map(|k| (k as u8) ^ (i as u8)).collect();
                for c in payload.chunks(65536) {
                    wr.data_bytes(c.to_vec()).await.unwrap();
                }
                wr.eof().await.unwrap();
            });
            let mut total = 0usize;
            while let Some(m) = rd.wait().await {
                match m {
                    ChannelMsg::Data { data } => total += data.len(),
                    ChannelMsg::Close => break,
                    _ => {}
                }
            }
            writer.await.unwrap();
            total
        }));
    }
    let all = async {
        for t in tasks {
            assert_eq!(t.await.unwrap(), bytes);
        }
    };
    tokio::time::timeout(Duration::from_secs(20), all)
        .await
        .is_ok()
}

#[test]
#[ignore = "known russh 0.65 stall, needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn parallel_transfers_on_one_session_never_stall() {
    let n = env_num("TANGRAM_RUSSH_CHANNELS", 6);
    let runs = env_num("TANGRAM_RUSSH_RUNS", 10);
    let bytes = env_num("TANGRAM_RUSSH_BYTES", 300_000);
    let mut stalled = 0;
    for _ in 0..runs {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        if !rt.block_on(attempt(n, bytes)) {
            stalled += 1;
        }
        rt.shutdown_background();
    }
    eprintln!("{stalled} of {runs} runs with {n} channels stalled");
    assert_eq!(stalled, 0, "russh stalled");
}
