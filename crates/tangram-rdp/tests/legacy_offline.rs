//! Legacy Standard RDP Security against a scripted loopback "server" up to the Security Exchange: the user is asked
//! before anything derived from the credentials leaves the client, and a refusal sends nothing more.
//!
//! The server's MCS Connect Response is the annotated example of [MS-RDPBCGR] 4.1.4 (learn.microsoft.com,
//! `d23f7725-876c-48d4-9e41-8288896a19d3`): 128-bit RC4, level "client compatible", proprietary certificate with a
//! 512-bit RSA key. The full encrypted session is covered by the ignored xrdp tests (`wsl_xrdp.rs`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ironrdp_pdu::mcs::{AttachUserConfirm, ChannelJoinConfirm, ConnectInitial, McsMessage};
use ironrdp_pdu::x224::{X224, X224Data};
use tangram_rdp::{
    ConnectOptions, DisconnectReason, KeyStrength, KnownHosts, LegacyLevel, LegacyPrompt, Password,
    PinKind, RdpClient, RdpEvent, RdpSession, ServerKeySource, SessionState, SharedFrame,
    TrustDecision,
};

const SPEC_4_1_4_CONNECT_RESPONSE: &str = concat!(
    "0300015102f0807f668201450a0100020100301a020122020103020100020101020100020101020300fff80201020482",
    "011f000500147c00012a14760a01010001c0004d63446e8108010c0c000400080000000000030c1000eb030300ec03ed",
    "03ee030000020cec00020000000200000020000000b80000001011772030610a12e434a11ef2c39f317da45f01893496",
    "e0ff1108697f1ac3d201000000010000000100000006005c005253413148000000000200003f00000001000100cb81fe",
    "ba6d61c35505d55f2e87f87194d6f1a5cbf15f0c3df8700296c4fb9bc83c2d55aee8ff3275ea6879e5a201fd31a0b11f",
    "55a61fc1f6d1838863265612bc000000000000000008004800e9e1d628468b4ef50adffdee2199acb4e18f5f815782ef",
    "9d965263271829dbb34afd9ada42adb56921890e1dc04c1aa8aa713e0f54b99ae499683f6cd676846100000000000000",
    "00",
);

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn read_frame(peer: &mut TcpStream) -> Option<Vec<u8>> {
    let mut header = [0u8; 4];
    if peer.read_exact(&mut header[..2]).is_err() {
        return None;
    }
    let len = if header[0] == 3 {
        peer.read_exact(&mut header[2..]).unwrap();
        usize::from(u16::from_be_bytes([header[2], header[3]]))
    } else if header[1] & 0x80 != 0 {
        peer.read_exact(&mut header[2..3]).unwrap();
        (usize::from(header[1] & 0x7f) << 8) | usize::from(header[2])
    } else {
        usize::from(header[1])
    };
    let have = if header[0] == 3 {
        4
    } else if header[1] & 0x80 != 0 {
        3
    } else {
        2
    };
    let mut frame = header[..have].to_vec();
    frame.resize(len, 0);
    peer.read_exact(&mut frame[have..]).unwrap();
    Some(frame)
}

fn mcs(msg: McsMessage<'_>) -> Vec<u8> {
    ironrdp_core::encode_vec(&X224(msg)).unwrap()
}

/// Plays the server up to the channel join; returns the encryption methods the client offered.
fn serve_until_join(peer: &mut TcpStream) -> u32 {
    serve_until_join_with(peer, &hex(SPEC_4_1_4_CONNECT_RESPONSE))
}

/// The specification's Connect Response with another encryption method and level in its security block
/// (`SC_SECURITY` header, then method and level as little-endian u32).
fn response_with(method: u32, level: u32) -> Vec<u8> {
    let spec = hex(SPEC_4_1_4_CONNECT_RESPONSE);
    let header = [0x02, 0x0c, 0xec, 0x00];
    let at = spec
        .windows(4)
        .position(|w| w == header)
        .expect("security block")
        + 4;
    let mut out = spec;
    out[at..at + 4].copy_from_slice(&method.to_le_bytes());
    out[at + 4..at + 8].copy_from_slice(&level.to_le_bytes());
    out
}

