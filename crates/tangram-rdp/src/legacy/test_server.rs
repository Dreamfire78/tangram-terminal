//! A scripted loopback server with real Standard RDP Security (128-bit RC4, level "high"): plays the whole
//! connection sequence up to the active session, so the client's checks on what the **server** sends can be
//! tested end to end – the desktop size of the Demand Active PDU (connection and reactivation) and frames that
//! arrive without encryption.
//!
//! No private key is needed: the server's "RSA" key is a 1024-bit odd modulus with exponent 3. The cube of the
//! 256-bit client random is smaller than the modulus, so `r^3 mod n = r^3` and the server gets the random back
//! with an integer cube root (5.3.4.1). The client accepts the key like any other (it is never a real key).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::borrow::Cow;
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ironrdp_core::WriteBuf;
use ironrdp_pdu::gcc::{EncryptionLevel, EncryptionMethod, ServerSecurityData};
use ironrdp_pdu::mcs::{
    AttachUserConfirm, ChannelJoinConfirm, ConnectResponse, McsMessage, SendDataIndication,
};
use ironrdp_pdu::rdp::capability_sets::{
    Bitmap, BitmapDrawingFlags, CapabilitySet, DemandActive, ServerDemandActive,
};
use ironrdp_pdu::rdp::finalization_messages::{ControlAction, ControlPdu, FontPdu, SynchronizePdu};
use ironrdp_pdu::rdp::headers::{ServerDeactivateAll, ShareControlPdu, ShareDataPdu};
use ironrdp_pdu::rdp::server_license::cert::{
    CertificateType, ProprietaryCertificate, RsaPublicKey,
};
use ironrdp_pdu::rdp::server_license::{LicensePdu, LicensingErrorMessage, ServerCertificate};
use ironrdp_pdu::x224::{X224, X224Data};
use rsa::BoxedUint;

use super::KeyStrength;
use super::crypto::{Direction, derive_session_keys};
use super::frames::{Channels, Outgoing};
use crate::{
    ConnectOptions, DisconnectReason, KnownHosts, Password, RdpClient, RdpEvent, RdpSession,
    SessionState, SharedFrame, TrustDecision,
};

/// The annotated MCS Connect Response of MS-RDPBCGR 4.1.4 (its security block is replaced below).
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

const IO_CHANNEL: u16 = 1003;
const SERVER_ID: u16 = 1002;
const USER_ID: u16 = 1007;
const SHARE_ID: u32 = 0x0001_03ea;
const SERVER_RANDOM: [u8; 32] = [0x5a; 32];
const MODULUS_BYTES: usize = 128;
const SEC_EXCHANGE_PKT: u16 = 0x0001;

fn hex(s: &str) -> Vec<u8> {
    tangram_base::hex::decode(s).unwrap()
}

/// 2^1023 + 1, little-endian (as the proprietary certificate stores it).
fn modulus_le() -> Vec<u8> {
    let mut n = vec![0u8; MODULUS_BYTES];
    n[0] = 1;
    n[MODULUS_BYTES - 1] = 0x80;
    n
}

/// Connect Response with 128-bit RC4, level "high" and the cube-root key.
fn connect_response() -> Vec<u8> {
    let cert = ServerCertificate {
        issued_permanently: false,
        certificate: CertificateType::Proprietary(ProprietaryCertificate {
            public_key: RsaPublicKey {
                public_exponent: 3,
                // The modulus plus 8 bytes of zero padding (2.2.1.4.3.1.1.1).
                modulus: [modulus_le(), vec![0; 8]].concat(),
            },
            signature: vec![0; 72],
        }),
    };
    let spec = hex(SPEC_4_1_4_CONNECT_RESPONSE);
    let X224(x224) = ironrdp_core::decode::<X224<X224Data<'_>>>(&spec).unwrap();
    let mut cr = ironrdp_core::decode::<ConnectResponse>(x224.data.as_ref()).unwrap();
    let mut blocks = cr.conference_create_response.into_gcc_blocks();
    blocks.security = ServerSecurityData {
        encryption_method: EncryptionMethod::BIT_128,
        encryption_level: EncryptionLevel::High,
        server_random: Some(SERVER_RANDOM),
        server_cert: ironrdp_core::encode_vec(&cert).unwrap(),
    };
    cr.conference_create_response =
        ironrdp_pdu::gcc::ConferenceCreateResponse::new(1001, blocks).unwrap();
    let data = ironrdp_core::encode_vec(&cr).unwrap();
    ironrdp_core::encode_vec(&X224(X224Data {
        data: Cow::Owned(data),
    }))
    .unwrap()
}

