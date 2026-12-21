//! Questions to the user (host key, password, passphrase, keyboard-interactive).
//!
//! A prompt arrives as [`crate::SshEvent::Prompt`] with a [`PromptRequest`]. The app shows it and
//! answers with one of the `answer_*` methods or [`PromptRequest::cancel`]. There is no time
//! limit. Dropping the request counts as "cancel", which ends the connection attempt.

use std::fmt;
use std::path::PathBuf;

use tokio::sync::oneshot;
use zeroize::Zeroize;

use crate::manager::ConnectionKey;

/// Identifies a prompt (unique per [`crate::SshManager`]).
pub type PromptId = u64;

/// A password, passphrase or answer. The memory is overwritten when dropped; `Debug` does not
/// show the content.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wraps a string.
    pub fn new(s: impl Into<String>) -> Secret {
        Secret(s.into())
    }

    /// The content.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

impl From<String> for Secret {
    fn from(s: String) -> Self {
        Secret(s)
    }
}

impl From<&str> for Secret {
    fn from(s: &str) -> Self {
        Secret(s.to_owned())
    }
}

/// Answer to [`PromptKind::HostKeyUnknown`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostKeyDecision {
    /// Trust the key and append it to the known_hosts file ("Trust and save").
    TrustAndSave,
    /// Trust the key for this connection only ("Trust once").
    TrustOnce,
    /// Do not connect ("Cancel").
    Cancel,
}

/// One question of a keyboard-interactive round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KbdPrompt {
    /// Text from the server, e.g. `Password: ` or `Verification code: `.
    pub text: String,
    /// Whether the input may be shown (`false`: hide like a password).
    pub echo: bool,
}

/// What is being asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptKind {
    /// The server key is not known. Answer with [`PromptRequest::answer_host_key`].
    HostKeyUnknown {
        /// Name under which the key would be stored (`host` or `[host]:port`).
        lookup_name: String,
        /// Key type, e.g. `ssh-ed25519`.
        key_type: String,
        /// `SHA256:…` fingerprint.
        fingerprint: String,
        /// Other key types already stored for this host (unusual; worth a hint).
        other_known_types: Vec<String>,
        /// File the key is appended to with "Trust and save" (`None`: no file
        /// configured, only "Trust once" is possible).
        save_to: Option<PathBuf>,
    },
    /// Password for `user` (method `password`). Answer with [`PromptRequest::answer_secret`].
    Password {
        /// Login name.
        user: String,
        /// `true` if a previous password was wrong.
        retry: bool,
    },
    /// Passphrase of a key file. Answer with [`PromptRequest::answer_secret`].
    Passphrase {
        /// The key file.
        key_file: PathBuf,
        /// `true` if a previous passphrase was wrong.
        retry: bool,
    },
    /// A key file the user did not enter himself (team file, import) is on another computer, or where it is
    /// cannot be told: open it? Opening a network path signs in to that computer with the account of the user.
    /// Answer with [`PromptRequest::answer_key_file`]; "yes" is remembered for exactly this path
    /// ([`crate::KeyApprovals`]), "no" leaves the key file out of this attempt.
    ForeignKeyFile {
        /// The key file as configured.
        key_file: PathBuf,
        /// Who wrote it.
        origin: crate::params::KeyOrigin,
        /// The server of a UNC path (`\\srv\share\k` -> `srv`); `None` for a network drive and other paths.
        server: Option<String>,
    },
    /// Questions of the server (keyboard-interactive). Answer with
    /// [`PromptRequest::answer_responses`], one answer per prompt.
    KeyboardInteractive {
        /// Title from the server (often empty).
        name: String,
        /// Instructions from the server (often empty).
        instructions: String,
        /// The questions.
        prompts: Vec<KbdPrompt>,
        /// `true` if the server refused an earlier answer and asks again.
        retry: bool,
    },
}

/// Where a stored password or passphrase came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoredSource {
    /// The named secret the connection refers to (`password_secret` / `passphrase_secret`).
    Named(String),
    /// The entry remembered with the checkbox of an earlier dialog.
    Remembered,
}

