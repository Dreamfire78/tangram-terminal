//! Tests against the xrdp test server in WSL. Ignored by default; run with
//!
//! ```text
//! powershell -ExecutionPolicy Bypass -File scripts\test-xrdp-wsl.ps1 -Action Start
//! cargo test -p tangram-rdp --test wsl_xrdp -- --ignored --test-threads=1
//! powershell -ExecutionPolicy Bypass -File scripts\test-xrdp-wsl.ps1 -Action Stop
//! ```
//!
//! Started with `-Security tls` (default). Never against port 3389 (the Windows host itself).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use tangram_rdp::{
    ConnectOptions, DesktopSize, DisconnectReason, Fingerprint, InputEvent, KnownHosts, Password,
    PinStatus, RdpClient, RdpEvent, RdpSession, ResizeSupport, SecurityMode, SessionState,
    SharedFrame, TrustDecision,
};

use common::wsl_command;

fn read(name: &str) -> String {
    common::read(name, "start scripts/test-xrdp-wsl.ps1 first")
}

fn pin_file(test: &str) -> (tangram_testutil::TestDir, KnownHosts) {
    common::pin_file("rdp-xrdp-", test)
}

fn options(known_hosts: KnownHosts) -> ConnectOptions {
    let port: u16 = read("port.txt").parse().expect("port");
    assert_ne!(port, 3389, "port 3389 is the Windows host's own desktop");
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
    o
}