/// The client random from the Security Exchange PDU: integer cube root of the little-endian value.
fn client_random(encrypted: &[u8]) -> [u8; 32] {
    let bits = u32::try_from(MODULUS_BYTES * 8).unwrap();
    let c = BoxedUint::from_le_slice(&encrypted[..MODULUS_BYTES], bits).unwrap();
    let mut r = [0u8; 32];
    for byte in (0..32).rev() {
        for bit in (0..8).rev() {
            r[byte] |= 1 << bit;
            let x = BoxedUint::from_le_slice(&r, bits).unwrap();
            if x.wrapping_mul(&x).wrapping_mul(&x) > c {
                r[byte] &= !(1 << bit);
            }
        }
    }
    r
}

fn read_frame(peer: &mut TcpStream) -> Option<Vec<u8>> {
    let mut header = [0u8; 4];
    peer.read_exact(&mut header[..2]).ok()?;
    let (len, have) = if header[0] == 3 {
        peer.read_exact(&mut header[2..]).ok()?;
        (usize::from(u16::from_be_bytes([header[2], header[3]])), 4)
    } else if header[1] & 0x80 != 0 {
        peer.read_exact(&mut header[2..3]).ok()?;
        (
            (usize::from(header[1] & 0x7f) << 8) | usize::from(header[2]),
            3,
        )
    } else {
        (usize::from(header[1]), 2)
    };
    let mut frame = header[..have].to_vec();
    frame.resize(len, 0);
    peer.read_exact(&mut frame[have..]).ok()?;
    Some(frame)
}

fn mcs(msg: McsMessage<'_>) -> Vec<u8> {
    ironrdp_core::encode_vec(&X224(msg)).unwrap()
}

/// A Send Data Indication on the I/O channel with this user data as it is (no protection).
fn plain_indication(user_data: Vec<u8>) -> Vec<u8> {
    mcs(McsMessage::SendDataIndication(SendDataIndication {
        initiator_id: SERVER_ID,
        channel_id: IO_CHANNEL,
        user_data: Cow::Owned(user_data),
    }))
}

/// The server's end after the key exchange.
pub(super) struct Server {
    peer: TcpStream,
    /// Encrypts like the client does, in the server's direction (re-labelled as indications).
    protect: Outgoing,
}

impl Server {
    fn send(&mut self, frame: &[u8]) {
        self.peer.write_all(frame).unwrap();
    }

    /// Encrypts a frame IronRDP encoded as a client request and sends it as the server's indication.
    fn send_protected(&mut self, request: &[u8]) {
        let wire = self.protect.frame(request).unwrap();
        let X224(msg) = ironrdp_core::decode::<X224<McsMessage<'_>>>(&wire).unwrap();
        let McsMessage::SendDataRequest(r) = msg else {
            panic!("not send data")
        };
        let indication = mcs(McsMessage::SendDataIndication(SendDataIndication {
            initiator_id: r.initiator_id,
            channel_id: r.channel_id,
            user_data: r.user_data,
        }));
        self.send(&indication);
    }

    fn share_control(pdu: ShareControlPdu) -> Vec<u8> {
        let mut buf = WriteBuf::new();
        ironrdp_pdu::rdp::headers::encode_share_control(
            SERVER_ID, IO_CHANNEL, SHARE_ID, pdu, &mut buf,
        )
        .unwrap();
        buf.filled().to_vec()
    }

