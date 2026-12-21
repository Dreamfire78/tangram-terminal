//! Why a session could not start or ended, as structured kinds. `Display` gives English text for logs;
//! the app maps the kinds to localized texts for the user (`app/src/rdp/text.rs`).

use std::fmt;
use std::io;

use ironrdp_connector::{ConnectorError, ConnectorErrorKind};
use tokio_rustls::rustls;

use crate::cert::Fingerprint;
use crate::legacy::{KeyStrength, LegacyLevel, PreviousPin};

/// What kind of network failure ended the attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum NetworkFailure {
    /// The host name could not be resolved.
    Resolve,
    /// The target refused the TCP connection (nothing listens on the port).
    Refused,
    /// No route / network unreachable.
    Unreachable,
    /// No answer in time.
    TimedOut,
    /// An established connection broke (reset, closed by the peer).
    Lost,
    /// Anything else.
    Other,
}

/// Why a session could not be established or ended. `Display` is English (logs); the app maps the kind to a localized text for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DisconnectReason {
    /// The app disconnected (or dropped the session handle).
    UserRequested,
    /// TCP level: resolve, connect, connection lost. `detail` is the system's (English) error text.
    Network {
        /// What went wrong at TCP level.
        failure: NetworkFailure,
        /// The system's English error text.
        detail: String,
    },
    /// The user refused the server certificate (`previous` is set when it differs from the pinned one).
    CertificateRejected {
        /// SHA-256 of the certificate the server showed.
        fingerprint: Fingerprint,
        /// The pinned fingerprint if the certificate changed.
        previous: Option<Fingerprint>,
    },
    /// The pin file (`rdp_known_hosts.toml`) could not be read; nothing was sent to the server.
    CertificateStore(String),
    /// TLS: no common protocol version or cipher suite (e.g. a server that only speaks TLS 1.0).
    TlsIncompatible(String),
    /// Other TLS failure.
    Tls(String),
    /// The server refused the credentials. `status` is the NTSTATUS from CredSSP if the server sent one.
    AuthenticationFailed {
        /// NTSTATUS from CredSSP; `None` if the server sent none.
        status: Option<u32>,
        /// English detail text for the log.
        detail: String,
    },
    /// The server requires NLA (CredSSP), which was not offered.
    NlaRequired,
    /// NLA was required by the client, but the server does not offer it (e.g. xrdp).
    NlaNotSupported,
    /// The server only speaks the legacy "Standard RDP Security" (RC4), which is not enabled.
    StandardSecurityOnly,
    /// Any other negotiation failure (code from the X.224 negotiation failure, MS-RDPBCGR 2.2.1.2.2).
    NegotiationFailed {
        /// Failure code of the X.224 negotiation.
        code: u32,
        /// English detail text for the log.
        detail: String,
    },
    /// The server (connection broker) redirected the connection to another host; not followed.
    Redirected,
    /// Licensing failed (RDS licensing).
    Licensing(String),
    /// The server ended the session. `code` is the Set Error Info code (MS-RDPBCGR 2.2.5.1.1) if known.
    ServerDisconnected {
        /// Set Error Info code; `None` if the server sent none.
        code: Option<u32>,
        /// English detail text for the log.
        detail: String,
    },
    /// Protocol error in the connection sequence or the session.
    Protocol(String),
    /// The user refused the server's legacy RSA key ([`crate::LegacyPrompt`]); no credential was sent.
    LegacySecurityRejected {
        /// SHA-256 over the server's RSA public key.
        fingerprint: Fingerprint,
        /// The pin stored for this host before; `None` if there was none.
        previous: Option<PreviousPin>,
    },
    /// Legacy mode: the server selected no encryption at all (the password would travel in clear text).
    LegacyNoEncryption,
    /// Legacy mode: the server's choice cannot be used (FIPS, unknown method, unusable key or certificate).
    LegacyUnsupported(String),
    /// Legacy mode: the server selected weak encryption – RC4 with less than 128 bit, or level "low" (its own
    /// data travels unencrypted). Refused before the user is asked; nothing derived from the credentials was sent.
    LegacyWeakEncryption {
        /// RC4 key strength the server selected.
        strength: KeyStrength,
        /// Encryption level the server selected.
        level: LegacyLevel,
    },
    /// Legacy mode: a PDU failed the integrity check (MAC) or arrived unencrypted; the connection was dropped.
    IntegrityFailed,
    /// The server set a desktop size outside 1..=[`crate::MAX_DESKTOP_SIDE`] per side (connection or
    /// reactivation); nothing was allocated for it.
    DesktopTooLarge {
        /// Width the server set, in pixels.
        width: u16,
        /// Height the server set, in pixels.
        height: u16,
    },
    /// The memory for the server's desktop image (within the limit) could not be allocated.
    DesktopOutOfMemory {
        /// Width the server set, in pixels.
        width: u16,
        /// Height the server set, in pixels.
        height: u16,
    },
}

