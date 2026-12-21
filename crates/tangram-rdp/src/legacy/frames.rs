//! Frame-level protection between the socket and IronRDP, which itself runs in plain standard-security mode
//! (no security headers on ordinary PDUs, a Basic Security Header on Client Info, licensing, auto-detect,
//! heartbeat and multitransport PDUs).
//!
//! - Slow path (TPKT + X.224 + MCS Send Data): the user data gets/loses the security header (2.2.8.1.1.2):
//!   client → server always a Non-FIPS header with MAC and encrypted data, except licensing PDUs (optional
//!   encryption, sent as IronRDP made them); server → client always a header with MAC and encrypted data, too
//!   (see [`Incoming`] for the only exceptions).
//! - Fast path: flag bits 6–7 of the first byte, the 8-byte MAC after the length field (2.2.8.1.2, 2.2.9.1.2).
//!
//! MCS PDUs are decoded and re-encoded with IronRDP's own types, so length fields stay right when the 8/12 header
//! bytes come or go.

use std::borrow::Cow;

use ironrdp_pdu::gcc::{ClientSecurityData, EncryptionMethod, ServerSecurityData};
use ironrdp_pdu::mcs::{
    ConnectInitial, ConnectResponse, McsMessage, SendDataIndication, SendDataRequest,
};
use ironrdp_pdu::x224::{X224, X224Data};

use super::crypto::{Direction, MacMismatch};

// Basic Security Header flags (2.2.8.1.1.2.1).
pub(crate) const SEC_ENCRYPT: u16 = 0x0008;
pub(crate) const SEC_LICENSE_PKT: u16 = 0x0080;
pub(crate) const SEC_REDIRECTION_PKT: u16 = 0x0400;
pub(crate) const SEC_SECURE_CHECKSUM: u16 = 0x0800;
/// Flags that make a PDU one IronRDP expects **with** its Basic Security Header (exchange, transport
/// request/response, info, license, redirection, auto-detect request/response, heartbeat).
const TYPED_PDU_FLAGS: u16 =
    0x0001 | 0x0002 | 0x0004 | 0x0040 | 0x0080 | 0x0400 | 0x1000 | 0x2000 | 0x4000;

// Fast-path flags in bits 6..7 of the first byte.
const FASTPATH_SECURE_CHECKSUM: u8 = 0x1;
const FASTPATH_ENCRYPTED: u8 = 0x2;

/// Why a frame could not be processed. Every error ends the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FrameError {
    /// The MAC did not match: changed on the way or out of sync.
    Integrity,
    /// Not a frame we understand.
    Malformed(String),
}

impl From<MacMismatch> for FrameError {
    fn from(_: MacMismatch) -> Self {
        Self::Integrity
    }
}

fn malformed(e: impl std::fmt::Display) -> FrameError {
    FrameError::Malformed(e.to_string())
}

/// Channel ids the header rules depend on (from the server's network and message channel blocks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Channels {
    pub io: u16,
    pub message: Option<u16>,
}

/// Client → server: encrypts and signs every frame.
#[derive(Debug)]
pub(crate) struct Outgoing {
    cipher: Direction,
    channels: Channels,
}

impl Outgoing {
    pub(crate) fn new(cipher: Direction, channels: Channels) -> Self {
        Self { cipher, channels }
    }

    /// Protects one complete frame as IronRDP produced it.
    pub(crate) fn frame(&mut self, frame: &[u8]) -> Result<Vec<u8>, FrameError> {
        match frame.first() {
            Some(0x03) => self.slow_path(frame),
            Some(b) if b & 0x03 == 0 => self.fast_path(frame),
            _ => Err(malformed("unknown frame type")),
        }
    }

