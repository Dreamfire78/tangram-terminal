//! Texts for the user from the structured kinds of `tangram-ssh` and `tangram-secrets`: why a
//! connection ended, its state, warnings during the sign-in, errors of the secret store and of known_hosts.
//! The libraries' own `Display` is English and goes to the logs; the catalog (`i18n/<lang>/ssh.txt`) holds what
//! the user reads. Text that comes from the system, the server or the SSH library (`detail` fields) is shown as it
//! is.

use tangram_config::Key;
use tangram_i18n::{Text, t};
use tangram_secrets::{NameProblem, SecretError};
use tangram_ssh::known_hosts::KnownHostsError;
use tangram_ssh::{
    AgentProblem, AuthIssue, ConnState, CredentialKind, DisconnectReason, KeyFileProblem,
    LostCause, NeedsInput, ProtocolIssue, SshWarning,
};

/// Joins texts with `, `.
fn join(parts: Vec<Text>) -> Text {
    let mut it = parts.into_iter();
    let Some(mut out) = it.next() else {
        return Text::data(String::new());
    };
    for p in it {
        out = t::ssh::join_comma(out, p);
    }
    out
}

fn agent_text(problem: &AgentProblem) -> Text {
    match problem {
        AgentProblem::Unreachable(e) => t::ssh::agent_unreachable(Text::data(e.clone())),
        AgentProblem::Failed(e) => t::ssh::agent_failed(Text::data(e.clone())),
        AgentProblem::NotResponding => t::ssh::agent_not_responding(),
    }
}

fn auth_issue_text(issue: &AuthIssue) -> Text {
    match issue {
        AuthIssue::KeyNotAllowed => t::ssh::auth_key_not_allowed(),
        AuthIssue::NoKey { agent: None } => t::ssh::auth_no_key(),
        AuthIssue::NoKey { agent: Some(a) } => t::ssh::auth_no_key_agent(agent_text(a)),
        AuthIssue::NoMatchingKey { tried } => t::ssh::auth_no_matching_key(tried),
        AuthIssue::PasswordWrong => t::ssh::auth_password_wrong(),
        AuthIssue::KeyboardInteractiveFailed => t::ssh::auth_kbd_failed(),
        AuthIssue::PasswordNotAllowed => t::ssh::auth_password_not_allowed(),
        AuthIssue::NoMethodAllowed => t::ssh::auth_no_method(),
        AuthIssue::KeyFile { file, problem } => t::ssh::auth_key_file(
            Text::data(file.display().to_string()),
            key_file_problem_text(file, problem),
        ),
    }
}

fn lost_text(cause: &LostCause) -> Text {
    match cause {
        LostCause::Io(e) => Text::data(e.clone()),
        LostCause::NoData => t::ssh::lost_no_data(),
        LostCause::ClosedByServer => t::ssh::lost_closed(),
        LostCause::ClosedDuringLogin => t::ssh::lost_closed_login(),
        LostCause::LostDuringLogin => t::ssh::lost_login(),
        LostCause::Ended => t::ssh::lost_ended(),
    }
}

fn protocol_text(issue: &ProtocolIssue) -> Text {
    match issue {
        ProtocolIssue::HostCertificates => t::ssh::protocol_host_certificates(),
        ProtocolIssue::NoCommonAlgorithm(e) => {
            t::ssh::protocol_no_common_algorithm(Text::data(e.clone()))
        }
        ProtocolIssue::NoConnection => t::ssh::protocol_no_connection(),
        ProtocolIssue::Other(e) => Text::data(e.clone()),
    }
}

/// What is needed in "no prompts" mode.
pub(crate) fn needs_text(needs: &NeedsInput) -> Text {
    match needs {
        NeedsInput::HostKey => t::ssh::needs_host_key(),
        NeedsInput::Password => t::ssh::needs_password(),
        NeedsInput::Passphrase(p) => {
            // A path: shown as it is.
            t::ssh::needs_passphrase(Text::data(p.display().to_string()))
        }
        NeedsInput::KeyboardInteractive => t::ssh::needs_kbd(),
        NeedsInput::ForeignKeyFile(p) => {
            t::ssh::needs_key_file(Text::data(p.display().to_string()))
        }
    }
}

