//! Connection setup: TCP, X.224 negotiation, TLS, certificate pinning, CredSSP (NTLM only), RDP connection
//! sequence. Runs inside the session task (`session.rs`), which cancels it on disconnect.
//!
//! With [`ConnectOptions::legacy_security`] a server that only speaks Standard RDP Security gets a second
//! connection without TLS ([`establish_legacy`]; `legacy/` does the encryption).

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use ironrdp_connector::connection_activation::ConnectionActivationFactory;
use ironrdp_connector::credssp::CredsspSequence;
use ironrdp_connector::{
    BitmapConfig, ClientConnector, ClientConnectorState, ConnectionOutcome, Credentials,
    DesktopSize as RdpDesktopSize, Sequence as _, ServerName, State as _,
};
use ironrdp_core::WriteBuf;
use ironrdp_pdu::gcc::{ConnectionType, KeyboardType};
use ironrdp_pdu::nego::{NegoRequestData, SecurityProtocol};
use ironrdp_pdu::rdp::capability_sets::{
    MajorPlatformType, RailSupportLevel, client_codecs_capabilities,
};
use ironrdp_pdu::rdp::client_info::{PerformanceFlags, TimezoneInfo};
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStage, ActiveStageBuilder};
use ironrdp_tokio::{FramedWrite as _, TokioFramed};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls;

use crate::activation::{self, Phase};
use crate::cert::{CaptureVerifier, Fingerprint, server_public_key};
use crate::clipboard::{self, ClipboardState};
use crate::error::DisconnectReason;
use crate::known_hosts::PinStatus;
use crate::legacy::frames::{Incoming, Outgoing};
use crate::net::NoNetwork;
use crate::options::{ConnectOptions, SecurityMode, check_server_desktop_size};
use crate::session::Shared;
use crate::{CertificatePrompt, ConnectedInfo, RdpWarning, SessionState, TrustDecision};

pub(crate) type RdpStream = TokioFramed<Transport>;

/// The socket under IronRDP's framing: TLS, or plain TCP for the legacy mode (encrypted per PDU by
/// [`crate::legacy::frames`]).
pub(crate) enum Transport {
    Tls(Box<TlsStream<TcpStream>>),
    Plain(TcpStream),
}

impl tokio::io::AsyncRead for Transport {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Tls(s) => std::pin::Pin::new(s.as_mut()).poll_read(cx, buf),
            Self::Plain(s) => std::pin::Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl tokio::io::AsyncWrite for Transport {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Self::Tls(s) => std::pin::Pin::new(s.as_mut()).poll_write(cx, buf),
            Self::Plain(s) => std::pin::Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Tls(s) => std::pin::Pin::new(s.as_mut()).poll_flush(cx),
            Self::Plain(s) => std::pin::Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Tls(s) => std::pin::Pin::new(s.as_mut()).poll_shutdown(cx),
            Self::Plain(s) => std::pin::Pin::new(s).poll_shutdown(cx),
        }
    }
}

/// Result of a successful setup.
pub(crate) struct Established {
    pub stage: ActiveStage,
    pub image: DecodedImage,
    pub framed: RdpStream,
    pub activation: ConnectionActivationFactory,
    pub info: ConnectedInfo,
    /// Text clipboard channel (only with [`ConnectOptions::clipboard`]).
    pub clipboard: Option<Arc<ClipboardState>>,
    /// Per-PDU protection of the legacy mode (`None` with TLS).
    pub legacy: Option<(Outgoing, Incoming)>,
}

/// Runs the whole setup. The certificate decision comes over `trust` (no time limit while the user decides).
///
/// The first connection always asks for TLS/NLA. Only if the server answers with Standard RDP Security
/// (xrdp selects it, Windows refuses with `SSL_NOT_ALLOWED_BY_SERVER`) and [`ConnectOptions::legacy_security`]
/// is on, a second connection asks for Standard RDP Security alone (`PROTOCOL_RDP` has no bit and cannot be
/// offered next to TLS). NLA-only never falls back.
pub(crate) async fn establish(
    opts: &ConnectOptions,
    shared: &Shared,
    trust: &mut mpsc::UnboundedReceiver<TrustDecision>,
) -> Result<Established, DisconnectReason> {
    let started = Instant::now();
    match establish_tls(opts, shared, trust, started).await {
        Err(DisconnectReason::StandardSecurityOnly)
            if opts.legacy_security && opts.security != SecurityMode::NlaOnly =>
        {
            crate::legacy::connect::establish_legacy(opts, shared, trust).await
        }
        other => other,
    }
}

