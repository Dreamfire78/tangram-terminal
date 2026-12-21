//! Test helpers: an SSH server built on russh (127.0.0.1, random port), a freezable TCP proxy,
//! a test SSH agent and helpers to drive the synchronous `SshManager` API.
//!
//! Nothing here touches the user's `~/.ssh` or agent: all paths point to temporary directories.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::io::Read;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use russh::keys::{Algorithm, PrivateKey, PublicKey};
use russh::server::{self, Auth, Msg, Session};
use russh::{Channel, ChannelId, MethodKind, MethodSet};
use tangram_ssh::{
    ConnState, ConnectionKey, HostParams, IdentityAgent, PromptRequest, ShellExit, ShellHandle,
    ShellReader, SshEvent, SshManager, StrictHostKeyChecking,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub const USER: &str = "tester";
pub const PASSWORD: &str = "pa55word";

pub fn new_key(alg: Algorithm) -> PrivateKey {
    PrivateKey::random(&mut rand::rng(), alg).unwrap()
}

/// What the test server accepts.
#[derive(Clone)]
pub struct ServerConfig {
    pub user: String,
    pub password: Option<String>,
    pub authorized: Vec<PublicKey>,
    /// keyboard-interactive: (prompt, echo, expected answer).
    pub kbd: Option<Vec<(String, bool, String)>>,
    pub methods: Vec<MethodKind>,
    pub host_key: PrivateKey,
    pub allow_direct_tcpip: bool,
    pub banner: Option<String>,
}

impl ServerConfig {
    pub fn new() -> ServerConfig {
        ServerConfig {
            user: USER.into(),
            password: None,
            authorized: Vec::new(),
            kbd: None,
            methods: vec![
                MethodKind::PublicKey,
                MethodKind::KeyboardInteractive,
                MethodKind::Password,
            ],
            host_key: new_key(Algorithm::Ed25519),
            allow_direct_tcpip: false,
            banner: None,
        }
    }
}

#[derive(Default)]
pub struct Stats {
    pub connections: AtomicUsize,
    pub sessions: AtomicUsize,
    pub password_attempts: AtomicUsize,
    pub env: Mutex<Vec<(String, String)>>,
}

pub struct TestServer {
    pub port: u16,
    pub host_key: PublicKey,
    pub stats: Arc<Stats>,
    rt: tokio::runtime::Runtime,
}

impl TestServer {
    pub fn start(cfg: ServerConfig) -> TestServer {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let host_key = cfg.host_key.public_key().clone();
        let stats = Arc::new(Stats::default());
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let port = listener.local_addr().unwrap().port();
        let config = Arc::new(server::Config {
            methods: MethodSet::from(&cfg.methods[..]),
            auth_rejection_time: Duration::from_millis(5),
            auth_rejection_time_initial: Some(Duration::ZERO),
            keys: vec![cfg.host_key.clone()],
            inactivity_timeout: None,
            ..Default::default()
        });
        let cfg = Arc::new(cfg);
        let st = stats.clone();
        rt.spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    break;
                };
                st.connections.fetch_add(1, Ordering::SeqCst);
                let handler = Conn {
                    cfg: cfg.clone(),
                    stats: st.clone(),
                    chans: HashMap::new(),
                };
                let config = config.clone();
                tokio::spawn(async move {
                    if let Ok(s) = server::run_stream(config, sock, handler).await {
                        let _ = s.await;
                    }
                });
            }
        });
        TestServer {
            port,
            host_key,
            stats,
            rt,
        }
    }

    pub fn connections(&self) -> usize {
        self.stats.connections.load(Ordering::SeqCst)
    }

    pub fn sessions(&self) -> usize {
        self.stats.sessions.load(Ordering::SeqCst)
    }
}

#[derive(Default, Clone)]
struct ChanState {
    line: String,
    /// Exec `cat`: input is echoed unchanged until EOF.
    cat: bool,
    cols: u32,
    rows: u32,
    term: String,
    env: HashMap<String, String>,
}