/// `GracefulDisconnectReason::UserInitiated.description()` of IronRDP (checked by a test).
const USER_INITIATED_TEXT: &str = "user initiated disconnect";

impl DisconnectReason {
    /// Set Error Info code `ERRINFO_LOGOFF_BY_USER` (MS-RDPBCGR 2.2.5.1.1): the user logged off in the session.
    pub const ERRINFO_LOGOFF_BY_USER: u32 = 0xC;

    /// The user logged off inside the session themselves (not an error). Only `ERRINFO_LOGOFF_BY_USER` counts:
    /// `ERRINFO_RPC_INITIATED_LOGOFF` (0x2) means an administrator or another process logged the user off,
    /// and `ERRINFO_RPC_INITIATED_DISCONNECT_BY_USER` (0xB) is a disconnect, so both stay reported as before.
    ///
    /// xrdp sends no Set Error Info when the session ends: it only sends the MCS Disconnect Provider Ultimatum
    /// with reason "user requested" (`RN_USER_REQUESTED`), which IronRDP reports as
    /// `GracefulDisconnectReason::UserInitiated`. That is also taken as the user ending the session.
    pub fn is_user_logoff(&self) -> bool {
        match self {
            Self::ServerDisconnected { code: Some(c), .. } => *c == Self::ERRINFO_LOGOFF_BY_USER,
            Self::ServerDisconnected { code: None, detail } => detail == USER_INITIATED_TEXT,
            _ => false,
        }
    }

    /// Why the server refused the credentials, if it said so (the NTSTATUS from CredSSP).
    pub fn auth_status(&self) -> Option<AuthStatus> {
        match self {
            Self::AuthenticationFailed { status, .. } => status.and_then(AuthStatus::from_ntstatus),
            _ => None,
        }
    }

    /// The cause the server gave for ending the session (Set Error Info code), if it is a known one.
    pub fn server_cause(&self) -> Option<ServerCause> {
        match self {
            Self::ServerDisconnected { code, .. } => code.and_then(ServerCause::from_code),
            _ => None,
        }
    }

