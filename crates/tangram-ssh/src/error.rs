//! Why a connection ended or could not be established, as structured kinds. The `Display`
//! texts are English and go to the logs; the app maps the kinds to texts in the user's language. Wording written
//! by this library is always a kind (never a text); text from the system, the server or russh stays a `String`
//! and is shown as it is.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

/// A server key that differs from the stored one (possible man-in-the-middle attack).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostKeyMismatch {
    /// Host as shown to the user (`user@alias:port`).
    pub host: String,
    /// Name under which the key is stored (`host` or `[host]:port`); pass it to
    /// [`crate::known_hosts::remove_entry`].
    pub lookup_name: String,
    /// Key type, e.g. `ssh-ed25519`.
    pub key_type: String,
    /// Fingerprint the server presented now (`SHA256:…`).
    pub new_fingerprint: String,
    /// Fingerprint of the stored key.
    pub old_fingerprint: String,
    /// Stored key in OpenSSH format (`ssh-ed25519 AAAA…`), for [`crate::known_hosts::remove_entry`].
    pub old_key_openssh: String,
    /// File with the old entry.
    pub file: PathBuf,
    /// 1-based line of the old entry.
    pub line: usize,
    /// `file` is only read, never changed ([`crate::HostParams::read_only_known_hosts_files`]):
    /// confirming the replacement records it in `record_in` instead of removing the entry.
    pub read_only: bool,
    /// The changeable file new keys are saved to (first `UserKnownHostsFile`), if any.
    pub record_in: Option<PathBuf>,
    /// `HashKnownHosts`: a replacement record stores the host name hashed.
    pub hash_known_hosts: bool,
}

/// Input that would have been needed in "no prompts" mode ([`crate::PromptPolicy::NoPrompts`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NeedsInput {
    /// The host key is not known yet and must be confirmed.
    HostKey,
    /// A password is needed.
    Password,
    /// The passphrase of a key file is needed.
    Passphrase(PathBuf),
    /// A key file of a team file or an import on another computer must be confirmed before it is opened.
    ForeignKeyFile(PathBuf),
    /// The server asks questions (keyboard-interactive, e.g. one-time code).
    KeyboardInteractive,
}

impl fmt::Display for NeedsInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NeedsInput::HostKey => f.write_str("The host key must be confirmed"),
            NeedsInput::Password => f.write_str("A password is needed"),
            NeedsInput::Passphrase(p) => {
                write!(f, "The passphrase for the key {} is needed", p.display())
            }
            NeedsInput::KeyboardInteractive => f.write_str("Input for the sign-in is needed"),
            NeedsInput::ForeignKeyFile(p) => {
                write!(f, "Opening the key file {} must be confirmed", p.display())
            }
        }
    }
}

/// A problem with the SSH agent (the text after the colon is from the system, shown as it is).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentProblem {
    /// The agent is configured but cannot be reached.
    Unreachable(String),
    /// The agent returned an error.
    Failed(String),
    /// The agent does not answer in time.
    NotResponding,
}

impl fmt::Display for AgentProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AgentProblem::Unreachable(e) => write!(f, "agent not reachable ({e})"),
            AgentProblem::Failed(e) => write!(f, "agent error: {e}"),
            AgentProblem::NotResponding => f.write_str("agent does not answer"),
        }
    }
}

/// One reason why the sign-in was not accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthIssue {
    /// The server does not allow key authentication.
    KeyNotAllowed,
    /// No key at all (agent empty or unavailable, no key file found).
    NoKey {
        /// Why the agent did not help, if it was configured.
        agent: Option<AgentProblem>,
    },
    /// Keys were offered, none fits.
    NoMatchingKey {
        /// How many keys were checked.
        tried: usize,
    },
    /// The password was wrong.
    PasswordWrong,
    /// The sign-in with questions (keyboard-interactive) failed.
    KeyboardInteractiveFailed,
    /// The server does not allow password authentication.
    PasswordNotAllowed,
    /// The server allows none of the methods.
    NoMethodAllowed,
    /// A key file that was found could not be used.
    KeyFile {
        /// The key file.
        file: PathBuf,
        /// Why.
        problem: KeyFileProblem,
    },
}