/// Offer to remember the answer of a password or passphrase question. Present on
/// [`PromptKind::Password`], [`PromptKind::Passphrase`] and on a
/// [`PromptKind::KeyboardInteractive`] question that consists of exactly one password.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Remember {
    /// A secret store is available: show the checkbox. `false`: show a short hint that
    /// nothing can be stored on this system.
    pub available: bool,
    /// Preselect the checkbox (a remembered value exists; unticking it forgets that value
    /// once the new one was accepted).
    pub checked: bool,
    /// A stored value was tried and refused (show "Gespeichertes Passwort wurde abgelehnt").
    pub rejected: Option<StoredSource>,
}

/// Internal answer. The flag of `Secret`/`Responses`: remember the value once accepted.
#[derive(Debug)]
pub(crate) enum PromptAnswer {
    HostKey(HostKeyDecision),
    KeyFile(bool),
    Secret(Secret, bool),
    Responses(Vec<Secret>, bool),
    Cancel,
}

/// A question to the user. Answer exactly once; dropping it cancels the connection attempt.
#[derive(Debug)]
pub struct PromptRequest {
    /// Id, also used in [`crate::SshEvent::PromptClosed`].
    pub id: PromptId,
    /// Connection that asks.
    pub connection: ConnectionKey,
    /// Host the question is about (`user@alias:port`; differs from the connection for jump hosts).
    pub host: String,
    /// Kind and details.
    pub kind: PromptKind,
    /// Whether (and how) the answer can be remembered; `None`: not offered.
    pub remember: Option<Remember>,
    pub(crate) responder: Option<oneshot::Sender<PromptAnswer>>,
}

impl PromptRequest {
    fn send(mut self, answer: PromptAnswer) {
        if let Some(tx) = self.responder.take() {
            // The attempt may have ended meanwhile; then the answer is simply dropped.
            let _ = tx.send(answer);
        }
    }

    /// Answer to [`PromptKind::HostKeyUnknown`].
    pub fn answer_host_key(self, decision: HostKeyDecision) {
        self.send(PromptAnswer::HostKey(decision));
    }

    /// Answer to [`PromptKind::ForeignKeyFile`]: `true` opens the key file (and remembers the path), `false`
    /// leaves it out of this attempt.
    pub fn answer_key_file(self, open: bool) {
        self.send(PromptAnswer::KeyFile(open));
    }

    /// Answer to [`PromptKind::Password`] and [`PromptKind::Passphrase`].
    pub fn answer_secret(self, secret: impl Into<Secret>) {
        self.send(PromptAnswer::Secret(secret.into(), false));
    }

    /// Like [`answer_secret`](Self::answer_secret) with the state of the "merken" checkbox:
    /// `true` stores the value once it was accepted; `false` with a preselected checkbox
    /// ([`Remember::checked`]) forgets the remembered value once the new one was accepted.
    pub fn answer_secret_remember(self, secret: impl Into<Secret>, remember: bool) {
        self.send(PromptAnswer::Secret(secret.into(), remember));
    }

    /// Answer to [`PromptKind::KeyboardInteractive`], one entry per prompt.
    pub fn answer_responses(self, responses: Vec<Secret>) {
        self.send(PromptAnswer::Responses(responses, false));
    }

    /// Like [`answer_responses`](Self::answer_responses) with the "merken" checkbox (only
    /// meaningful when [`PromptRequest::remember`] is set).
    pub fn answer_responses_remember(self, responses: Vec<Secret>, remember: bool) {
        self.send(PromptAnswer::Responses(responses, remember));
    }

    /// Cancel: ends the connection attempt.
    pub fn cancel(self) {
        self.send(PromptAnswer::Cancel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_debug_is_redacted() {
        let s = Secret::new("hunter2");
        assert_eq!(format!("{s:?}"), "Secret(***)");
        assert_eq!(s.expose(), "hunter2");
    }

    #[test]
    fn dropping_request_cancels() {
        let (tx, mut rx) = oneshot::channel();
        let req = PromptRequest {
            id: 1,
            connection: ConnectionKey::new("a", "u", "h", 22),
            host: "u@a".into(),
            kind: PromptKind::Password {
                user: "u".into(),
                retry: false,
            },
            remember: None,
            responder: Some(tx),
        };
        drop(req);
        assert!(rx.try_recv().is_err());
    }
}