struct Conn {
    cfg: Arc<ServerConfig>,
    stats: Arc<Stats>,
    chans: HashMap<ChannelId, ChanState>,
}

impl Conn {
    /// Like OpenSSH: a failed attempt keeps all methods available (russh would drop
    /// `password` after one failure otherwise).
    fn reject(&self) -> Auth {
        Auth::Reject {
            proceed_with_methods: Some(MethodSet::from(&self.cfg.methods[..])),
            partial_success: false,
        }
    }

    fn run_line(
        &mut self,
        ch: ChannelId,
        line: &str,
        session: &mut Session,
    ) -> Result<(), russh::Error> {
        let st = self.chans.get(&ch).cloned().unwrap_or_default();
        let mut parts = line.splitn(2, ' ');
        let cmd = parts.next().unwrap_or("");
        let arg = parts.next().unwrap_or("").trim();
        match cmd {
            "size" => session.data(ch, format!("SIZE {}x{}\r\n", st.cols, st.rows).into_bytes())?,
            "term" => session.data(ch, format!("TERM {}\r\n", st.term).into_bytes())?,
            "user" => session.data(ch, format!("USER {}\r\n", self.cfg.user).into_bytes())?,
            "env" => {
                let v = st.env.get(arg).cloned().unwrap_or_default();
                session.data(ch, format!("ENV {arg}={v}\r\n").into_bytes())?
            }
            "big" => {
                let n: usize = arg.parse().unwrap_or(0);
                let mut left = n;
                while left > 0 {
                    let k = left.min(16 * 1024);
                    session.data(ch, vec![b'x'; k])?;
                    left -= k;
                }
                session.data(ch, b"\r\nEND\r\n".to_vec())?
            }
            "exit" => {
                let code: u32 = arg.parse().unwrap_or(0);
                session.exit_status_request(ch, code)?;
                session.eof(ch)?;
                session.close(ch)?;
            }
            "kill" => {
                session.disconnect(russh::Disconnect::ByApplication, "bye from server", "en")?;
            }
            _ => session.data(ch, format!("ECHO {line}\r\n").into_bytes())?,
        }
        Ok(())
    }
}

impl server::Handler for Conn {
    type Error = russh::Error;

