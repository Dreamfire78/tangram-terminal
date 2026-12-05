//! Informational server PDUs during the connection activation (MS-RDPBCGR 1.3.1.1 phases 9 and 10, and the
//! Deactivation-Reactivation Sequence 1.3.1.3) that IronRDP's connector does not expect.
//!
//! IronRDP 0.12 accepts only Demand Active, Deactivate All and Set Error Info while it waits for the Demand
//! Active PDU, and only Synchronize, Control, Font Map, Monitor Layout and Set Error Info during the
//! finalization; anything else ends the connection ("unexpected Share Control PDU during capabilities
//! exchange" / "unexpected server message"). Windows sends Save Session Info PDUs (logon notifications,
//! 2.2.10.1) when the logon or reconnect is done; they are not part of the activation and the server sends
//! them on its own schedule: against Windows 11 0.6-0.8 s after the finalization in every probe, but
//! once during the activation, which ended the connection. Monitor Layout (2.2.12.1) and Status Info
//! (2.2.5.2) are informational as well. The client loops ([`crate::connect`], [`crate::legacy::connect`],
//! [`crate::session`]) drop these frames before they reach IronRDP, in the initial activation and in the
//! Deactivation-Reactivation Sequence (resize).
//!
//! Every other frame goes to IronRDP unchanged, including frames that do not decode (IronRDP reports them).

use ironrdp_connector::ClientConnectorState;
use ironrdp_connector::connection_activation::ConnectionActivationState;
use ironrdp_pdu::rdp::headers::{ShareControlPdu, ShareDataPdu};
use ironrdp_pdu::rdp::session_info::{InfoData, LogonErrorNotificationData};

/// Where the activation stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Licensing is done, the client waits for the Demand Active PDU.
    DemandActive,
    /// Confirm Active is sent, the client waits for Synchronize, Control and Font Map.
    Finalization,
    /// Anything else: no filtering.
    Other,
}

impl Phase {
    pub(crate) fn of_connector(state: &ClientConnectorState) -> Self {
        match state {
            ClientConnectorState::MultitransportBootstrapping { .. }
            | ClientConnectorState::CapabilitiesExchange { .. } => Self::DemandActive,
            ClientConnectorState::ConnectionFinalization { .. } => Self::Finalization,
            _ => Self::Other,
        }
    }

    pub(crate) fn of_activation(state: &ConnectionActivationState) -> Self {
        match state {
            ConnectionActivationState::CapabilitiesExchange => Self::DemandActive,
            ConnectionActivationState::ConnectionFinalization { .. } => Self::Finalization,
            _ => Self::Other,
        }
    }
}

/// Returns a description (type names only) if `frame`, a complete slow-path frame, must not reach IronRDP in
/// this phase.
pub(crate) fn skip(phase: Phase, frame: &[u8]) -> Option<String> {
    if phase == Phase::Other {
        return None;
    }
    let data = share_data(frame)?;
    let tolerated = match &data {
        ShareDataPdu::SaveSessionInfo(_) | ShareDataPdu::StatusInfoPdu(_) => true,
        // IronRDP keeps it during the finalization.
        ShareDataPdu::MonitorLayout(_) => phase == Phase::DemandActive,
        _ => false,
    };
    tolerated.then(|| describe_data(&data))
}

/// Short description of a slow-path frame for [`trace`]: PDU type names and codes, never the content (Logon
/// Info carries user and domain names, Logon Info Extended the auto-reconnect cookie).
pub(crate) fn describe(frame: &[u8]) -> String {
    let Ok(sdi) = ironrdp_pdu::mcs::decode_send_data_indication(frame) else {
        return format!("other ({} bytes)", frame.len());
    };
    let channel = sdi.channel_id;
    match ironrdp_pdu::rdp::headers::decode_share_control(sdi) {
        Ok(ctx) => match &ctx.pdu {
            ShareControlPdu::Data(header) => {
                format!(
                    "channel {channel}: Data PDU: {}",
                    describe_data(&header.share_data_pdu)
                )
            }
            other => format!("channel {channel}: {}", other.as_short_name()),
        },
        Err(_) => format!("channel {channel}: no Share Control PDU"),
    }
}

/// Phase changes and frames during the activation on stderr, only with `TANGRAM_RDP_TRACE=1` (diagnosis against
/// real servers; type names only, see [`describe`]).
pub(crate) fn trace(state: &str, frame: &[u8], skipped: bool) {
    if tracing() {
        let action = if skipped { "skipped" } else { "to IronRDP" };
        eprintln!(
            "tangram-rdp {:>7} ms activation [{state}] {} -> {action}",
            since_start(),
            describe(frame)
        );
    }
}