    /// English text for logs and developers (the user sees the localized text the app derives from the kind).
    fn english(&self) -> String {
        match self {
            Self::UserRequested => "Disconnected".into(),
            Self::Network { failure, detail } => with_detail(failure.english(), detail),
            Self::CertificateRejected { previous, .. } => {
                if previous.is_some() {
                    "Changed server certificate not trusted - connection aborted".into()
                } else {
                    "Server certificate not trusted - connection aborted".into()
                }
            }
            Self::CertificateStore(detail) => with_detail(
                "The list of trusted RDP certificates (rdp_known_hosts.toml) cannot be read",
                detail,
            ),
            Self::TlsIncompatible(detail) => with_detail(
                "TLS: no common protocol version or cipher (the server may only speak TLS 1.0/1.1)",
                detail,
            ),
            Self::Tls(detail) => with_detail("TLS error", detail),
            Self::AuthenticationFailed { status, detail } => {
                let what = status
                    .and_then(AuthStatus::from_ntstatus)
                    .map_or("Logon failed", AuthStatus::english);
                with_detail(what, detail)
            }
            Self::NlaRequired => "The server requires Network Level Authentication (NLA)".into(),
            Self::NlaNotSupported => {
                "The server does not support Network Level Authentication (NLA)".into()
            }
            Self::StandardSecurityOnly => {
                "The server only speaks the old \"Standard RDP Security\" (RC4), which is not enabled"
                    .into()
            }
            Self::NegotiationFailed { code, detail } => {
                with_detail(NegotiationIssue::from_code(*code).english(), detail)
            }
            Self::Redirected => {
                "The server redirects to another host (connection broker) - not supported".into()
            }
            Self::Licensing(detail) => with_detail("Licensing failed", detail),
            Self::ServerDisconnected { .. } if self.is_user_logoff() => "Logged off".into(),
            Self::ServerDisconnected { code, detail } => {
                match code.and_then(ServerCause::from_code) {
                    Some(c) => format!("Disconnected by the server: {}", c.english()),
                    None if detail.is_empty() => "Disconnected by the server".into(),
                    None => format!("Disconnected by the server ({detail})"),
                }
            }
            Self::Protocol(detail) => with_detail("RDP protocol error", detail),
            Self::LegacySecurityRejected { .. } => {
                "Old \"Standard RDP Security\" not confirmed - connection aborted".into()
            }
            Self::LegacyNoEncryption => {
                "The server offers no encryption - connection aborted".into()
            }
            Self::LegacyUnsupported(detail) => with_detail(
                "The server's encryption (\"Standard RDP Security\") is not supported",
                detail,
            ),
            Self::LegacyWeakEncryption { strength, .. } if *strength != KeyStrength::Bits128 => {
                format!(
                    "The server only offers {}-bit RC4; only 128 bit is accepted - connection aborted",
                    strength.bits()
                )
            }
            Self::LegacyWeakEncryption { .. } => {
                "The server does not encrypt its own data (encryption level \"low\") - connection aborted"
                    .into()
            }
            Self::IntegrityFailed => {
                "Integrity check failed (data changed in transit?) - connection dropped".into()
            }
            Self::DesktopTooLarge { width, height } => format!(
                "The server's desktop size {width} x {height} is out of range (at most {max} x {max}) - connection dropped",
                max = crate::MAX_DESKTOP_SIDE
            ),
            Self::DesktopOutOfMemory { width, height } => format!(
                "Not enough memory for the server's desktop size {width} x {height} - connection dropped"
            ),
        }
    }

    /// Maps an IronRDP connector error (connection sequence, CredSSP, licensing, reactivation).
    pub(crate) fn from_connector(e: &ConnectorError) -> Self {
        let detail = error_chain(e);
        // xrdp answers a TLS/NLA request with "Standard RDP Security" instead of a negotiation failure; IronRDP
        // then stops with this text (ironrdp-connector 0.12, `ConnectionInitiationWaitConfirm`).
        let selected = detail.split("but server selected").nth(1).unwrap_or("");
        if selected.trim_start().starts_with(STANDARD_RDP_SECURITY) {
            return Self::StandardSecurityOnly;
        }
        match e.kind() {
            ConnectorErrorKind::Negotiation(failure) => {
                from_negotiation(u32::from(failure.code()), detail)
            }
            ConnectorErrorKind::Credssp(err) => {
                use ironrdp_connector::sspi::ErrorKind as K;
                let status = err.nstatus.map(|s| s.0);
                match err.error_type {
                    K::LogonDenied | K::UnknownCredentials | K::NoCredentials => {
                        Self::AuthenticationFailed { status, detail }
                    }
                    _ if status.is_some_and(|s| AuthStatus::from_ntstatus(s).is_some()) => {
                        Self::AuthenticationFailed { status, detail }
                    }
                    _ => Self::Protocol(detail),
                }
            }
            ConnectorErrorKind::AccessDenied => Self::AuthenticationFailed {
                status: None,
                detail,
            },
            _ => {
                // Network errors inside the sequence arrive as custom errors with an io::Error source.
                if let Some(io) = find_source::<io::Error>(e) {
                    return Self::from_io(io);
                }
                if e.to_string().contains("License") || detail.contains("License") {
                    Self::Licensing(detail)
                } else {
                    Self::Protocol(detail)
                }
            }
        }
    }

