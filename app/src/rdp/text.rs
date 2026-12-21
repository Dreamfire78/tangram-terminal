//! Texts for the user from the structured kinds of `tangram-rdp`: why a session ended or could
//! not start ([`DisconnectReason`]), the state of a session ([`SessionState`]) and warnings ([`RdpWarning`]).
//! The library's own `Display` is English and goes to the logs; the catalogs (`i18n/<lang>/rdp.txt`) hold what the
//! user reads. Details (system, TLS or IronRDP messages) stay as they are, in parentheses.

use tangram_i18n::{Text, t};
use tangram_rdp::{
    AuthStatus, DisconnectReason, NegotiationIssue, NetworkFailure, RdpWarning, ServerCause,
    SessionState,
};

/// `what (detail)`, or just `what` without a detail.
fn with_detail(what: Text, detail: &str) -> Text {
    if detail.is_empty() {
        what
    } else {
        t::rdp::with_detail(Text::data(detail.to_owned()), what)
    }
}

fn network(failure: NetworkFailure) -> Text {
    match failure {
        NetworkFailure::Resolve => t::rdp::reason_net_resolve(),
        NetworkFailure::Refused => t::rdp::reason_net_refused(),
        NetworkFailure::Unreachable => t::rdp::reason_net_unreachable(),
        NetworkFailure::TimedOut => t::rdp::reason_net_timeout(),
        NetworkFailure::Lost => t::rdp::reason_net_lost(),
        _ => t::rdp::reason_net_other(),
    }
}

fn auth(status: AuthStatus) -> Text {
    match status {
        AuthStatus::BadCredentials => t::rdp::reason_auth_bad_credentials(),
        AuthStatus::PasswordExpired => t::rdp::reason_auth_password_expired(),
        AuthStatus::PasswordMustChange => t::rdp::reason_auth_password_must_change(),
        AuthStatus::AccountDisabled => t::rdp::reason_auth_account_disabled(),
        AuthStatus::AccountLockedOut => t::rdp::reason_auth_account_locked(),
        AuthStatus::AccountExpired => t::rdp::reason_auth_account_expired(),
        AuthStatus::AccountRestriction => t::rdp::reason_auth_account_restriction(),
        AuthStatus::LogonTimeRestriction => t::rdp::reason_auth_logon_time(),
        AuthStatus::NoRemoteAccess => t::rdp::reason_auth_no_remote_access(),
        _ => t::rdp::reason_auth_failed(),
    }
}

fn cause(cause: ServerCause) -> Text {
    match cause {
        ServerCause::DisconnectedByAdmin => t::rdp::cause_disconnected_by_admin(),
        ServerCause::LoggedOffByAdmin => t::rdp::cause_logged_off_by_admin(),
        ServerCause::IdleTimeout => t::rdp::cause_idle_timeout(),
        ServerCause::SessionTimeLimit => t::rdp::cause_session_time_limit(),
        ServerCause::TakenOver => t::rdp::cause_taken_over(),
        ServerCause::OutOfMemory => t::rdp::cause_out_of_memory(),
        ServerCause::Refused => t::rdp::cause_refused(),
        ServerCause::NoRemoteAccess => t::rdp::cause_no_remote_access(),
        ServerCause::NewCredentialsNeeded => t::rdp::cause_new_credentials(),
        ServerCause::DisconnectedByUser => t::rdp::cause_disconnected_by_user(),
        ServerCause::LoggedOff => t::rdp::cause_logged_off(),
        ServerCause::ShuttingDown => t::rdp::cause_shutting_down(),
        ServerCause::Restarting => t::rdp::cause_restarting(),
        ServerCause::Licensing => t::rdp::cause_licensing(),
        ServerCause::Broker => t::rdp::cause_broker(),
        // A cause added to the library later: its English text until the catalogs know it.
        other => Text::data(other.english()),
    }
}

fn negotiation(issue: NegotiationIssue) -> Text {
    match issue {
        NegotiationIssue::NoServerCertificate => t::rdp::reason_nego_no_certificate(),
        NegotiationIssue::ClientCertificateRequired => t::rdp::reason_nego_client_certificate(),
        NegotiationIssue::EntraRequired => t::rdp::reason_nego_entra(),
        _ => t::rdp::reason_nego_failed(),
    }
}

