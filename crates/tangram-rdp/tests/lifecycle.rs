//! Session lifecycle without an RDP server: loopback listeners that refuse, stay silent or hang up. Checks the
//! reasons and that the session task ends (no hanging tasks or sockets).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Read as _;
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tangram_rdp::{
    ConnectOptions, DisconnectReason, KnownHosts, NetworkFailure, Password, RdpClient, RdpEvent,
    RdpSession, SessionState, SharedFrame,
};

fn options(port: u16) -> ConnectOptions {
    let dir = std::env::temp_dir().join(format!("tangram-rdp-life-{}-{port}", std::process::id()));
    let mut o = ConnectOptions::new(
        "127.0.0.1",
        "nobody",
        Password::new("not-a-secret"),
        KnownHosts::new(dir.join(KnownHosts::FILE_NAME)),
    );
    o.port = port;
    o
}

fn start(client: &RdpClient, opts: ConnectOptions) -> RdpSession {
    let waker: tangram_rdp::Waker = Arc::new(|| {});
    client.connect(opts, SharedFrame::new(waker.clone()), waker)
}

fn wait_finished(s: &RdpSession, limit: Duration) -> DisconnectReason {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if s.is_finished()
            && let SessionState::Disconnected(r) = s.state()
        {
            return r;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("session not finished after {limit:?}: {:?}", s.state());
}

#[test]
fn refused_port_reports_network_refused() {
    let port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let client = RdpClient::new().unwrap();
    let s = start(&client, options(port));
    let r = wait_finished(&s, Duration::from_secs(10));
    assert!(
        matches!(
            r,
            DisconnectReason::Network {
                failure: NetworkFailure::Refused,
                ..
            }
        ),
        "{r:?}"
    );
    let events = s.poll_events();
    assert_eq!(
        events.first(),
        Some(&RdpEvent::State(SessionState::Connecting))
    );
    assert!(matches!(
        events.last(),
        Some(RdpEvent::State(SessionState::Disconnected(_)))
    ));
}

#[test]
fn disconnect_while_connecting_ends_task_and_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = RdpClient::new().unwrap();
    let s = start(&client, options(port));
    let (mut peer, _) = listener.accept().unwrap();
    // The client sends its X.224 connection request and waits for an answer that never comes.
    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut buf = [0u8; 256];
    let n = peer.read(&mut buf).unwrap();
    assert!(n > 0);
    // Without the user-name cookie the request carries an empty `mstshash=`.
    let text = String::from_utf8_lossy(&buf[..n]);
    assert!(text.contains("Cookie: mstshash=\r\n"), "{text:?}");
    assert!(
        !text.contains("nobody"),
        "user name sent before TLS: {text:?}"
    );
    assert_eq!(s.state(), SessionState::Connecting);
    s.disconnect();
    assert_eq!(
        wait_finished(&s, Duration::from_secs(5)),
        DisconnectReason::UserRequested
    );
    assert_eq!(read_until_eof(&mut peer), 0, "socket closed");
}

#[test]
fn dropping_the_handle_closes_the_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = RdpClient::new().unwrap();
    let s = start(&client, options(port));
    let (mut peer, _) = listener.accept().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut buf = [0u8; 256];
    assert!(peer.read(&mut buf).unwrap() > 0);
    drop(s);
    assert_eq!(read_until_eof(&mut peer), 0);
}

#[test]
fn peer_hanging_up_is_a_network_error() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = RdpClient::new().unwrap();
    let s = start(&client, options(port));
    let (peer, _) = listener.accept().unwrap();
    drop(peer);
    let r = wait_finished(&s, Duration::from_secs(5));
    assert!(
        matches!(
            r,
            DisconnectReason::Network {
                failure: NetworkFailure::Lost,
                ..
            }
        ),
        "{r:?}"
    );
}

#[test]
fn silent_peer_times_out() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = RdpClient::new().unwrap();
    let mut o = options(port);
    o.setup_timeout = Duration::from_millis(300);
    let s = start(&client, o);
    let (_peer, _) = listener.accept().unwrap();
    let r = wait_finished(&s, Duration::from_secs(5));
    assert!(
        matches!(
            r,
            DisconnectReason::Network {
                failure: NetworkFailure::TimedOut,
                ..
            }
        ),
        "{r:?}"
    );
    assert!(!r.to_string().is_empty());
}