    /// Maps a socket/TLS error.
    pub(crate) fn from_io(e: &io::Error) -> Self {
        if let Some(tls) = e.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>()) {
            return Self::from_tls(tls);
        }
        let failure = match e.kind() {
            io::ErrorKind::ConnectionRefused => NetworkFailure::Refused,
            io::ErrorKind::TimedOut => NetworkFailure::TimedOut,
            io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => {
                NetworkFailure::Unreachable
            }
            io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::UnexpectedEof
            | io::ErrorKind::NotConnected => NetworkFailure::Lost,
            _ => NetworkFailure::Other,
        };
        Self::Network {
            failure,
            detail: e.to_string(),
        }
    }

    /// Maps a rustls error.
    pub(crate) fn from_tls(e: &rustls::Error) -> Self {
        use rustls::{AlertDescription as A, Error as E};
        match e {
            E::PeerIncompatible(_)
            | E::AlertReceived(
                A::ProtocolVersion | A::HandshakeFailure | A::InsufficientSecurity,
            ) => Self::TlsIncompatible(e.to_string()),
            other => Self::Tls(other.to_string()),
        }
    }

    /// Maps the reason of an IronRDP `Terminate` output (the text of `GracefulDisconnectReason`).
    pub(crate) fn from_terminate(text: &str, user_initiated: bool) -> Self {
        if user_initiated {
            return Self::UserRequested;
        }
        Self::ServerDisconnected {
            code: crate::error::error_info_code(text),
            detail: text.to_owned(),
        }
    }
}

impl fmt::Display for DisconnectReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.english())
    }
}
/// How IronRDP names `PROTOCOL_RDP` in its messages.
pub(crate) const STANDARD_RDP_SECURITY: &str = "STANDARD_RDP_SECURITY";

fn with_detail(what: &str, detail: &str) -> String {
    if detail.is_empty() {
        what.to_owned()
    } else {
        format!("{what} ({detail})")
    }
}

fn from_negotiation(code: u32, detail: String) -> DisconnectReason {
    match code {
        // SSL_NOT_ALLOWED_BY_SERVER: the server only speaks Standard RDP Security.
        0x2 => DisconnectReason::StandardSecurityOnly,
        // HYBRID_REQUIRED_BY_SERVER
        0x5 => DisconnectReason::NlaRequired,
        _ => DisconnectReason::NegotiationFailed { code, detail },
    }
}

/// Why a server refused the credentials (the NTSTATUS a server sends when CredSSP authentication fails).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AuthStatus {
    /// User name or password is wrong.
    BadCredentials,
    /// The password has expired.
    PasswordExpired,
    /// The password must be changed at the next logon.
    PasswordMustChange,
    /// The account is disabled.
    AccountDisabled,
    /// The account is locked out.
    AccountLockedOut,
    /// The account has expired.
    AccountExpired,
    /// The account has a restriction that prevents the logon.
    AccountRestriction,
    /// Logon is not allowed at this time of day.
    LogonTimeRestriction,
    /// The account may not use Remote Desktop.
    NoRemoteAccess,
}