impl fmt::Display for AuthIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AuthIssue::KeyNotAllowed => f.write_str("key authentication not allowed by the server"),
            AuthIssue::NoKey { agent } => {
                f.write_str("no key available (agent empty or unavailable, no key file found)")?;
                match agent {
                    Some(a) => write!(f, "; {a}"),
                    None => Ok(()),
                }
            }
            AuthIssue::NoMatchingKey { tried } => {
                write!(f, "no matching key ({tried} checked)")
            }
            AuthIssue::PasswordWrong => f.write_str("wrong password"),
            AuthIssue::KeyboardInteractiveFailed => f.write_str("sign-in with questions failed"),
            AuthIssue::PasswordNotAllowed => {
                f.write_str("password authentication not allowed by the server")
            }
            AuthIssue::NoMethodAllowed => f.write_str("no authentication method allowed"),
            AuthIssue::KeyFile { file, problem } => {
                write!(f, "key file {}: {problem}", file.display())
            }
        }
    }
}

/// Why a connection was lost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LostCause {
    /// A system error (text from the system).
    Io(String),
    /// No data from the server within the inactivity time.
    NoData,
    /// The server closed the connection.
    ClosedByServer,
    /// The server closed the connection during the sign-in.
    ClosedDuringLogin,
    /// The connection was lost during the sign-in.
    LostDuringLogin,
    /// The connection ended (no more detail known).
    Ended,
}

impl fmt::Display for LostCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LostCause::Io(e) => f.write_str(e),
            LostCause::NoData => f.write_str("timeout, no data from the server"),
            LostCause::ClosedByServer => f.write_str("connection closed by the server"),
            LostCause::ClosedDuringLogin => {
                f.write_str("the server closed the connection during sign-in")
            }
            LostCause::LostDuringLogin => f.write_str("connection lost during sign-in"),
            LostCause::Ended => f.write_str("connection ended"),
        }
    }
}

/// A problem with the SSH protocol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProtocolIssue {
    /// The server presented a host certificate (not supported).
    HostCertificates,
    /// No algorithm in common with the server (text of the library, shown as it is).
    NoCommonAlgorithm(String),
    /// No connection came out of the chain of hosts.
    NoConnection,
    /// Anything else (text of the library, shown as it is).
    Other(String),
}

impl fmt::Display for ProtocolIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProtocolIssue::HostCertificates => f.write_str("host certificates are not supported"),
            ProtocolIssue::NoCommonAlgorithm(e) => {
                write!(f, "no common algorithm with the server ({e})")
            }
            ProtocolIssue::NoConnection => f.write_str("no connection"),
            ProtocolIssue::Other(e) => f.write_str(e),
        }
    }
}

/// Why a connection ended or failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisconnectReason {
    /// [`crate::SshManager::disconnect`] was called.
    ByUser,
    /// The user cancelled a prompt.
    Cancelled,
    /// The host name could not be resolved.
    Resolve {
        /// Host name.
        host: String,
        /// System error text; `None`: the name resolved to no address.
        detail: Option<String>,
    },
    /// TCP connection failed (refused, unreachable, …).
    Unreachable {
        /// Host name.
        host: String,
        /// Port.
        port: u16,
        /// System error text.
        detail: String,
        /// The jump host the connection was to be opened through, if that is where it failed.
        via: Option<String>,
    },
    /// No answer within `connect_timeout`.
    ConnectTimeout {
        /// Host name.
        host: String,
        /// The timeout.
        timeout: Duration,
    },
    /// The server key differs from the stored one. The connection was refused.
    HostKeyChanged(Box<HostKeyMismatch>),
    /// The server key is marked `@revoked`.
    HostKeyRevoked {
        /// Host label.
        host: String,
        /// Fingerprint of the key.
        fingerprint: String,
        /// File with the `@revoked` line.
        file: PathBuf,
        /// Line number.
        line: usize,
    },
    /// Unknown host key and `StrictHostKeyChecking yes`.
    HostKeyNotTrusted {
        /// Host label.
        host: String,
        /// Fingerprint of the key.
        fingerprint: String,
    },
    /// Authentication failed; `issues` lists what was tried and why it did not work.
    AuthFailed {
        /// Host label.
        host: String,
        /// The reasons, in order.
        issues: Vec<AuthIssue>,
    },
    /// Input would have been needed but prompts were not allowed.
    NeedsInput(NeedsInput),
    /// The server did not answer keepalives (hanging connection).
    KeepaliveTimeout {
        /// Time without an answer, roughly `interval × (count_max + 1)`.
        after: Duration,
    },
    /// The server closed the connection with a message.
    ServerDisconnected {
        /// Message of the server (may be empty).
        message: String,
    },
    /// The connection broke (network error, server closed the socket).
    ConnectionLost {
        /// What happened.
        cause: LostCause,
    },
    /// A jump host failed; `reason` says why.
    Jump {
        /// Label of the jump host.
        hop: String,
        /// What went wrong there.
        reason: Box<DisconnectReason>,
    },
    /// SSH protocol error or unsupported server.
    Protocol {
        /// What went wrong.
        issue: ProtocolIssue,
    },
}