/// Slow-path frames of the active session (same switch as [`trace`]).
pub(crate) fn trace_active(frame: &[u8]) {
    if tracing() {
        eprintln!(
            "tangram-rdp {:>7} ms active {}",
            since_start(),
            describe(frame)
        );
    }
}

fn tracing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("TANGRAM_RDP_TRACE").is_some_and(|v| v == "1"))
}

fn since_start() -> u128 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis()
}

fn share_data(frame: &[u8]) -> Option<ShareDataPdu> {
    let sdi = ironrdp_pdu::mcs::decode_send_data_indication(frame).ok()?;
    match ironrdp_pdu::rdp::headers::decode_share_control(sdi)
        .ok()?
        .pdu
    {
        ShareControlPdu::Data(header) => Some(header.share_data_pdu),
        _ => None,
    }
}

fn describe_data(pdu: &ShareDataPdu) -> String {
    let ShareDataPdu::SaveSessionInfo(info) = pdu else {
        return pdu.as_short_name().to_owned();
    };
    let detail = match &info.info_data {
        InfoData::LogonInfoV1(_) => "Logon Info v1".to_owned(),
        InfoData::LogonInfoV2(_) => "Logon Info v2".to_owned(),
        InfoData::PlainNotify => "Plain Notify".to_owned(),
        InfoData::LogonExtended(ext) => {
            let mut parts = vec!["Logon Info Extended".to_owned()];
            if ext.auto_reconnect.is_some() {
                parts.push("auto-reconnect cookie".to_owned());
            }
            if let Some(err) = &ext.errors_info {
                let data = match err.error_data {
                    LogonErrorNotificationData::SessionId(id) => format!("session {id}"),
                    LogonErrorNotificationData::ErrorCode(code) => format!("{code:?}"),
                };
                parts.push(format!(
                    "logon error {:?} (0x{:08X}), {data}",
                    err.error_type,
                    err.error_type.as_u32()
                ));
            }
            parts.join(", ")
        }
    };
    format!("{} ({detail})", pdu.as_short_name())
}

#[cfg(test)]
mod tests {
    //! The server side of the activation, rebuilt: Save Session Info frames byte by byte from MS-RDPBCGR
    //! (2.2.10.1, 2.2.10.1.1, 2.2.8.1.1.1.1/2), the other PDUs with IronRDP's encoders. No recorded session
    //! data.

    use std::borrow::Cow;

    use ironrdp_connector::connection_activation::ConnectionActivationSequence;
    use ironrdp_connector::{ConnectorError, Sequence as _};
    use ironrdp_core::WriteBuf;
    use ironrdp_pdu::mcs::SendDataIndication;
    use ironrdp_pdu::rdp::capability_sets::{DemandActive, ServerDemandActive};
    use ironrdp_pdu::rdp::client_info::CompressionType;
    use ironrdp_pdu::rdp::finalization_messages::{
        ControlAction, ControlPdu, FontPdu, MonitorLayoutPdu, SynchronizePdu,
    };
    use ironrdp_pdu::rdp::headers::{
        CompressionFlags, ShareControlHeader, ShareDataHeader, StreamPriority,
    };
    use ironrdp_pdu::x224::X224;

    use super::*;
    use crate::{ConnectOptions, KnownHosts, Password};

    const IO: u16 = 1003;
    const USER: u16 = 1007;
    const SERVER: u16 = 1002;
    const SHARE_ID: u32 = 0x0001_03EA;

    /// MCS Send Data Indication on the I/O channel around `user_data` (X.224 Data, TPKT).
    fn indication(user_data: Vec<u8>) -> Vec<u8> {
        ironrdp_core::encode_vec(&X224(SendDataIndication {
            initiator_id: SERVER,
            channel_id: IO,
            user_data: Cow::Owned(user_data),
        }))
        .unwrap()
    }

    fn control(pdu: ShareControlPdu) -> Vec<u8> {
        indication(
            ironrdp_core::encode_vec(&ShareControlHeader {
                share_control_pdu: pdu,
                pdu_source: SERVER,
                share_id: SHARE_ID,
            })
            .unwrap(),
        )
    }

    fn data(pdu: ShareDataPdu) -> Vec<u8> {
        control(ShareControlPdu::Data(ShareDataHeader {
            share_data_pdu: pdu,
            stream_priority: StreamPriority::Low,
            compression_flags: CompressionFlags::empty(),
            compression_type: CompressionType::K8,
        }))
    }

