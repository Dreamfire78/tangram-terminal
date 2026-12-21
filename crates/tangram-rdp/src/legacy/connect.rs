//! Connection sequence with Standard RDP Security: IronRDP's connector is stepped here (instead of
//! `connect_finalize`) so that every frame passes the protection and the user is asked before the Client Info
//! PDU – which carries the password – is produced.

use std::time::Instant;

use ironrdp_connector::{ClientConnector, ClientConnectorState, Sequence as _, State as _};
use ironrdp_core::WriteBuf;
use ironrdp_tokio::{FramedWrite as _, TokioFramed};
use tokio::sync::mpsc;

use super::crypto::{Direction, derive_session_keys};
use super::frames::{FrameError, Incoming, Outgoing, ServerConnect};
use super::server::{
    ServerSecurity, Unsupported, check_strength, parse_server_security, security_exchange_pdu,
};
use super::{LegacyPrompt, PreviousPin};
use crate::activation::{self, Phase};
use crate::connect::{
    Established, RdpStream, Transport, finish, new_connector, tcp_connect, timed,
};
use crate::error::{DisconnectReason, STANDARD_RDP_SECURITY};
use crate::known_hosts::{KeyPinStatus, PinKind};
use crate::options::ConnectOptions;
use crate::session::Shared;
use crate::{ConnectedInfo, RdpEvent, RdpWarning, SessionState, TrustDecision};

/// Protection state while the connector runs.
#[derive(Default)]
struct Driver {
    /// From the MCS Connect Response.
    server: Option<ServerConnect>,
    outgoing: Option<Outgoing>,
    incoming: Option<Incoming>,
}

pub(crate) fn frame_error(e: FrameError) -> DisconnectReason {
    match e {
        FrameError::Integrity => DisconnectReason::IntegrityFailed,
        FrameError::Malformed(s) => DisconnectReason::Protocol(format!("legacy security: {s}")),
    }
}

fn unsupported(e: &Unsupported) -> DisconnectReason {
    match e {
        Unsupported::NoEncryption => DisconnectReason::LegacyNoEncryption,
        other => DisconnectReason::LegacyUnsupported(other.detail()),
    }
}

/// Protects every frame in `bytes` (IronRDP may put several PDUs into one buffer, e.g. channel chunks).
pub(crate) fn protect_all(out: &mut Outgoing, bytes: &[u8]) -> Result<Vec<u8>, FrameError> {
    let mut result = Vec::with_capacity(bytes.len() + 16);
    let mut rest = bytes;
    while !rest.is_empty() {
        let len = match ironrdp_pdu::find_size(rest) {
            Ok(Some(info)) if info.length > 0 && info.length <= rest.len() => info.length,
            _ => {
                return Err(FrameError::Malformed(
                    "incomplete frame from IronRDP".into(),
                ));
            }
        };
        let (frame, tail) = rest.split_at(len);
        result.extend_from_slice(&out.frame(frame)?);
        rest = tail;
    }
    Ok(result)
}