impl AuthStatus {
    /// The reason for an NTSTATUS, if it is one of the common logon failures.
    pub fn from_ntstatus(status: u32) -> Option<Self> {
        Some(match status {
            0xC000_006D | 0xC000_006A | 0xC000_0064 => Self::BadCredentials,
            0xC000_0071 => Self::PasswordExpired,
            0xC000_0224 => Self::PasswordMustChange,
            0xC000_0072 => Self::AccountDisabled,
            0xC000_0234 => Self::AccountLockedOut,
            0xC000_0193 => Self::AccountExpired,
            0xC000_006E => Self::AccountRestriction,
            0xC000_006F => Self::LogonTimeRestriction,
            0xC000_015B | 0xC000_0155 => Self::NoRemoteAccess,
            _ => return None,
        })
    }

    /// English text (logs).
    pub fn english(self) -> &'static str {
        match self {
            Self::BadCredentials => "Logon failed: wrong user name or password",
            Self::PasswordExpired => "Logon failed: password expired",
            Self::PasswordMustChange => "Logon failed: password must be changed",
            Self::AccountDisabled => "Logon failed: account disabled",
            Self::AccountLockedOut => "Logon failed: account locked out",
            Self::AccountExpired => "Logon failed: account expired",
            Self::AccountRestriction => "Logon failed: account restriction",
            Self::LogonTimeRestriction => "Logon failed: logon not allowed at this time",
            Self::NoRemoteAccess => "Logon failed: no permission for Remote Desktop",
        }
    }
}

/// Why the server ended the session: the common Set Error Info codes (MS-RDPBCGR 2.2.5.1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ServerCause {
    /// An administrator disconnected the session.
    DisconnectedByAdmin,
    /// An administrator logged the user off.
    LoggedOffByAdmin,
    /// The session was idle for too long.
    IdleTimeout,
    /// The time limit of the session passed.
    SessionTimeLimit,
    /// The user connected from another client and took the session over.
    TakenOver,
    /// The server ran out of memory.
    OutOfMemory,
    /// The server refused the connection.
    Refused,
    /// The account may not use Remote Desktop.
    NoRemoteAccess,
    /// The server needs new credentials.
    NewCredentialsNeeded,
    /// The user disconnected in the session.
    DisconnectedByUser,
    /// The user logged off in the session.
    LoggedOff,
    /// The server is shutting down.
    ShuttingDown,
    /// The server is restarting.
    Restarting,
    /// The licensing of the server failed.
    Licensing,
    /// The connection broker ended the session.
    Broker,
}

impl ServerCause {
    /// The cause for a Set Error Info code, if it is one of the common ones.
    pub fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            0x1 => Self::DisconnectedByAdmin,
            0x2 => Self::LoggedOffByAdmin,
            0x3 => Self::IdleTimeout,
            0x4 => Self::SessionTimeLimit,
            0x5 => Self::TakenOver,
            0x6 => Self::OutOfMemory,
            0x7 => Self::Refused,
            0x9 => Self::NoRemoteAccess,
            0xA => Self::NewCredentialsNeeded,
            0xB => Self::DisconnectedByUser,
            0xC => Self::LoggedOff,
            0x19 => Self::ShuttingDown,
            0x1A => Self::Restarting,
            0x100..=0x10A => Self::Licensing,
            0x400..=0x411 => Self::Broker,
            _ => return None,
        })
    }

    /// English text (logs).
    pub fn english(self) -> &'static str {
        match self {
            Self::DisconnectedByAdmin => "disconnected by an administrator",
            Self::LoggedOffByAdmin => "logged off by an administrator",
            Self::IdleTimeout => "idle time limit exceeded",
            Self::SessionTimeLimit => "maximum session time reached",
            Self::TakenOver => "another connection took over the session",
            Self::OutOfMemory => "the server is out of memory",
            Self::Refused => "the server refused the connection",
            Self::NoRemoteAccess => "no permission for Remote Desktop",
            Self::NewCredentialsNeeded => "the server requires new credentials",
            Self::DisconnectedByUser => "disconnected by the user at the server",
            Self::LoggedOff => "logged off",
            Self::ShuttingDown => "the server is shutting down",
            Self::Restarting => "the server is restarting",
            Self::Licensing => "licensing error (RDS licensing)",
            Self::Broker => "connection broker error",
        }
    }
}

