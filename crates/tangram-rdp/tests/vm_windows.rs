//! Probes against a real Windows RDP server. Ignored by default and skipped unless the access files
//! exist in `%TEMP%\tangram-rdp-vm\` (`host.txt`, `user.txt`, `password.txt`; never in the repository):
//!
//! ```text
//! cargo test -p tangram-rdp --test vm_windows -- --ignored --test-threads=1 --nocapture
//! ```
//!
//! Windows client editions allow one session per user: run one test at a time and never next to a GUI session
//! to the same machine. Images (BMP) go to `TANGRAM_RDP_VM_SHOTS` if set (look at them, do not commit them: they
//! may show the account name).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tangram_rdp::{
    ConnectOptions, DesktopSize, InputEvent, KnownHosts, MouseButton, Password, RdpClient,
    RdpEvent, RdpSession, SessionState, SharedFrame, TrustDecision,
};

const W: u16 = 1024;
const H: u16 = 768;

fn access_dir() -> PathBuf {
    std::env::temp_dir().join("tangram-rdp-vm")
}

fn read(name: &str) -> Option<String> {
    let s = std::fs::read_to_string(access_dir().join(name)).ok()?;
    // Files written by PowerShell may start with a byte order mark.
    Some(s.trim_start_matches('\u{feff}').trim().to_owned())
}

/// Connect options for the VM, or `None` (test skipped) without the access files.
fn options() -> Option<(ConnectOptions, tangram_testutil::TestDir)> {
    let host = read("host.txt")?;
    let user = read("user.txt")?;
    let password = read("password.txt")?;
    assert!(
        !matches!(host.as_str(), "localhost" | "192.168.1.17") && !host.starts_with("127."),
        "never RDP to the machine running the tests"
    );
    let dir = tangram_testutil::TestDir::new("rdp-vm");
    let (domain, user) = match user.split_once('\\') {
        Some((d, u)) => (Some(d.to_owned()), u.to_owned()),
        None => (None, user),
    };
    let mut o = ConnectOptions::new(
        host,
        user,
        Password::new(password),
        KnownHosts::new(dir.join(KnownHosts::FILE_NAME)),
    );
    o.domain = domain;
    o.size = DesktopSize::new(W, H, 100);
    o.keyboard_layout = std::env::var("TANGRAM_RDP_VM_LAYOUT")
        .ok()
        .and_then(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        .unwrap_or(0x0407);
    o.client_name = "tangram-test".into();
    o.clipboard = true;
    Some((o, dir))
}

struct Run {
    session: RdpSession,
    frame: Arc<SharedFrame>,
    events: Vec<RdpEvent>,
    shots: Option<PathBuf>,
    _client: RdpClient,
}

impl Run {
    fn connect(opts: ConnectOptions) -> Self {
        let client = RdpClient::new().unwrap();
        let waker: tangram_rdp::Waker = Arc::new(|| {});
        let frame = SharedFrame::new(waker.clone());
        let session = client.connect(opts, frame.clone(), waker);
        let shots = std::env::var_os("TANGRAM_RDP_VM_SHOTS").map(PathBuf::from);
        if let Some(d) = &shots {
            std::fs::create_dir_all(d).unwrap();
        }
        let mut run = Self {
            session,
            frame,
            events: Vec::new(),
            shots,
            _client: client,
        };
        let end = Instant::now() + Duration::from_secs(40);
        loop {
            run.events.extend(run.session.poll_events());
            match run.session.state() {
                SessionState::AwaitingTrust(_) => {
                    run.session.answer_certificate(TrustDecision::Once)
                }
                SessionState::Connected(_) => break,
                SessionState::Disconnected(r) => panic!("not connected: {r:?}"),
                _ => {}
            }
            assert!(Instant::now() < end, "connect timed out");
            std::thread::sleep(Duration::from_millis(20));
        }
        run
    }

    fn send(&self, events: &[InputEvent]) {
        self.session.send_input(events);
    }

    /// Lets the server paint for `d` (events are drained).
    fn settle(&mut self, d: Duration) {
        let end = Instant::now() + d;
        while Instant::now() < end {
            self.events.extend(self.session.poll_events());
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !self.session.is_finished(),
            "session ended: {:?}",
            self.session.state()
        );
    }

    fn pixels(&self) -> Vec<u8> {
        self.frame.lock().pixels().to_vec()
    }

    /// Writes the image as a 32-bit BMP (`TANGRAM_RDP_VM_SHOTS` only).
    fn shot(&self, name: &str) {
        let Some(dir) = &self.shots else { return };
        let (w, h, px) = {
            let s = self.frame.lock();
            let (w, h) = s.size();
            (u32::from(w), u32::from(h), s.pixels().to_vec())
        };
        let mut bmp = Vec::with_capacity(54 + px.len());
        let size = 54 + px.len() as u32;
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&size.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&(w as i32).to_le_bytes());
        bmp.extend_from_slice(&(-(h as i32)).to_le_bytes());
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&32u16.to_le_bytes());
        bmp.extend_from_slice(&[0; 24]);
        for p in px.as_chunks::<4>().0 {
            bmp.extend_from_slice(&[p[2], p[1], p[0], 0xFF]);
        }
        std::fs::write(dir.join(format!("{name}.bmp")), bmp).unwrap();
    }
}