/// Second connection, Standard RDP Security only.
pub(crate) async fn establish_legacy(
    opts: &ConnectOptions,
    shared: &Shared,
    trust: &mut mpsc::UnboundedReceiver<TrustDecision>,
) -> Result<Established, DisconnectReason> {
    let started = Instant::now();
    let (tcp, client_addr) = tcp_connect(opts).await?;
    let mut framed: RdpStream = TokioFramed::new(Transport::Plain(tcp));
    let (mut connector, clipboard) =
        new_connector(opts, client_addr, true, shared.clipboard_focus())?;
    let mut driver = Driver::default();
    let mut buf = WriteBuf::new();

    // Negotiation, MCS connect, channel join – up to the point where the Client Info PDU would follow.
    timed(opts.setup_timeout, async {
        loop {
            if let ClientConnectorState::SecureSettingsExchange { .. } = connector.state {
                return Ok(());
            }
            if connector.state.is_terminal() {
                return Err(DisconnectReason::Protocol(
                    "connection sequence ended early".into(),
                ));
            }
            step(&mut framed, &mut connector, &mut driver, &mut buf).await?;
            if let ClientConnectorState::EnhancedSecurityUpgrade { selected_protocol } =
                &connector.state
            {
                if !selected_protocol.is_standard_rdp_security() {
                    return Err(DisconnectReason::Protocol(format!(
                        "server selected {selected_protocol} instead of {STANDARD_RDP_SECURITY}"
                    )));
                }
                connector.mark_security_upgrade_as_done();
            }
        }
    })
    .await??;
    let before_consent = started.elapsed();

    let ClientConnectorState::SecureSettingsExchange {
        io_channel_id,
        user_channel_id,
    } = connector.state
    else {
        return Err(DisconnectReason::Protocol("unexpected state".into()));
    };
    let server = driver
        .server
        .take()
        .ok_or_else(|| DisconnectReason::Protocol("no MCS Connect Response seen".into()))?;
    let security = parse_server_security(&server.security).map_err(|e| unsupported(&e))?;
    // Weak encryption is refused outright: the user is not even asked.
    check_strength(security.strength, security.level)
        .map_err(|(strength, level)| DisconnectReason::LegacyWeakEncryption { strength, level })?;
    let fingerprint = security.key.fingerprint();

    // The user decides before anything derived from the credentials leaves the client.
    decide(opts, shared, trust, &security).await?;
    let resumed = Instant::now();

    let mut client_random = [0u8; 32];
    getrandom::fill(&mut client_random)
        .map_err(|e| DisconnectReason::Protocol(format!("no random numbers: {e}")))?;
    let encrypted = security
        .key
        .encrypt_client_random(&client_random)
        .map_err(|e| unsupported(&e))?;
    let pdu = security_exchange_pdu(user_channel_id, io_channel_id, &encrypted)
        .map_err(DisconnectReason::Protocol)?;
    let keys = derive_session_keys(&client_random, &security.server_random, security.strength);
    client_random.fill(0);
    let direction = |key: Vec<u8>| {
        Direction::new(key, keys.mac.clone(), security.strength)
            .ok_or_else(|| DisconnectReason::Protocol("invalid RC4 key".into()))
    };
    driver.outgoing = Some(Outgoing::new(
        direction(keys.encrypt.clone())?,
        server.channels,
    ));
    driver.incoming = Some(Incoming::new(
        direction(keys.decrypt.clone())?,
        server.channels,
    ));

    let outcome = timed(opts.setup_timeout, async {
        framed
            .write_all(&pdu)
            .await
            .map_err(|e| DisconnectReason::from_io(&e))?;
        loop {
            if connector.should_perform_multitransport() {
                // Never offered (no multitransport flags); refuse politely if a server asks anyway.
                buf.clear();
                let written = connector
                    .complete_multitransport(
                        ironrdp_connector::MultitransportResult::Failure(
                            ironrdp_pdu::rdp::multitransport::MultitransportResponsePdu::E_ABORT,
                        ),
                        &mut buf,
                    )
                    .map_err(|e| DisconnectReason::from_connector(&e))?;
                send(&mut framed, &mut driver, &buf, written.size(), false).await?;
                continue;
            }
            step(&mut framed, &mut connector, &mut driver, &mut buf).await?;
            if let Some(outcome) = connector.state.take_outcome() {
                return Ok(outcome);
            }
        }
    })
    .await??;

    let mut protection = driver
        .outgoing
        .take()
        .zip(driver.incoming.take())
        .ok_or_else(|| DisconnectReason::Protocol("protection lost".into()))?;
    // Licensing is over: the session refuses unencrypted licensing PDUs, too.
    protection.1.end_licensing();
    let protocol = format!(
        "{STANDARD_RDP_SECURITY} (RC4 {} bit)",
        security.strength.bits()
    );
    let info = |desktop: (u16, u16)| ConnectedInfo {
        fingerprint,
        protocol,
        width: desktop.0,
        height: desktop.1,
        setup_time: before_consent + resumed.elapsed(),
    };
    finish(outcome, framed, clipboard, Some(protection), info)
}