    async fn authentication_banner(&mut self) -> Result<Option<String>, Self::Error> {
        Ok(self.cfg.banner.clone())
    }

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.stats.password_attempts.fetch_add(1, Ordering::SeqCst);
        if user == self.cfg.user && self.cfg.password.as_deref() == Some(password) {
            Ok(Auth::Accept)
        } else {
            Ok(self.reject())
        }
    }

    async fn auth_publickey_offered(
        &mut self,
        user: &str,
        offer: server::PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        let ok = user == self.cfg.user
            && self
                .cfg
                .authorized
                .iter()
                .any(|k| k.key_data() == offer.public_key.key_data());
        Ok(if ok { Auth::Accept } else { self.reject() })
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let ok = user == self.cfg.user
            && self
                .cfg
                .authorized
                .iter()
                .any(|k| k.key_data() == key.public_key.key_data());
        Ok(if ok { Auth::Accept } else { self.reject() })
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _submethods: &str,
        response: Option<server::Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        let Some(kbd) = self.cfg.kbd.clone() else {
            return Ok(self.reject());
        };
        match response {
            None => Ok(Auth::Partial {
                name: "Test".into(),
                instructions: "Bitte antworten".into(),
                prompts: kbd
                    .iter()
                    .map(|(p, echo, _)| (p.clone().into(), *echo))
                    .collect::<Vec<_>>()
                    .into(),
            }),
            Some(resp) => {
                let answers: Vec<String> = resp
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .collect();
                let expected: Vec<String> = kbd.iter().map(|(_, _, a)| a.clone()).collect();
                if user == self.cfg.user && answers == expected {
                    Ok(Auth::Accept)
                } else {
                    Ok(self.reject())
                }
            }
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.stats.sessions.fetch_add(1, Ordering::SeqCst);
        self.chans.insert(channel.id(), ChanState::default());
        reply.accept().await;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if !self.cfg.allow_direct_tcpip || host_to_connect != "127.0.0.1" {
            reply
                .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            return Ok(());
        }
        let Ok(mut tcp) = TcpStream::connect(("127.0.0.1", port_to_connect as u16)).await else {
            reply.reject(russh::ChannelOpenFailure::ConnectFailed).await;
            return Ok(());
        };
        reply.accept().await;
        tokio::spawn(async move {
            let mut stream = channel.into_stream();
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut tcp).await;
        });
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn pty_request(
        &mut self,
        channel: ChannelId,
        term: &str,
        col_width: u32,
        row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let st = self.chans.entry(channel).or_default();
        st.cols = col_width;
        st.rows = row_height;
        st.term = term.to_owned();
        session.channel_success(channel)?;
        Ok(())
    }

    async fn env_request(
        &mut self,
        channel: ChannelId,
        variable_name: &str,
        variable_value: &str,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.chans
            .entry(channel)
            .or_default()
            .env
            .insert(variable_name.into(), variable_value.into());
        self.stats
            .env
            .lock()
            .unwrap()
            .push((variable_name.into(), variable_value.into()));
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        session.data(channel, b"READY\r\n".to_vec())?;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        let line = String::from_utf8_lossy(data).into_owned();
        if line.trim() == "cat" {
            self.chans.entry(channel).or_default().cat = true;
            return Ok(());
        }
        self.run_line(channel, &line, session)?;
        if !line.starts_with("exit") && !line.starts_with("kill") {
            session.exit_status_request(channel, 0)?;
            session.eof(channel)?;
            session.close(channel)?;
        }
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        channel: ChannelId,
        col_width: u32,
        row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        let st = self.chans.entry(channel).or_default();
        st.cols = col_width;
        st.rows = row_height;
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.chans.get(&channel).is_some_and(|st| st.cat) {
            session.exit_status_request(channel, 0)?;
            session.eof(channel)?;
            session.close(channel)?;
        }
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        // Data of direct-tcpip channels is relayed by their stream, not echoed here.
        let Some(st) = self.chans.get(&channel) else {
            return Ok(());
        };
        if st.cat {
            session.data(channel, data.to_vec())?;
            return Ok(());
        }
        for &b in data {
            if b == b'\r' || b == b'\n' {
                let line = std::mem::take(&mut self.chans.entry(channel).or_default().line);
                session.data(channel, b"\r\n".to_vec())?;
                if !line.is_empty() {
                    self.run_line(channel, &line, session)?;
                }
            } else {
                self.chans.entry(channel).or_default().line.push(b as char);
                session.data(channel, vec![b])?;
            }
        }
        Ok(())
    }
}

/// TCP proxy that can stop forwarding ("hanging network").
pub struct FreezeProxy {
    pub port: u16,
    frozen: Arc<AtomicBool>,
    rt: tokio::runtime::Runtime,
}

impl FreezeProxy {
    pub fn start(target_port: u16) -> FreezeProxy {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let port = listener.local_addr().unwrap().port();
        let frozen = Arc::new(AtomicBool::new(false));
        let fz = frozen.clone();
        rt.spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let Ok(server) = TcpStream::connect(("127.0.0.1", target_port)).await else {
                    continue;
                };
                let (cr, cw) = client.into_split();
                let (sr, sw) = server.into_split();
                tokio::spawn(pipe(cr, sw, fz.clone()));
                tokio::spawn(pipe(sr, cw, fz.clone()));
            }
        });
        FreezeProxy { port, frozen, rt }
    }

    pub fn freeze(&self) {
        self.frozen.store(true, Ordering::SeqCst);
    }
}