impl fmt::Display for DisconnectReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DisconnectReason::ByUser => f.write_str("Disconnected"),
            DisconnectReason::Cancelled => f.write_str("Connection attempt cancelled"),
            DisconnectReason::Resolve { host, detail } => match detail {
                Some(d) => write!(f, "Host \"{host}\" not found ({d})"),
                None => write!(f, "Host \"{host}\" not found (no address)"),
            },
            DisconnectReason::Unreachable {
                host,
                port,
                detail,
                via,
            } => {
                write!(f, "Host {host}:{port} not reachable ({detail})")?;
                match via {
                    Some(v) => write!(f, " via jump host {v}"),
                    None => Ok(()),
                }
            }
            DisconnectReason::ConnectTimeout { host, timeout } => write!(
                f,
                "Host {host} not reachable (timeout after {} s)",
                timeout.as_secs().max(1)
            ),
            DisconnectReason::HostKeyChanged(m) => write!(
                f,
                "WARNING: The host key of {} has changed! Connection refused. New key {} {}, stored key {} in {} line {}.",
                m.host,
                m.key_type,
                m.new_fingerprint,
                m.old_fingerprint,
                m.file.display(),
                m.line
            ),
            DisconnectReason::HostKeyRevoked {
                host,
                fingerprint,
                file,
                line,
            } => write!(
                f,
                "The host key of {host} ({fingerprint}) is marked as revoked ({} line {line}). Connection refused.",
                file.display()
            ),
            DisconnectReason::HostKeyNotTrusted { host, fingerprint } => write!(
                f,
                "Host key of {host} ({fingerprint}) is unknown and StrictHostKeyChecking forbids asking. Connection refused."
            ),
            DisconnectReason::AuthFailed { host, issues } => {
                write!(f, "Sign-in to {host} refused: ")?;
                for (i, issue) in issues.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{issue}")?;
                }
                Ok(())
            }
            DisconnectReason::NeedsInput(n) => write!(f, "{n}"),
            DisconnectReason::KeepaliveTimeout { after } => write!(
                f,
                "Connection hangs: the server has not answered for {} s",
                after.as_secs()
            ),
            DisconnectReason::ServerDisconnected { message } => {
                if message.trim().is_empty() {
                    f.write_str("The server closed the connection")
                } else {
                    write!(f, "The server closed the connection: {}", message.trim())
                }
            }
            DisconnectReason::ConnectionLost { cause } => {
                write!(f, "Connection lost ({cause})")
            }
            DisconnectReason::Jump { hop, reason } => write!(f, "Jump host {hop}: {reason}"),
            DisconnectReason::Protocol { issue } => write!(f, "SSH protocol error: {issue}"),
        }
    }
}

impl std::error::Error for DisconnectReason {}

/// Which secret a login step uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CredentialKind {
    /// The login password of a host.
    Password,
    /// The passphrase of a key file.
    Passphrase,
}

/// Something went wrong without ending the connection (shown as a notice). Texts inside (`error`) come from the
/// system and are shown as they are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SshWarning {
    /// The accepted host key could not be written to known_hosts.
    HostKeyNotSaved {
        /// Host label.
        host: String,
        /// The known_hosts file.
        file: PathBuf,
        /// System error text.
        error: String,
    },
    /// The named secret the connection refers to does not exist (any more).
    NamedSecretMissing {
        /// Name of the secret.
        name: String,
        /// What it was meant for.
        what: CredentialKind,
    },
    /// The named secret could not be read.
    NamedSecretUnreadable {
        /// Name of the secret.
        name: String,
        /// Why.
        error: tangram_secrets::SecretError,
    },
    /// The remembered entry could not be read.
    RememberedUnreadable {
        /// What it is.
        what: CredentialKind,
        /// Why.
        error: tangram_secrets::SecretError,
    },
    /// The accepted value could not be remembered.
    NotRemembered {
        /// What it is.
        what: CredentialKind,
        /// Why.
        error: tangram_secrets::SecretError,
    },
    /// The remembered entry could not be removed.
    NotRemoved {
        /// What it is.
        what: CredentialKind,
        /// Why.
        error: tangram_secrets::SecretError,
    },
    /// A configured key file was recognised but cannot be used; the other keys are still tried.
    KeyFileUnusable {
        /// The key file.
        file: PathBuf,
        /// Why.
        problem: KeyFileProblem,
    },
}