fn read_until_eof(peer: &mut TcpStream) -> usize {
    let mut buf = [0u8; 4096];
    loop {
        match peer.read(&mut buf) {
            Ok(0) => return 0,
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => return 0,
            Err(e) => panic!("socket not closed: {e}"),
        }
    }
}

/// Reads one TPKT frame (the client's X.224 Connection Request) and returns its `requestedProtocols`.
fn read_connection_request(peer: &mut TcpStream) -> u32 {
    let mut header = [0u8; 4];
    peer.read_exact(&mut header).unwrap();
    assert_eq!(header[0], 3, "TPKT");
    let len = usize::from(u16::from_be_bytes([header[2], header[3]]));
    let mut rest = vec![0u8; len - 4];
    peer.read_exact(&mut rest).unwrap();
    // RDP_NEG_REQ (type 1, flags, length 8, requestedProtocols) closes the request.
    let neg = &rest[rest.len() - 8..];
    assert_eq!(neg[0], 1, "RDP_NEG_REQ");
    u32::from_le_bytes([neg[4], neg[5], neg[6], neg[7]])
}

/// X.224 Connection Confirm with RDP_NEG_RSP selecting `protocol` (MS-RDPBCGR 2.2.1.2, layout as in 4.1.2).
fn confirm(protocol: u8) -> [u8; 19] {
    [
        3, 0, 0, 19, 14, 0xd0, 0, 0, 0x12, 0x34, 0, 2, 0, 8, 0, protocol, 0, 0, 0,
    ]
}

/// Connection Confirm with RDP_NEG_FAILURE (2.2.1.2.2).
fn failure(code: u8) -> [u8; 19] {
    [
        3, 0, 0, 19, 14, 0xd0, 0, 0, 0x12, 0x34, 0, 3, 0, 8, 0, code, 0, 0, 0,
    ]
}

const PROTOCOL_RDP: u32 = 0;
const SSL_HYBRID_HYBRIDEX: u32 = 0x1 | 0x2 | 0x8;

#[test]
fn standard_security_without_opt_in_is_a_clear_error_and_never_offered() {
    use std::io::Write as _;
    for answer in [confirm(0), failure(2)] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = RdpClient::new().unwrap();
        let s = start(&client, options(port));
        let (mut peer, _) = listener.accept().unwrap();
        assert_eq!(read_connection_request(&mut peer), SSL_HYBRID_HYBRIDEX);
        peer.write_all(&answer).unwrap();
        let r = wait_finished(&s, Duration::from_secs(5));
        assert_eq!(r, DisconnectReason::StandardSecurityOnly, "{answer:?}");
        assert!(r.to_string().contains("not enabled"));
        // No second attempt.
        listener.set_nonblocking(true).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(listener.accept().is_err());
    }
}

#[test]
fn legacy_opt_in_reconnects_asking_for_standard_security_only() {
    use std::io::Write as _;
    // xrdp selects PROTOCOL_RDP, Windows answers SSL_NOT_ALLOWED_BY_SERVER: both lead to a second connection.
    for answer in [confirm(0), failure(2)] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = RdpClient::new().unwrap();
        let mut o = options(port);
        o.legacy_security = true;
        let s = start(&client, o);
        let (mut first, _) = listener.accept().unwrap();
        assert_eq!(read_connection_request(&mut first), SSL_HYBRID_HYBRIDEX);
        first.write_all(&answer).unwrap();
        let (mut second, _) = listener.accept().unwrap();
        assert_eq!(read_connection_request(&mut second), PROTOCOL_RDP);
        // A server that now selects TLS after all is not followed.
        second.write_all(&confirm(1)).unwrap();
        let r = wait_finished(&s, Duration::from_secs(5));
        assert!(matches!(r, DisconnectReason::Protocol(_)), "{r:?}");
        assert!(
            !s.poll_events()
                .iter()
                .any(|e| matches!(e, RdpEvent::LegacySecurity(_)))
        );
    }
}

#[test]
fn nla_only_never_falls_back_to_legacy() {
    use std::io::Write as _;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = RdpClient::new().unwrap();
    let mut o = options(port);
    o.legacy_security = true;
    o.security = tangram_rdp::SecurityMode::NlaOnly;
    let s = start(&client, o);
    let (mut peer, _) = listener.accept().unwrap();
    read_connection_request(&mut peer);
    peer.write_all(&failure(2)).unwrap();
    let r = wait_finished(&s, Duration::from_secs(5));
    assert_eq!(r, DisconnectReason::StandardSecurityOnly);
    listener.set_nonblocking(true).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(listener.accept().is_err());
}
