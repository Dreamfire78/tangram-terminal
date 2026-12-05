//! Standard RDP Security (RC4) against the xrdp test server in WSL. Ignored by default; run with
//!
//! ```text
//! powershell -ExecutionPolicy Bypass -File scripts\test-xrdp-wsl.ps1 -Action Start -Security rdp [-CryptLevel high|medium|low]
//! cargo test --release -p tangram-rdp --test wsl_xrdp_legacy -- --ignored --test-threads=1
//! powershell -ExecutionPolicy Bypass -File scripts\test-xrdp-wsl.ps1 -Action Stop
//! ```
//!
//! `--release`: the image decoding of an unoptimised build is too slow for the 4096+ server packets in time.
//! Never against port 3389 (the Windows host itself). The recorder (`record_server_vectors`) writes
//! `legacy-vectors.txt` into the test folder: server-to-client frames only (never the client's Client Info PDU,
//! which carries the password) plus the session's client random, recovered with xrdp's own private key
//! (`/etc/xrdp/rsakeys.ini`, read in memory, never written or printed).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tangram_rdp::{
    ConnectOptions, DesktopSize, DisconnectReason, InputEvent, KeyPinStatus, KeyStrength,
    KnownHosts, LegacyLevel, LegacyPrompt, Password, PinKind, RdpClient, RdpEvent, RdpSession,
    ServerKeySource, SessionState, SharedFrame, TrustDecision,
};

const IGNORE: &str = "needs scripts/test-xrdp-wsl.ps1 -Action Start -Security rdp";