fn expected_pin() -> Fingerprint {
    Fingerprint::from_hex(&read("cert-sha256.txt")).expect("cert-sha256.txt")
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

    /// Polls events until `pred` matches one (returns it) or the time is up.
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
            "no matching event within {limit:?}; state {:?}, events {:?}",
            self.session.state(),
            self.events
        );
    }

    /// Polls events for `span` and fails if one matches `pred`.
    fn expect_no_event(&mut self, span: Duration, pred: impl Fn(&RdpEvent) -> bool) {
        let end = Instant::now() + span;
        while Instant::now() < end {
            self.events.extend(self.session.poll_events());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !self.events.iter().any(pred),
            "unexpected event within {span:?}: {:?}",
            self.events
        );
    }

    fn wait_state(
        &mut self,
        limit: Duration,
        pred: impl Fn(&SessionState) -> bool,
    ) -> SessionState {
        match self.wait_event(limit, |e| matches!(e, RdpEvent::State(s) if pred(s))) {
            RdpEvent::State(s) => s,
            _ => unreachable!(),
        }
    }

    fn wait_finished(&mut self) -> DisconnectReason {
        match self.wait_state(Duration::from_secs(10), SessionState::is_finished) {
            SessionState::Disconnected(r) => {
                let end = Instant::now() + Duration::from_secs(3);
                while !self.session.is_finished() && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(10));
                }
                assert!(self.session.is_finished(), "task still running");
                r
            }
            _ => unreachable!(),
        }
    }

    /// Waits until the image has size `w`×`h` and shows the session background (#1e5080, startwm.sh) near
    /// the bottom-right corner, far from the windows. RemoteFX is lossy: a few steps per channel.
    fn wait_desktop(&mut self, w: u16, h: u16) {
        let end = Instant::now() + Duration::from_secs(20);
        let probe = tangram_rdp::Rect::new(w - 10, h - 10, 1, 1);
        loop {
            let px = {
                let s = self.frame.lock();
                (s.size() == (w, h)).then(|| s.copy_rect(probe))
            };
            if let Some(px) = &px
                && px[..3]
                    .iter()
                    .zip([0x1e_u8, 0x50, 0x80])
                    .all(|(a, b)| a.abs_diff(b) <= 4)
            {
                return;
            }
            assert!(
                Instant::now() < end,
                "desktop not received: {px:?}, {:?}",
                self.session.stats()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
#[ignore = "needs scripts/test-xrdp-wsl.ps1 -Action Start"]
fn unknown_certificate_trusted_always_then_silent_and_desktop_arrives() {
    let (_pin_dir, kh) = pin_file("always");
    let pin = expected_pin();
    let mut run = Run::start(options(kh.clone()));
    let state = run.wait_state(Duration::from_secs(10), |s| {
        matches!(s, SessionState::AwaitingTrust(_))
    });
    let SessionState::AwaitingTrust(prompt) = state else {
        unreachable!()
    };
    assert_eq!(prompt.fingerprint, pin);
    assert_eq!(prompt.previous, None);
    assert_eq!(prompt.port, read("port.txt").parse::<u16>().unwrap());
    run.session.answer_certificate(TrustDecision::Always);
    let SessionState::Connected(info) = run.wait_state(Duration::from_secs(20), |s| {
        matches!(
            s,
            SessionState::Connected(_) | SessionState::Disconnected(_)
        )
    }) else {
        panic!("not connected: {:?}", run.session.state());
    };
    assert_eq!(info.fingerprint, pin);
    assert_eq!(
        info.protocol, "SSL",
        "xrdp has no NLA: plain TLS is selected"
    );
    assert_eq!((info.width, info.height), (800, 600));
    assert_eq!(
        kh.check("127.0.0.1", prompt.port, &pin).unwrap(),
        PinStatus::Trusted
    );

    run.wait_desktop(800, 600);
    {
        let s = run.frame.lock();
        // Background of the test session is #1e5080 (startwm.sh), far from the windows. RemoteFX is lossy.
        let px = s.copy_rect(tangram_rdp::Rect::new(790, 590, 1, 1));
        let close = px[..3]
            .iter()
            .zip([0x1e_u8, 0x50, 0x80])
            .all(|(a, b)| a.abs_diff(b) <= 4);
        assert!(close, "RGBA order / colour: {px:?}");
        assert_eq!(px[3], 0xFF, "opaque alpha");
        assert!(
            s.pixels().as_chunks::<4>().0.iter().all(|p| p[3] == 0xFF),
            "alpha 0xFF everywhere"
        );
    }
    // Input reaches the writer without waiting (no assertion on the server side: xeyes follows in the spike).
    run.session
        .send_input(&[InputEvent::MouseMove { x: 400, y: 300 }]);

    let t = Instant::now();
    run.session.disconnect();
    assert_eq!(run.wait_finished(), DisconnectReason::UserRequested);
    assert!(
        t.elapsed() < Duration::from_secs(4),
        "disconnect took {:?}",
        t.elapsed()
    );

    // Second connection: pinned, no prompt.
    let mut run = Run::start(options(kh));
    run.wait_state(Duration::from_secs(20), |s| {
        matches!(s, SessionState::Connected(_))
    });
    assert!(
        !run.events
            .iter()
            .any(|e| matches!(e, RdpEvent::State(SessionState::AwaitingTrust(_)))),
        "{:?}",
        run.events
    );
    drop(run.session);
}

#[test]
#[ignore = "needs scripts/test-xrdp-wsl.ps1 -Action Start"]
fn changed_certificate_shows_old_and_new_and_reject_stops_before_login() {
    let (_pin_dir, kh) = pin_file("changed");
    let port: u16 = read("port.txt").parse().unwrap();
    let old = Fingerprint::of(b"some other certificate");
    kh.trust("127.0.0.1", port, &old).unwrap();
    let mut run = Run::start(options(kh.clone()));
    let SessionState::AwaitingTrust(prompt) = run.wait_state(Duration::from_secs(10), |s| {
        matches!(s, SessionState::AwaitingTrust(_))
    }) else {
        unreachable!()
    };
    assert_eq!(prompt.previous, Some(old));
    assert_eq!(prompt.fingerprint, expected_pin());
    run.session.answer_certificate(TrustDecision::Reject);
    let r = run.wait_finished();
    assert_eq!(
        r,
        DisconnectReason::CertificateRejected {
            fingerprint: expected_pin(),
            previous: Some(old)
        }
    );
    assert!(
        !run.events
            .iter()
            .any(|e| matches!(e, RdpEvent::State(SessionState::LoggingIn))),
        "no login after a rejection: {:?}",
        run.events
    );
    assert_eq!(
        kh.check("127.0.0.1", port, &old).unwrap(),
        PinStatus::Trusted,
        "pin unchanged"
    );
}

#[test]
#[ignore = "needs scripts/test-xrdp-wsl.ps1 -Action Start"]
fn changed_certificate_trusted_once_connects_without_storing() {
    let (_pin_dir, kh) = pin_file("once");
    let port: u16 = read("port.txt").parse().unwrap();
    let old = Fingerprint::of(b"some other certificate");
    kh.trust("127.0.0.1", port, &old).unwrap();
    let mut run = Run::start(options(kh.clone()));
    run.wait_state(Duration::from_secs(10), |s| {
        matches!(s, SessionState::AwaitingTrust(_))
    });
    run.session.answer_certificate(TrustDecision::Once);
    run.wait_state(Duration::from_secs(20), |s| {
        matches!(s, SessionState::Connected(_))
    });
    assert_eq!(
        kh.check("127.0.0.1", port, &old).unwrap(),
        PinStatus::Trusted
    );
    run.session.disconnect();
    assert_eq!(run.wait_finished(), DisconnectReason::UserRequested);
}

#[test]
#[ignore = "needs scripts/test-xrdp-wsl.ps1 -Action Start"]
fn resize_via_display_control() {
    let (_pin_dir, kh) = pin_file("resize");
    kh.trust(
        "127.0.0.1",
        read("port.txt").parse().unwrap(),
        &expected_pin(),
    )
    .unwrap();
    let mut run = Run::start(options(kh));
    run.wait_state(Duration::from_secs(20), |s| {
        matches!(s, SessionState::Connected(_))
    });
    let support = run.wait_event(Duration::from_secs(10), |e| {
        matches!(e, RdpEvent::ResizeSupport(_))
    });
    assert_eq!(support, RdpEvent::ResizeSupport(ResizeSupport::Available));
    // Two quick requests: only the last one is sent (debounce).
    run.session.resize(DesktopSize::new(900, 700, 100));
    run.session.resize(DesktopSize::new(1025, 768, 100));
    let e = run.wait_event(Duration::from_secs(10), |e| {
        matches!(e, RdpEvent::Resized { .. })
    });
    assert_eq!(
        e,
        RdpEvent::Resized {
            width: 1024,
            height: 768
        },
        "width made even"
    );
    assert!(
        !run.events
            .iter()
            .any(|e| matches!(e, RdpEvent::Resized { width: 900, .. })),
        "{:?}",
        run.events
    );
    run.wait_desktop(1024, 768);
    assert_eq!(run.frame.lock().size(), (1024, 768));
    run.session.disconnect();
    assert_eq!(run.wait_finished(), DisconnectReason::UserRequested);
}

#[test]
#[ignore = "needs scripts/test-xrdp-wsl.ps1 -Action Start"]
fn nla_only_is_refused_by_xrdp() {
    let (_pin_dir, kh) = pin_file("nla");
    let mut opts = options(kh);
    opts.security = SecurityMode::NlaOnly;
    let mut run = Run::start(opts);
    assert_eq!(run.wait_finished(), DisconnectReason::NlaNotSupported);
}

/// X display of the test user's session (found from its Xorg or Xvnc process).
fn x_display() -> String {
    let out = wsl_command(&[
        "bash",
        "-c",
        "pgrep -u tangramrdp -a -x 'Xorg|Xvnc' | grep -oE ' :[0-9]+' | head -1 | tr -d ' '",
    ])
    .output()
    .expect("wsl.exe");
    let display = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert!(!display.is_empty(), "the test user has no X session");
    display
}

/// A command as the test user on its X display.
fn x_command(display: &str, args: &[&str]) -> std::process::Command {
    let env_display = format!("DISPLAY={display}");
    let mut full = vec![
        "runuser",
        "-u",
        "tangramrdp",
        "--",
        "env",
        &env_display,
        "XAUTHORITY=/home/tangramrdp/.Xauthority",
    ];
    full.extend_from_slice(args);
    wsl_command(&full)
}

/// Puts `text` into the session's clipboard. xclip runs in the foreground (`-verbose`) as the selection
/// owner for as long as the returned child lives (WSL ends background processes with the wsl.exe session).
fn x_set_clipboard(display: &str, text: &str) -> std::process::Child {
    use std::io::Write;
    let mut child = x_command(
        display,
        &["xclip", "-selection", "clipboard", "-i", "-verbose"],
    )
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null())
    .spawn()
    .expect("wsl.exe");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(text.as_bytes())
        .expect("write");
    // stdin is closed here (dropped above); give xclip a moment to take the selection
    std::thread::sleep(Duration::from_millis(500));
    child
}

fn x_get_clipboard(display: &str) -> String {
    let out = x_command(
        display,
        &["timeout", "3", "xclip", "-selection", "clipboard", "-o"],
    )
    .stdin(std::process::Stdio::null())
    .output()
    .expect("wsl.exe");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Text clipboard both ways: needs `xclip` in the distribution and xrdp's chansrv in the session.
/// Note: reconnects to the test user's existing session, so do not run it while another test uses the server.
#[test]
#[ignore = "needs scripts/test-xrdp-wsl.ps1 -Action Start and xclip in WSL"]
fn clipboard_text_both_ways() {
    let (_pin_dir, kh) = pin_file("clipboard");
    let mut opts = options(kh);
    opts.clipboard = true;
    let mut run = Run::start(opts);
    run.wait_state(Duration::from_secs(10), |s| {
        matches!(s, SessionState::AwaitingTrust(_))
    });
    run.session.answer_certificate(TrustDecision::Once);
    run.wait_state(Duration::from_secs(20), |s| {
        matches!(s, SessionState::Connected(_))
    });
    run.wait_desktop(800, 600);
    // The channel initialises right after the connection; give chansrv a moment.
    std::thread::sleep(Duration::from_secs(2));

    let is_text = |e: &RdpEvent| matches!(e, RdpEvent::ClipboardText(_));
    let display = x_display();

    // Without the clipboard focus a copy in the session is not taken over, and it is not caught up on when the
    // focus comes.
    let mut owner = x_set_clipboard(&display, "copied without focus");
    run.expect_no_event(Duration::from_secs(5), is_text);
    run.session.set_clipboard_focus(true);
    run.expect_no_event(Duration::from_secs(3), is_text);
    let _ = wsl_command(&["pkill", "-u", "tangramrdp", "xclip"]).status();
    let _ = owner.kill();
    let _ = owner.wait();

    // Server -> client, with the focus
    let text = "tangram clip äöü € 😀 zeile2";
    let mut owner = x_set_clipboard(&display, text);
    let RdpEvent::ClipboardText(got) = run.wait_event(Duration::from_secs(10), |e| {
        matches!(e, RdpEvent::ClipboardText(_))
    }) else {
        unreachable!()
    };
    assert_eq!(got.as_str().replace("\r\n", "\n").trim_end(), text);
    let _ = wsl_command(&["pkill", "-u", "tangramrdp", "xclip"]).status();
    let _ = owner.kill();
    let _ = owner.wait();

    // Client -> server
    let offer = "vom Client: ÄÖÜ ß € 😀";
    run.session.offer_clipboard_text(offer);
    let end = Instant::now() + Duration::from_secs(10);
    let mut read = String::new();
    while Instant::now() < end {
        read = x_get_clipboard(&display);
        if read.trim_end() == offer {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    assert_eq!(read.trim_end(), offer);
    // Withdrawing the offer: the server's clipboard no longer holds our text.
    run.session.offer_clipboard_text("");
    std::thread::sleep(Duration::from_secs(2));
    assert_ne!(x_get_clipboard(&display).trim_end(), offer);

    // Offered again and taken back, as when the block loses the focus.
    run.session.offer_clipboard_text(offer);
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end && x_get_clipboard(&display).trim_end() != offer {
        std::thread::sleep(Duration::from_millis(500));
    }
    run.session.withdraw_clipboard_offer();
    std::thread::sleep(Duration::from_secs(2));
    assert_ne!(x_get_clipboard(&display).trim_end(), offer);

    // The server copies something itself: a later withdrawal leaves its clipboard alone.
    let own = "server copy";
    let mut owner = x_set_clipboard(&display, own);
    run.wait_event(
        Duration::from_secs(10),
        |e| matches!(e, RdpEvent::ClipboardText(t) if t.as_str().trim_end() == own),
    );
    run.session.withdraw_clipboard_offer();
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(x_get_clipboard(&display).trim_end(), own);
    let _ = wsl_command(&["pkill", "-u", "tangramrdp", "xclip"]).status();
    let _ = owner.kill();
    let _ = owner.wait();
    run.session.disconnect();
    run.wait_finished();
}