async fn pipe(
    mut r: tokio::net::tcp::OwnedReadHalf,
    mut w: tokio::net::tcp::OwnedWriteHalf,
    frozen: Arc<AtomicBool>,
) {
    let mut buf = vec![0u8; 16 * 1024];
    while let Ok(n) = r.read(&mut buf).await {
        if n == 0 {
            break;
        }
        while frozen.load(Ordering::SeqCst) {
            // Swallow everything: the peer sees a silent network.
            if r.read(&mut buf).await.map(|n| n == 0).unwrap_or(true) {
                return;
            }
        }
        if w.write_all(&buf[..n]).await.is_err() {
            break;
        }
    }
}

/// Listener that accepts TCP but never speaks SSH (for connect timeouts).
pub struct SilentServer {
    pub port: u16,
    rt: tokio::runtime::Runtime,
}

impl SilentServer {
    pub fn start() -> SilentServer {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let port = listener.local_addr().unwrap().port();
        rt.spawn(async move {
            let mut keep = Vec::new();
            while let Ok((s, _)) = listener.accept().await {
                keep.push(s);
            }
        });
        SilentServer { port, rt }
    }
}

/// Own SSH agent (russh agent server) on a private named pipe (Windows) or Unix socket, loaded
/// with test keys. Never the user's agent.
pub struct TestAgent {
    pub path: String,
    rt: tokio::runtime::Runtime,
}

impl TestAgent {
    pub fn start(dir: &Path, keys: &[PrivateKey]) -> TestAgent {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        #[cfg(windows)]
        let path = {
            let _ = dir;
            static N: AtomicUsize = AtomicUsize::new(0);
            format!(
                r"\\.\pipe\tangram-ssh-test-agent-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::SeqCst)
            )
        };
        #[cfg(unix)]
        let path = dir.join("agent.sock").to_string_lossy().into_owned();

        let serve_path = path.clone();
        rt.block_on(async {
            #[cfg(windows)]
            {
                use tokio::net::windows::named_pipe::ServerOptions;
                let first = ServerOptions::new()
                    .first_pipe_instance(true)
                    .create(&serve_path)
                    .unwrap();
                let name = serve_path.clone();
                let stream = futures::stream::unfold(first, move |srv| {
                    let name = name.clone();
                    async move {
                        srv.connect().await.ok()?;
                        let next = ServerOptions::new().create(&name).ok()?;
                        Some((Ok(srv), next))
                    }
                });
                tokio::spawn(russh::keys::agent::server::serve(Box::pin(stream), ()));
            }
            #[cfg(unix)]
            {
                let listener = tokio::net::UnixListener::bind(&serve_path).unwrap();
                let stream = futures::stream::unfold(listener, |l| async move {
                    let (s, _) = l.accept().await.ok()?;
                    Some((Ok(s), l))
                });
                tokio::spawn(russh::keys::agent::server::serve(Box::pin(stream), ()));
            }
        });
        rt.block_on(async {
            #[cfg(windows)]
            let mut client = russh::keys::agent::client::AgentClient::connect_named_pipe(&path)
                .await
                .unwrap();
            #[cfg(unix)]
            let mut client = russh::keys::agent::client::AgentClient::connect_uds(&path)
                .await
                .unwrap();
            for k in keys {
                client.add_identity(k, &[]).await.unwrap();
            }
        });
        TestAgent { path, rt }
    }
}

/// A port nobody listens on.
pub fn closed_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let p = l.local_addr().unwrap().port();
    drop(l);
    p
}

/// Temporary directory for one test (known_hosts, keys); deleted when dropped, also after a failed assertion.
pub fn temp_dir(tag: &str) -> tangram_testutil::TestDir {
    tangram_testutil::TestDir::new(&format!("ssh-it-{tag}"))
}