fn test_dir() -> PathBuf {
    std::env::var_os("TANGRAM_XRDP_TEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("tangram-xrdp-test"))
}

fn read(name: &str) -> String {
    std::fs::read_to_string(test_dir().join(name))
        .unwrap_or_else(|e| panic!("{name}: {e} - {IGNORE}"))
        .trim()
        .to_owned()
}

fn xrdp_port() -> u16 {
    assert_eq!(read("security.txt"), "rdp", "{IGNORE}");
    let port: u16 = read("port.txt").parse().expect("port");
    assert_ne!(port, 3389, "port 3389 is the Windows host's own desktop");
    port
}

/// Strength and level xrdp announces for its `crypt_level`.
fn announced_security() -> (KeyStrength, LegacyLevel) {
    let level = std::fs::read_to_string(test_dir().join("crypt-level.txt"))
        .map(|s| s.trim().to_owned())
        .unwrap_or_else(|_| "high".into());
    match level.as_str() {
        "low" => (KeyStrength::Bits40, LegacyLevel::Low),
        "medium" => (KeyStrength::Bits40, LegacyLevel::ClientCompatible),
        _ => (KeyStrength::Bits128, LegacyLevel::High),
    }
}

/// Strength and level of a session: only `-CryptLevel high` gets one (weaker levels are refused, see
/// `weak_crypt_level_is_refused`).
fn expected_security() -> (KeyStrength, LegacyLevel) {
    let announced = announced_security();
    assert_eq!(
        announced,
        (KeyStrength::Bits128, LegacyLevel::High),
        "40-bit RC4 and level LOW are refused; start xrdp with -CryptLevel high"
    );
    announced
}

/// A fresh, empty pin file for one test; the folder is deleted when the guard is dropped.
fn pin_file(test: &str) -> (tangram_testutil::TestDir, KnownHosts) {
    let dir = tangram_testutil::TestDir::new(&format!("rdp-xrdp-legacy-{test}"));
    let kh = KnownHosts::new(dir.join(KnownHosts::FILE_NAME));
    (dir, kh)
}

fn options(known_hosts: KnownHosts, port: u16) -> ConnectOptions {
    let mut o = ConnectOptions::new(
        "127.0.0.1",
        read("user.txt"),
        Password::new(read("password.txt")),
        known_hosts,
    );
    o.port = port;
    o.size = DesktopSize::new(800, 600, 100);
    o.keyboard_layout = 0x0407;
    o.client_name = "tangram-test".into();
    o.legacy_security = true;
    o
}

struct Run {
    session: RdpSession,
    frame: Arc<SharedFrame>,
    events: Vec<RdpEvent>,
    _client: RdpClient,
}

impl Run {
    fn start(opts: ConnectOptions) -> Self {
        let client = RdpClient::new().unwrap();
        let waker: tangram_rdp::Waker = Arc::new(|| {});
        let frame = SharedFrame::new(waker.clone());
        let session = client.connect(opts, frame.clone(), waker);
        Self {
            session,
            frame,
            events: Vec::new(),
            _client: client,
        }
    }

    fn wait_event(&mut self, limit: Duration, pred: impl Fn(&RdpEvent) -> bool) -> RdpEvent {
        let end = Instant::now() + limit;
        let mut seen = self.events.len();
        while Instant::now() < end {
            self.events.extend(self.session.poll_events());
            if let Some(e) = self.events[seen..].iter().find(|e| pred(e)) {
                return e.clone();
            }
            seen = self.events.len();
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!(
            "no matching event within {limit:?}; state {:?}",
            self.session.state()
        );
    }

    /// Like `wait_event`, but an event that already arrived counts too.
    fn seen_or_wait(&mut self, limit: Duration, pred: impl Fn(&RdpEvent) -> bool) -> RdpEvent {
        self.events.extend(self.session.poll_events());
        if let Some(e) = self.events.iter().find(|e| pred(e)) {
            return e.clone();
        }
        self.wait_event(limit, pred)
    }

    fn wait_prompt(&mut self) -> LegacyPrompt {
        let e = self.wait_event(Duration::from_secs(15), |e| {
            matches!(
                e,
                RdpEvent::LegacySecurity(_) | RdpEvent::State(SessionState::Disconnected(_))
            )
        });
        match e {
            RdpEvent::LegacySecurity(p) => p,
            other => panic!("no legacy prompt: {other:?}"),
        }
    }

    fn wait_connected(&mut self) -> tangram_rdp::ConnectedInfo {
        let e = self.wait_event(Duration::from_secs(20), |e| {
            matches!(
                e,
                RdpEvent::State(SessionState::Connected(_) | SessionState::Disconnected(_))
            )
        });
        match e {
            RdpEvent::State(SessionState::Connected(info)) => info,
            other => panic!("not connected: {other:?}"),
        }
    }

    fn wait_finished(&mut self) -> DisconnectReason {
        let e = self.wait_event(Duration::from_secs(10), |e| {
            matches!(e, RdpEvent::State(SessionState::Disconnected(_)))
        });
        let RdpEvent::State(SessionState::Disconnected(r)) = e else {
            unreachable!()
        };
        let end = Instant::now() + Duration::from_secs(3);
        while !self.session.is_finished() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(self.session.is_finished(), "task still running");
        r
    }

    /// Waits until the image has size `w`×`h` and shows `rgb` near the bottom-right corner (root window).
    fn wait_background(&mut self, w: u16, h: u16, rgb: [u8; 3]) {
        let end = Instant::now() + Duration::from_secs(20);
        let probe = tangram_rdp::Rect::new(w - 10, h - 10, 1, 1);
        loop {
            let px = {
                let s = self.frame.lock();
                (s.size() == (w, h)).then(|| s.copy_rect(probe))
            };
            if let Some(px) = &px
                && px[..3].iter().zip(rgb).all(|(a, b)| a.abs_diff(b) <= 4)
            {
                return;
            }
            assert!(
                Instant::now() < end,
                "background not received: {px:?}, state {:?}, {:?}",
                self.session.state(),
                self.session.stats()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn assert_alive(&mut self) {
        self.events.extend(self.session.poll_events());
        assert!(
            matches!(self.session.state(), SessionState::Connected(_)),
            "{:?}",
            self.session.state()
        );
    }
}

const BACKGROUND: [u8; 3] = [0x1e, 0x50, 0x80];

fn wsl_command(args: &[&str]) -> std::process::Command {
    let distro = std::env::var("TANGRAM_XRDP_DISTRO").unwrap_or_else(|_| "kali-linux".into());
    let mut c = std::process::Command::new("wsl.exe");
    c.args(["-d", &distro, "-u", "root", "--"]).args(args);
    c
}

/// Runs `script` with bash as the test user on its X display (found from its Xorg process). The script goes
/// through stdin, so no shell on the way expands it.
fn x_script(script: &str) {
    let user = read("user.txt");
    let find = format!("pgrep -u {user} -a Xorg | grep -oE ' :[0-9]+' | head -1 | tr -d ' '");
    let out = wsl_command(&["bash", "-c", &find])
        .output()
        .expect("wsl.exe");
    let display = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert!(!display.is_empty(), "the test user has no X session");
    let env_display = format!("DISPLAY={display}");
    let xauth = format!("XAUTHORITY=/home/{user}/.Xauthority");
    let mut child = wsl_command(&[
        "runuser",
        "-u",
        &user,
        "--",
        "env",
        &env_display,
        &xauth,
        "bash",
        "-s",
    ])
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::null())
    .spawn()
    .expect("wsl.exe");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("write");
    let status = child.wait().expect("wsl.exe");
    assert!(status.success(), "x script failed: {status:?}");
}

/// Repaints the root window `rounds` times in changing colours (full-screen updates from the server), then
/// restores the session background.
fn repaint_root(rounds: u32) {
    x_script(&format!(
        "for i in $(seq 1 {rounds}); do\n\
           xsetroot -solid \"#$(printf %02x%02x%02x $((i*37%256)) $((i*91%256)) $((i*53%256)))\"\n\
           sleep 0.02\n\
         done\n\
         xsetroot -solid '#1e5080'\n"
    ));
}

/// Connect, consent, pin, desktop, input, key updates in both directions (more than 4096 packets each, counted
/// on the wire by a loopback proxy), and a second connection that reports the pin. At `-CryptLevel low` the
/// server encrypts nothing: only the client direction is checked then.
#[test]
#[ignore = "needs scripts/test-xrdp-wsl.ps1 -Action Start -Security rdp"]
fn legacy_rc4_session_with_key_updates() {
    let port = xrdp_port();
    let (strength, level) = expected_security();
    let (_pin_dir, kh) = pin_file("session");
    let proxy = Proxy::start(port, false);
    let port = proxy.port;
    let mut run = Run::start(options(kh.clone(), port));
    let prompt = run.wait_prompt();
    assert_eq!(run.session.legacy_prompt(), Some(prompt.clone()));
    assert_eq!((prompt.host.as_str(), prompt.port), ("127.0.0.1", port));
    assert_eq!(prompt.strength, strength);
    assert_eq!(prompt.level, level);
    assert_eq!(prompt.source, ServerKeySource::Proprietary);
    assert_eq!(prompt.key_bits, xrdp_public_key_bits());
    assert!(!prompt.pinned);
    assert_eq!(prompt.previous, None);
    assert_eq!(
        run.session.state(),
        SessionState::Connecting,
        "no credentials before consent: still in the connection sequence"
    );
    run.session.answer_legacy_security(TrustDecision::Always);
    let info = run.wait_connected();
    assert_eq!(info.fingerprint, prompt.fingerprint);
    assert_eq!(
        info.protocol,
        format!("STANDARD_RDP_SECURITY (RC4 {} bit)", strength.bits())
    );
    assert_eq!((info.width, info.height), (800, 600));
    assert_eq!(
        kh.check_key("127.0.0.1", port, PinKind::RsaKey, &prompt.fingerprint)
            .unwrap(),
        KeyPinStatus::Trusted
    );
    run.wait_background(800, 600, BACKGROUND);
    run.seen_or_wait(Duration::from_secs(10), |e| {
        matches!(e, RdpEvent::ResizeSupport(_))
    });

    // Client to server: well over 4096 encrypted packets (one fast-path input PDU each), then a request the
    // server has to decrypt correctly to act on: a resize through the display control channel.
    let before = proxy.client_packets();
    for i in 0..4500u32 {
        let x = u16::try_from(20 + i % 700).unwrap();
        let y = u16::try_from(20 + (i / 7) % 500).unwrap();
        run.session.send_input(&[InputEvent::MouseMove { x, y }]);
        if i % 200 == 0 {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    std::thread::sleep(Duration::from_secs(1));
    run.assert_alive();
    assert!(
        proxy.client_packets() >= before + 4500 && proxy.client_packets() > 4200,
        "encrypted client packets: {before} -> {}",
        proxy.client_packets()
    );
    run.session.resize(DesktopSize::new(1024, 768, 100));
    let resized = run.wait_event(Duration::from_secs(15), |e| {
        matches!(e, RdpEvent::Resized { .. })
    });
    assert_eq!(
        resized,
        RdpEvent::Resized {
            width: 1024,
            height: 768
        }
    );
    run.wait_background(1024, 768, BACKGROUND);

    // Server to client: full-screen repaints until well over 4096 encrypted packets arrived (every one
    // MAC-checked), then the restored background must still decode.
    if level == LegacyLevel::Low {
        repaint_root(20);
        assert_eq!(
            proxy.server_packets(),
            0,
            "level LOW: the server encrypts nothing"
        );
    } else {
        let end = Instant::now() + Duration::from_secs(120);
        while proxy.server_packets() < 4500 {
            assert!(
                Instant::now() < end,
                "{} encrypted server packets, {:?}",
                proxy.server_packets(),
                run.session.stats()
            );
            repaint_root(100);
            run.assert_alive();
        }
    }
    run.wait_background(1024, 768, BACKGROUND);
    run.session
        .send_input(&[InputEvent::MouseMove { x: 500, y: 400 }]);
    run.assert_alive();

    let t = Instant::now();
    run.session.disconnect();
    assert_eq!(run.wait_finished(), DisconnectReason::UserRequested);
    assert!(t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());

    // Second connection: still asked (the library leaves the policy to the app), but marked as pinned.
    let mut run = Run::start(options(kh, port));
    let again = run.wait_prompt();
    assert!(again.pinned);
    assert_eq!(again.fingerprint, prompt.fingerprint);
    run.session.answer_legacy_security(TrustDecision::Once);
    run.wait_connected();
    run.session.disconnect();
    assert_eq!(run.wait_finished(), DisconnectReason::UserRequested);
}

#[test]
#[ignore = "needs scripts/test-xrdp-wsl.ps1 -Action Start -Security rdp"]
fn legacy_reject_stops_before_login_and_pins_nothing() {
    let port = xrdp_port();
    let (_pin_dir, kh) = pin_file("reject");
    let mut run = Run::start(options(kh.clone(), port));
    let prompt = run.wait_prompt();
    run.session.answer_legacy_security(TrustDecision::Reject);
    assert_eq!(
        run.wait_finished(),
        DisconnectReason::LegacySecurityRejected {
            fingerprint: prompt.fingerprint,
            previous: None
        }
    );
    assert_eq!(
        kh.check_key("127.0.0.1", port, PinKind::RsaKey, &prompt.fingerprint)
            .unwrap(),
        KeyPinStatus::Unknown
    );
}

/// Only with `-CryptLevel medium` or `low` (xrdp then selects 40-bit RC4): refused without a prompt; with
/// `high` there is nothing to check.
#[test]
#[ignore = "needs scripts/test-xrdp-wsl.ps1 -Action Start -Security rdp -CryptLevel medium"]
fn weak_crypt_level_is_refused() {
    let port = xrdp_port();
    let announced = announced_security();
    if announced.0 == KeyStrength::Bits128 {
        eprintln!("xrdp runs with -CryptLevel high: nothing to refuse");
        return;
    }
    let (_pin_dir, kh) = pin_file("weak");
    let mut run = Run::start(options(kh, port));
    let r = run.wait_finished();
    assert!(
        matches!(
            r,
            DisconnectReason::LegacyWeakEncryption {
                strength: KeyStrength::Bits40,
                ..
            }
        ),
        "{r:?}"
    );
    assert!(run.session.legacy_prompt().is_none());
}

#[test]
#[ignore = "needs scripts/test-xrdp-wsl.ps1 -Action Start -Security rdp"]
fn legacy_off_is_a_clear_error() {
    let port = xrdp_port();
    let (_pin_dir, kh) = pin_file("off");
    let mut opts = options(kh, port);
    opts.legacy_security = false;
    let mut run = Run::start(opts);
    assert_eq!(run.wait_finished(), DisconnectReason::StandardSecurityOnly);
    assert!(
        !run.events
            .iter()
            .any(|e| matches!(e, RdpEvent::LegacySecurity(_)))
    );
}

// --- xrdp's key file -------------------------------------------------------------------------------------

/// One little-endian byte list from `/etc/xrdp/rsakeys.ini` (`name=0x12,0x34,...`).
fn rsakeys_entry(ini: &str, name: &str) -> Vec<u8> {
    let line = ini
        .lines()
        .find_map(|l| l.trim().strip_prefix(&format!("{name}=")))
        .unwrap_or_else(|| panic!("{name} missing in rsakeys.ini"));
    line.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| u8::from_str_radix(s.trim_start_matches("0x"), 16).expect("hex byte"))
        .collect()
}

fn rsakeys() -> String {
    let out = wsl_command(&["cat", "/etc/xrdp/rsakeys.ini"])
        .output()
        .expect("wsl.exe");
    assert!(out.status.success(), "cannot read rsakeys.ini");
    String::from_utf8(out.stdout).expect("ascii")
}

fn xrdp_public_key_bits() -> u32 {
    let modulus = rsakeys_entry(&rsakeys(), "pub_mod");
    let top = modulus.iter().rposition(|&b| b != 0).expect("modulus");
    u32::try_from(top * 8 + 8).unwrap() - modulus[top].leading_zeros()
}

/// Recovers the client random from the encrypted one with xrdp's private key (5.3.4.1: little-endian).
fn decrypt_client_random(encrypted: &[u8]) -> [u8; 32] {
    use rsa::BoxedUint;
    let ini = rsakeys();
    let modulus = rsakeys_entry(&ini, "pub_mod");
    let n = BoxedUint::from_le_slice_vartime(&modulus);
    let d = BoxedUint::from_le_slice_vartime(&rsakeys_entry(&ini, "pri_exp"));
    let private = rsa::PublicKey::new_unchecked(n.clone(), d);
    let c = BoxedUint::from_le_slice(&encrypted[..modulus.len()], n.bits_precision()).expect("c");
    let m = rsa::hazmat::rsa_encrypt(&private, &c)
        .expect("decrypts")
        .to_le_bytes();
    assert!(m[32..].iter().all(|&b| b == 0), "not xrdp's key");
    m[..32].try_into().expect("32 bytes")
}

// --- recorder --------------------------------------------------------------------------------------------

/// Splits a byte stream into TPKT and fast-path frames; returns the complete ones and keeps the rest.
fn take_frames(buf: &mut Vec<u8>) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    loop {
        let len = match buf.first() {
            Some(3) if buf.len() >= 4 => usize::from(u16::from_be_bytes([buf[2], buf[3]])),
            Some(b) if b & 3 == 0 && buf.len() >= 2 => {
                if buf[1] & 0x80 == 0 {
                    usize::from(buf[1])
                } else if buf.len() >= 3 {
                    usize::from(u16::from_be_bytes([buf[1] & 0x7f, buf[2]]))
                } else {
                    break;
                }
            }
            _ => break,
        };
        if len == 0 || buf.len() < len {
            break;
        }
        frames.push(buf.drain(..len).collect());
    }
    frames
}

/// Security header flags of a slow-path MCS Send Data PDU, if it has one in this position.
fn slow_path_security_flags(frame: &[u8]) -> Option<u16> {
    // TPKT (4), X.224 data (3), MCS: choice byte, initiator (2), channel (2), priority (1), PER length.
    if frame.first() != Some(&3) || frame.len() < 17 {
        return None;
    }
    let choice = frame[7] >> 2;
    if choice != 25 && choice != 26 {
        return None;
    }
    let at = security_header_at(frame);
    frame
        .get(at..at + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
}

/// Offset of the security header in a slow-path MCS Send Data PDU (layout as in MS-RDPBCGR 4.1.9).
fn security_header_at(frame: &[u8]) -> usize {
    if frame[13] & 0x80 == 0 { 14 } else { 15 }
}

const SEC_EXCHANGE_PKT: u16 = 0x0001;
const SEC_ENCRYPT: u16 = 0x0008;

/// Encrypted slow-path (Security Header with `SEC_ENCRYPT`) or fast-path frame (flag `0x2` in bits 6-7).
fn is_encrypted_frame(frame: &[u8]) -> bool {
    match frame.first() {
        Some(3) => slow_path_security_flags(frame).is_some_and(|f| f & SEC_ENCRYPT != 0),
        Some(b) => (b >> 6) & 0x2 != 0,
        None => false,
    }
}

#[derive(Default)]
struct Recording {
    server: Vec<Vec<u8>>,
    client: Vec<Vec<u8>>,
}

/// Loopback proxy that counts the last connection's encrypted frames per direction and, if asked, keeps them
/// in memory (the client connects twice: TLS first, then Standard RDP Security).
struct Proxy {
    port: u16,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
}

struct Shared {
    /// Keep the frames (the recorder); otherwise only count.
    keep: bool,
    recording: Mutex<Recording>,
    encrypted_from_server: AtomicUsize,
    encrypted_from_client: AtomicUsize,
    /// Number of the connection being recorded; frames of earlier ones are dropped.
    connection: AtomicUsize,
}

fn pump(
    mut from: TcpStream,
    mut to: TcpStream,
    shared: Arc<Shared>,
    server_side: bool,
    connection: usize,
) {
    let mut buf = Vec::new();
    let mut chunk = vec![0u8; 65536];
    loop {
        let n = match from.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if to.write_all(&chunk[..n]).is_err() {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        let frames = take_frames(&mut buf);
        if shared.connection.load(Ordering::SeqCst) != connection {
            continue;
        }
        let counter = if server_side {
            &shared.encrypted_from_server
        } else {
            &shared.encrypted_from_client
        };
        let encrypted = frames.iter().filter(|f| is_encrypted_frame(f)).count();
        counter.fetch_add(encrypted, Ordering::SeqCst);
        if shared.keep {
            let mut r = shared.recording.lock().unwrap();
            if server_side {
                r.server.extend(frames);
            } else {
                r.client.extend(frames);
            }
        }
    }
    let _ = to.shutdown(Shutdown::Write);
}

impl Proxy {
    fn start(target: u16, keep: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let shared = Arc::new(Shared {
            keep,
            recording: Mutex::new(Recording::default()),
            encrypted_from_server: AtomicUsize::new(0),
            encrypted_from_client: AtomicUsize::new(0),
            connection: AtomicUsize::new(0),
        });
        let stop = Arc::new(AtomicBool::new(false));
        {
            let (shared, stop) = (shared.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let Ok((client, _)) = listener.accept() else {
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    };
                    client.set_nonblocking(false).unwrap();
                    let server = TcpStream::connect(("127.0.0.1", target)).unwrap();
                    let connection = shared.connection.fetch_add(1, Ordering::SeqCst) + 1;
                    *shared.recording.lock().unwrap() = Recording::default();
                    shared.encrypted_from_server.store(0, Ordering::SeqCst);
                    shared.encrypted_from_client.store(0, Ordering::SeqCst);
                    let (c2, s2) = (client.try_clone().unwrap(), server.try_clone().unwrap());
                    let (sh1, sh2) = (shared.clone(), shared.clone());
                    std::thread::spawn(move || pump(server, c2, sh1, true, connection));
                    std::thread::spawn(move || pump(client, s2, sh2, false, connection));
                }
            });
        }
        Self { port, shared, stop }
    }
}

impl Proxy {
    fn server_packets(&self) -> usize {
        self.shared.encrypted_from_server.load(Ordering::SeqCst)
    }

    fn client_packets(&self) -> usize {
        self.shared.encrypted_from_client.load(Ordering::SeqCst)
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Records a real exchange through a loopback proxy and writes the server-to-client test vectors
/// (`legacy-vectors.txt` in the test folder): the MCS Connect Response (server random, key), the client random,
/// the first encrypted server frames and the first ones after the server's key update (packet 4097).
#[test]
#[ignore = "needs scripts/test-xrdp-wsl.ps1 -Action Start -Security rdp; writes legacy-vectors.txt"]
fn record_server_vectors() {
    let port = xrdp_port();
    let (strength, level) = expected_security();
    let proxy = Proxy::start(port, true);
    let (_pin_dir, kh) = pin_file("record");
    let mut run = Run::start(options(kh, proxy.port));
    run.wait_prompt();
    run.session.answer_legacy_security(TrustDecision::Once);
    run.wait_connected();
    run.wait_background(800, 600, BACKGROUND);
    let end = Instant::now() + Duration::from_secs(120);
    while proxy.server_packets() < 4200 {
        assert!(
            Instant::now() < end,
            "only {} encrypted server packets",
            proxy.server_packets()
        );
        repaint_root(100);
        run.assert_alive();
    }
    run.wait_background(800, 600, BACKGROUND);
    run.session.disconnect();
    assert_eq!(run.wait_finished(), DisconnectReason::UserRequested);

    let recording = std::mem::take(&mut *proxy.shared.recording.lock().unwrap());
    // Client side: only the Security Exchange PDU is used (the encrypted client random); nothing else of the
    // client's traffic is written anywhere.
    let exchange = recording
        .client
        .iter()
        .find(|f| slow_path_security_flags(f).is_some_and(|fl| fl & SEC_EXCHANGE_PKT != 0))
        .expect("Security Exchange PDU");
    let at = security_header_at(exchange);
    // flags (2), flagsHi (2), length (4), encrypted random.
    let client_random = decrypt_client_random(&exchange[at + 8..]);

    // Server side: the MCS Connect Response is the first frame with an MCS Connect-Response tag (0x7f 0x66).
    let connect_response = recording
        .server
        .iter()
        .find(|f| f.get(7..9) == Some(&[0x7f, 0x66]))
        .expect("MCS Connect Response");
    let encrypted: Vec<&Vec<u8>> = recording
        .server
        .iter()
        .filter(|f| is_encrypted_frame(f))
        .collect();
    assert!(encrypted.len() > 4100, "{}", encrypted.len());
    let mut out = String::new();
    let _ = writeln!(
        out,
        "# tangram-rdp legacy: recorded xrdp exchange (server to client only)"
    );
    let _ = writeln!(out, "strength={}", strength.bits());
    let _ = writeln!(out, "level={level:?}");
    let _ = writeln!(out, "encrypted_server_packets={}", encrypted.len());
    let _ = writeln!(out, "connect_response={}", hex(connect_response));
    let _ = writeln!(out, "client_random={}", hex(&client_random));
    for (i, f) in encrypted.iter().enumerate().take(3) {
        let _ = writeln!(out, "packet_{}={}", i + 1, hex(f));
    }
    for (i, f) in encrypted.iter().enumerate().skip(4096).take(2) {
        let _ = writeln!(out, "packet_{}={}", i + 1, hex(f));
    }
    std::fs::write(test_dir().join("legacy-vectors.txt"), out).unwrap();
}