/// The text for the user of why a session ended or could not start.
pub(crate) fn reason_text(reason: &DisconnectReason) -> Text {
    match reason {
        DisconnectReason::UserRequested => t::rdp::reason_disconnected(),
        DisconnectReason::Network { failure, detail } => with_detail(network(*failure), detail),
        DisconnectReason::CertificateRejected { previous, .. } => {
            if previous.is_some() {
                t::rdp::reason_cert_changed()
            } else {
                t::rdp::reason_cert_unknown()
            }
        }
        DisconnectReason::CertificateStore(detail) => {
            with_detail(t::rdp::reason_cert_store(), detail)
        }
        DisconnectReason::TlsIncompatible(detail) => {
            with_detail(t::rdp::reason_tls_incompatible(), detail)
        }
        DisconnectReason::Tls(detail) => with_detail(t::rdp::reason_tls(), detail),
        DisconnectReason::AuthenticationFailed { detail, .. } => {
            let what = reason
                .auth_status()
                .map_or_else(t::rdp::reason_auth_failed, auth);
            with_detail(what, detail)
        }
        DisconnectReason::NlaRequired => t::rdp::reason_nla_required(),
        DisconnectReason::NlaNotSupported => t::rdp::reason_nla_unsupported(),
        DisconnectReason::StandardSecurityOnly => t::rdp::reason_standard_security_only(),
        DisconnectReason::NegotiationFailed { code, detail } => {
            with_detail(negotiation(NegotiationIssue::from_code(*code)), detail)
        }
        DisconnectReason::Redirected => t::rdp::reason_redirected(),
        DisconnectReason::Licensing(detail) => with_detail(t::rdp::reason_licensing(), detail),
        DisconnectReason::ServerDisconnected { .. } if reason.is_user_logoff() => {
            t::rdp::reason_signed_out()
        }
        DisconnectReason::ServerDisconnected { detail, .. } => match reason.server_cause() {
            Some(c) => t::rdp::reason_server_disconnected_cause(cause(c)),
            None => with_detail(t::rdp::reason_server_disconnected(), detail),
        },
        DisconnectReason::Protocol(detail) => with_detail(t::rdp::reason_protocol(), detail),
        DisconnectReason::LegacySecurityRejected { .. } => t::rdp::reason_legacy_rejected(),
        DisconnectReason::LegacyNoEncryption => t::rdp::reason_legacy_no_encryption(),
        DisconnectReason::LegacyUnsupported(detail) => {
            with_detail(t::rdp::reason_legacy_unsupported(), detail)
        }
        DisconnectReason::IntegrityFailed => t::rdp::reason_integrity(),
        // Parameters in alphabetical order of the placeholders: height, max, width.
        DisconnectReason::DesktopTooLarge { width, height } => t::rdp::reason_desktop_too_large(
            Text::data(height.to_string()),
            Text::data(tangram_rdp::MAX_DESKTOP_SIDE.to_string()),
            Text::data(width.to_string()),
        ),
        DisconnectReason::DesktopOutOfMemory { width, height } => {
            t::rdp::reason_desktop_out_of_memory(
                Text::data(height.to_string()),
                Text::data(width.to_string()),
            )
        }
        DisconnectReason::LegacyWeakEncryption { strength, .. }
            if *strength != tangram_rdp::KeyStrength::Bits128 =>
        {
            t::rdp::reason_legacy_weak_bits(Text::data(strength.bits().to_string()))
        }
        DisconnectReason::LegacyWeakEncryption { .. } => t::rdp::reason_legacy_weak_low(),
        // A kind added to the library later: its English text until the catalogs know it.
        other => Text::data(other.to_string()),
    }
}