/// TCP connection to the target; only the target's own name is resolved (system resolver), nothing else is
/// contacted.
pub(crate) async fn tcp_connect(
    opts: &ConnectOptions,
) -> Result<(TcpStream, SocketAddr), DisconnectReason> {
    let tcp = timed(
        opts.connect_timeout,
        TcpStream::connect((opts.host.as_str(), opts.port)),
    )
    .await?
    .map_err(|e| connect_error(&e))?;
    tcp.set_nodelay(true)
        .map_err(|e| DisconnectReason::from_io(&e))?;
    let client_addr: SocketAddr = tcp
        .local_addr()
        .map_err(|e| DisconnectReason::from_io(&e))?;
    Ok((tcp, client_addr))
}

/// The connector with our static channels.
pub(crate) fn new_connector(
    opts: &ConnectOptions,
    client_addr: SocketAddr,
    legacy: bool,
    clipboard_focus: Arc<AtomicBool>,
) -> Result<(ClientConnector, Option<Arc<ClipboardState>>), DisconnectReason> {
    // Dynamic virtual channels with Display Control (MS-RDPEDISP): resize without reconnecting.
    let drdynvc = ironrdp_dvc::DrdynvcClient::new().with_dynamic_channel(
        ironrdp_displaycontrol::client::DisplayControlClient::new(|_| Ok(Vec::new())),
    );
    let mut connector = ClientConnector::new(connector_config(opts, legacy)?, client_addr)
        .with_static_channel(drdynvc);
    // Text clipboard (MS-RDPECLIP): a static channel next to drdynvc, only on request.
    let clipboard = opts
        .clipboard
        .then(|| Arc::new(ClipboardState::new(clipboard_focus)));
    if let Some(state) = &clipboard {
        connector = connector.with_static_channel(ironrdp_cliprdr::CliprdrClient::new(Box::new(
            clipboard::Backend::new(state.clone()),
        )));
    }
    Ok((connector, clipboard))
}

/// TLS crypto for the RDP connection: rustls on *ring* (no OS certificate store, no C library).
///
/// rustls 0.23.48 deprecates the ring provider because it has no post-quantum key exchange; the
/// only built-in provider with one is aws-lc-rs, a C library with its own build tools that this
/// program does not ship. The same release moved P-384 to the front of ring's key exchange
/// groups; the order is pinned here to X25519, P-256, P-384 (the order up to 0.23.47), so the
/// handshake servers see does not change with rustls updates.
fn tls_provider() -> rustls::crypto::CryptoProvider {
    use rustls::crypto::ring::kx_group;
    #[expect(
        deprecated,
        reason = "ring provider kept on purpose, see the function comment"
    )]
    let ring = rustls::crypto::ring::default_provider();
    rustls::crypto::CryptoProvider {
        kx_groups: vec![kx_group::X25519, kx_group::SECP256R1, kx_group::SECP384R1],
        ..ring
    }
}