    fn share_data(pdu: ShareDataPdu) -> Vec<u8> {
        let mut buf = WriteBuf::new();
        ironrdp_pdu::rdp::headers::encode_share_data(
            SERVER_ID, IO_CHANNEL, SHARE_ID, pdu, &mut buf,
        )
        .unwrap();
        buf.filled().to_vec()
    }

    pub(super) fn demand_active(width: u16, height: u16) -> Vec<u8> {
        Self::share_control(ShareControlPdu::ServerDemandActive(ServerDemandActive {
            pdu: DemandActive {
                source_descriptor: "RDP".into(),
                capability_sets: vec![CapabilitySet::Bitmap(Bitmap {
                    pref_bits_per_pix: 32,
                    desktop_width: width,
                    desktop_height: height,
                    desktop_resize_flag: true,
                    drawing_flags: BitmapDrawingFlags::empty(),
                })],
            },
        }))
    }

    /// The valid-client licensing PDU (2.2.1.12.1.1), unencrypted as servers usually send it.
    pub(super) fn send_plain_license(&mut self) {
        let pdu =
            LicensePdu::LicensingErrorMessage(LicensingErrorMessage::new_valid_client().unwrap());
        let frame = plain_indication(ironrdp_core::encode_vec(&pdu).unwrap());
        self.send(&frame);
    }

    /// Demand Active with this desktop size, then the server's finalization PDUs (2.2.1.13 – 2.2.1.22).
    pub(super) fn activate(&mut self, width: u16, height: u16) {
        self.send_protected(&Self::demand_active(width, height));
        let finalization = [
            ShareDataPdu::Synchronize(SynchronizePdu {
                target_user_id: USER_ID,
            }),
            ShareDataPdu::Control(ControlPdu {
                action: ControlAction::Cooperate,
                grant_id: 0,
                control_id: 0,
            }),
            ShareDataPdu::Control(ControlPdu {
                action: ControlAction::GrantedControl,
                grant_id: USER_ID,
                control_id: u32::from(SERVER_ID),
            }),
            ShareDataPdu::FontMap(FontPdu::default()),
        ];
        for pdu in finalization {
            self.send_protected(&Self::share_data(pdu));
        }
    }

    pub(super) fn deactivate_all(&mut self) {
        self.send_protected(&Self::share_control(ShareControlPdu::ServerDeactivateAll(
            ServerDeactivateAll,
        )));
    }

    /// Any unprotected frame.
    pub(super) fn send_plain(&mut self, frame: &[u8]) {
        self.send(frame);
    }

    /// Reads (and drops) what the client sends until it closes the connection.
    pub(super) fn drain(mut self) {
        self.peer
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        while read_frame(&mut self.peer).is_some() {}
    }
}