    fn slow_path(&mut self, frame: &[u8]) -> Result<Vec<u8>, FrameError> {
        let X224(msg) = ironrdp_core::decode::<X224<McsMessage<'_>>>(frame).map_err(malformed)?;
        let McsMessage::SendDataRequest(req) = msg else {
            // Channel join, ultimatum, …: not protected.
            return Ok(frame.to_vec());
        };
        let data = req.user_data.as_ref();
        let has_header = Some(req.channel_id) == self.channels.message
            || (req.channel_id == self.channels.io && data.get(2..4) == Some(&[0, 0][..]));
        let (flags, payload) = if has_header {
            let flags = data
                .get(..2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .ok_or_else(|| malformed("short security header"))?;
            if flags & SEC_LICENSE_PKT != 0 {
                // Licensing PDUs may stay unencrypted (5.3.6); IronRDP's licensing code expects that.
                return Ok(frame.to_vec());
            }
            (flags, data.get(4..).unwrap_or_default())
        } else {
            (0, data)
        };
        let mut payload = payload.to_vec();
        let signature = self.cipher.encrypt(&mut payload, false);
        let mut user_data = Vec::with_capacity(12 + payload.len());
        user_data.extend_from_slice(&(flags | SEC_ENCRYPT).to_le_bytes());
        user_data.extend_from_slice(&0u16.to_le_bytes());
        user_data.extend_from_slice(&signature);
        user_data.extend_from_slice(&payload);
        ironrdp_core::encode_vec(&X224(SendDataRequest {
            initiator_id: req.initiator_id,
            channel_id: req.channel_id,
            user_data: Cow::Owned(user_data),
        }))
        .map_err(malformed)
    }

    fn fast_path(&mut self, frame: &[u8]) -> Result<Vec<u8>, FrameError> {
        let (header, body) = split_fast_path(frame)?;
        if header >> 6 != 0 {
            return Err(malformed("fast-path input already has security flags"));
        }
        let mut body = body.to_vec();
        let signature = self.cipher.encrypt(&mut body, false);
        Ok(fast_path_frame(
            header | (FASTPATH_ENCRYPTED << 6),
            Some(&signature),
            &body,
        ))
    }
}

/// Server → client: checks and decrypts every frame.
///
/// Only levels "client compatible" and "high" get this far (level "low", where the server's data travels
/// unencrypted, is refused before the user is asked: [`super::server::check_strength`]). At these levels the server
/// encrypts **all** its data (MS-RDPBCGR 5.3.1), so a frame without encryption and MAC is refused
/// ([`FrameError::Integrity`]) – otherwise anyone in the network could slip in pictures, pointer shapes or
/// clipboard data without knowing the keys. The exceptions the specification names:
///
/// - MCS PDUs other than Send Data Indication (e.g. Disconnect Provider Ultimatum): the MCS layer is never
///   encrypted (the security header sits inside the user data of Send Data, 2.2.8.1.1.2).
/// - Licensing PDUs (`SEC_LICENSE_PKT`, MS-RDPBCGR 2.2.1.12, 2.2.8.1.1.2.1): encrypted only if the server
///   chooses to (the client allows it with `SEC_LICENSE_ENCRYPT_SC`). Accepted unencrypted only while the
///   connection is set up ([`Incoming::end_licensing`]); licensing never happens in a running session.
/// - The Standard Security Server Redirection PDU is encrypted without `SEC_ENCRYPT` (2.2.8.1.1.2.1): decrypted
///   and checked like any encrypted PDU.
#[derive(Debug)]
pub(crate) struct Incoming {
    cipher: Direction,
    channels: Channels,
    /// Unencrypted licensing PDUs are still allowed (connection sequence).
    licensing: bool,
}

impl Incoming {
    pub(crate) fn new(cipher: Direction, channels: Channels) -> Self {
        Self {
            cipher,
            channels,
            licensing: true,
        }
    }

    /// The connection sequence is over (the session runs): from now on unencrypted licensing PDUs are refused, too.
    pub(crate) fn end_licensing(&mut self) {
        self.licensing = false;
    }

    /// Turns one complete server frame into what IronRDP expects.
    pub(crate) fn frame(&mut self, frame: &[u8]) -> Result<Vec<u8>, FrameError> {
        match frame.first() {
            Some(0x03) => self.slow_path(frame),
            Some(b) if b & 0x03 == 0 => self.fast_path(frame),
            _ => Err(malformed("unknown frame type")),
        }
    }