/// Fraction of pixels that differ between two images of the same size.
fn changed(a: &[u8], b: &[u8]) -> f64 {
    let n = a.len().min(b.len()) / 4;
    let diff = a
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .filter(|(x, y)| x[..3].iter().zip(&y[..3]).any(|(p, q)| p.abs_diff(*q) > 24))
        .count();
    diff as f64 / n.max(1) as f64
}

fn click(button: MouseButton, x: u16, y: u16) -> Vec<InputEvent> {
    vec![
        InputEvent::MouseButton {
            button,
            pressed: true,
            x,
            y,
        },
        InputEvent::MouseButton {
            button,
            pressed: false,
            x,
            y,
        },
    ]
}

/// Probe: right click on an empty spot of the desktop and report how much of the image changed.
/// Only checks that the screen reacted at all; the menu itself can take ~0.8 s or longer right after
/// logon, so look at the saved image (`TANGRAM_RDP_VM_SHOTS`) ; `click_variants` with `TANGRAM_RDP_VM_TIMING` measures when it appears.
#[test]
#[ignore = "needs a Windows RDP server (%TEMP%\\tangram-rdp-vm)"]
fn right_click_on_the_desktop_probe() {
    let Some((opts, _dir)) = options() else {
        eprintln!("skipped: no access files");
        return;
    };
    let mut run = Run::connect(opts);
    run.settle(Duration::from_secs(6));
    run.shot("00-desktop");
    let (x, y) = (W / 2, H / 3);
    run.send(&[InputEvent::MouseMove { x, y }]);
    run.settle(Duration::from_millis(500));
    let before = run.pixels();
    run.send(&click(MouseButton::Right, x, y));
    run.settle(Duration::from_secs(2));
    run.shot("01-right-click");
    let after = run.pixels();
    let c = changed(&before, &after);
    eprintln!("right click changed {:.2} % of the image", c * 100.0);
    // Close the menu again.
    run.send(&[
        InputEvent::Key {
            scancode: 0x01,
            extended: false,
            pressed: true,
        },
        InputEvent::Key {
            scancode: 0x01,
            extended: false,
            pressed: false,
        },
    ]);
    run.settle(Duration::from_secs(1));
    run.session.disconnect();
    run.settle_end();
    assert!(c > 0.002, "the screen did not change after the right click");
}