/// Plays the server up to the client's Client Info PDU (the client must be told to continue meanwhile).
fn accept(listener: &TcpListener) -> Server {
    // First connection: the client asks for TLS, the server only speaks Standard RDP Security.
    let (mut first, _) = listener.accept().unwrap();
    read_frame(&mut first).unwrap();
    let confirm_rdp = [
        3, 0, 0, 19, 14, 0xd0, 0, 0, 0x12, 0x34, 0, 2, 0, 8, 0, 0, 0, 0, 0,
    ];
    first.write_all(&confirm_rdp).unwrap();
    drop(first);

    let (mut peer, _) = listener.accept().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    read_frame(&mut peer).unwrap(); // X.224 Connection Request
    peer.write_all(&confirm_rdp).unwrap();
    read_frame(&mut peer).unwrap(); // MCS Connect Initial
    let response = connect_response();
    let channels = {
        let X224(x224) = ironrdp_core::decode::<X224<X224Data<'_>>>(&response).unwrap();
        let cr = ironrdp_core::decode::<ConnectResponse>(x224.data.as_ref()).unwrap();
        let blocks = cr.conference_create_response.gcc_blocks();
        Channels {
            io: blocks.network.io_channel,
            message: blocks
                .message_channel
                .as_ref()
                .map(|m| m.mcs_message_channel_id),
        }
    };
    peer.write_all(&response).unwrap();
    // Erect Domain, Attach User, Channel Joins, then (after the user's consent) the Security Exchange PDU.
    let encrypted = loop {
        let frame = read_frame(&mut peer).expect("client closed before the key exchange");
        let X224(msg) = ironrdp_core::decode::<X224<McsMessage<'_>>>(&frame).unwrap();
        match msg {
            McsMessage::ErectDomainRequest(_) => {}
            McsMessage::AttachUserRequest(_) => peer
                .write_all(&mcs(McsMessage::AttachUserConfirm(AttachUserConfirm {
                    result: 0,
                    initiator_id: USER_ID,
                })))
                .unwrap(),
            McsMessage::ChannelJoinRequest(r) => peer
                .write_all(&mcs(McsMessage::ChannelJoinConfirm(ChannelJoinConfirm {
                    result: 0,
                    initiator_id: r.initiator_id,
                    requested_channel_id: r.channel_id,
                    channel_id: r.channel_id,
                })))
                .unwrap(),
            McsMessage::SendDataRequest(r) => {
                let data = r.user_data.as_ref();
                assert_eq!(
                    u16::from_le_bytes([data[0], data[1]]) & SEC_EXCHANGE_PKT,
                    SEC_EXCHANGE_PKT
                );
                // flags, flagsHi, length (u32), encrypted random.
                break data[8..].to_vec();
            }
            other => panic!("unexpected {other:?}"),
        }
    };
    let random = client_random(&encrypted);
    let keys = derive_session_keys(&random, &SERVER_RANDOM, KeyStrength::Bits128);
    // The client's decryption key is the server's encryption key.
    let cipher = Direction::new(keys.decrypt.clone(), keys.mac.clone(), KeyStrength::Bits128)
        .expect("RC4 key");
    read_frame(&mut peer).expect("Client Info PDU");
    Server {
        peer,
        protect: Outgoing::new(cipher, channels),
    }
}

/// A client session against a listener; the user consents to the legacy mode once.
pub(super) struct Run {
    pub session: RdpSession,
    _client: RdpClient,
    _dir: tangram_testutil::TestDir,
}

impl Run {
    pub(super) fn start(tag: &str) -> (Self, TcpListener) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let dir = tangram_testutil::TestDir::new(&format!("rdp-legacy-server-{tag}"));
        let mut opts = ConnectOptions::new(
            "127.0.0.1",
            "nobody",
            Password::new("not-a-secret"),
            KnownHosts::new(dir.join(KnownHosts::FILE_NAME)),
        );
        opts.port = listener.local_addr().unwrap().port();
        opts.legacy_security = true;
        opts.size = crate::DesktopSize::new(1024, 768, 100);
        let client = RdpClient::new().unwrap();
        let waker: crate::Waker = Arc::new(|| {});
        let session = client.connect(opts, SharedFrame::new(waker.clone()), waker);
        (
            Self {
                session,
                _client: client,
                _dir: dir,
            },
            listener,
        )
    }

    /// Accepts the connection on a thread while the user consents here; returns the server after Client Info.
    pub(super) fn accept(&self, listener: TcpListener) -> Server {
        let server = std::thread::spawn(move || accept(&listener));
        let end = Instant::now() + Duration::from_secs(10);
        'consent: while Instant::now() < end {
            for e in self.session.poll_events() {
                if let RdpEvent::LegacySecurity(_) = e {
                    self.session.answer_legacy_security(TrustDecision::Once);
                    break 'consent;
                }
            }
            assert!(!self.session.is_finished(), "{:?}", self.session.state());
            std::thread::sleep(Duration::from_millis(10));
        }
        server.join().expect("server thread")
    }

    pub(super) fn wait_connected(&self) -> (u16, u16) {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            match self.session.state() {
                SessionState::Connected(info) => return (info.width, info.height),
                SessionState::Disconnected(r) => panic!("disconnected: {r:?}"),
                _ => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        panic!("not connected: {:?}", self.session.state());
    }

    pub(super) fn wait_finished(&self) -> DisconnectReason {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if self.session.is_finished()
                && let SessionState::Disconnected(r) = self.session.state()
            {
                return r;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("not finished: {:?}", self.session.state());
    }
}