    /// TS_SAVE_SESSION_INFO_PDU_DATA in a Share Data Header (2.2.10.1): infoType and infoData.
    fn save_session_info(info_type: u32, info_data: &[u8]) -> Vec<u8> {
        let mut body = info_type.to_le_bytes().to_vec();
        body.extend_from_slice(info_data);
        let total = 6 + 12 + body.len();
        let mut sc = Vec::new();
        sc.extend_from_slice(&u16::try_from(total).unwrap().to_le_bytes()); // totalLength
        sc.extend_from_slice(&0x0017u16.to_le_bytes()); // PDUTYPE_DATAPDU | TS_PROTOCOL_VERSION
        sc.extend_from_slice(&SERVER.to_le_bytes()); // pduSource
        sc.extend_from_slice(&SHARE_ID.to_le_bytes());
        sc.push(0); // pad1
        sc.push(1); // STREAM_LOW
        sc.extend_from_slice(&u16::try_from(body.len() + 4).unwrap().to_le_bytes()); // uncompressedLength
        sc.push(0x26); // PDUTYPE2_SAVE_SESSION_INFO
        sc.push(0); // compressedType
        sc.extend_from_slice(&0u16.to_le_bytes()); // compressedLength
        sc.extend_from_slice(&body);
        indication(sc)
    }

    /// INFOTYPE_LOGON_PLAINNOTIFY: TS_PLAIN_NOTIFY, 576 bytes of padding.
    fn plain_notify() -> Vec<u8> {
        save_session_info(2, &[0; 576])
    }

    /// INFOTYPE_LOGON: TS_LOGON_INFO with a domain and user name (UTF-16LE, fixed fields).
    fn logon_info_v1(domain: &str, user: &str) -> Vec<u8> {
        let field = |s: &str, size: usize| {
            let mut b: Vec<u8> = s
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect();
            let len = u32::try_from(b.len()).unwrap();
            b.resize(size, 0);
            (len, b)
        };
        let (cb_domain, domain) = field(domain, 52);
        let (cb_user, user) = field(user, 512);
        let mut d = cb_domain.to_le_bytes().to_vec();
        d.extend_from_slice(&domain);
        d.extend_from_slice(&cb_user.to_le_bytes());
        d.extend_from_slice(&user);
        d.extend_from_slice(&7u32.to_le_bytes()); // SessionId
        save_session_info(0, &d)
    }

    /// INFOTYPE_LOGON_EXTENDED_INF: TS_LOGON_INFO_EXTENDED with only LOGON_EX_LOGONERRORS
    /// (TS_LOGON_ERRORS_INFO: LOGON_MSG_SESSION_CONTINUE, session id).
    fn logon_extended_session_continue() -> Vec<u8> {
        let mut d = Vec::new();
        d.extend_from_slice(&18u16.to_le_bytes()); // Length: 2 + 4 + (4 + 8)
        d.extend_from_slice(&2u32.to_le_bytes()); // FieldsPresent: LOGON_EX_LOGONERRORS
        d.extend_from_slice(&8u32.to_le_bytes()); // cbFieldData
        d.extend_from_slice(&0xFFFF_FFFEu32.to_le_bytes()); // LOGON_MSG_SESSION_CONTINUE
        d.extend_from_slice(&7u32.to_le_bytes()); // session id
        d.extend_from_slice(&[0; 570]); // Pad
        save_session_info(3, &d)
    }

    fn demand_active() -> Vec<u8> {
        control(ShareControlPdu::ServerDemandActive(ServerDemandActive {
            pdu: DemandActive {
                source_descriptor: "RDP".into(),
                capability_sets: Vec::new(),
            },
        }))
    }

    fn finalization() -> Vec<Vec<u8>> {
        let ctl = |action, grant_id, control_id| {
            data(ShareDataPdu::Control(ControlPdu {
                action,
                grant_id,
                control_id,
            }))
        };
        vec![
            data(ShareDataPdu::Synchronize(SynchronizePdu {
                target_user_id: USER,
            })),
            ctl(ControlAction::Cooperate, 0, 0),
            ctl(ControlAction::GrantedControl, USER, u32::from(SERVER)),
            data(ShareDataPdu::FontMap(FontPdu::default())),
        ]
    }

    fn sequence() -> ConnectionActivationSequence {
        let opts = ConnectOptions::new(
            "server.invalid",
            "user",
            Password::new("unused"),
            KnownHosts::new("unused.toml"),
        );
        let config = crate::connect::connector_config(&opts, false).unwrap();
        ConnectionActivationSequence::new(config, IO, USER)
    }