impl Run {
    fn settle_end(&mut self) {
        let end = Instant::now() + Duration::from_secs(5);
        while !self.session.is_finished() && Instant::now() < end {
            self.events.extend(self.session.poll_events());
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Bounding box of the pixels that differ (for the probe output).
fn diff_box(a: &[u8], b: &[u8]) -> Option<(usize, usize, usize, usize)> {
    let mut bb: Option<(usize, usize, usize, usize)> = None;
    for (i, (x, y)) in a
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .enumerate()
    {
        if x[..3].iter().zip(&y[..3]).any(|(p, q)| p.abs_diff(*q) > 24) {
            let (px, py) = (i % usize::from(W), i / usize::from(W));
            bb = Some(match bb {
                None => (px, py, px, py),
                Some((l, t, r, b)) => (l.min(px), t.min(py), r.max(px), b.max(py)),
            });
        }
    }
    bb
}

fn key(scancode: u8, extended: bool) -> Vec<InputEvent> {
    vec![
        InputEvent::Key {
            scancode,
            extended,
            pressed: true,
        },
        InputEvent::Key {
            scancode,
            extended,
            pressed: false,
        },
    ]
}

/// One probe step: pointer to (x, y), `f`, image `name`, print what changed, Esc.
fn step(run: &mut Run, name: &str, x: u16, y: u16, f: &dyn Fn(&Run)) {
    run.send(&[InputEvent::MouseMove { x: x - 5, y: y - 5 }]);
    run.settle(Duration::from_millis(200));
    run.send(&[InputEvent::MouseMove { x, y }]);
    run.settle(Duration::from_millis(500));
    let before = run.pixels();
    f(run);
    run.settle(Duration::from_millis(1500));
    let after = run.pixels();
    run.shot(name);
    eprintln!(
        "{name}: changed {:.2} %, box {:?}",
        changed(&before, &after) * 100.0,
        diff_box(&before, &after)
    );
    run.send(&key(0x01, false));
    run.settle(Duration::from_millis(800));
}

/// Probe: several ways to click, each followed by an image and Esc. Prints what changed.
#[test]
#[ignore = "needs a Windows RDP server (%TEMP%\\tangram-rdp-vm)"]
fn click_variants() {
    let Some((opts, _dir)) = options() else {
        eprintln!("skipped: no access files");
        return;
    };
    let mut run = Run::connect(opts);
    run.settle(Duration::from_secs(5));
    let (x, y) = (700, 450);
    if std::env::var_os("TANGRAM_RDP_VM_TIMING").is_some() {
        // How long until a context menu shows in the image (one PDU, as the app sends a quick click).
        run.send(&key(0x01, false));
        run.settle(Duration::from_secs(2));
        let base = run.pixels();
        run.send(&[InputEvent::MouseMove { x: 300, y: 500 }]);
        run.settle(Duration::from_millis(500));
        let t = Instant::now();
        run.send(&click(MouseButton::Right, 300, 500));
        for i in 0..12 {
            run.settle(Duration::from_millis(250));
            let now = run.pixels();
            eprintln!(
                "t+{:>4} ms: changed {:.2} %, box {:?}",
                t.elapsed().as_millis(),
                changed(&base, &now) * 100.0,
                diff_box(&base, &now)
            );
            if i == 11 {
                run.shot("t-late");
            }
        }
        run.send(&key(0x01, false));
        run.settle(Duration::from_secs(1));
        run.session.disconnect();
        run.settle_end();
        return;
    }
    step(&mut run, "v1-right-one-pdu", x, y, &|r| {
        r.send(&click(MouseButton::Right, x, y))
    });
    step(&mut run, "v2-right-two-pdus", x, y, &|r| {
        r.send(&click(MouseButton::Right, x, y)[..1]);
        std::thread::sleep(Duration::from_millis(120));
        r.send(&click(MouseButton::Right, x, y)[1..]);
    });
    step(&mut run, "v3-right-two-pdus-moves", x, y, &|r| {
        r.send(&[InputEvent::MouseMove { x, y }]);
        r.send(&click(MouseButton::Right, x, y)[..1]);
        std::thread::sleep(Duration::from_millis(120));
        r.send(&[InputEvent::MouseMove { x, y }]);
        r.send(&click(MouseButton::Right, x, y)[1..]);
    });
    // Keyboard as a control: the Windows key opens the start menu.
    step(&mut run, "v4-win-key", x, y, &|r| r.send(&key(0x5B, true)));
    run.session.disconnect();
    run.settle_end();
}

/// Probe: connects with the layout of `TANGRAM_RDP_VM_LAYOUT` (default 0x0407), saves an image of the
/// desktop (the taskbar shows the session's input language) and, with `TANGRAM_RDP_VM_LOGOFF`, logs the session off
/// (Win+R, `logoff`, Enter) so that the next connection gets a fresh session.
#[test]
#[ignore = "needs a Windows RDP server (%TEMP%\\tangram-rdp-vm)"]
fn layout_probe() {
    let Some((opts, _dir)) = options() else {
        eprintln!("skipped: no access files");
        return;
    };
    let name = format!("layout-{:04x}", opts.keyboard_layout);
    let mut run = Run::connect(opts);
    run.settle(Duration::from_secs(25));
    run.shot(&name);
    if std::env::var_os("TANGRAM_RDP_VM_LOGOFF").is_some() {
        let win_r = [
            InputEvent::Key {
                scancode: 0x5B,
                extended: true,
                pressed: true,
            },
            InputEvent::Key {
                scancode: 0x13,
                extended: false,
                pressed: true,
            },
            InputEvent::Key {
                scancode: 0x13,
                extended: false,
                pressed: false,
            },
            InputEvent::Key {
                scancode: 0x5B,
                extended: true,
                pressed: false,
            },
        ];
        run.send(&win_r);
        run.settle(Duration::from_secs(2));
        // "logoff" + Enter: the same keys on US and German layouts.
        for sc in [0x26, 0x18, 0x22, 0x18, 0x21, 0x21, 0x1C] {
            run.send(&key(sc, false));
            run.settle(Duration::from_millis(60));
        }
        let end = Instant::now() + Duration::from_secs(20);
        while !run.session.is_finished() && Instant::now() < end {
            run.events.extend(run.session.poll_events());
            std::thread::sleep(Duration::from_millis(50));
        }
        eprintln!("after logoff: {:?}", run.session.state());
        return;
    }
    run.session.disconnect();
    run.settle_end();
}

/// One connection attempt for [`reconnect_probe`]: the session (if it got that far) and how it ended up.
struct Attempt {
    client: RdpClient,
    session: RdpSession,
}

fn attempt(opts: ConnectOptions, label: &str) -> Attempt {
    let client = RdpClient::new().unwrap();
    let waker: tangram_rdp::Waker = Arc::new(|| {});
    let session = client.connect(opts, SharedFrame::new(waker.clone()), waker);
    let end = Instant::now() + Duration::from_secs(40);
    let result = loop {
        let _ = session.poll_events();
        match session.state() {
            SessionState::AwaitingTrust(_) => session.answer_certificate(TrustDecision::Once),
            SessionState::Connected(_) => break Ok(()),
            SessionState::Disconnected(r) => break Err(r),
            _ => {}
        }
        assert!(Instant::now() < end, "{label}: connect timed out");
        std::thread::sleep(Duration::from_millis(20));
    };
    eprintln!("== {label}: {result:?}");
    if let Err(tangram_rdp::DisconnectReason::AuthenticationFailed { .. }) = &result {
        panic!("{label}: logon failed, stopping (no further attempts)");
    }
    Attempt { client, session }
}

/// Waits up to `d` and reports whether (and why) the session ended in the meantime.
fn watch(a: &Attempt, label: &str, d: Duration) {
    let end = Instant::now() + d;
    while Instant::now() < end && !a.session.is_finished() {
        let _ = a.session.poll_events();
        std::thread::sleep(Duration::from_millis(50));
    }
    eprintln!(
        "== {label} after {} s: {:?}",
        d.as_secs(),
        a.session.state()
    );
}

/// Probe: reconnects to the user's existing session in the ways the app does. Run with
/// `TANGRAM_RDP_TRACE=1` to see the activation PDUs (type names only):
///
/// 1. connect (whatever state the session is in),
/// 2. a second connection while the first one holds the session (takeover),
/// 3. clean disconnect, then reconnect (disconnected session),
/// 4. connection dropped without a disconnect (runtime shut down, socket closed), then reconnect.
///
/// The session stays (no logoff); the last connection disconnects cleanly.
#[test]
#[ignore = "needs a Windows RDP server (%TEMP%\\tangram-rdp-vm)"]
fn reconnect_probe() {
    let Some((opts, _dir)) = options() else {
        eprintln!("skipped: no access files");
        return;
    };
    let first = attempt(opts.clone(), "1 connect");
    watch(&first, "1 connect", Duration::from_secs(5));

    let second = attempt(opts.clone(), "2 takeover");
    watch(&second, "2 takeover", Duration::from_secs(8));
    watch(&first, "1 (taken over)", Duration::from_secs(1));
    drop(first);

    second.session.disconnect();
    watch(&second, "2 disconnect", Duration::from_secs(5));
    drop(second);
    std::thread::sleep(Duration::from_secs(2));

    let third = attempt(opts.clone(), "3 reconnect after disconnect");
    watch(
        &third,
        "3 reconnect after disconnect",
        Duration::from_secs(8),
    );
    // Gone without a Shutdown Request: the runtime stops first, the socket closes.
    let Attempt { client, session } = third;
    drop(client);
    drop(session);
    std::thread::sleep(Duration::from_secs(3));

    let fourth = attempt(opts, "4 reconnect after dropped connection");
    watch(
        &fourth,
        "4 reconnect after dropped connection",
        Duration::from_secs(8),
    );
    fourth.session.disconnect();
    watch(&fourth, "4 disconnect", Duration::from_secs(5));
}

/// Probe: like [`reconnect_probe`], with the options the app uses (client name `tangram`, license
/// cache, a block-sized desktop at 150 %), and changing desktop sizes between the connections.
#[test]
#[ignore = "needs a Windows RDP server (%TEMP%\\tangram-rdp-vm)"]
fn app_options_probe() {
    let Some((mut opts, dir)) = options() else {
        eprintln!("skipped: no access files");
        return;
    };
    opts.client_name = "tangram".into();
    opts.licenses = Some(tangram_rdp::LicenseStore::new(
        dir.join("rdp_licenses.toml"),
    ));
    opts.size = DesktopSize::new(1600, 900, 150);
    let first = attempt(opts.clone(), "5 reconnect, other size");
    watch(&first, "5 reconnect, other size", Duration::from_secs(6));

    let mut small = opts.clone();
    small.size = DesktopSize::new(W, H, 100);
    let second = attempt(small, "6 takeover, other size");
    watch(&second, "6 takeover, other size", Duration::from_secs(8));
    watch(&first, "5 (taken over)", Duration::from_secs(1));
    drop(first);
    second.session.disconnect();
    watch(&second, "6 disconnect", Duration::from_secs(5));
}

/// Probe: a resize right after connecting, as the app does when the block's size settles: the
/// Deactivation-Reactivation Sequence may meet the server's logon notification. `TANGRAM_RDP_VM_RESIZE_MS`: delay
/// after `Connected` (default: requested before, sent as soon as the channel is open).
#[test]
#[ignore = "needs a Windows RDP server (%TEMP%\\tangram-rdp-vm)"]
fn resize_after_connect_probe() {
    let Some((opts, _dir)) = options() else {
        eprintln!("skipped: no access files");
        return;
    };
    let delay = std::env::var("TANGRAM_RDP_VM_RESIZE_MS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok());
    let client = RdpClient::new().unwrap();
    let waker: tangram_rdp::Waker = Arc::new(|| {});
    let session = client.connect(opts, SharedFrame::new(waker.clone()), waker);
    let other = DesktopSize::new(1280, 720, 100);
    if delay.is_none() {
        session.resize(other);
    }
    let end = Instant::now() + Duration::from_secs(40);
    let mut connected = None;
    let mut resized = false;
    let mut resize_sent = delay.is_none();
    loop {
        for e in session.poll_events() {
            if let RdpEvent::Resized { width, height } = e {
                eprintln!("== resized to {width}x{height}");
                resized = true;
            }
        }
        match session.state() {
            SessionState::AwaitingTrust(_) => session.answer_certificate(TrustDecision::Once),
            SessionState::Connected(_) if connected.is_none() => {
                eprintln!("== connected");
                connected = Some(Instant::now());
            }
            SessionState::Disconnected(r) => {
                if let tangram_rdp::DisconnectReason::AuthenticationFailed { .. } = r {
                    panic!("logon failed, stopping");
                }
                eprintln!("== ended: {r:?}");
                break;
            }
            _ => {}
        }
        if !resize_sent
            && let (Some(at), Some(ms)) = (connected, delay)
            && at.elapsed() >= Duration::from_millis(ms)
        {
            session.resize(other);
            resize_sent = true;
        }
        if connected.is_some_and(|at| at.elapsed() > Duration::from_secs(10)) && resized {
            break;
        }
        if Instant::now() > end {
            eprintln!("== no resize within 40 s");
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    session.disconnect();
    let end = Instant::now() + Duration::from_secs(5);
    while !session.is_finished() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn press(scancode: u8, pressed: bool) -> InputEvent {
    InputEvent::Key {
        scancode,
        extended: false,
        pressed,
    }
}

/// Probe: what Windows does with the key sequences the app sends when
/// a local shortcut takes Alt+M or Ctrl+Alt+Arrow (Alt goes to the session at once, then a Ctrl tap), in
/// Notepad. Control: Alt alone, which shows Notepad's access keys. Reports the changed share of the image per
/// step; look at the images (`TANGRAM_RDP_VM_SHOTS`).
#[test]
#[ignore = "needs a Windows RDP server (%TEMP%\\tangram-rdp-vm)"]
fn local_shortcut_alt_probe() {
    const ALT: u8 = 0x38;
    const CTRL: u8 = 0x1D;
    let Some((opts, _dir)) = options() else {
        eprintln!("skipped: no access files");
        return;
    };
    let mut run = Run::connect(opts);
    run.settle(Duration::from_secs(4));
    // Win+R, "notepad", Enter (the same keys on US and German layouts).
    run.send(&[
        InputEvent::Key {
            scancode: 0x5B,
            extended: true,
            pressed: true,
        },
        press(0x13, true),
        press(0x13, false),
        InputEvent::Key {
            scancode: 0x5B,
            extended: true,
            pressed: false,
        },
    ]);
    run.settle(Duration::from_secs(2));
    for sc in [0x31, 0x18, 0x14, 0x12, 0x19, 0x1E, 0x20, 0x1C] {
        run.send(&key(sc, false));
        run.settle(Duration::from_millis(60));
    }
    run.settle(Duration::from_secs(4));
    run.shot("alt-00-notepad");
    let steps: [(&str, Vec<InputEvent>); 3] = [
        (
            "alt-01-alt-m",
            vec![
                press(ALT, true),
                press(CTRL, true),
                press(CTRL, false),
                press(ALT, false),
            ],
        ),
        (
            "alt-02-ctrl-alt-arrow",
            vec![
                press(CTRL, true),
                press(ALT, true),
                press(ALT, false),
                press(CTRL, false),
            ],
        ),
        (
            "alt-03-alt-alone",
            vec![press(ALT, true), press(ALT, false)],
        ),
    ];
    for (name, keys) in steps {
        let before = run.pixels();
        for k in keys {
            run.send(&[k]);
            run.settle(Duration::from_millis(40));
        }
        run.settle(Duration::from_millis(1500));
        run.shot(name);
        eprintln!(
            "{name}: {:.3} % changed, box {:?}",
            changed(&before, &run.pixels()) * 100.0,
            diff_box(&before, &run.pixels())
        );
    }
    // Esc (leaves the menu), Alt+F4 (closes Notepad; nothing was typed).
    run.send(&key(0x01, false));
    run.settle(Duration::from_millis(500));
    run.send(&[
        press(ALT, true),
        press(0x3E, true),
        press(0x3E, false),
        press(ALT, false),
    ]);
    run.settle(Duration::from_secs(2));
    run.shot("alt-04-closed");
    run.session.disconnect();
    run.settle_end();
}