/// Why a connection ended or could not be established.
pub(crate) fn reason_text(reason: &DisconnectReason) -> Text {
    match reason {
        DisconnectReason::ByUser => t::ssh::reason_by_user(),
        DisconnectReason::Cancelled => t::ssh::reason_cancelled(),
        DisconnectReason::Resolve { host, detail } => t::ssh::reason_resolve(
            match detail {
                Some(d) => Text::data(d.clone()),
                None => t::ssh::reason_no_address(),
            },
            Text::data(host.clone()),
        ),
        DisconnectReason::Unreachable {
            host,
            port,
            detail,
            via,
        } => match via {
            Some(via) => t::ssh::reason_unreachable_via(
                Text::data(detail.clone()),
                Text::data(host.clone()),
                port,
                Text::data(via.clone()),
            ),
            None => t::ssh::reason_unreachable(
                Text::data(detail.clone()),
                Text::data(host.clone()),
                port,
            ),
        },
        DisconnectReason::ConnectTimeout { host, timeout } => {
            t::ssh::reason_timeout(Text::data(host.clone()), timeout.as_secs().max(1))
        }
        DisconnectReason::HostKeyChanged(m) => t::ssh::reason_host_key_changed(
            Text::data(m.file.display().to_string()),
            Text::data(m.host.clone()),
            Text::data(m.key_type.clone()),
            m.line,
            Text::data(m.new_fingerprint.clone()),
            Text::data(m.old_fingerprint.clone()),
        ),
        DisconnectReason::HostKeyRevoked {
            host,
            fingerprint,
            file,
            line,
        } => t::ssh::reason_host_key_revoked(
            Text::data(file.display().to_string()),
            Text::data(fingerprint.clone()),
            Text::data(host.clone()),
            line,
        ),
        DisconnectReason::HostKeyNotTrusted { host, fingerprint } => {
            t::ssh::reason_host_key_not_trusted(
                Text::data(fingerprint.clone()),
                Text::data(host.clone()),
            )
        }
        DisconnectReason::AuthFailed { host, issues } => t::ssh::reason_auth_failed(
            Text::data(host.clone()),
            join(issues.iter().map(auth_issue_text).collect()),
        ),
        DisconnectReason::NeedsInput(n) => needs_text(n),
        DisconnectReason::KeepaliveTimeout { after } => t::ssh::reason_keepalive(after.as_secs()),
        DisconnectReason::ServerDisconnected { message } => {
            if message.trim().is_empty() {
                t::ssh::reason_server_closed()
            } else {
                t::ssh::reason_server_closed_message(Text::data(message.trim().to_owned()))
            }
        }
        DisconnectReason::ConnectionLost { cause } => t::ssh::reason_lost(lost_text(cause)),
        DisconnectReason::Jump { hop, reason } => {
            t::ssh::reason_jump(Text::data(hop.clone()), reason_text(reason))
        }
        DisconnectReason::Protocol { issue } => t::ssh::reason_protocol(protocol_text(issue)),
    }
}

/// Status text for an overview.
pub(crate) fn state_text(state: &ConnState) -> Text {
    match state {
        ConnState::Connecting => t::ssh::state_connecting(),
        ConnState::WaitingForInput => t::ssh::state_waiting(),
        ConnState::Connected => t::ssh::state_connected(),
        ConnState::NeedsInput(n) => t::ssh::state_needs_input(Key::Enter.label(), needs_text(n)),
        ConnState::Disconnected(r) => t::ssh::state_disconnected(reason_text(r)),
    }
}