/// The status text of a session.
pub(crate) fn state_text(state: &SessionState) -> Text {
    match state {
        SessionState::Connecting => t::rdp::state_connecting(),
        SessionState::AwaitingTrust(p) if p.previous.is_some() => t::rdp::state_trust_changed(),
        SessionState::AwaitingTrust(_) => t::rdp::state_trust_unknown(),
        SessionState::LoggingIn => t::rdp::state_logging_in(),
        SessionState::Connected(_) => t::rdp::state_connected(),
        SessionState::Disconnected(r) => reason_text(r),
    }
}

/// The text of a warning that does not end the session.
pub(crate) fn warning_text(warning: &RdpWarning) -> Text {
    let data = |s: &str| Text::data(s.to_owned());
    match warning {
        RdpWarning::ClipboardExchangeFailed(e) => t::rdp::warn_clipboard_exchange(data(e)),
        RdpWarning::ClipboardUnreadable => t::rdp::warn_clipboard_unreadable(),
        RdpWarning::ClipboardOfferTooLarge => t::rdp::warn_clipboard_offer_too_large(),
        RdpWarning::ResizeFailed(e) => t::rdp::warn_resize(data(e)),
        RdpWarning::CertificateNotSaved(e) => t::rdp::warn_cert_not_saved(data(e)),
        RdpWarning::ServerKeyNotSaved(e) => t::rdp::warn_key_not_saved(data(e)),
        // A warning added to the library later: its English text until the catalogs know it.
        other => Text::data(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_i18n::Lang;

    fn de(t: Text) -> String {
        t.resolve_in(Lang::De)
    }

    fn en(t: Text) -> String {
        t.resolve_in(Lang::En)
    }

    fn server(code: Option<u32>, detail: &str) -> DisconnectReason {
        DisconnectReason::ServerDisconnected {
            code,
            detail: detail.to_owned(),
        }
    }

    #[test]
    fn network_failures_in_both_languages() {
        let r = DisconnectReason::Network {
            failure: NetworkFailure::Refused,
            detail: "os error 10061".into(),
        };
        assert_eq!(
            de(reason_text(&r)),
            "Verbindung abgelehnt (läuft dort ein RDP-Dienst?) (os error 10061)"
        );
        assert_eq!(
            en(reason_text(&r)),
            "Connection refused (is an RDP service running there?) (os error 10061)"
        );
        let r = DisconnectReason::Network {
            failure: NetworkFailure::TimedOut,
            detail: String::new(),
        };
        assert_eq!(de(reason_text(&r)), "Zeitüberschreitung beim Verbinden");
    }

    #[test]
    fn logon_failures_name_the_cause() {
        let r = DisconnectReason::AuthenticationFailed {
            status: Some(0xC000_0071),
            detail: String::new(),
        };
        assert_eq!(
            de(reason_text(&r)),
            "Anmeldung fehlgeschlagen: Passwort abgelaufen"
        );
        assert_eq!(en(reason_text(&r)), "Sign-in failed: password expired");
        let unknown = DisconnectReason::AuthenticationFailed {
            status: Some(1),
            detail: "denied".into(),
        };
        assert_eq!(en(reason_text(&unknown)), "Sign-in failed (denied)");
        assert_eq!(
            de(reason_text(&unknown)),
            "Anmeldung fehlgeschlagen (denied)"
        );
    }

    #[test]
    fn desktop_size_beyond_the_limit_or_memory() {
        let r = DisconnectReason::DesktopTooLarge {
            width: 65535,
            height: 600,
        };
        assert_eq!(
            de(reason_text(&r)),
            "Der Server verlangt eine Desktopgröße von 65535 × 600; erlaubt sind höchstens \
             8192 × 8192 – Verbindung getrennt"
        );
        assert_eq!(
            en(reason_text(&r)),
            "The server asks for a desktop size of 65535 × 600; at most 8192 × 8192 is allowed \
             – connection dropped"
        );
        let r = DisconnectReason::DesktopOutOfMemory {
            width: 8000,
            height: 4000,
        };
        assert_eq!(
            de(reason_text(&r)),
            "Nicht genug Speicher für die Desktopgröße 8000 × 4000 des Servers – Verbindung getrennt"
        );
        assert_eq!(
            en(reason_text(&r)),
            "Not enough memory for the server's desktop size of 8000 × 4000 – connection dropped"
        );
    }

    #[test]
    fn ending_by_the_server() {
        assert_eq!(
            de(reason_text(&server(Some(0x3), ""))),
            "Vom Server getrennt: Leerlaufzeit überschritten"
        );
        assert_eq!(
            en(reason_text(&server(Some(0x2), ""))),
            "Disconnected by the server: signed out by an administrator"
        );
        assert_eq!(de(reason_text(&server(None, ""))), "Vom Server getrennt");
        assert_eq!(
            en(reason_text(&server(None, "bye"))),
            "Disconnected by the server (bye)"
        );
        // The user logged off in the session: neutral, the glossary term.
        assert_eq!(de(reason_text(&server(Some(0xC), ""))), "Abgemeldet");
        assert_eq!(en(reason_text(&server(Some(0xC), ""))), "Signed out");
    }

    #[test]
    fn negotiation_and_security_kinds() {
        let nego = |code| DisconnectReason::NegotiationFailed {
            code,
            detail: String::new(),
        };
        assert_eq!(
            de(reason_text(&nego(3))),
            "Der Server hat kein Zertifikat für TLS"
        );
        assert_eq!(
            en(reason_text(&nego(6))),
            "The server requires a client certificate"
        );
        assert_eq!(
            en(reason_text(&nego(99))),
            "Negotiating the security failed"
        );
        assert_eq!(
            de(reason_text(&DisconnectReason::NlaRequired)),
            "Der Server verlangt Netzwerkebenen-Authentifizierung (NLA)"
        );
        assert_eq!(
            en(reason_text(&DisconnectReason::StandardSecurityOnly)),
            "The server only speaks the old “Standard RDP Security” (RC4), which is not allowed for this \
             connection (connection editor: “Legacy encryption”)"
        );
        let weak = |strength, level| DisconnectReason::LegacyWeakEncryption { strength, level };
        assert_eq!(
            de(reason_text(&weak(
                tangram_rdp::KeyStrength::Bits40,
                tangram_rdp::LegacyLevel::ClientCompatible
            ))),
            "Der Server bietet nur RC4 mit 40 bit an; Tangram Terminal akzeptiert nur 128 bit – Verbindung \
             abgebrochen"
        );
        assert!(
            en(reason_text(&weak(
                tangram_rdp::KeyStrength::Bits128,
                tangram_rdp::LegacyLevel::Low
            )))
            .contains("does not encrypt its own data")
        );
    }

    #[test]
    fn certificate_refusal_depends_on_a_pin() {
        let fp = tangram_rdp::Fingerprint([1; 32]);
        let fresh = DisconnectReason::CertificateRejected {
            fingerprint: fp,
            previous: None,
        };
        let changed = DisconnectReason::CertificateRejected {
            fingerprint: fp,
            previous: Some(fp),
        };
        assert_eq!(
            de(reason_text(&fresh)),
            "Serverzertifikat nicht vertraut – Verbindung abgebrochen"
        );
        assert!(en(reason_text(&changed)).starts_with("Changed server certificate"));
    }

    #[test]
    fn warnings_and_states() {
        assert_eq!(
            de(warning_text(&RdpWarning::ResizeFailed("x".into()))),
            "Größenänderung nicht möglich (x)"
        );
        assert_eq!(
            en(warning_text(&RdpWarning::ClipboardOfferTooLarge)),
            "Clipboard: the text is too large (over 16 MiB) and is not offered to the server"
        );
        assert_eq!(de(state_text(&SessionState::LoggingIn)), "Meldet an …");
        assert_eq!(en(state_text(&SessionState::Connecting)), "Connecting …");
        assert_eq!(
            de(state_text(&SessionState::Disconnected(
                DisconnectReason::UserRequested
            ))),
            "Getrennt"
        );
    }

    #[test]
    fn details_stay_as_they_are_in_both_languages() {
        let r = DisconnectReason::Protocol("short connector output".into());
        assert_eq!(
            de(reason_text(&r)),
            "RDP-Protokollfehler (short connector output)"
        );
        assert_eq!(
            en(reason_text(&r)),
            "RDP protocol error (short connector output)"
        );
    }
}