/// What the server said when the security negotiation failed (X.224 failure code, MS-RDPBCGR 2.2.1.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum NegotiationIssue {
    /// `SSL_CERT_NOT_ON_SERVER`
    NoServerCertificate,
    /// `SSL_WITH_USER_AUTH_REQUIRED_BY_SERVER`
    ClientCertificateRequired,
    /// `ENTRA_AUTH_REQUIRED_BY_SERVER`
    EntraRequired,
    /// Any other code.
    Other,
}

impl NegotiationIssue {
    /// The issue for the code of an X.224 negotiation failure.
    pub fn from_code(code: u32) -> Self {
        match code {
            0x3 => Self::NoServerCertificate,
            0x6 => Self::ClientCertificateRequired,
            0x7 => Self::EntraRequired,
            _ => Self::Other,
        }
    }

    /// English text (logs).
    pub fn english(self) -> &'static str {
        match self {
            Self::NoServerCertificate => "The server has no certificate for TLS",
            Self::ClientCertificateRequired => "The server requires a client certificate",
            Self::EntraRequired => "The server requires a Microsoft Entra sign-in",
            Self::Other => "Security negotiation failed",
        }
    }
}

impl NetworkFailure {
    /// English text (logs).
    pub fn english(self) -> &'static str {
        match self {
            Self::Resolve => "Host name not found",
            Self::Refused => "Connection refused (is an RDP service running there?)",
            Self::Unreachable => "Target not reachable",
            Self::TimedOut => "Timeout while connecting",
            Self::Lost => "Connection lost",
            Self::Other => "Network error",
        }
    }
}

/// Recovers the Set Error Info code from IronRDP's description text (`ErrorInfo::description`); IronRDP's
/// `Terminate` output keeps only the text. Searches the defined code ranges (MS-RDPBCGR 2.2.5.1.1).
pub(crate) fn error_info_code(text: &str) -> Option<u32> {
    use ironrdp_pdu::rdp::server_error_info::ServerSetErrorInfoPdu;
    let ranges = [0x1..=0x1A, 0x100..=0x10A, 0x400..=0x411, 0x10C9..=0x1195];
    ranges.into_iter().flatten().find(|code: &u32| {
        ironrdp_core::decode::<ServerSetErrorInfoPdu>(&code.to_le_bytes())
            .is_ok_and(|pdu| pdu.0.description() == text)
    })
}

/// `Display` of the error and its sources, joined by `: ` (IronRDP puts the reason into the source chain).
pub(crate) fn error_chain(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut src = e.source();
    while let Some(s) = src {
        let t = s.to_string();
        if !text.contains(&t) {
            text.push_str(": ");
            text.push_str(&t);
        }
        src = s.source();
    }
    text
}