/// TLS (with certificate pinning), then CredSSP or the plain TLS logon.
async fn establish_tls(
    opts: &ConnectOptions,
    shared: &Shared,
    trust: &mut mpsc::UnboundedReceiver<TrustDecision>,
    started: Instant,
) -> Result<Established, DisconnectReason> {
    let (tcp, client_addr) = tcp_connect(opts).await?;
    let mut framed = TokioFramed::new(tcp);
    let (mut connector, clipboard) =
        new_connector(opts, client_addr, false, shared.clipboard_focus())?;
    let should_upgrade = timed(
        opts.setup_timeout,
        ironrdp_tokio::connect_begin(&mut framed, &mut connector),
    )
    .await?
    .map_err(|e| negotiation_error(opts, &e))?;
    let protocol = match &connector.state {
        ClientConnectorState::EnhancedSecurityUpgrade { selected_protocol } => {
            protocol_name(*selected_protocol)
        }
        other => other.name().to_owned(),
    };

    // TLS upgrade with our capturing verifier (ring only, no OS certificate store).
    let (tcp, leftover) = framed.into_inner();
    let provider = Arc::new(tls_provider());
    let verifier = CaptureVerifier::new(&provider);
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| DisconnectReason::from_tls(&e))?
        .dangerous()
        .with_custom_certificate_verifier(verifier.clone())
        .with_no_client_auth();
    // CredSSP does not support TLS session resumption (MS-CSSP 3.1.5).
    config.resumption = rustls::client::Resumption::disabled();
    // A host that is no valid DNS name (e.g. `my_pc`) gets no SNI: rustls sends none for IP addresses.
    let tls_name = rustls::pki_types::ServerName::try_from(opts.host.clone()).unwrap_or(
        rustls::pki_types::ServerName::IpAddress(std::net::Ipv4Addr::UNSPECIFIED.into()),
    );
    let tls = timed(
        opts.setup_timeout,
        tokio_rustls::TlsConnector::from(Arc::new(config)).connect(tls_name, tcp),
    )
    .await?
    .map_err(|e| DisconnectReason::from_io(&e))?;
    let der = verifier
        .take()
        .ok_or_else(|| DisconnectReason::Tls("server sent no certificate".into()))?;
    let fingerprint = Fingerprint::of(&der);
    let public_key = server_public_key(&der)
        .ok_or_else(|| DisconnectReason::Tls("cannot read the server's public key".into()))?;
    let before_trust = started.elapsed();

    // Pinning decision before CredSSP sends anything derived from the password.
    decide_trust(opts, shared, trust, fingerprint).await?;
    let resumed = Instant::now();

    let upgraded = ironrdp_tokio::mark_as_upgraded(should_upgrade, &mut connector);
    let mut framed: RdpStream =
        TokioFramed::new_with_leftover(Transport::Tls(Box::new(tls)), leftover);
    let outcome = timed(
        opts.setup_timeout,
        connect_finalize(upgraded, connector, &mut framed, opts, public_key),
    )
    .await??;
    let info = |desktop: (u16, u16)| ConnectedInfo {
        fingerprint,
        protocol,
        width: desktop.0,
        height: desktop.1,
        setup_time: before_trust + resumed.elapsed(),
    };
    finish(outcome, framed, clipboard, None, info)
}

/// CredSSP and the rest of the connection sequence, like `ironrdp_tokio::connect_finalize`, but informational
/// PDUs IronRDP does not expect during the activation are dropped ([`crate::activation`]).
async fn connect_finalize(
    _: ironrdp_tokio::Upgraded,
    mut connector: ClientConnector,
    framed: &mut RdpStream,
    opts: &ConnectOptions,
    public_key: Vec<u8>,
) -> Result<ConnectionOutcome, DisconnectReason> {
    let connector_error =
        |e: ironrdp_connector::ConnectorError| DisconnectReason::from_connector(&e);
    let mut buf = WriteBuf::new();
    if connector.should_perform_credssp() {
        let ClientConnectorState::Credssp { selected_protocol } = connector.state else {
            return Err(DisconnectReason::Protocol(
                "invalid connector state for CredSSP".into(),
            ));
        };
        let (sequence, ts_request) = CredsspSequence::init(
            connector.config.credentials.clone(),
            connector.config.domain.as_deref(),
            selected_protocol,
            ServerName::new(opts.host.clone()),
            public_key,
            None, // no Kerberos: CredSSP runs NTLM only, nothing asks for a KDC
        )
        .map_err(connector_error)?;
        ironrdp_tokio::perform_credssp(framed, &mut NoNetwork, &mut buf, sequence, ts_request)
            .await
            .map_err(connector_error)?;
        connector.mark_credssp_as_done();
    }
    loop {
        if connector.should_perform_multitransport() {
            // No UDP transport: the server continues over TCP.
            ironrdp_tokio::complete_multitransport(
                &mut connector,
                framed,
                ironrdp_connector::MultitransportResult::Failure(
                    ironrdp_pdu::rdp::multitransport::MultitransportResponsePdu::E_ABORT,
                ),
            )
            .await
            .map_err(connector_error)?;
            continue;
        }
        buf.clear();
        let written = if let Some(hint) = connector.next_pdu_hint() {
            loop {
                let (_, frame) = framed
                    .read_pdu()
                    .await
                    .map_err(|e| DisconnectReason::from_io(&e))?;
                // Frames the connector does not expect (e.g. fast-path) are dropped, as IronRDP does.
                if !matches!(hint.find_size(&frame), Ok(Some((true, _)))) {
                    continue;
                }
                let skipped = activation::skip(Phase::of_connector(&connector.state), &frame);
                activation::trace(connector.state.name(), &frame, skipped.is_some());
                if skipped.is_none() {
                    break connector.step(&frame, framed.last_read_at(), &mut buf);
                }
            }
        } else {
            connector.step_no_input(&mut buf)
        }
        .map_err(connector_error)?;
        if let Some(n) = written.size() {
            let bytes = buf
                .filled()
                .get(..n)
                .ok_or_else(|| DisconnectReason::Protocol("short connector output".into()))?;
            framed
                .write_all(bytes)
                .await
                .map_err(|e| DisconnectReason::from_io(&e))?;
        }
        if let Some(outcome) = connector.state.take_outcome() {
            return Ok(outcome);
        }
    }
}