/// Why a recognised key file cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyFileProblem {
    /// A PuTTY key file of another format version than 2 or 3 (the version as written in the file).
    PpkVersion(String),
    /// A PuTTY key file of a key type other than Ed25519, ECDSA or RSA (the type as written in the file).
    PpkKeyType(String),
    /// A PuTTY key file with an unknown encryption or key derivation (the name as written in the file).
    PpkEncryption(String),
    /// The PuTTY key file is incomplete or damaged, or its checksum does not match.
    PpkDamaged,
    /// The key derivation of the PuTTY key file asks for more memory or time than allowed.
    PpkTooExpensive,
    /// A PEM key file with legacy encryption (`Proc-Type: 4,ENCRYPTED`) other than RSA with
    /// AES-128-CBC (key kind and cipher as written in the file).
    PemEncryption {
        /// `EC`, `DSA`, …
        kind: String,
        /// `AES-128-CBC`, `DES-EDE3-CBC`, …
        cipher: String,
    },
    /// An encrypted PKCS#8 key file whose scheme cannot be decrypted (the SSH library's error).
    Pkcs8Encryption(String),
    /// No passphrase (stored or typed) decrypted the key file.
    PassphraseWrong,
}

impl KeyFileProblem {
    /// Whether converting the file with `ssh-keygen -p -f <file>` (to the OpenSSH format) helps.
    pub fn convert_helps(&self) -> bool {
        matches!(
            self,
            KeyFileProblem::PemEncryption { .. } | KeyFileProblem::Pkcs8Encryption(_)
        )
    }
}

impl fmt::Display for KeyFileProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyFileProblem::PpkVersion(v) => write!(f, "PuTTY key file version {v} not supported"),
            KeyFileProblem::PpkKeyType(t) => write!(f, "PuTTY key type {t} not supported"),
            KeyFileProblem::PpkEncryption(e) => {
                write!(f, "PuTTY key encryption {e} not supported")
            }
            KeyFileProblem::PpkDamaged => {
                f.write_str("PuTTY key file damaged or incomplete (checksum does not match)")
            }
            KeyFileProblem::PpkTooExpensive => {
                f.write_str("PuTTY key file asks for too much memory or time to decrypt")
            }
            KeyFileProblem::PemEncryption { kind, cipher } => {
                write!(f, "encrypted PEM key ({kind}, {cipher}) not supported")
            }
            KeyFileProblem::Pkcs8Encryption(e) => {
                write!(f, "encryption of the PKCS#8 key file not supported ({e})")
            }
            KeyFileProblem::PassphraseWrong => f.write_str("wrong passphrase"),
        }
    }
}

impl fmt::Display for CredentialKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            CredentialKind::Password => "password",
            CredentialKind::Passphrase => "passphrase",
        })
    }
}

impl fmt::Display for SshWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SshWarning::HostKeyNotSaved { host, file, error } => write!(
                f,
                "The host key of {host} could not be saved in {}: {error}",
                file.display()
            ),
            SshWarning::NamedSecretMissing { name, what } => {
                write!(
                    f,
                    "The secret \"{name}\" for the {what} does not exist (any more)"
                )
            }
            SshWarning::NamedSecretUnreadable { name, error } => {
                write!(f, "The secret \"{name}\" cannot be read: {error}")
            }
            SshWarning::RememberedUnreadable { what, error } => {
                write!(f, "The remembered {what} cannot be read: {error}")
            }
            SshWarning::NotRemembered { what, error } => {
                write!(f, "The {what} could not be remembered: {error}")
            }
            SshWarning::NotRemoved { what, error } => {
                write!(f, "The remembered {what} could not be removed: {error}")
            }
            SshWarning::KeyFileUnusable { file, problem } => {
                write!(
                    f,
                    "The key file {} cannot be used: {problem}",
                    file.display()
                )
            }
        }
    }
}

/// Errors of [`crate::SshManager::new`].
#[derive(Debug)]
pub struct StartError(pub std::io::Error);

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "The SSH runtime could not be started: {}", self.0)
    }
}

impl std::error::Error for StartError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_is_english() {
        let t = DisconnectReason::ConnectTimeout {
            host: "srv".into(),
            timeout: Duration::from_secs(15),
        }
        .to_string();
        assert_eq!(t, "Host srv not reachable (timeout after 15 s)");
        let t = DisconnectReason::Jump {
            hop: "u@jump".into(),
            reason: Box::new(DisconnectReason::Cancelled),
        }
        .to_string();
        assert_eq!(t, "Jump host u@jump: Connection attempt cancelled");
        let t = DisconnectReason::AuthFailed {
            host: "h".into(),
            issues: vec![AuthIssue::PasswordWrong, AuthIssue::NoMethodAllowed],
        }
        .to_string();
        assert_eq!(
            t,
            "Sign-in to h refused: wrong password, no authentication method allowed"
        );
    }
}