/// One connector step with protection of the frames in both directions.
async fn step(
    framed: &mut RdpStream,
    connector: &mut ClientConnector,
    driver: &mut Driver,
    buf: &mut WriteBuf,
) -> Result<(), DisconnectReason> {
    buf.clear();
    let sends_connect_initial = matches!(
        connector.state,
        ClientConnectorState::BasicSettingsExchangeSendInitial { .. }
    );
    let written = if let Some(hint) = connector.next_pdu_hint() {
        loop {
            let (_, raw) = framed
                .read_pdu()
                .await
                .map_err(|e| DisconnectReason::from_io(&e))?;
            let frame = if matches!(
                connector.state,
                ClientConnectorState::BasicSettingsExchangeWaitResponse { .. }
            ) {
                let (frame, info) =
                    super::frames::rewrite_connect_response(&raw).map_err(frame_error)?;
                driver.server = Some(info);
                frame
            } else if let Some(incoming) = &mut driver.incoming {
                incoming.frame(&raw).map_err(frame_error)?
            } else {
                raw.to_vec()
            };
            // Like IronRDP's own loop: a PDU the step does not expect is dropped.
            if let Ok(Some((true, _))) = hint.find_size(&frame) {
                let skipped = activation::skip(Phase::of_connector(&connector.state), &frame);
                activation::trace(connector.state.name(), &frame, skipped.is_some());
                if skipped.is_none() {
                    break connector.step(&frame, framed.last_read_at(), buf);
                }
            }
        }
    } else {
        connector.step_no_input(buf)
    }
    .map_err(|e| DisconnectReason::from_connector(&e))?;
    send(framed, driver, buf, written.size(), sends_connect_initial).await
}

async fn send(
    framed: &mut RdpStream,
    driver: &mut Driver,
    buf: &WriteBuf,
    size: Option<usize>,
    connect_initial: bool,
) -> Result<(), DisconnectReason> {
    let Some(n) = size else {
        return Ok(());
    };
    let bytes = buf
        .filled()
        .get(..n)
        .ok_or_else(|| DisconnectReason::Protocol("short connector output".into()))?;
    let bytes = if connect_initial {
        super::frames::rewrite_connect_initial(bytes).map_err(frame_error)?
    } else if let Some(out) = &mut driver.outgoing {
        protect_all(out, bytes).map_err(frame_error)?
    } else {
        bytes.to_vec()
    };
    framed
        .write_all(&bytes)
        .await
        .map_err(|e| DisconnectReason::from_io(&e))
}

/// Asks the user every time (the library only reports; the app may answer at once for a pinned key). Weak
/// encryption never gets here ([`check_strength`]). `Always` pins the key.
async fn decide(
    opts: &ConnectOptions,
    shared: &Shared,
    trust: &mut mpsc::UnboundedReceiver<TrustDecision>,
    security: &ServerSecurity,
) -> Result<(), DisconnectReason> {
    let fingerprint = security.key.fingerprint();
    let (pinned, previous) =
        match opts
            .known_hosts
            .check_key(&opts.host, opts.port, PinKind::RsaKey, &fingerprint)
        {
            Err(e) => return Err(DisconnectReason::CertificateStore(e.to_string())),
            Ok(KeyPinStatus::Trusted) => (true, None),
            Ok(KeyPinStatus::Unknown) => (false, None),
            Ok(KeyPinStatus::Changed {
                previous,
                previous_kind,
            }) => (
                false,
                Some(PreviousPin {
                    fingerprint: previous,
                    kind: previous_kind,
                }),
            ),
        };
    // Answers given before this prompt do not count.
    while trust.try_recv().is_ok() {}
    let prompt = LegacyPrompt {
        host: opts.host.clone(),
        port: opts.port,
        fingerprint,
        key_bits: security.key.bits(),
        source: security.source,
        strength: security.strength,
        level: security.level,
        pinned,
        previous,
    };
    shared.set_legacy_prompt(Some(prompt.clone()));
    shared.event(RdpEvent::LegacySecurity(prompt));
    let decision = trust.recv().await.unwrap_or(TrustDecision::Reject);
    shared.set_legacy_prompt(None);
    match decision {
        TrustDecision::Reject => {
            return Err(DisconnectReason::LegacySecurityRejected {
                fingerprint,
                previous,
            });
        }
        TrustDecision::Once => {}
        TrustDecision::Always if pinned => {}
        TrustDecision::Always => {
            if let Err(e) =
                opts.known_hosts
                    .trust_key(&opts.host, opts.port, PinKind::RsaKey, &fingerprint)
            {
                shared.warn(RdpWarning::ServerKeyNotSaved(e.to_string()));
            }
        }
    }
    shared.set_state(SessionState::LoggingIn);
    Ok(())
}