/// Builds the active stage from the connector's result.
pub(crate) fn finish(
    outcome: ConnectionOutcome,
    framed: RdpStream,
    clipboard: Option<Arc<ClipboardState>>,
    legacy: Option<(Outgoing, Incoming)>,
    info: impl FnOnce((u16, u16)) -> ConnectedInfo,
) -> Result<Established, DisconnectReason> {
    let result = match outcome {
        ConnectionOutcome::Connected(result) => result,
        // A connection broker wants us elsewhere: never followed.
        ConnectionOutcome::Redirected(_) => return Err(DisconnectReason::Redirected),
    };

    let desktop = (result.desktop_size.width, result.desktop_size.height);
    let image = desktop_image(
        ironrdp_graphics::image_processing::PixelFormat::RgbA32,
        desktop.0,
        desktop.1,
    )?;
    let stage: ActiveStage = ActiveStageBuilder {
        static_channels: result.static_channels,
        user_channel_id: result.user_channel_id,
        io_channel_id: result.io_channel_id,
        message_channel_id: result.message_channel_id,
        share_id: result.share_id,
        compression_type: result.compression_type,
        enable_server_pointer: result.enable_server_pointer,
        pointer_software_rendering: result.pointer_software_rendering,
    }
    .build();
    Ok(Established {
        clipboard,
        stage,
        image,
        framed,
        activation: result.activation_factory,
        info: info(desktop),
        legacy,
    })
}

/// The image for a desktop size the server set ([`check_server_desktop_size`]). IronRDP allocates it with
/// `vec!`, which aborts the program when the memory is not there; the same amount is reserved fallibly first,
/// so a lack of memory ends only this connection (released at once, then IronRDP takes it).
pub(crate) fn desktop_image(
    format: ironrdp_graphics::image_processing::PixelFormat,
    width: u16,
    height: u16,
) -> Result<DecodedImage, DisconnectReason> {
    check_server_desktop_size(width, height)?;
    let len = usize::from(width) * usize::from(height) * usize::from(format.bytes_per_pixel());
    let mut probe: Vec<u8> = Vec::new();
    probe
        .try_reserve_exact(len)
        .map_err(|_| DisconnectReason::DesktopOutOfMemory { width, height })?;
    drop(probe);
    Ok(DecodedImage::new(format, width, height))
}