    /// One server frame through the same filter as the client loops; then the client's own sends.
    /// `Ok(true)`: dropped by the filter.
    fn feed(seq: &mut ConnectionActivationSequence, frame: &[u8]) -> Result<bool, ConnectorError> {
        if skip(
            Phase::of_activation(&seq.connection_activation_state()),
            frame,
        )
        .is_some()
        {
            return Ok(true);
        }
        let mut buf = WriteBuf::new();
        seq.step(frame, None, &mut buf)?;
        while seq.next_pdu_hint().is_none()
            && matches!(
                seq.connection_activation_state(),
                ConnectionActivationState::ConnectionFinalization { .. }
            )
        {
            buf.clear();
            seq.step_no_input(&mut buf)?;
        }
        Ok(false)
    }

    fn finalized(seq: &ConnectionActivationSequence) -> bool {
        matches!(
            seq.connection_activation_state(),
            ConnectionActivationState::Finalized { .. }
        )
    }

    /// The cause: IronRDP alone ends the activation on a logon notification before Demand Active.
    #[test]
    fn ironrdp_rejects_save_session_info_before_demand_active() {
        let mut seq = sequence();
        let err = seq
            .step(&plain_notify(), None, &mut WriteBuf::new())
            .unwrap_err();
        let text = crate::error::error_chain(&err);
        assert!(
            text.contains("Save session info"),
            "unexpected error: {text}"
        );
    }

    /// ... and during the finalization.
    #[test]
    fn ironrdp_rejects_save_session_info_during_finalization() {
        let mut seq = sequence();
        assert!(!feed(&mut seq, &demand_active()).unwrap());
        let err = seq
            .step(&plain_notify(), None, &mut WriteBuf::new())
            .unwrap_err();
        let text = crate::error::error_chain(&err);
        assert!(
            text.contains("unexpected server message"),
            "unexpected error: {text}"
        );
    }

    #[test]
    fn notifications_before_demand_active_are_dropped() {
        let mut seq = sequence();
        for frame in [
            plain_notify(),
            logon_extended_session_continue(),
            logon_info_v1("DOMAIN", "someone"),
            data(ShareDataPdu::MonitorLayout(MonitorLayoutPdu {
                monitors: Vec::new(),
            })),
        ] {
            assert!(feed(&mut seq, &frame).unwrap());
        }
        assert!(!feed(&mut seq, &demand_active()).unwrap());
        assert_eq!(
            Phase::of_activation(&seq.connection_activation_state()),
            Phase::Finalization
        );
        let mut frames = finalization();
        // A notification between the finalization PDUs.
        frames.insert(2, logon_info_v1("DOMAIN", "someone"));
        for frame in &frames {
            feed(&mut seq, frame).unwrap();
        }
        assert!(finalized(&seq));
    }

    #[test]
    fn activation_pdus_and_errors_reach_ironrdp() {
        // Demand Active, Deactivate All and Set Error Info are IronRDP's (it skips ERRINFO_NONE itself).
        assert_eq!(skip(Phase::DemandActive, &demand_active()), None);
        // Monitor Layout is kept by IronRDP during the finalization.
        let layout = data(ShareDataPdu::MonitorLayout(MonitorLayoutPdu {
            monitors: Vec::new(),
        }));
        assert_eq!(skip(Phase::Finalization, &layout), None);
        for frame in finalization() {
            assert_eq!(skip(Phase::Finalization, &frame), None);
        }
        // Outside the activation nothing is filtered (the active stage handles these PDUs).
        assert_eq!(skip(Phase::Other, &plain_notify()), None);
        // Garbage goes to IronRDP, which reports it.
        assert_eq!(skip(Phase::DemandActive, &[0x03, 0x00, 0x00, 0x04]), None);
    }

    #[test]
    fn descriptions_name_types_never_contents() {
        let text = describe(&logon_info_v1("SECRETDOMAIN", "secretuser"));
        assert!(text.contains("Logon Info v1"), "{text}");
        assert!(!text.to_lowercase().contains("secret"), "{text}");
        let text = describe(&logon_extended_session_continue());
        assert!(text.contains("SessionContinue"), "{text}");
        assert!(text.contains("0xFFFFFFFE"), "{text}");
        assert_eq!(
            skip(Phase::DemandActive, &plain_notify()).as_deref(),
            Some("Save session info PDU (Plain Notify)")
        );
        assert!(describe(&demand_active()).ends_with("Server Demand Active PDU"));
    }
}