    fn slow_path(&mut self, frame: &[u8]) -> Result<Vec<u8>, FrameError> {
        let X224(msg) = ironrdp_core::decode::<X224<McsMessage<'_>>>(frame).map_err(malformed)?;
        let McsMessage::SendDataIndication(ind) = msg else {
            return Ok(frame.to_vec());
        };
        let data = ind.user_data.as_ref();
        let flags = data
            .get(..2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .ok_or_else(|| malformed("missing security header"))?;
        // A Standard Security Server Redirection PDU is encrypted without SEC_ENCRYPT (2.2.8.1.1.2.1).
        let payload = if flags & (SEC_ENCRYPT | SEC_REDIRECTION_PKT) != 0 {
            let signature = data.get(4..12).ok_or_else(|| malformed("missing MAC"))?;
            let mut payload = data.get(12..).unwrap_or_default().to_vec();
            self.cipher
                .decrypt(&mut payload, signature, flags & SEC_SECURE_CHECKSUM != 0)?;
            payload
        } else if self.licensing && flags & SEC_LICENSE_PKT != 0 {
            // Licensing PDUs may stay unencrypted (MS-RDPBCGR 2.2.1.12, see `Incoming`).
            data.get(4..).unwrap_or_default().to_vec()
        } else {
            // Neither encrypted nor signed: not from the server we share the keys with.
            return Err(FrameError::Integrity);
        };
        let keep_header =
            flags & TYPED_PDU_FLAGS != 0 || Some(ind.channel_id) == self.channels.message;
        let user_data = if keep_header {
            let mut d = Vec::with_capacity(4 + payload.len());
            d.extend_from_slice(&(flags & !(SEC_ENCRYPT | SEC_SECURE_CHECKSUM)).to_le_bytes());
            d.extend_from_slice(&0u16.to_le_bytes());
            d.extend_from_slice(&payload);
            d
        } else {
            payload
        };
        ironrdp_core::encode_vec(&X224(SendDataIndication {
            initiator_id: ind.initiator_id,
            channel_id: ind.channel_id,
            user_data: Cow::Owned(user_data),
        }))
        .map_err(malformed)
    }

    fn fast_path(&mut self, frame: &[u8]) -> Result<Vec<u8>, FrameError> {
        let (header, body) = split_fast_path(frame)?;
        let flags = header >> 6;
        if flags & FASTPATH_ENCRYPTED == 0 {
            // Fast-path output is always encrypted at levels "client compatible" and "high" (2.2.9.1.2).
            return Err(FrameError::Integrity);
        }
        let signature = body.get(..8).ok_or_else(|| malformed("missing MAC"))?;
        let mut data = body.get(8..).unwrap_or_default().to_vec();
        self.cipher
            .decrypt(&mut data, signature, flags & FASTPATH_SECURE_CHECKSUM != 0)?;
        Ok(fast_path_frame(header & 0x3f, None, &data))
    }
}

/// First byte and everything after the length field of a fast-path frame.
fn split_fast_path(frame: &[u8]) -> Result<(u8, &[u8]), FrameError> {
    let header = *frame.first().ok_or_else(|| malformed("empty frame"))?;
    let len1 = *frame
        .get(1)
        .ok_or_else(|| malformed("short fast-path frame"))?;
    let (length, start) = if len1 & 0x80 != 0 {
        let len2 = *frame
            .get(2)
            .ok_or_else(|| malformed("short fast-path frame"))?;
        ((usize::from(len1 & 0x7f) << 8) | usize::from(len2), 3)
    } else {
        (usize::from(len1), 2)
    };
    if length != frame.len() {
        return Err(malformed("fast-path length does not match the frame"));
    }
    Ok((header, frame.get(start..).unwrap_or_default()))
}

/// Builds a fast-path frame; the length field takes one byte up to 127 bytes in total, else two.
fn fast_path_frame(header: u8, signature: Option<&[u8; 8]>, body: &[u8]) -> Vec<u8> {
    let rest = signature.map_or(0, |_| 8) + body.len();
    let short = 1 + 1 + rest;
    let total = if short <= 0x7f { short } else { short + 1 };
    let mut out = Vec::with_capacity(total);
    out.push(header);
    if total <= 0x7f {
        out.push(total as u8);
    } else {
        // Larger than 0x7fff cannot happen: IronRDP's frames and the server's are limited to 0x7fff - 8.
        let t = total.min(0x7fff);
        out.push(0x80 | (t >> 8) as u8);
        out.push((t & 0xff) as u8);
    }
    if let Some(s) = signature {
        out.extend_from_slice(s);
    }
    out.extend_from_slice(body);
    out
}

/// Encryption methods the client offers: 128-bit RC4 only (never 40/56 bit, never FIPS). A server that selects
/// something weaker anyway is refused before the user is asked ([`super::server::check_strength`]).
pub(crate) fn offered_methods() -> EncryptionMethod {
    EncryptionMethod::BIT_128
}

/// Outgoing MCS Connect Initial: fills in the encryption methods IronRDP leaves empty.
pub(crate) fn rewrite_connect_initial(frame: &[u8]) -> Result<Vec<u8>, FrameError> {
    let X224(x224) = ironrdp_core::decode::<X224<X224Data<'_>>>(frame).map_err(malformed)?;
    let mut ci = ironrdp_core::decode::<ConnectInitial>(x224.data.as_ref()).map_err(malformed)?;
    let mut blocks = ci.conference_create_request.into_gcc_blocks();
    blocks.security = ClientSecurityData {
        encryption_methods: offered_methods(),
        ext_encryption_methods: 0,
    };
    ci.conference_create_request =
        ironrdp_pdu::gcc::ConferenceCreateRequest::new(blocks).map_err(malformed)?;
    let data = ironrdp_core::encode_vec(&ci).map_err(malformed)?;
    ironrdp_core::encode_vec(&X224(X224Data {
        data: Cow::Owned(data),
    }))
    .map_err(malformed)
}

/// What the server's MCS Connect Response told us.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServerConnect {
    pub security: ServerSecurityData,
    pub channels: Channels,
}

/// Incoming MCS Connect Response: takes out the security block and replaces it by "none" for IronRDP.
///
/// The GCC node id of the response is not kept (IronRDP 0.12 has no accessor for it and never uses it; the user
/// channel comes from the Attach User Confirm).
pub(crate) fn rewrite_connect_response(
    frame: &[u8],
) -> Result<(Vec<u8>, ServerConnect), FrameError> {
    let X224(x224) = ironrdp_core::decode::<X224<X224Data<'_>>>(frame).map_err(malformed)?;
    let mut cr = ironrdp_core::decode::<ConnectResponse>(x224.data.as_ref()).map_err(malformed)?;
    let mut blocks = cr.conference_create_response.into_gcc_blocks();
    let info = ServerConnect {
        security: std::mem::replace(&mut blocks.security, ServerSecurityData::no_security()),
        channels: Channels {
            io: blocks.network.io_channel,
            message: blocks
                .message_channel
                .as_ref()
                .map(|m| m.mcs_message_channel_id),
        },
    };
    cr.conference_create_response =
        ironrdp_pdu::gcc::ConferenceCreateResponse::new(1001, blocks).map_err(malformed)?;
    let data = ironrdp_core::encode_vec(&cr).map_err(malformed)?;
    let frame = ironrdp_core::encode_vec(&X224(X224Data {
        data: Cow::Owned(data),
    }))
    .map_err(malformed)?;
    Ok((frame, info))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::legacy::KeyStrength;
    use crate::legacy::crypto::derive_session_keys;

    fn pair() -> (Outgoing, Incoming) {
        let keys = derive_session_keys(&[3; 32], &[4; 32], KeyStrength::Bits56);
        let ch = Channels {
            io: 1003,
            message: Some(1008),
        };
        let d = || {
            Direction::new(keys.encrypt.clone(), keys.mac.clone(), KeyStrength::Bits56)
                .expect("key")
        };
        (Outgoing::new(d(), ch), Incoming::new(d(), ch))
    }

    /// Re-labels a protected client frame as a server frame (same layout except the MCS PDU type), so the
    /// incoming side can be checked against the outgoing one.
    fn as_indication(frame: &[u8]) -> Vec<u8> {
        let X224(msg) = ironrdp_core::decode::<X224<McsMessage<'_>>>(frame).expect("decode");
        let McsMessage::SendDataRequest(r) = msg else {
            panic!("not send data")
        };
        ironrdp_core::encode_vec(&X224(SendDataIndication {
            initiator_id: r.initiator_id,
            channel_id: r.channel_id,
            user_data: r.user_data,
        }))
        .expect("encode")
    }

    fn request(channel: u16, data: Vec<u8>) -> Vec<u8> {
        ironrdp_core::encode_vec(&X224(SendDataRequest {
            initiator_id: 1007,
            channel_id: channel,
            user_data: Cow::Owned(data),
        }))
        .expect("encode")
    }

    fn user_data(frame: &[u8]) -> Vec<u8> {
        let X224(msg) = ironrdp_core::decode::<X224<McsMessage<'_>>>(frame).expect("decode");
        match msg {
            McsMessage::SendDataRequest(r) => r.user_data.into_owned(),
            McsMessage::SendDataIndication(r) => r.user_data.into_owned(),
            _ => panic!("not send data"),
        }
    }

    #[test]
    fn slow_path_share_control_gets_and_loses_a_header() {
        let (mut out, mut inc) = pair();
        // Share Control header: totalLength, pduType 0x0017 (data | version) – bytes 2..4 are not zero.
        // Sizes on both sides of the one/two-byte PER length (0x7f/0x80).
        for size in [6usize, 0x7f - 12, 0x7f - 11, 0x80, 400] {
            let mut plain = vec![0u8; size];
            plain[2] = 0x17;
            let wire = out.frame(&request(1003, plain.clone())).expect("out");
            let ud = user_data(&wire);
            assert_eq!(&ud[..4], &[0x08, 0, 0, 0]);
            assert_eq!(ud.len(), plain.len() + 12);
            assert_ne!(&ud[12..], &plain[..]);
            let back = inc.frame(&as_indication(&wire)).expect("in");
            assert_eq!(user_data(&back), plain, "size {size}");
        }
    }

    #[test]
    fn typed_pdus_keep_their_header_and_licensing_stays_clear() {
        let (mut out, mut inc) = pair();
        // Client Info: SEC_INFO_PKT header → flags merged, one header only.
        let info = [vec![0x40, 0, 0, 0], vec![9; 20]].concat();
        let wire = out.frame(&request(1003, info.clone())).expect("out");
        let ud = user_data(&wire);
        assert_eq!(&ud[..4], &[0x48, 0, 0, 0]);
        assert_eq!(ud.len(), info.len() + 8);
        let back = inc.frame(&as_indication(&wire)).expect("in");
        assert_eq!(user_data(&back), info);
        // Licensing: unchanged on the way out.
        let lic = [vec![0x80, 0, 0, 0], vec![1; 10]].concat();
        let frame = request(1003, lic);
        assert_eq!(out.frame(&frame).expect("out"), frame);
        // Message channel: always with header (heartbeat, auto-detect).
        let hb = [vec![0x00, 0x40, 0, 0], vec![5; 4]].concat();
        let wire = out.frame(&request(1008, hb.clone())).expect("out");
        let back = inc.frame(&as_indication(&wire)).expect("in");
        assert_eq!(user_data(&back), hb);
        // Static virtual channel data: no header even though bytes 2..4 are zero (a small length field).
        let vc = vec![4, 0, 0, 0, 3, 0, 0, 0, 1, 2, 3, 4];
        let wire = out.frame(&request(1004, vc.clone())).expect("out");
        assert_eq!(user_data(&wire).len(), vc.len() + 12);
        let back = inc.frame(&as_indication(&wire)).expect("in");
        assert_eq!(user_data(&back), vc);
    }

    fn indication(channel: u16, user_data: Vec<u8>) -> Vec<u8> {
        ironrdp_core::encode_vec(&X224(SendDataIndication {
            initiator_id: 1002,
            channel_id: channel,
            user_data: Cow::Owned(user_data),
        }))
        .expect("encode")
    }

    #[test]
    fn unencrypted_frames_are_refused_after_key_exchange() {
        let (_, mut inc) = pair();
        // Share Control data with a security header but without SEC_ENCRYPT (what level "low" would send).
        let plain = vec![0x10, 0, 0x17, 0, 1, 2];
        let frame = indication(1003, [vec![0, 0, 0, 0], plain].concat());
        assert_eq!(inc.frame(&frame), Err(FrameError::Integrity));
        // The same on a virtual channel (e.g. clipboard data) and on the message channel.
        let vc = [vec![0, 0, 0, 0], vec![4, 0, 0, 0, 3, 0, 0, 0, 1, 2, 3, 4]].concat();
        assert_eq!(inc.frame(&indication(1004, vc)), Err(FrameError::Integrity));
        let hb = [vec![0x00, 0x40, 0, 0], vec![5; 4]].concat();
        assert_eq!(inc.frame(&indication(1008, hb)), Err(FrameError::Integrity));
        // Only a checksum flag, no encryption: refused, too.
        let sc = [vec![0x00, 0x08, 0, 0], vec![0; 8], vec![1, 2]].concat();
        assert_eq!(inc.frame(&indication(1003, sc)), Err(FrameError::Integrity));
        // Fast path without FASTPATH_OUTPUT_ENCRYPTED (header 0x00) and with the checksum flag only.
        let clear = fast_path_frame(0x00, None, &[1, 2, 3]);
        assert_eq!(inc.frame(&clear), Err(FrameError::Integrity));
        let checksum_only = fast_path_frame(0x40, Some(&[0; 8]), &[1, 2, 3]);
        assert_eq!(inc.frame(&checksum_only), Err(FrameError::Integrity));
    }

    #[test]
    fn licensing_may_be_unencrypted_while_connecting_only() {
        let (mut out, mut inc) = pair();
        let lic = [vec![0x80, 0, 0, 0], vec![0xff, 0x03, 0x10, 0x00]].concat();
        let back = inc
            .frame(&indication(1003, lic.clone()))
            .expect("licensing");
        assert_eq!(user_data(&back), lic);
        // Encrypted ones still work (and keep the RC4 streams in step).
        let wire = out
            .frame(&request(1003, vec![0x10, 0, 0x17, 0, 9, 9]))
            .expect("out");
        inc.frame(&as_indication(&wire)).expect("encrypted");
        // In the running session: refused.
        inc.end_licensing();
        assert_eq!(
            inc.frame(&indication(1003, lic)),
            Err(FrameError::Integrity)
        );
        // MCS PDUs other than Send Data are never encrypted (e.g. Disconnect Provider Ultimatum).
        let ultimatum = ironrdp_core::encode_vec(&X224(McsMessage::DisconnectProviderUltimatum(
            ironrdp_pdu::mcs::DisconnectProviderUltimatum::from_reason(
                ironrdp_pdu::mcs::DisconnectReason::UserRequested,
            ),
        )))
        .expect("encode");
        assert_eq!(inc.frame(&ultimatum).expect("ultimatum"), ultimatum);
    }

    #[test]
    fn fast_path_lengths_and_flags() {
        let (mut out, mut inc) = pair();
        // Totals around the one/two-byte length boundary after adding the 8-byte MAC.
        for size in [1usize, 0x7f - 10, 0x7f - 9, 0x7f - 2, 200] {
            let body = vec![0x5a; size];
            let plain = fast_path_frame(0x04, None, &body); // one event, no flags
            let wire = out.frame(&plain).expect("out");
            assert_eq!(wire[0], 0x04 | 0x80);
            let (_, rest) = split_fast_path(&wire).expect("valid");
            assert_eq!(rest.len(), size + 8);
            let back = inc.frame(&wire).expect("in");
            assert_eq!(back, plain, "size {size}");
        }
    }

    #[test]
    fn tampering_is_detected() {
        let (mut out, mut inc) = pair();
        let mut wire = out
            .frame(&fast_path_frame(0x04, None, &[1, 2, 3, 4]))
            .expect("out");
        let last = wire.len() - 1;
        wire[last] ^= 0x01;
        assert_eq!(inc.frame(&wire), Err(FrameError::Integrity));
    }
}