/// Compares the certificate with the pin file and, if needed, waits for the user's decision.
async fn decide_trust(
    opts: &ConnectOptions,
    shared: &Shared,
    trust: &mut mpsc::UnboundedReceiver<TrustDecision>,
    fingerprint: Fingerprint,
) -> Result<(), DisconnectReason> {
    let previous = match opts.known_hosts.check(&opts.host, opts.port, &fingerprint) {
        Err(e) => return Err(DisconnectReason::CertificateStore(e.to_string())),
        Ok(PinStatus::Trusted) => {
            shared.set_state(SessionState::LoggingIn);
            return Ok(());
        }
        Ok(PinStatus::Unknown) => None,
        Ok(PinStatus::Changed { previous }) => Some(previous),
    };
    // Answers given before this prompt do not count.
    while trust.try_recv().is_ok() {}
    shared.set_state(SessionState::AwaitingTrust(CertificatePrompt {
        host: opts.host.clone(),
        port: opts.port,
        fingerprint,
        previous,
    }));
    let decision = trust.recv().await.unwrap_or(TrustDecision::Reject);
    match decision {
        TrustDecision::Reject => {
            return Err(DisconnectReason::CertificateRejected {
                fingerprint,
                previous,
            });
        }
        TrustDecision::Once => {}
        TrustDecision::Always => {
            if let Err(e) = opts.known_hosts.trust(&opts.host, opts.port, &fingerprint) {
                shared.warn(RdpWarning::CertificateNotSaved(e.to_string()));
            }
        }
    }
    shared.set_state(SessionState::LoggingIn);
    Ok(())
}

pub(crate) async fn timed<F: std::future::Future>(
    limit: Duration,
    f: F,
) -> Result<F::Output, DisconnectReason> {
    tokio::time::timeout(limit, f)
        .await
        .map_err(|_| DisconnectReason::Network {
            failure: crate::NetworkFailure::TimedOut,
            detail: format!("no answer within {} s", limit.as_secs()),
        })
}

fn connect_error(e: &std::io::Error) -> DisconnectReason {
    // The system resolver reports unknown names as an uncategorised error (Windows: WSAHOST_NOT_FOUND 11001,
    // Unix: "failed to lookup address").
    let text = e.to_string();
    let unknown_host = matches!(e.raw_os_error(), Some(11001 | 11004))
        || text.contains("failed to lookup address")
        || text.contains("Name or service not known");
    if unknown_host {
        return DisconnectReason::Network {
            failure: crate::NetworkFailure::Resolve,
            detail: text,
        };
    }
    DisconnectReason::from_io(e)
}

/// Errors before TLS. With NLA required by us, a server without NLA answers SSL_REQUIRED_BY_SERVER (code 1,
/// "use TLS instead"; xrdp does so).
fn negotiation_error(
    opts: &ConnectOptions,
    e: &ironrdp_connector::ConnectorError,
) -> DisconnectReason {
    nla_only_reason(opts.security, DisconnectReason::from_connector(e))
}

fn nla_only_reason(security: SecurityMode, reason: DisconnectReason) -> DisconnectReason {
    match reason {
        DisconnectReason::NegotiationFailed { code: 1, .. }
            if security == SecurityMode::NlaOnly =>
        {
            DisconnectReason::NlaNotSupported
        }
        other => other,
    }
}

fn protocol_name(p: SecurityProtocol) -> String {
    if p.is_standard_rdp_security() {
        "STANDARD_RDP_SECURITY".to_owned()
    } else {
        format!("{p}")
    }
}