/// Like [`serve_until_join`] with this Connect Response; a client that closes after the joins is fine.
fn serve_until_join_with(peer: &mut TcpStream, response: &[u8]) -> u32 {
    // X.224 Connection Request → Confirm selecting PROTOCOL_RDP.
    let cr = read_frame(peer).unwrap();
    assert_eq!(
        &cr[cr.len() - 4..],
        &[0, 0, 0, 0],
        "asks for Standard RDP Security only"
    );
    peer.write_all(&[
        3, 0, 0, 19, 14, 0xd0, 0, 0, 0x12, 0x34, 0, 2, 0, 8, 0, 0, 0, 0, 0,
    ])
    .unwrap();
    // MCS Connect Initial → the specification's Connect Response.
    let ci = read_frame(peer).unwrap();
    let X224(data) = ironrdp_core::decode::<X224<X224Data<'_>>>(&ci).unwrap();
    let ci = ironrdp_core::decode::<ConnectInitial>(data.data.as_ref()).unwrap();
    let methods = ci
        .conference_create_request
        .gcc_blocks()
        .security
        .encryption_methods
        .bits();
    peer.write_all(response).unwrap();
    // Erect Domain, Attach User, Channel Joins – until the client waits (for the user's decision).
    let mut joined = Vec::new();
    loop {
        peer.set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let mut first = [0u8; 1];
        match peer.peek(&mut first) {
            Ok(1..) => {}
            Ok(0) | Err(_) => {
                peer.set_read_timeout(None).unwrap();
                assert!(
                    joined.contains(&1003) && joined.contains(&1007),
                    "{joined:?}"
                );
                return methods;
            }
        }
        let frame = read_frame(peer).unwrap();
        let X224(msg) = ironrdp_core::decode::<X224<McsMessage<'_>>>(&frame).unwrap();
        match msg {
            McsMessage::ErectDomainRequest(_) => {}
            McsMessage::AttachUserRequest(_) => peer
                .write_all(&mcs(McsMessage::AttachUserConfirm(AttachUserConfirm {
                    result: 0,
                    initiator_id: 1007,
                })))
                .unwrap(),
            McsMessage::ChannelJoinRequest(r) => {
                peer.write_all(&mcs(McsMessage::ChannelJoinConfirm(ChannelJoinConfirm {
                    result: 0,
                    initiator_id: r.initiator_id,
                    requested_channel_id: r.channel_id,
                    channel_id: r.channel_id,
                })))
                .unwrap();
                joined.push(r.channel_id);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}

fn setup(tag: &str) -> (TcpListener, ConnectOptions, tangram_testutil::TestDir) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let dir = tangram_testutil::TestDir::new(&format!("rdp-legacy-{tag}"));
    let mut o = ConnectOptions::new(
        "127.0.0.1",
        "nobody",
        Password::new("not-a-secret"),
        KnownHosts::new(dir.join(KnownHosts::FILE_NAME)),
    );
    o.port = port;
    o.legacy_security = true;
    (listener, o, dir)
}

fn start(client: &RdpClient, opts: ConnectOptions) -> RdpSession {
    let waker: tangram_rdp::Waker = Arc::new(|| {});
    client.connect(opts, SharedFrame::new(waker.clone()), waker)
}

/// First connection: xrdp-style answer "PROTOCOL_RDP" to the TLS request.
fn refuse_tls(listener: &TcpListener) {
    let (mut first, _) = listener.accept().unwrap();
    read_frame(&mut first).unwrap();
    first
        .write_all(&[
            3, 0, 0, 19, 14, 0xd0, 0, 0, 0x12, 0x34, 0, 2, 0, 8, 0, 0, 0, 0, 0,
        ])
        .unwrap();
}

fn wait_prompt(s: &RdpSession) -> LegacyPrompt {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        for e in s.poll_events() {
            if let RdpEvent::LegacySecurity(p) = e {
                return p;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("no prompt: {:?}", s.state());
}

fn wait_finished(s: &RdpSession) -> DisconnectReason {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if s.is_finished()
            && let SessionState::Disconnected(r) = s.state()
        {
            return r;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("not finished: {:?}", s.state());
}

#[test]
fn prompt_comes_before_any_credential_and_reject_sends_nothing() {
    let (listener, opts, dir) = setup("reject");
    let client = RdpClient::new().unwrap();
    let s = start(&client, opts);
    refuse_tls(&listener);
    let (mut peer, _) = listener.accept().unwrap();
    assert_eq!(serve_until_join(&mut peer), 0x2, "only 128 bit offered");

    let p = wait_prompt(&s);
    assert_eq!(p.key_bits, 512);
    assert_eq!(p.strength, KeyStrength::Bits128);
    assert_eq!(p.level, LegacyLevel::ClientCompatible);
    assert_eq!(p.source, ServerKeySource::Proprietary);
    assert!(!p.pinned);
    assert_eq!(p.previous, None);
    assert_eq!(s.legacy_prompt(), Some(p.clone()));
    assert_eq!(s.state(), SessionState::Connecting);

    // Nothing arrives while the user decides.
    peer.set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    let mut b = [0u8; 1];
    assert!(
        peer.read(&mut b).is_err(),
        "client sent data before consent"
    );

    s.answer_legacy_security(TrustDecision::Reject);
    let r = wait_finished(&s);
    assert_eq!(
        r,
        DisconnectReason::LegacySecurityRejected {
            fingerprint: p.fingerprint,
            previous: None
        }
    );
    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    assert_eq!(
        peer.read(&mut b).unwrap_or(0),
        0,
        "nothing sent after refusal"
    );
    assert_eq!(s.legacy_prompt(), None);
    drop(dir);
}

#[test]
fn accepted_key_is_pinned_and_the_exchange_follows() {
    let (listener, opts, dir) = setup("always");
    let known = opts.known_hosts.clone();
    let client = RdpClient::new().unwrap();
    let s = start(&client, opts.clone());
    refuse_tls(&listener);
    let (mut peer, _) = listener.accept().unwrap();
    serve_until_join(&mut peer);
    let p = wait_prompt(&s);
    s.answer_legacy_security(TrustDecision::Always);

    // Security Exchange PDU: SEC_EXCHANGE_PKT | SEC_LICENSE_ENCRYPT_SC, 64 + 8 bytes for the 512-bit key.
    let exchange = read_frame(&mut peer).unwrap();
    assert_eq!(exchange.len(), 94);
    assert_eq!(&exchange[14..22], &[0x01, 0x02, 0, 0, 72, 0, 0, 0]);
    assert_eq!(&exchange[86..], &[0; 8]);
    // Client Info: encrypted with MAC (SEC_INFO_PKT | SEC_ENCRYPT); the plain password is not in it.
    let info = read_frame(&mut peer).unwrap();
    let X224(msg) = ironrdp_core::decode::<X224<McsMessage<'_>>>(&info).unwrap();
    let McsMessage::SendDataRequest(req) = msg else {
        panic!("not send data")
    };
    assert_eq!(&req.user_data[..4], &[0x48, 0, 0, 0]);
    let utf16: Vec<u8> = "not-a-secret"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    assert!(
        !req.user_data
            .windows(utf16.len())
            .any(|w| w == utf16.as_slice())
    );
    drop(peer);
    let _ = wait_finished(&s);

    assert_eq!(
        known
            .check_key("127.0.0.1", p.port, PinKind::RsaKey, &p.fingerprint)
            .unwrap(),
        tangram_rdp::KeyPinStatus::Trusted
    );

    // Next time: the prompt says "pinned".
    let s = start(&client, opts);
    refuse_tls(&listener);
    let (mut peer, _) = listener.accept().unwrap();
    serve_until_join(&mut peer);
    let again = wait_prompt(&s);
    assert!(again.pinned);
    assert_eq!(again.fingerprint, p.fingerprint);
    s.answer_legacy_security(TrustDecision::Reject);
    let _ = wait_finished(&s);
    drop(dir);
}

#[test]
fn weak_encryption_is_refused_without_a_prompt_and_sends_nothing() {
    // (method, level): 40 bit, 56 bit, and 128 bit at level "low" (the server's data unencrypted).
    let cases = [
        (0x1, 2, KeyStrength::Bits40, LegacyLevel::ClientCompatible),
        (0x8, 3, KeyStrength::Bits56, LegacyLevel::High),
        (0x2, 1, KeyStrength::Bits128, LegacyLevel::Low),
    ];
    for (method, level, strength, legacy_level) in cases {
        let (listener, opts, dir) = setup("weak");
        let client = RdpClient::new().unwrap();
        let s = start(&client, opts);
        refuse_tls(&listener);
        let (mut peer, _) = listener.accept().unwrap();
        serve_until_join_with(&mut peer, &response_with(method, level));
        let r = wait_finished(&s);
        assert_eq!(
            r,
            DisconnectReason::LegacyWeakEncryption {
                strength,
                level: legacy_level
            }
        );
        assert!(
            !s.poll_events()
                .iter()
                .any(|e| matches!(e, RdpEvent::LegacySecurity(_))),
            "asked although the encryption is weak"
        );
        // No Security Exchange, no Client Info: the connection just ends.
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut b = [0u8; 1];
        assert_eq!(peer.read(&mut b).unwrap_or(0), 0, "data sent ({method:#x})");
        drop(dir);
    }
}