fn credential_text(what: CredentialKind) -> Text {
    match what {
        CredentialKind::Password => t::ssh::secret_kind_password(),
        CredentialKind::Passphrase => t::ssh::secret_kind_passphrase(),
    }
}

fn name_problem_text(problem: NameProblem) -> Text {
    match problem {
        NameProblem::Empty => t::ssh::secret_name_empty(),
        NameProblem::TooLong { max } => t::ssh::secret_name_too_long(max),
        NameProblem::ControlChars => t::ssh::secret_name_control(),
        NameProblem::BadPrefix => t::ssh::secret_name_prefix(),
    }
}

/// An error of the secret store.
pub(crate) fn secret_error_text(error: &SecretError) -> Text {
    match error {
        SecretError::InvalidName(why) => t::ssh::secret_invalid_name(name_problem_text(*why)),
        SecretError::ValueTooLarge { max_bytes } => t::ssh::secret_too_large(max_bytes / 2),
        SecretError::KeyTooLong => t::ssh::secret_key_too_long(),
        SecretError::NotFound => t::ssh::secret_not_found(),
        SecretError::AlreadyExists => t::ssh::secret_exists(),
        SecretError::Os { code } => t::ssh::secret_os(format!("{code:08X}")),
        SecretError::StillPresent => t::ssh::secret_still_present(),
        SecretError::Unavailable => t::ssh::secret_unavailable(),
        SecretError::NoService => t::ssh::secret_no_service(),
        SecretError::Locked => t::ssh::secret_locked(),
        SecretError::Timeout { secs } => t::ssh::secret_timeout(secs),
        SecretError::NoDefaultCollection => t::ssh::secret_no_collection(),
        SecretError::Service { detail } => t::ssh::secret_service(Text::data(detail.clone())),
        SecretError::Internal { .. } => t::ssh::secret_internal(),
    }
}

/// A warning during the sign-in.
pub(crate) fn warning_text(warning: &SshWarning) -> Text {
    match warning {
        SshWarning::HostKeyNotSaved { host, file, error } => t::ssh::warn_known_hosts(
            Text::data(error.clone()),
            Text::data(file.display().to_string()),
            Text::data(host.clone()),
        ),
        SshWarning::NamedSecretMissing { name, what } => {
            t::ssh::warn_secret_missing(Text::data(name.clone()), credential_text(*what))
        }
        SshWarning::NamedSecretUnreadable { name, error } => {
            t::ssh::warn_secret_unreadable(secret_error_text(error), Text::data(name.clone()))
        }
        SshWarning::RememberedUnreadable { what, error } => {
            t::ssh::warn_remembered_unreadable(secret_error_text(error), credential_text(*what))
        }
        SshWarning::NotRemembered { what, error } => {
            t::ssh::warn_not_remembered(secret_error_text(error), credential_text(*what))
        }
        SshWarning::NotRemoved { what, error } => {
            t::ssh::warn_not_removed(secret_error_text(error), credential_text(*what))
        }
        SshWarning::KeyFileUnusable { file, problem } => t::ssh::warn_key_file_unusable(
            Text::data(file.display().to_string()),
            key_file_problem_text(file, problem),
        ),
    }
}

/// Why a recognised key file cannot be used, with the way out where converting the file helps.
fn key_file_problem_text(file: &std::path::Path, problem: &KeyFileProblem) -> Text {
    let why = match problem {
        KeyFileProblem::PpkVersion(v) => t::ssh::ppk_version(Text::data(v.clone())),
        KeyFileProblem::PpkKeyType(k) => t::ssh::ppk_key_type(Text::data(k.clone())),
        KeyFileProblem::PpkEncryption(e) => t::ssh::ppk_encryption(Text::data(e.clone())),
        KeyFileProblem::PpkDamaged => t::ssh::ppk_damaged(),
        KeyFileProblem::PpkTooExpensive => t::ssh::ppk_too_expensive(),
        KeyFileProblem::PemEncryption { kind, cipher } => {
            t::ssh::key_pem_encryption(Text::data(cipher.clone()), Text::data(kind.clone()))
        }
        KeyFileProblem::Pkcs8Encryption(e) => t::ssh::key_pkcs8_encryption(Text::data(e.clone())),
        KeyFileProblem::PassphraseWrong => t::ssh::key_passphrase_wrong(),
    };
    if problem.convert_helps() {
        // A path: shown as it is.
        t::ssh::key_convert_hint(Text::data(file.display().to_string()), why)
    } else {
        why
    }
}