/// IronRDP's configuration. `legacy`: Standard RDP Security only (no TLS, no CredSSP); IronRDP then runs in its
/// unencrypted standard-security mode and [`crate::legacy`] adds the encryption.
pub(crate) fn connector_config(
    opts: &ConnectOptions,
    legacy: bool,
) -> Result<ironrdp_connector::Config, DisconnectReason> {
    let codecs = client_codecs_capabilities(if opts.remotefx {
        &[]
    } else {
        &["remotefx:off"]
    })
    .map_err(DisconnectReason::Protocol)?;
    let (hardware_id, license_cache) = match &opts.licenses {
        Some(store) => (
            Some(store.hardware_id()),
            Some(crate::license::cache(store)),
        ),
        None => (None, None),
    };
    Ok(ironrdp_connector::Config {
        desktop_size: {
            let (width, height) = opts.size.for_connection();
            RdpDesktopSize { width, height }
        },
        monitor_layout: None,
        desktop_scale_factor: opts.size.scale(),
        desktop_physical_size: None,
        desktop_orientation: None,
        device_scale_factor: Some(opts.size.device_scale()),
        monitor_extended_layout: None,
        relative_mouse_input: false,
        enable_tls: !legacy && opts.security == SecurityMode::NlaOrTls,
        enable_credssp: !legacy,
        enable_standard_rdp_security: legacy,
        credentials: Credentials::UsernamePassword {
            username: opts.user.clone(),
            password: opts.password.expose().to_owned(),
        },
        domain: opts.domain.clone(),
        client_build: 0,
        client_name: opts.client_name.chars().take(15).collect(),
        keyboard_type: KeyboardType::IBM_ENHANCED,
        keyboard_subtype: 0,
        keyboard_functional_keys_count: 12,
        keyboard_layout: opts.keyboard_layout,
        connection_type: ConnectionType::Lan,
        ime_file_name: String::new(),
        bitmap: Some(BitmapConfig {
            lossy_compression: true,
            color_depth: 32,
            codecs,
        }),
        dig_product_id: String::new(),
        client_dir: String::new(),
        alternate_shell: String::new(),
        work_dir: String::new(),
        remote_application_mode: false,
        rail_support_level: RailSupportLevel::empty(),
        platform: platform(),
        hardware_id,
        // Without an explicit value IronRDP puts the user name into the X.224 cookie, which travels before TLS.
        request_data: if opts.user_name_cookie {
            None
        } else {
            Some(NegoRequestData::cookie(String::new()))
        },
        autologon: true,
        enable_audio_playback: false,
        enable_audio_capture: false,
        performance_flags: PerformanceFlags::default(),
        license_cache,
        timezone_info: TimezoneInfo::default(),
        compression_type: None,
        // The server's pointer comes as bitmaps; the app draws it, the image stays pointer-free.
        enable_server_pointer: true,
        pointer_software_rendering: false,
        multitransport_flags: None,
        support_dyn_vc_gfx_protocol: false,
    })
}

fn platform() -> MajorPlatformType {
    #[cfg(windows)]
    {
        MajorPlatformType::WINDOWS
    }
    #[cfg(not(windows))]
    {
        MajorPlatformType::UNIX
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the client offers in the TLS handshake is a compatibility and security decision:
    /// a rustls update must not change it unnoticed.
    #[test]
    fn tls_offer_stays_the_reviewed_set() {
        let p = tls_provider();
        let groups: Vec<String> = p
            .kx_groups
            .iter()
            .map(|g| format!("{:?}", g.name()))
            .collect();
        assert_eq!(groups, ["X25519", "secp256r1", "secp384r1"]);
        let suites: Vec<String> = p
            .cipher_suites
            .iter()
            .map(|s| format!("{:?}", s.suite()))
            .collect();
        assert_eq!(
            suites,
            [
                "TLS13_AES_256_GCM_SHA384",
                "TLS13_AES_128_GCM_SHA256",
                "TLS13_CHACHA20_POLY1305_SHA256",
                "TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384",
                "TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256",
                "TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256",
                "TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384",
                "TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256",
                "TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256",
            ]
        );
    }

    #[test]
    fn unknown_host_maps_to_resolve() {
        let resolve = |r: DisconnectReason| {
            matches!(
                r,
                DisconnectReason::Network {
                    failure: crate::NetworkFailure::Resolve,
                    ..
                }
            )
        };
        #[cfg(windows)]
        assert!(resolve(connect_error(&std::io::Error::from_raw_os_error(
            11001
        ))));
        let e = std::io::Error::other(
            "failed to lookup address information: Name or service not known",
        );
        assert!(resolve(connect_error(&e)));
        let e = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
        assert!(!resolve(connect_error(&e)));
    }

    #[test]
    fn nla_only_mapping() {
        let ssl_required = || DisconnectReason::NegotiationFailed {
            code: 1,
            detail: String::new(),
        };
        assert_eq!(
            nla_only_reason(SecurityMode::NlaOnly, ssl_required()),
            DisconnectReason::NlaNotSupported
        );
        assert_eq!(
            nla_only_reason(SecurityMode::NlaOrTls, ssl_required()),
            ssl_required()
        );
        let other = DisconnectReason::Protocol("not RDP".into());
        assert_eq!(nla_only_reason(SecurityMode::NlaOnly, other.clone()), other);
    }
}