fn find_source<'a, T: std::error::Error + 'static>(
    e: &'a (dyn std::error::Error + 'static),
) -> Option<&'a T> {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(c) = cur {
        if let Some(t) = c.downcast_ref::<T>() {
            return Some(t);
        }
        cur = c.source();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_connector::ConnectorErrorExt as _;

    #[test]
    fn negotiation_codes() {
        let e = |code: u32| {
            let failure = ironrdp_connector::NegotiationFailure::from(
                ironrdp_pdu::nego::FailureCode::from(code),
            );
            DisconnectReason::from_connector(&ConnectorError::new(
                "negotiation",
                ConnectorErrorKind::Negotiation(failure),
            ))
        };
        assert_eq!(e(2), DisconnectReason::StandardSecurityOnly);
        assert_eq!(e(5), DisconnectReason::NlaRequired);
        assert!(matches!(
            e(3),
            DisconnectReason::NegotiationFailed { code: 3, .. }
        ));
        assert!(e(3).to_string().contains("no certificate"));
        assert_eq!(
            NegotiationIssue::from_code(6),
            NegotiationIssue::ClientCertificateRequired
        );
    }

    #[test]
    fn server_selecting_standard_security_is_a_clear_error() {
        use ironrdp_pdu::nego::SecurityProtocol;
        // The exact message IronRDP 0.12 produces when xrdp answers SSL|HYBRID with PROTOCOL_RDP.
        let requested =
            SecurityProtocol::SSL | SecurityProtocol::HYBRID | SecurityProtocol::HYBRID_EX;
        let selected = SecurityProtocol::empty();
        let err = ironrdp_connector::reason_err!(
            "Initiation",
            "client advertised {requested}, but server selected {selected}",
        );
        assert_eq!(
            DisconnectReason::from_connector(&err),
            DisconnectReason::StandardSecurityOnly
        );
        // The other way round (legacy request, server wants TLS) is no "standard only".
        let other = ironrdp_connector::reason_err!(
            "Initiation",
            "client advertised {selected}, but server selected {}",
            SecurityProtocol::SSL
        );
        assert!(matches!(
            DisconnectReason::from_connector(&other),
            DisconnectReason::Protocol(_)
        ));
    }

    #[test]
    fn credssp_logon_failure() {
        let mut err = ironrdp_connector::sspi::Error::new(
            ironrdp_connector::sspi::ErrorKind::LogonDenied,
            "denied",
        );
        err.nstatus = Some(ironrdp_connector::sspi::credssp::NStatusCode(0xC000_0071));
        let r = DisconnectReason::from_connector(&ConnectorError::new(
            "CredSSP",
            ConnectorErrorKind::Credssp(err),
        ));
        assert!(matches!(
            r,
            DisconnectReason::AuthenticationFailed {
                status: Some(0xC000_0071),
                ..
            }
        ));
        assert_eq!(r.auth_status(), Some(AuthStatus::PasswordExpired));
        assert!(r.to_string().contains("password expired"), "{r}");
        let r = DisconnectReason::from_connector(&ConnectorError::new(
            "x",
            ConnectorErrorKind::AccessDenied,
        ));
        assert!(matches!(
            r,
            DisconnectReason::AuthenticationFailed { status: None, .. }
        ));
    }

    #[test]
    fn io_errors() {
        let r = DisconnectReason::from_io(&io::Error::from(io::ErrorKind::ConnectionRefused));
        assert!(matches!(
            r,
            DisconnectReason::Network {
                failure: NetworkFailure::Refused,
                ..
            }
        ));
        let r = DisconnectReason::from_io(&io::Error::from(io::ErrorKind::UnexpectedEof));
        assert!(matches!(
            r,
            DisconnectReason::Network {
                failure: NetworkFailure::Lost,
                ..
            }
        ));
        // A connector error wrapping an io::Error is a network error.
        let ce = ConnectorError::custom(
            "read frame by hint",
            io::Error::from(io::ErrorKind::ConnectionReset),
        );
        assert!(matches!(
            DisconnectReason::from_connector(&ce),
            DisconnectReason::Network {
                failure: NetworkFailure::Lost,
                ..
            }
        ));
    }

    #[test]
    fn tls_errors() {
        let tls = rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::ServerDoesNotSupportTls12Or13,
        );
        let io = io::Error::new(io::ErrorKind::InvalidData, tls);
        assert!(matches!(
            DisconnectReason::from_io(&io),
            DisconnectReason::TlsIncompatible(_)
        ));
        let tls = rustls::Error::AlertReceived(rustls::AlertDescription::ProtocolVersion);
        assert!(matches!(
            DisconnectReason::from_tls(&tls),
            DisconnectReason::TlsIncompatible(_)
        ));
        let tls = rustls::Error::DecryptError;
        assert!(matches!(
            DisconnectReason::from_tls(&tls),
            DisconnectReason::Tls(_)
        ));
    }

    #[test]
    fn server_disconnect_code_from_text() {
        use ironrdp_pdu::rdp::server_error_info::ServerSetErrorInfoPdu;
        let text = ironrdp_core::decode::<ServerSetErrorInfoPdu>(&3u32.to_le_bytes())
            .expect("code 3")
            .0
            .description();
        assert_eq!(error_info_code(&text), Some(3));
        let r = DisconnectReason::from_terminate(&text, false);
        assert_eq!(
            r.to_string(),
            "Disconnected by the server: idle time limit exceeded"
        );
        assert_eq!(r.server_cause(), Some(ServerCause::IdleTimeout));
        let r = DisconnectReason::from_terminate("server initiated disconnect", false);
        assert!(matches!(
            r,
            DisconnectReason::ServerDisconnected { code: None, .. }
        ));
        assert_eq!(
            DisconnectReason::from_terminate("x", true),
            DisconnectReason::UserRequested
        );
    }

    #[test]
    fn user_logoff_is_neutral() {
        let r = |code| DisconnectReason::ServerDisconnected {
            code,
            detail: String::new(),
        };
        assert!(r(Some(0xC)).is_user_logoff());
        assert_eq!(r(Some(0xC)).to_string(), "Logged off");
        // Administrator logoff / disconnect, idle timeout, unknown code and "Trennen" are not a user logoff.
        for code in [Some(0x1), Some(0x2), Some(0x3), Some(0xB), None] {
            assert!(!r(code).is_user_logoff(), "{code:?}");
        }
        assert!(!DisconnectReason::UserRequested.is_user_logoff());
        assert_eq!(
            r(Some(0x2)).to_string(),
            "Disconnected by the server: logged off by an administrator"
        );
        // The text IronRDP reports for code 12 maps to the logoff.
        use ironrdp_pdu::rdp::server_error_info::ServerSetErrorInfoPdu;
        let text = ironrdp_core::decode::<ServerSetErrorInfoPdu>(&0xCu32.to_le_bytes())
            .expect("code 12")
            .0
            .description();
        assert!(DisconnectReason::from_terminate(&text, false).is_user_logoff());
        // xrdp: no error info, only the "user requested" ultimatum (seen against the test xrdp).
        let ultimatum = ironrdp_session::GracefulDisconnectReason::UserInitiated.description();
        let r = DisconnectReason::from_terminate(&ultimatum, false);
        assert!(r.is_user_logoff());
        assert_eq!(r.to_string(), "Logged off");
        // The server ending the connection by itself is not.
        let server = ironrdp_session::GracefulDisconnectReason::ServerInitiated.description();
        assert!(!DisconnectReason::from_terminate(&server, false).is_user_logoff());
    }

    #[test]
    fn every_reason_has_an_english_text() {
        let fp = Fingerprint([1; 32]);
        let all = [
            DisconnectReason::UserRequested,
            DisconnectReason::CertificateRejected {
                fingerprint: fp,
                previous: Some(fp),
            },
            DisconnectReason::CertificateStore("x".into()),
            DisconnectReason::NlaNotSupported,
            DisconnectReason::Redirected,
            DisconnectReason::Licensing("x".into()),
            DisconnectReason::Protocol("x".into()),
        ];
        for r in all {
            assert!(!r.to_string().is_empty());
        }
    }

    #[test]
    fn weak_legacy_encryption_names_the_reason() {
        let weak = DisconnectReason::LegacyWeakEncryption {
            strength: KeyStrength::Bits56,
            level: LegacyLevel::High,
        };
        assert!(weak.to_string().contains("56-bit"), "{weak}");
        let low = DisconnectReason::LegacyWeakEncryption {
            strength: KeyStrength::Bits128,
            level: LegacyLevel::Low,
        };
        assert!(low.to_string().contains("\"low\""), "{low}");
    }
}