/// Host parameters that never touch the user's files or agent.
pub fn params(port: u16, dir: &Path) -> HostParams {
    let mut p = HostParams::new("127.0.0.1");
    p.alias = format!("test{port}");
    p.user = USER.into();
    p.port = port;
    p.identity_files = Vec::new();
    p.default_identity_dir = Some(dir.join("no-default-keys"));
    p.identity_agent = IdentityAgent::None;
    p.user_known_hosts_files = vec![dir.join("known_hosts")];
    p.global_known_hosts_files = Vec::new();
    p.strict_host_key_checking = StrictHostKeyChecking::Ask;
    p.connect_timeout = Duration::from_secs(10);
    p
}

/// Writes `key` (unencrypted or with passphrase) to `dir/name` in OpenSSH format.
pub fn write_key(dir: &Path, name: &str, key: &PrivateKey, passphrase: Option<&str>) -> PathBuf {
    let path = dir.join(name);
    let key = match passphrase {
        Some(p) => key.encrypt(&mut rand::rng(), p).unwrap(),
        None => key.clone(),
    };
    let text = key
        .to_openssh(russh::keys::ssh_key::LineEnding::LF)
        .unwrap();
    std::fs::write(&path, text.as_bytes()).unwrap();
    path
}

/// Adds the server's key to `dir/known_hosts`.
pub fn trust(dir: &Path, server_port: u16, key: &PublicKey) {
    tangram_ssh::known_hosts::append(
        &dir.join("known_hosts"),
        &tangram_ssh::known_hosts::lookup_name("127.0.0.1", server_port),
        key,
        false,
    )
    .unwrap();
}

pub fn manager() -> SshManager {
    SshManager::new(Arc::new(|| {})).unwrap()
}

/// Upper bound only (a test ends as soon as the event arrives): a machine under heavy load by parallel builds can
/// hold a test thread or the connection task up for far longer than a few seconds.
pub const WAIT: Duration = Duration::from_secs(120);