/// An error when changing a known_hosts file.
pub(crate) fn known_hosts_error_text(error: &KnownHostsError) -> Text {
    match error {
        KnownHostsError::Io(e) => t::ssh::known_hosts_io(Text::data(e.to_string())),
        KnownHostsError::EntryNotFound => t::ssh::known_hosts_not_found(),
        KnownHostsError::Encode(e) => t::ssh::known_hosts_encode(Text::data(e.clone())),
        KnownHostsError::ReadOnly => t::ssh::known_hosts_read_only(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tangram_i18n::{Lang, with_language};

    fn de(t: &Text) -> String {
        t.resolve_in(Lang::De)
    }
    fn en(t: &Text) -> String {
        t.resolve_in(Lang::En)
    }

    #[test]
    fn timeout_in_both_languages() {
        let r = DisconnectReason::ConnectTimeout {
            host: "srv".into(),
            timeout: Duration::from_secs(15),
        };
        let t = reason_text(&r);
        assert_eq!(
            de(&t),
            "Host srv nicht erreichbar (Zeitüberschreitung nach 15 s)"
        );
        assert_eq!(en(&t), "Host srv not reachable (timed out after 15 s)");
    }

    #[test]
    fn auth_failure_lists_issues() {
        let r = DisconnectReason::AuthFailed {
            host: "h".into(),
            issues: vec![
                AuthIssue::NoKey {
                    agent: Some(AgentProblem::NotResponding),
                },
                AuthIssue::PasswordWrong,
            ],
        };
        let t = reason_text(&r);
        assert!(
            de(&t).ends_with("Agent antwortet nicht, Passwort falsch"),
            "{}",
            de(&t)
        );
        assert!(
            en(&t).ends_with("agent does not answer, wrong password"),
            "{}",
            en(&t)
        );
    }

    #[test]
    fn unusable_key_files_name_reason_and_way_out() {
        let r = DisconnectReason::AuthFailed {
            host: "h".into(),
            issues: vec![
                AuthIssue::KeyFile {
                    file: "k1".into(),
                    problem: KeyFileProblem::PemEncryption {
                        kind: "EC".into(),
                        cipher: "AES-128-CBC".into(),
                    },
                },
                AuthIssue::KeyFile {
                    file: "k2".into(),
                    problem: KeyFileProblem::PassphraseWrong,
                },
            ],
        };
        let t = reason_text(&r);
        assert_eq!(
            de(&t),
            "Anmeldung an h abgelehnt: Schlüsseldatei k1: Verschlüsselte PEM-Schlüssel (EC, AES-128-CBC) \
             werden nicht unterstützt. Abhilfe: ssh-keygen -p -f \"k1\" wandelt die Datei in das \
             OpenSSH-Format um., Schlüsseldatei k2: Passphrase falsch"
        );
        assert!(
            en(&t).ends_with(
                "key file k1: Encrypted PEM keys (EC, AES-128-CBC) are not supported. To fix: \
                 ssh-keygen -p -f \"k1\" converts the file to the OpenSSH format., key file k2: \
                 wrong passphrase"
            ),
            "{}",
            en(&t)
        );
        let t = warning_text(&SshWarning::KeyFileUnusable {
            file: "k".into(),
            problem: KeyFileProblem::Pkcs8Encryption("x".into()),
        });
        assert_eq!(
            de(&t),
            "Die Schlüsseldatei k ist nicht verwendbar: Das Verschlüsselungsverfahren der \
             PKCS#8-Schlüsseldatei wird nicht unterstützt (x). Abhilfe: ssh-keygen -p -f \"k\" \
             wandelt die Datei in das OpenSSH-Format um."
        );
    }

    #[test]
    fn jump_wraps_the_inner_reason() {
        let r = DisconnectReason::Jump {
            hop: "u@jump".into(),
            reason: Box::new(DisconnectReason::Cancelled),
        };
        let t = reason_text(&r);
        assert_eq!(de(&t), "Sprung-Host u@jump: Verbindungsaufbau abgebrochen");
        assert_eq!(en(&t), "Jump host u@jump: Connection attempt canceled");
    }

    #[test]
    fn state_text_follows_the_language() {
        let t = state_text(&ConnState::NeedsInput(NeedsInput::Password));
        assert_eq!(de(&t), "Passwort nötig – Eingabe: verbinden");
        assert_eq!(en(&t), "A password is needed – Enter: connect");
        let t = state_text(&ConnState::Disconnected(DisconnectReason::ByUser));
        assert_eq!(de(&t), "Getrennt: Verbindung getrennt");
    }

    #[test]
    fn secret_errors_and_warnings() {
        let t = secret_error_text(&SecretError::InvalidName(NameProblem::TooLong { max: 64 }));
        assert_eq!(
            de(&t),
            "Ungültiger Name für das Geheimnis: höchstens 64 Zeichen erlaubt."
        );
        assert_eq!(
            en(&t),
            "Invalid name for the secret: at most 64 characters are allowed."
        );
        let t = secret_error_text(&SecretError::Os { code: 0x5 });
        assert!(en(&t).contains("0x00000005"));
        // Linux keyring kinds.
        let t = secret_error_text(&SecretError::Timeout { secs: 4 });
        assert_eq!(
            de(&t),
            "Der Schlüsselbund antwortet nicht (Zeitüberschreitung nach 4 s)."
        );
        assert!(en(&secret_error_text(&SecretError::Locked)).contains("locked"));
        assert!(de(&secret_error_text(&SecretError::NoService)).contains("Secret Service"));
        let t = secret_error_text(&SecretError::Service {
            detail: "org.example.Error".into(),
        });
        assert!(en(&t).ends_with("org.example.Error"));
        let t = secret_error_text(&SecretError::Internal { what: "x" });
        assert!(en(&t).contains("internal error"));
        let t = warning_text(&SshWarning::NamedSecretMissing {
            name: "gone".into(),
            what: CredentialKind::Passphrase,
        });
        assert_eq!(
            de(&t),
            "Das Geheimnis „gone“ für Passphrase gibt es nicht (mehr) – es wird nicht verwendet."
        );
        with_language(Lang::En, || {
            assert!(t.resolve().contains("passphrase"));
        });
        let t = warning_text(&SshWarning::KeyFileUnusable {
            file: "C:\\k\\a.ppk".into(),
            problem: KeyFileProblem::PpkKeyType("ssh-dss".into()),
        });
        assert_eq!(
            de(&t),
            "Die Schlüsseldatei C:\\k\\a.ppk ist nicht verwendbar: PuTTY-Schlüssel der Art „ssh-dss“ werden nicht unterstützt."
        );
        for p in [
            KeyFileProblem::PpkVersion("1".into()),
            KeyFileProblem::PpkEncryption("x".into()),
            KeyFileProblem::PpkDamaged,
            KeyFileProblem::PpkTooExpensive,
        ] {
            let t = warning_text(&SshWarning::KeyFileUnusable {
                file: "k.ppk".into(),
                problem: p,
            });
            assert!(de(&t).starts_with("Die Schlüsseldatei k.ppk"));
            with_language(Lang::En, || {
                assert!(t.resolve().starts_with("The key file k.ppk"))
            });
        }
    }
}