/// Waits for the next prompt, collecting other events into `log`.
pub fn wait_prompt(m: &SshManager, log: &mut Vec<String>) -> PromptRequest {
    let start = Instant::now();
    loop {
        for ev in m.drain_events() {
            match ev {
                SshEvent::Prompt(p) => return p,
                other => log.push(format!("{other:?}")),
            }
        }
        assert!(start.elapsed() < WAIT, "no prompt; events: {log:#?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Waits until the connection reaches a terminal or connected state, answering no prompts.
/// Panics if a prompt arrives.
pub fn wait_state(
    m: &SshManager,
    key: &ConnectionKey,
    pred: impl Fn(&ConnState) -> bool,
) -> ConnState {
    let start = Instant::now();
    loop {
        for ev in m.drain_events() {
            if let SshEvent::Prompt(p) = ev {
                panic!("unexpected prompt: {:?}", p.kind);
            }
        }
        if let Some(s) = m.state(key)
            && pred(&s)
        {
            return s;
        }
        assert!(
            start.elapsed() < WAIT,
            "state timeout, now {:?}",
            m.state(key)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Like [`wait_state`], but by the events: the first [`SshEvent::State`] of `key` matching
/// `pred`, with its `prompts` flag (whether the attempt could ask the user).
pub fn wait_state_event(
    m: &SshManager,
    key: &ConnectionKey,
    pred: impl Fn(&ConnState) -> bool,
) -> (ConnState, bool) {
    let start = Instant::now();
    loop {
        for ev in m.drain_events() {
            match ev {
                SshEvent::Prompt(p) => panic!("unexpected prompt: {:?}", p.kind),
                SshEvent::State {
                    connection,
                    state,
                    prompts,
                } if &connection == key && pred(&state) => return (state, prompts),
                _ => {}
            }
        }
        assert!(
            start.elapsed() < WAIT,
            "state timeout, now {:?}",
            m.state(key)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub fn is_settled(s: &ConnState) -> bool {
    !matches!(s, ConnState::Connecting | ConnState::WaitingForInput)
}

/// Collects shell output on a background thread.
pub struct Output {
    buf: Arc<Mutex<Vec<u8>>>,
    done: Arc<AtomicBool>,
}

impl Output {
    pub fn start(mut r: ShellReader) -> Output {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let done = Arc::new(AtomicBool::new(false));
        let (b, d) = (buf.clone(), done.clone());
        std::thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            loop {
                match r.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => b.lock().unwrap().extend_from_slice(&chunk[..n]),
                }
            }
            d.store(true, Ordering::SeqCst);
        });
        Output { buf, done }
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.buf.lock().unwrap()).into_owned()
    }

    pub fn wait_for(&self, needle: &str) -> String {
        let start = Instant::now();
        loop {
            let t = self.text();
            if t.contains(needle) {
                return t;
            }
            assert!(
                start.elapsed() < WAIT,
                "'{needle}' not seen in output: {t:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn wait_eof(&self) {
        let start = Instant::now();
        while !self.done.load(Ordering::SeqCst) {
            assert!(start.elapsed() < WAIT, "reader did not end");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

pub fn wait_exit(sh: &ShellHandle) -> ShellExit {
    let start = Instant::now();
    loop {
        if let Some(e) = sh.exit() {
            return e;
        }
        assert!(
            start.elapsed() < WAIT,
            "shell did not end: {:?}",
            sh.status()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub fn localhost(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

// ---------------------------------------------------------------------------------------------------------------
// The OpenSSH test server in WSL (`scripts/test-sshd-wsl.ps1`), for the ignored `wsl_*` tests.

/// Folder of the test server's keys, ports and passwords (`TANGRAM_SSHD_TEST_DIR` overrides it).
pub fn test_dir() -> PathBuf {
    std::env::var_os("TANGRAM_SSHD_TEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("tangram-sshd-test"))
}

/// Port of the running test server.
pub fn port() -> u16 {
    let p = std::fs::read_to_string(test_dir().join("port.txt"))
        .expect("test sshd not set up: run scripts\\test-sshd-wsl.ps1 -Action Start");
    p.trim().parse().unwrap()
}

/// Writes the host keys of the test server into `<dir>/known_hosts`.
pub fn trust_all(dir: &Path) {
    let lookup = tangram_ssh::known_hosts::lookup_name("127.0.0.1", port());
    for t in ["ed25519", "ecdsa", "rsa"] {
        let text = std::fs::read_to_string(test_dir().join(format!("host_{t}.pub"))).unwrap();
        let key = PublicKey::from_openssh(text.trim()).unwrap();
        tangram_ssh::known_hosts::append(&dir.join("known_hosts"), &lookup, &key, false).unwrap();
    }
}

/// A connection to the test server as `tangramtest` with the test key (own known_hosts in a folder of `tag`).
pub fn connect(tag: &str) -> (SshManager, ConnectionKey) {
    let dir = temp_dir(tag);
    trust_all(&dir);
    let mut p = params(port(), &dir);
    p.alias = "wsl-sshd".into();
    p.user = "tangramtest".into();
    p.preferred_auth = vec![tangram_ssh::AuthMethod::PublicKey];
    p.identity_files = vec![test_dir().join("id_ed25519")];
    let m = manager();
    let key = m.connect(&p, tangram_ssh::PromptPolicy::Interactive);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    (m, key)
}

/// Panics when `pgrep -a` output `out` lists helpers of `user`: precondition of the tests that check at the end
/// that no `tangram-helper` of the test user runs any more. An old session daemon (left by an earlier GUI check)
/// would fail that check much later with a confusing message; this one names the processes and the way out.
pub fn stale_helper_check(user: &str, out: &str) {
    let out = out.trim();
    assert!(
        out.is_empty(),
        "old tangram-helper of {user} running on the test target (left by an earlier GUI check or test):\n{out}\n\
         The check at the end of this test would fail. End them first: \
         powershell -ExecutionPolicy Bypass -File scripts\\test-sshd-wsl.ps1 -Action KillHelpers \
         (only when no other check uses the test sshd), or `kill <pid>` as root in the test distribution."
    );
}
