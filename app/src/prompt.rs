//! Questions of a connection as dialogs over the affected block: unknown host key,
//! password, passphrase, keyboard-interactive, and the warning about a changed host key with
//! its second, explicit confirmation before the old key is removed.
//!
//! [`Form`] is the UI-independent state machine (fields, buttons, keyboard); [`Dialog`] ties it
//! to a block, a connection and the answer handle of `tangram-ssh`. There is no time limit; every
//! text says what "Abbrechen" does. Typed secrets live only in the form's fields, are never
//! logged and are overwritten when the field is dropped (`zeroize`); the answer is handed to
//! `tangram-ssh` as [`Secret`].

use eframe::egui::text::{CCursor, CCursorRange};
use eframe::egui::{self, FontFamily, FontId, Id, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText};
use tangram_layout::BlockId;
use tangram_ssh::{
    ConnectionKey, HostKeyMismatch, KbdPrompt, PromptId, PromptKind, PromptRequest, Remember,
    Secret, StoredSource,
};
use zeroize::Zeroize;

use crate::dialog_keys::KeyHint;
use crate::fit;
use crate::palette::{AppColor, Tok};
use crate::style;
use crate::view::scrollbar::{self, BarDrag, BarLook, ScrollBar};
use crate::view::ui::{BTN, BTN_HOVER, DANGER, DIM, ERROR, FIELD, PANEL, TEXT};

const WARN_BORDER: Tok = Tok(AppColor::WarnBorder);
const MAX_W: f32 = 560.0;
const FIELD_H: f32 = 26.0;
/// Shortest visible part of the scrolling content before the dialog uses the whole window instead of
/// staying inside its block.
const MIN_VIEW_H: f32 = 36.0;
/// Scroll step of Page up/down in the content.
const TEXT_PAGE: f32 = 60.0;
/// Width reserved for the "Kopieren" link of a fingerprint line.
const COPY_W: f32 = 64.0;
/// Space the field around a fingerprint adds to its text (margins and frame).
const FACT_PAD: f32 = 8.0;
/// Gap between buttons (and between rows of buttons).
const BUTTON_GAP: f32 = 8.0;
const BUTTON_H: f32 = 28.0;
/// Height of the "merken" checkbox row.
const CHECK_H: f32 = 22.0;
/// Label of the checkbox that remembers a password or passphrase.
pub(crate) fn remember_label() -> Text {
    if cfg!(windows) {
        t::prompt::remember_label()
    } else {
        t::prompt::remember_label_keyring()
    }
}
/// Label of the checkbox that remembers the password of "run as another user".
fn remember_label_run_as() -> Text {
    if cfg!(windows) {
        t::prompt::remember_label_run_as()
    } else {
        t::prompt::remember_label_run_as_keyring()
    }
}
/// Room reserved in a secret field so typing rarely reallocates (old buffers are not
/// overwritten by the allocator).
const SECRET_CAPACITY: usize = 256;

/// What a button (or Enter/Esc) does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FormAction {
    TrustAndSave,
    TrustOnce,
    /// Send the typed values.
    Submit,
    /// Close the dialog; for a question: cancel the connection attempt.
    Cancel,
    /// Changed host key: ask whether to remove the old one.
    AskRemove,
    /// Changed host key, confirmed: remove the old entry and connect again.
    Remove,
    /// Back from the confirmation to the warning.
    Back,
    /// A quick choice of the user list of "Benutzer wechseln" (index into its choices).
    Pick(usize),
    /// "Gemerktes Passwort vergessen" in the password question as another user.
    Forget,
    /// Key file of a linked connection file or an import on another computer: open it (and remember the path).
    OpenKey,
    /// Key file on another computer: connect without it.
    SkipKey,
}

/// What a key does in a dialog (for the key hints; see [`Form::key_effects`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyEffect {
    /// Runs this action (the button with it, or Esc).
    Run(FormAction),
    /// Moves the keyboard to the next position.
    Next,
    /// Moves on to the next field.
    NextField,
    /// Scrolls the content.
    More,
    /// Copies the selected text (egui does it).
    Copy,
}

/// An input field (password, passphrase, answer).
pub(crate) struct Field {
    pub label: Text,
    /// Show the typed text (`false`: dots).
    pub echo: bool,
    value: String,
}

impl Field {
    fn new(label: Text, echo: bool) -> Self {
        Self {
            label,
            echo,
            value: String::with_capacity(SECRET_CAPACITY),
        }
    }

    /// Number of characters typed.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.value.chars().count()
    }

    #[cfg(test)]
    fn value(&self) -> &str {
        &self.value
    }
}

impl Drop for Field {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}

impl std::fmt::Debug for Field {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Field")
            .field("label", &self.label)
            .field("echo", &self.echo)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct FormButton {
    pub label: Text,
    pub action: FormAction,
    pub enabled: bool,
    /// Drawn in red (dangerous action).
    pub danger: bool,
}

fn button(label: Text, action: FormAction) -> FormButton {
    FormButton {
        label,
        action,
        enabled: true,
        danger: false,
    }
}

/// A value the user compares or copies (a host key fingerprint): a label, the value in a line of its own in a
/// fixed-width font, selectable and copyable. It never answers the question: Enter on it does nothing.
#[derive(Debug, Clone)]
pub(crate) struct Fact {
    pub label: Text,
    pub value: String,
}

/// The "merken" checkbox of a password or passphrase dialog.
#[derive(Debug, Clone)]
pub(crate) struct Check {
    pub label: Text,
    pub checked: bool,
}

/// What a password-like dialog asks for (for the texts about stored values).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SecretNoun {
    Password,
    Passphrase,
}

/// What the RDP login dialog offers for remembering the password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RdpRemember {
    /// The "merken" checkbox, ticked or not at the start.
    Offer { checked: bool },
    /// No secret store on this system: a short hint.
    NoStore,
    /// Not offered (a refused named secret wins over a remembered password anyway).
    Not,
}

/// Contents and keyboard state of a dialog.
#[derive(Debug)]
pub(crate) struct Form {
    pub title: Text,
    /// Font Awesome name of the icon in front of the title ("" = none).
    pub icon: &'static str,
    pub text: Text,
    /// Values to compare or copy, under the text (fingerprints).
    pub facts: Vec<Fact>,
    /// Text under the facts.
    pub after: Option<Text>,
    /// The longer explanation, shown as a tooltip of the short text.
    pub details: Option<Text>,
    /// Red frame and title (changed host key).
    pub warning: bool,
    pub fields: Vec<Field>,
    /// "Im Windows-Anmeldeinformationsspeicher merken" (after the fields).
    pub check: Option<Check>,
    pub buttons: Vec<FormButton>,
    /// Keyboard position: the fields first, then the checkbox, then the buttons, then the facts.
    pub cursor: usize,
    /// What Esc does.
    pub escape: FormAction,
    /// Shown in red below the text (e.g. the old key could not be removed).
    pub error: Option<Text>,
    /// Scroll offset of the content between title and buttons when it does not fit (points; clamped
    /// when drawn).
    scroll: f32,
    /// The content has more below the visible part (from the last frame; for the key hints).
    more_below: bool,
    /// The keyboard moved: the next frame scrolls the focused item into view.
    reveal: bool,
    /// The error shown now has been brought into view (it appears once; the keyboard may scroll away later).
    error_revealed: bool,
    /// The first frames repeat the reveal: the size of the block settles while the window comes up.
    settle: u8,
    /// The keyboard came to this fact by Tab: its text is selected, so Ctrl+C copies it at once.
    select_fact: Option<usize>,
    /// Trust questions: Enter and Space wait until the dialog was seen and the typing has stopped.
    guard: crate::trustguard::TrustGuard,
}

/// `first` followed by `second` (no separator).
fn concat(first: Text, second: Text) -> Text {
    t::prompt::concat(first, second)
}

impl Form {
    fn new(title: Text, text: Text, fields: Vec<Field>, buttons: Vec<FormButton>) -> Self {
        Self {
            title,
            icon: "",
            text,
            facts: Vec::new(),
            after: None,
            details: None,
            warning: false,
            fields,
            check: None,
            buttons,
            cursor: 0,
            escape: FormAction::Cancel,
            error: None,
            scroll: 0.0,
            more_below: false,
            reveal: true,
            error_revealed: false,
            settle: 3,
            select_fact: None,
            guard: Default::default(),
        }
    }

    /// The dialog for a question of `tangram-ssh`.
    pub fn for_prompt(req: &PromptRequest) -> Self {
        let mut form = Self::for_kind(req);
        if form.icon.is_empty() {
            form.icon = match req.kind {
                PromptKind::Passphrase { .. } => "key",
                PromptKind::Password { .. } => "lock",
                _ => "user-lock",
            };
        }
        if let Some(r) = &req.remember {
            let noun = match req.kind {
                PromptKind::Passphrase { .. } => SecretNoun::Passphrase,
                _ => SecretNoun::Password,
            };
            form.apply_remember(r, noun);
        }
        form
    }

    /// The "merken" checkbox, the hint about a refused stored value, or the note that nothing
    /// can be stored on this system.
    pub fn apply_remember(&mut self, r: &Remember, noun: SecretNoun) {
        if r.available {
            self.check = Some(Check {
                label: remember_label(),
                checked: r.checked,
            });
        } else {
            let what = match noun {
                SecretNoun::Password => t::prompt::what_passwords(),
                SecretNoun::Passphrase => t::prompt::what_passphrases(),
            };
            self.text = concat(self.text.clone(), t::prompt::not_storable(what));
        }
        // A refused stored value is the better reason; without one, "wrong password" stays.
        let rejected = r.rejected.as_ref().map(|src| {
            let what = match noun {
                SecretNoun::Password => t::prompt::rejected_password(),
                SecretNoun::Passphrase => t::prompt::rejected_passphrase(),
            };
            match src {
                StoredSource::Remembered => t::prompt::rejected(what),
                // The name of a secret is data.
                StoredSource::Named(n) => t::prompt::rejected_named(Text::data(n.clone()), what),
            }
        });
        if rejected.is_some() {
            self.error = rejected;
        }
    }

    /// Whether the "merken" checkbox is there and ticked.
    pub fn remember(&self) -> bool {
        self.check.as_ref().is_some_and(|c| c.checked)
    }

    /// The question for a host key that is not known yet. Two lines of explanation (the rest is the tooltip);
    /// the fingerprint has a line of its own, selectable and copyable. The keyboard starts on "Vertrauen und
    /// speichern", or on "Nur diesmal" when nothing can be saved.
    fn host_key_unknown(
        host: &str,
        key_type: &str,
        fingerprint: &str,
        other_known_types: &[String],
        save_to: Option<&std::path::Path>,
    ) -> Self {
        // known_hosts holds keys per host and port, not per user: the text names only the host.
        let bare = Text::data(host.rsplit_once('@').map_or(host, |(_, h)| h).to_owned());
        let host = Text::data(host.to_owned());
        // A host that already has keys of another type: the warning is part of the visible text.
        let text = if other_known_types.is_empty() {
            t::prompt::hostkey_short(bare)
        } else {
            t::prompt::hostkey_short_other(bare, Text::data(other_known_types.join(", ")))
        };
        let mut details = t::prompt::hostkey_details();
        if let Some(f) = save_to {
            details = concat(
                details,
                t::prompt::hostkey_saved_in(Text::data(f.display().to_string())),
            );
        }
        let mut buttons = vec![
            button(t::prompt::btn_trust_save(), FormAction::TrustAndSave),
            button(t::prompt::btn_trust_once(), FormAction::TrustOnce),
            button(t::prompt::btn_cancel(), FormAction::Cancel),
        ];
        buttons[0].enabled = save_to.is_some();
        let mut f = Self::new(t::prompt::hostkey_title(host), text, Vec::new(), buttons);
        f.cursor = if save_to.is_some() { 0 } else { 1 };
        f.icon = "fingerprint";
        f.facts = vec![Fact {
            label: t::prompt::hostkey_fingerprint(Text::data(key_type.to_owned())),
            value: fingerprint.to_owned(),
        }];
        f.details = Some(details);
        f
    }

    /// The question for a password. The reason for asking again is a line of its own above the field
    /// (`error`), not the start of the text, so it stays in view next to the field in a small block.
    fn password(host: &str, retry: bool) -> Self {
        let host = Text::data(host.to_owned());
        let mut f = Self::new(
            t::prompt::password_title(host.clone()),
            t::prompt::password_text(host),
            vec![Field::new(t::prompt::field_password(), false)],
            vec![
                button(t::prompt::btn_connect(), FormAction::Submit),
                button(t::prompt::btn_cancel(), FormAction::Cancel),
            ],
        );
        f.error = retry.then(t::prompt::password_wrong);
        f
    }

    /// The question for the passphrase of a key file; see [`Self::password`].
    fn passphrase(host: &str, key: Text, retry: bool) -> Self {
        let mut f = Self::new(
            t::prompt::passphrase_title(Text::data(host.to_owned())),
            t::prompt::passphrase_text(key),
            vec![Field::new(t::prompt::field_passphrase(), false)],
            vec![
                button(t::prompt::btn_connect(), FormAction::Submit),
                button(t::prompt::btn_cancel(), FormAction::Cancel),
            ],
        );
        f.error = retry.then(t::prompt::passphrase_wrong);
        f
    }

    /// The question before a key file of a linked connection file or an import on another computer is opened.
    /// The path has a line of its own (selectable, copyable). The keyboard starts on "Nicht öffnen", and Esc
    /// answers the same, so nothing agrees by accident; only "Öffnen" touches the path.
    fn foreign_key_file(
        host: &str,
        key_file: &std::path::Path,
        origin: tangram_ssh::KeyOrigin,
        server: Option<&str>,
    ) -> Self {
        let path = key_file.display().to_string();
        let target = match server {
            Some(s) => t::blocks::target_server(s.to_owned()),
            None if tangram_base::netpath::is_remote_drive(&path) => t::blocks::target_drive(),
            None => t::prompt::keyfile_target_unknown(),
        };
        let origin = match origin {
            tangram_ssh::KeyOrigin::TeamFile => t::prompt::keyfile_origin_team(),
            tangram_ssh::KeyOrigin::Import => t::prompt::keyfile_origin_import(),
        };
        let mut f = Self::new(
            t::prompt::keyfile_title(Text::data(host.to_owned())),
            t::prompt::keyfile_text(origin, target),
            Vec::new(),
            vec![
                button(t::prompt::btn_open_key(), FormAction::OpenKey),
                button(t::prompt::btn_skip_key(), FormAction::SkipKey),
            ],
        );
        f.warning = true;
        f.icon = "key";
        f.cursor = 1;
        f.escape = FormAction::SkipKey;
        f.facts = vec![Fact {
            label: t::prompt::keyfile_path(),
            value: path,
        }];
        f
    }

    fn for_kind(req: &PromptRequest) -> Self {
        match &req.kind {
            PromptKind::HostKeyUnknown {
                save_to,
                key_type,
                fingerprint,
                other_known_types,
                ..
            } => Self::host_key_unknown(
                &req.host,
                key_type,
                fingerprint,
                other_known_types,
                save_to.as_deref(),
            ),
            PromptKind::Password { retry, .. } => Self::password(&req.host, *retry),
            PromptKind::ForeignKeyFile {
                key_file,
                origin,
                server,
            } => Self::foreign_key_file(&req.host, key_file, *origin, server.as_deref()),
            PromptKind::Passphrase { key_file, retry } => {
                let key = Text::data(key_file.display().to_string());
                Self::passphrase(&req.host, key, *retry)
            }
            PromptKind::KeyboardInteractive {
                name,
                instructions,
                prompts,
                retry,
            } => {
                let mut f = Self::new(
                    t::prompt::kbd_title(Text::data(req.host.clone())),
                    kbd_text(&req.host, name, instructions),
                    kbd_fields(prompts),
                    vec![
                        button(
                            if prompts.is_empty() {
                                t::prompt::btn_continue()
                            } else {
                                t::prompt::btn_connect()
                            },
                            FormAction::Submit,
                        ),
                        button(t::prompt::btn_cancel(), FormAction::Cancel),
                    ],
                );
                f.error = retry.then(t::prompt::kbd_wrong);
                f
            }
        }
    }

    /// Warning about a changed host key (the connection was refused).
    pub fn host_key_changed(m: &HostKeyMismatch) -> Self {
        // The whole warning stays in view; only the fingerprints move into lines of their own.
        let text = t::prompt::changed_text(Text::data(m.host.clone()));
        let after = t::prompt::changed_after(Text::data(m.file.display().to_string()), m.line);
        // The old entry of a file that is only read is not removed but replaced (recorded).
        let label = if m.read_only && m.record_in.is_some() {
            t::prompt::btn_replace_old()
        } else {
            t::prompt::btn_remove_old()
        };
        let mut remove = button(label, FormAction::AskRemove);
        remove.danger = true;
        let mut f = Self::new(
            t::prompt::changed_title(),
            text,
            Vec::new(),
            vec![remove, button(t::prompt::btn_close(), FormAction::Cancel)],
        );
        f.warning = true;
        f.icon = "triangle-exclamation";
        f.cursor = 1;
        f.facts = vec![
            Fact {
                label: t::prompt::changed_new(Text::data(m.key_type.clone())),
                value: m.new_fingerprint.clone(),
            },
            Fact {
                label: t::prompt::changed_old(),
                value: m.old_fingerprint.clone(),
            },
        ];
        f.after = Some(after);
        f
    }

    /// Second, explicit question before the old key is removed. If the old entry is in a file
    /// that is only read (the shared known_hosts in portable mode), it says that the file stays
    /// unchanged and the replacement is recorded in the own file.
    pub fn confirm_remove(m: &HostKeyMismatch) -> Self {
        let file = Text::data(m.file.display().to_string());
        let lookup = Text::data(m.lookup_name.clone());
        let (title, text, action) = match (m.read_only, &m.record_in) {
            (true, Some(own)) => (
                t::prompt::confirm_title_read_only(),
                t::prompt::confirm_text_read_only(
                    file,
                    m.line,
                    lookup,
                    Text::data(own.display().to_string()),
                ),
                t::prompt::btn_replace_reconnect(),
            ),
            _ => (
                t::prompt::confirm_title(),
                t::prompt::confirm_text(file, m.line, lookup),
                t::prompt::btn_remove_reconnect(),
            ),
        };
        let mut remove = button(action, FormAction::Remove);
        remove.danger = true;
        let mut f = Self::new(
            title,
            text,
            Vec::new(),
            vec![remove, button(t::prompt::btn_back(), FormAction::Back)],
        );
        f.warning = true;
        f.icon = "triangle-exclamation";
        f.cursor = 1;
        f.escape = FormAction::Back;
        f.facts = vec![Fact {
            label: t::prompt::confirm_new(),
            value: m.new_fingerprint.clone(),
        }];
        f.after = Some(t::prompt::confirm_after());
        f
    }

    /// The password question of a block as another user: one masked field, "merken"
    /// (off), "Senden" and "Abbrechen" (and "Gemerktes Passwort vergessen" when a remembered
    /// one was refused). `error` is shown in red under the text.
    pub fn run_as_password(
        title: Text,
        text: Text,
        field_label: Text,
        error: Option<Text>,
        forget: bool,
    ) -> Self {
        let mut buttons = vec![
            button(t::prompt::btn_send(), FormAction::Submit),
            button(t::prompt::btn_cancel(), FormAction::Cancel),
        ];
        if forget {
            buttons.insert(1, button(t::prompt::btn_forget(), FormAction::Forget));
        }
        let mut f = Self::new(title, text, vec![Field::new(field_label, false)], buttons);
        f.icon = "lock";
        f.check = Some(Check {
            label: remember_label_run_as(),
            checked: false,
        });
        f.error = error;
        f
    }

    /// "Benutzer wechseln": a field for the name and a button per quick choice
    /// (`choices`: their labels), then "Wechseln" and "Abbrechen".
    pub fn run_as_user(title: Text, text: Text, choices: &[Text]) -> Self {
        let mut buttons: Vec<FormButton> = choices
            .iter()
            .enumerate()
            .map(|(i, l)| button(l.clone(), FormAction::Pick(i)))
            .collect();
        buttons.push(button(t::prompt::btn_switch(), FormAction::Submit));
        buttons.push(button(t::prompt::btn_cancel(), FormAction::Cancel));
        let mut f = Self::new(
            title,
            text,
            vec![Field::new(t::prompt::field_user(), true)],
            buttons,
        );
        f.icon = "user";
        f
    }

    /// The certificate question of an RDP block (`docs/requirements.md` §7). Unknown: "Vertrauen und
    /// speichern", "Nur diesmal", "Abbrechen". Changed: a red warning with the old and the new fingerprint; only
    /// the explicit "Neuem Zertifikat vertrauen" continues (and replaces the pin), the default and Esc cancel.
    pub fn rdp_certificate(name: &str, p: &tangram_rdp::CertificatePrompt, save_to: &str) -> Self {
        // Names, targets, fingerprints and paths are data.
        let target = Text::data(rdp_target(&p.host, p.port));
        let name = Text::data(tangram_config::putty::display_name(name).to_owned());
        let save_to = Text::data(save_to.to_owned());
        match &p.previous {
            None => {
                let text = t::prompt::rdpcert_unknown_text(
                    save_to,
                    Text::data(fingerprint_lines(&p.fingerprint)),
                    target,
                );
                let mut f = Self::new(
                    t::prompt::rdpcert_unknown_title(name),
                    text,
                    Vec::new(),
                    vec![
                        button(t::prompt::btn_trust_save(), FormAction::TrustAndSave),
                        button(t::prompt::btn_trust_once(), FormAction::TrustOnce),
                        button(t::prompt::btn_cancel(), FormAction::Cancel),
                    ],
                );
                f.icon = "fingerprint";
                f
            }
            Some(old) => {
                let text = t::prompt::rdpcert_changed_text(
                    save_to,
                    Text::data(fingerprint_lines(&p.fingerprint)),
                    Text::data(fingerprint_lines(old)),
                    target,
                );
                let mut trust = button(t::prompt::btn_trust_new_cert(), FormAction::TrustAndSave);
                trust.danger = true;
                let mut f = Self::new(
                    t::prompt::rdpcert_changed_title(name),
                    text,
                    Vec::new(),
                    vec![trust, button(t::prompt::btn_cancel(), FormAction::Cancel)],
                );
                f.warning = true;
                f.icon = "triangle-exclamation";
                f.cursor = 1;
                f
            }
        }
    }

    /// The warning before a connection with the insecure legacy encryption (RC4 without TLS). Unknown key:
    /// "Vertrauen und speichern", "Nur diesmal", "Abbrechen". Changed key, or a host that used TLS before: old
    /// and new fingerprint, only the explicit "Neuem Schlüssel vertrauen" continues (and replaces the pin).
    /// Always shown as a warning; the keyboard starts on "Abbrechen", so Enter never agrees by accident.
    pub fn rdp_legacy(name: &str, p: &tangram_rdp::LegacyPrompt, save_to: &str) -> Self {
        // Names, targets, numbers, fingerprints and paths are data.
        let target = Text::data(rdp_target(&p.host, p.port));
        let name = Text::data(tangram_config::putty::display_name(name).to_owned());
        let save_to = Text::data(save_to.to_owned());
        let bits = Text::data(p.strength.bits().to_string());
        let key_bits = Text::data(p.key_bits.to_string());
        let new = Text::data(fingerprint_lines(&p.fingerprint));
        let mut f = match &p.previous {
            None => Self::new(
                t::prompt::rdplegacy_unknown_title(name),
                t::prompt::rdplegacy_unknown_text(bits, save_to, new, key_bits, target),
                Vec::new(),
                vec![
                    button(t::prompt::btn_trust_save(), FormAction::TrustAndSave),
                    button(t::prompt::btn_trust_once(), FormAction::TrustOnce),
                    button(t::prompt::btn_cancel(), FormAction::Cancel),
                ],
            ),
            Some(old) => {
                let old_text = Text::data(fingerprint_lines(&old.fingerprint));
                let (title, text) = if old.kind == tangram_rdp::PinKind::Certificate {
                    (
                        t::prompt::rdplegacy_downgrade_title(name),
                        t::prompt::rdplegacy_downgrade_text(
                            bits, save_to, key_bits, new, old_text, target,
                        ),
                    )
                } else {
                    (
                        t::prompt::rdplegacy_changed_title(name),
                        t::prompt::rdplegacy_changed_text(
                            bits, save_to, key_bits, new, old_text, target,
                        ),
                    )
                };
                let mut trust = button(t::prompt::btn_trust_new_key(), FormAction::TrustAndSave);
                trust.danger = true;
                Self::new(
                    title,
                    text,
                    Vec::new(),
                    vec![trust, button(t::prompt::btn_cancel(), FormAction::Cancel)],
                )
            }
        };
        f.warning = true;
        f.icon = "triangle-exclamation";
        f.cursor = f.buttons.len().saturating_sub(1);
        f
    }

    /// User name and password of an RDP block before it connects. The password is used for this one
    /// connection only (it is not remembered). The keyboard starts in the password field when the
    /// user name is known.
    pub fn rdp_login(
        name: &str,
        target: &str,
        user: &str,
        remember: RdpRemember,
        error: Option<Text>,
    ) -> Self {
        let mut user_field = Field::new(t::prompt::field_user_rdp(), true);
        user_field.value.push_str(user);
        let target = Text::data(target.to_owned());
        let text = match remember {
            RdpRemember::Offer { .. } => t::prompt::rdplogin_text(target),
            RdpRemember::NoStore => concat(
                t::prompt::rdplogin_text(target),
                t::prompt::not_storable(t::prompt::what_passwords()),
            ),
            RdpRemember::Not => t::prompt::rdplogin_text_not_stored(target),
        };
        let mut f = Self::new(
            t::prompt::rdplogin_title(Text::data(
                tangram_config::putty::display_name(name).to_owned(),
            )),
            text,
            vec![user_field, Field::new(t::prompt::field_password(), false)],
            vec![
                button(t::prompt::btn_connect(), FormAction::Submit),
                button(t::prompt::btn_cancel(), FormAction::Cancel),
            ],
        );
        if let RdpRemember::Offer { checked } = remember {
            f.check = Some(Check {
                label: remember_label(),
                checked,
            });
        }
        f.error = error;
        f.icon = "lock";
        f.cursor = usize::from(!user.is_empty());
        f
    }

    /// The text typed into field `i` (only for the user name field, never for secrets).
    pub fn field_text(&self, i: usize) -> String {
        self.fields
            .get(i)
            .map(|f| f.value.clone())
            .unwrap_or_default()
    }

    /// Overwrites and empties every field (a typed password must not stay in memory).
    pub fn clear_fields(&mut self) {
        for f in &mut self.fields {
            f.value.zeroize();
        }
    }

    fn checks(&self) -> usize {
        usize::from(self.check.is_some())
    }

    /// Keyboard position of the first button.
    fn first_button(&self) -> usize {
        self.fields.len() + self.checks()
    }

    /// Keyboard position of the first fact (after the buttons: the buttons keep their positions).
    fn first_fact(&self) -> usize {
        self.first_button() + self.buttons.len()
    }

    fn positions(&self) -> usize {
        self.first_fact() + self.facts.len()
    }

    /// Whether keyboard position `i` can be reached (disabled buttons cannot).
    fn reachable(&self, i: usize) -> bool {
        match i.checked_sub(self.first_button()) {
            None => true,
            Some(b) => b >= self.buttons.len() || self.buttons[b].enabled,
        }
    }

    fn step(&mut self, forward: bool, only_buttons: bool) {
        let n = self.positions();
        if n == 0 {
            return;
        }
        let mut i = self.cursor;
        for _ in 0..n {
            i = if forward {
                (i + 1) % n
            } else {
                (i + n - 1) % n
            };
            let on_button = (self.first_button()..self.first_fact()).contains(&i);
            if self.reachable(i) && (!only_buttons || on_button) {
                self.cursor = i;
                self.reveal = true;
                // Arriving by Tab at a fingerprint selects it, so Ctrl+C copies it at once.
                self.select_fact = i.checked_sub(self.first_fact());
                return;
            }
        }
    }

    /// The field with the keyboard, if any.
    pub fn focused_field(&self) -> Option<usize> {
        (self.cursor < self.fields.len()).then_some(self.cursor)
    }

    /// Whether the checkbox has the keyboard.
    pub fn check_focused(&self) -> bool {
        self.check.is_some() && self.cursor == self.fields.len()
    }

    /// The button with the keyboard, if any.
    pub fn focused_button(&self) -> Option<usize> {
        self.cursor
            .checked_sub(self.first_button())
            .filter(|&b| b < self.buttons.len())
    }

    /// The fact (fingerprint) with the keyboard, if any.
    pub fn focused_fact(&self) -> Option<usize> {
        self.cursor
            .checked_sub(self.first_fact())
            .filter(|&f| f < self.facts.len())
    }

    /// Ticks or unticks the checkbox.
    pub fn toggle_check(&mut self) {
        if let Some(c) = &mut self.check {
            c.checked = !c.checked;
        }
    }

    /// Typed or pasted text (goes into the focused field).
    pub fn text(&mut self, text: &str) {
        if let Some(i) = self.focused_field() {
            self.fields[i]
                .value
                .extend(text.chars().filter(|c| !c.is_control()));
        }
    }

    /// A key press with its timing: like [`Form::key`], but Enter and Space do not trust a host key or
    /// certificate (or remove an old key) while the dialog is new or typing goes on
    /// ([`crate::trustguard`]). A refused key does nothing at all.
    pub fn key_at(
        &mut self,
        key: egui::Key,
        mods: egui::Modifiers,
        timing: crate::trustguard::KeyTiming,
        now: std::time::Instant,
    ) -> Option<FormAction> {
        let action = self.key(key, mods)?;
        let trusts = matches!(
            action,
            FormAction::TrustAndSave
                | FormAction::TrustOnce
                | FormAction::AskRemove
                | FormAction::Remove
        );
        let by_enter = matches!(key, egui::Key::Enter | egui::Key::Space);
        if trusts && by_enter && !self.guard.allows(now, timing) {
            return None;
        }
        Some(action)
    }

    /// A key press. Returns the action to run, if any.
    pub fn key(&mut self, key: egui::Key, mods: egui::Modifiers) -> Option<FormAction> {
        match key {
            egui::Key::Escape => return Some(self.escape),
            egui::Key::Tab => self.step(!mods.shift, false),
            // Long text in a small window: scroll it (limits are applied when drawn).
            egui::Key::PageDown => self.scroll += TEXT_PAGE,
            egui::Key::PageUp => self.scroll -= TEXT_PAGE,
            egui::Key::ArrowLeft | egui::Key::ArrowUp if self.focused_button().is_some() => {
                self.step(false, true);
            }
            egui::Key::ArrowRight | egui::Key::ArrowDown if self.focused_button().is_some() => {
                self.step(true, true);
            }
            egui::Key::Space if self.check_focused() => self.toggle_check(),
            egui::Key::Enter if self.check_focused() => return Some(FormAction::Submit),
            // A fingerprint is for comparing and copying: Enter and Space on it never answer the question.
            egui::Key::Enter | egui::Key::Space if self.focused_fact().is_some() => {}
            // In a text field Space and Backspace are egui's.
            egui::Key::Enter | egui::Key::Space => {
                if let Some(i) = self.focused_field() {
                    if key == egui::Key::Space {
                        return None;
                    }
                    if i + 1 < self.fields.len() {
                        self.cursor = i + 1;
                        return None;
                    }
                    return Some(FormAction::Submit);
                }
                return self.focused_button().and_then(|b| self.click(b));
            }
            _ => {}
        }
        None
    }

    /// What the keys do at the keyboard position now: the one table behind the key hints under the dialog. It
    /// reads the same state as [`Form::key`], and the tests press every listed key and compare.
    pub fn key_effects(&self) -> Vec<(egui::Key, KeyEffect)> {
        let mut out = Vec::new();
        let on_fact = self.focused_fact().is_some();
        if !on_fact {
            // Enter: the button under the keyboard, or the answer when it stands in the last field.
            let enter = if let Some(b) = self.focused_button() {
                self.buttons
                    .get(b)
                    .filter(|b| b.enabled)
                    .map(|b| KeyEffect::Run(b.action))
            } else if let Some(i) = self.focused_field() {
                Some(if i + 1 < self.fields.len() {
                    KeyEffect::NextField
                } else {
                    KeyEffect::Run(FormAction::Submit)
                })
            } else {
                self.check_focused()
                    .then_some(KeyEffect::Run(FormAction::Submit))
            };
            if let Some(e) = enter {
                out.push((egui::Key::Enter, e));
            }
        }
        out.push((egui::Key::Escape, KeyEffect::Run(self.escape)));
        let reachable = (0..self.positions())
            .filter(|&i| i != self.cursor && self.reachable(i))
            .count();
        if reachable > 0 {
            out.push((egui::Key::Tab, KeyEffect::Next));
        }
        if self.more_below {
            out.push((egui::Key::PageDown, KeyEffect::More));
        }
        if on_fact {
            out.push((egui::Key::C, KeyEffect::Copy));
        }
        out
    }

    /// The hints under the dialog (see [`Form::key_effects`]). A key whose button is not there is left out
    /// rather than named wrongly.
    pub fn key_hints(&self) -> Vec<KeyHint> {
        self.key_effects()
            .into_iter()
            .filter_map(|(key, effect)| {
                let does = match effect {
                    KeyEffect::Run(a) => self
                        .buttons
                        .iter()
                        .find(|b| b.action == a)
                        .map(|b| b.label.clone())?,
                    KeyEffect::Next => t::dialog::hint_next(),
                    KeyEffect::NextField => t::dialog::hint_next_field(),
                    KeyEffect::More => t::dialog::hint_more(),
                    KeyEffect::Copy => return Some(KeyHint::copy(t::inputs::copy())),
                };
                Some(KeyHint::new(key, does))
            })
            .collect()
    }

    /// The main button (filled with the accent): the one that answers the question, so the one Enter
    /// stands for. Red buttons (dangerous) and dialogs without such an answer have none.
    fn primary_button(&self) -> Option<usize> {
        self.buttons.iter().position(|b| {
            b.enabled
                && !b.danger
                && matches!(
                    b.action,
                    FormAction::Submit | FormAction::TrustAndSave | FormAction::TrustOnce
                )
        })
    }

    /// A click on button `i`.
    pub fn click(&mut self, i: usize) -> Option<FormAction> {
        let b = self.buttons.get(i).filter(|b| b.enabled)?;
        Some(b.action)
    }

    /// Takes the typed values (one per field) for the answer; the fields are empty afterwards.
    pub fn take_values(&mut self) -> Vec<Secret> {
        self.fields
            .iter_mut()
            .map(|f| Secret::from(std::mem::take(&mut f.value)))
            .collect()
    }

    /// Draws the dialog at the top of `body` (the block's terminal area) and handles clicks.
    /// `active`: the block has the keyboard (caret shown). Returns the clicked action, whether
    /// the dialog was pressed at all (focus its block), and the area it covers.
    ///
    /// The title (with the red frame of a warning) and the buttons stay in view; what lies between them
    /// (text, fingerprints, fields) scrolls when the block is too small, and a cue at its lower edge says
    /// that there is more. Only a block too small for even the title and the buttons lets the dialog reach
    /// over the block's header.
    pub fn paint(
        &mut self,
        ui: &egui::Ui,
        body: Rect,
        area: Rect,
        active: bool,
        id: u64,
    ) -> (Option<FormAction>, bool, Rect) {
        self.guard.shown(std::time::Instant::now());
        let p = ui.painter();
        let title_font = FontId::new(14.5, FontFamily::Proportional);
        let font = FontId::new(13.0, FontFamily::Proportional);
        let small = FontId::new(11.5, FontFamily::Proportional);
        let mono = FontId::new(13.0, FontFamily::Monospace);
        let primary = self.primary_button();
        let galleys: Vec<_> = self
            .buttons
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let color = if primary == Some(i) {
                    style::text_on(style::accent())
                } else if b.enabled {
                    TEXT.c()
                } else {
                    DIM.c()
                };
                p.layout_no_wrap_t(&b.label, font.clone(), color)
            })
            .collect();
        let button_w: Vec<f32> = galleys.iter().map(|g| g.size().x + 24.0).collect();
        // As wide as the block allows, but wide enough for the buttons in one row if the
        // window has room; in a narrow window the buttons wrap into more rows.
        let row_w: f32 =
            button_w.iter().sum::<f32>() + BUTTON_GAP * button_w.len().saturating_sub(1) as f32;
        let width = (body.width() - 16.0)
            .max(row_w + 24.0)
            .clamp(160.0, MAX_W)
            .min((area.width() - 2.0 * fit::MARGIN).max(1.0));
        let inner_w = width - 24.0;
        let rows = button_rows(&button_w, inner_w);
        let title_color = if self.warning { ERROR } else { TEXT };
        let icon_w = if self.icon.is_empty() { 0.0 } else { 24.0 };
        let info_w = if self.details.is_some() { 22.0 } else { 0.0 };
        let title = p.layout_t(
            &self.title,
            title_font,
            title_color.c(),
            inner_w - icon_w - info_w,
        );
        let text = p.layout_t(&self.text, font.clone(), TEXT.c(), inner_w);
        let after = self
            .after
            .as_ref()
            .map(|a| p.layout_t(a, font.clone(), TEXT.c(), inner_w));
        let error = self
            .error
            .as_ref()
            .map(|e| p.layout_t(e, font.clone(), ERROR.c(), inner_w));
        let labels: Vec<_> = self
            .fields
            .iter()
            .map(|f| p.layout_t(&f.label, font.clone(), DIM.c(), inner_w))
            .collect();
        let fact_labels: Vec<_> = self
            .facts
            .iter()
            .map(|f| p.layout_t(&f.label, small.clone(), DIM.c(), inner_w - COPY_W))
            .collect();
        // A long fingerprint wraps (never cut with "…").
        let fact_values: Vec<_> = self
            .facts
            .iter()
            .map(|f| {
                p.layout_t(
                    Text::data(f.value.clone()),
                    mono.clone(),
                    TEXT.c(),
                    inner_w - FACT_PAD,
                )
            })
            .collect();

        // The scrolling content, from its own top: the offset of every item.
        let mut y = 0.0;
        let y_text = y;
        y += text.size().y + 10.0;
        let mut y_facts = Vec::with_capacity(self.facts.len());
        let mut fact_h = Vec::with_capacity(self.facts.len());
        for (l, v) in fact_labels.iter().zip(&fact_values) {
            y_facts.push(y);
            let h = l.size().y + 2.0 + v.size().y + FACT_PAD;
            fact_h.push(h);
            y += h + 8.0;
        }
        let y_after = y;
        if let Some(a) = &after {
            y += a.size().y + 10.0;
        }
        let y_error = y;
        if let Some(e) = &error {
            y += e.size().y + 8.0;
        }
        let mut y_fields = Vec::with_capacity(labels.len());
        for l in &labels {
            y_fields.push(y);
            y += l.size().y + 2.0 + FIELD_H + 8.0;
        }
        let y_check = y;
        if self.check.is_some() {
            y += CHECK_H + 8.0;
        }
        let content_h = y;

        let head_h = 12.0 + title.size().y + 8.0;
        let buttons_h =
            rows.len() as f32 * BUTTON_H + rows.len().saturating_sub(1) as f32 * BUTTON_GAP;
        let hint_text = crate::dialog_keys::line(&self.key_hints());
        let mut hint = hint_text
            .as_ref()
            .map(|h| p.layout_t(h, small.clone(), DIM.c(), inner_w));
        let foot_of = |hint: &Option<std::sync::Arc<egui::Galley>>| {
            hint.as_ref().map_or(0.0, |h| h.size().y + 6.0) + buttons_h + 12.0
        };
        // The dialog stays inside its block when at least a little of the content fits beside the title
        // and the buttons; the key hints give way first.
        let avail_h = body.height() - 8.0 - fit::MARGIN;
        let room = |foot: f32| avail_h >= head_h + foot + MIN_VIEW_H.min(content_h);
        if !room(foot_of(&hint)) && room(foot_of(&None)) {
            hint = None;
        }
        let foot_h = foot_of(&hint);
        let in_block = room(foot_h);
        // A block too small for the title, the buttons and a bit of content: the dialog reaches over the
        // block's header, but as little as it can (the content scrolls in what is left).
        let wants_h = if in_block {
            head_h + content_h + foot_h
        } else {
            head_h + foot_h + content_h.min(2.0 * MIN_VIEW_H)
        };
        let placed = fit::place(body, area, vec2(width, wants_h), fit::HAlign::Center, 8.0);
        let rect = if in_block {
            let top = body.min.y + 8.0;
            let h = wants_h.min(avail_h);
            Rect::from_min_size(pos2(placed.rect.min.x, top), vec2(placed.rect.width(), h))
        } else {
            placed.rect
        };
        let view_h = (rect.height() - head_h - foot_h).clamp(0.0, content_h);
        let view = Rect::from_min_size(
            pos2(rect.min.x, rect.min.y + head_h),
            vec2(rect.width(), view_h),
        );
        let max_scroll = (content_h - view_h).max(0.0);
        let over = ui
            .input(|i| i.pointer.hover_pos())
            .is_some_and(|pos| rect.contains(pos));
        if over && max_scroll > 0.0 {
            self.scroll -= ui.input(|i| i.smooth_scroll_delta.y);
        }
        let mut error_handled = false;
        if self.error.is_none() {
            self.error_revealed = false;
        } else if !self.error_revealed || self.settle > 0 {
            // A new error (wrong password): visible at once, together with the field when both fit; when
            // they do not, the field wins and the arrow shows that there is more.
            self.error_revealed = true;
            self.reveal = false;
            error_handled = true;
            if self.settle > 0 {
                self.settle -= 1;
                ui.ctx().request_repaint();
            }
            let err_bottom = y_error + error.as_ref().map_or(0.0, |e| e.size().y);
            let field = y_fields
                .first()
                .zip(labels.first())
                .map(|(y, l)| (*y, *y + l.size().y + 2.0 + FIELD_H));
            self.scroll = scroll_for_error(y_error, err_bottom, field, view_h);
        }
        if !error_handled && (self.reveal || self.settle > 0) {
            if self.settle > 0 {
                self.settle -= 1;
                ui.ctx().request_repaint();
            }
            self.reveal = false;
            // The item with the keyboard comes into view.
            let span = if let Some(i) = self.focused_field() {
                Some((
                    y_fields[i],
                    // Plus the gap below, so that the last item reaches the end (no "more" cue over it).
                    y_fields[i] + labels[i].size().y + 2.0 + FIELD_H + 8.0,
                ))
            } else if self.check_focused() {
                Some((y_check, y_check + CHECK_H + 8.0))
            } else {
                self.focused_fact()
                    .map(|i| (y_facts[i], y_facts[i] + fact_h[i]))
            };
            if let Some((top, bottom)) = span {
                self.scroll = scroll_to_show(self.scroll, top, bottom, view_h);
            }
        }
        self.scroll = self.scroll.clamp(0.0, max_scroll);
        let scroll = self.scroll;
        let more = scroll < max_scroll - 0.5;
        if more != self.more_below {
            self.more_below = more;
            ui.ctx().request_repaint();
        }

        let p = &p.with_clip_rect(rect);
        p.rect_filled(rect, style::round(style::RADIUS), PANEL);
        p.rect_stroke(
            rect,
            style::round(style::RADIUS),
            Stroke::new(
                if self.warning { 2.0 } else { 1.0 },
                if self.warning {
                    WARN_BORDER.c()
                } else {
                    style::accent()
                },
            ),
            StrokeKind::Inside,
        );
        let left = rect.min.x + 12.0;
        let top_y = rect.min.y + 12.0;
        let h = title.size().y;
        if !self.icon.is_empty() {
            crate::icons::paint(
                p,
                self.icon,
                pos2(left + 8.0, top_y + h.min(20.0) / 2.0),
                14.5,
                title_color.c(),
            );
        }
        p.galley(pos2(left + icon_w, top_y), title, title_color.c());
        if let Some(d) = &self.details {
            // The long explanation: a tooltip of this symbol and of the short text.
            let c = pos2(rect.max.x - 20.0, top_y + h.min(20.0) / 2.0);
            crate::icons::paint(p, "circle-info", c, 14.0, DIM.c());
            let r = Rect::from_center_size(c, vec2(20.0, 20.0));
            ui.interact(r, Id::unique(("dlg-details-icon", id)), Sense::hover())
                .on_hover_t(d);
        }

        // The content, clipped to the space between title and buttons.
        let pv = &p.with_clip_rect(view.intersect(rect));
        let at = |y: f32| view.min.y + y - scroll;
        let visible = |r: Rect| {
            let r = r.intersect(view);
            (r.width() > 0.0 && r.height() > 0.0).then_some(r)
        };
        pv.galley(pos2(left, at(y_text)), text.clone(), TEXT.c());
        if let Some(d) = &self.details
            && let Some(r) = visible(Rect::from_min_size(
                pos2(left, at(y_text)),
                vec2(inner_w, text.size().y),
            ))
        {
            ui.interact(r, Id::unique(("dlg-details", id)), Sense::hover())
                .on_hover_t(d);
        }
        let mut action = None;
        let focused_field = self.focused_field();
        let focused_fact = self.focused_fact();
        let focused_button = self.focused_button();
        // egui's text fields; a hidden answer is masked and keeps no undo history. A fingerprint is a
        // read-only field: select, double click, Ctrl+A and Ctrl+C work as everywhere.
        let owner = Id::unique(("dlg-fields", id));
        let mut wui = crate::inputs::child_ui(ui, owner, rect, view);
        let mut ids = Vec::with_capacity(self.fields.len() + self.facts.len());
        let mut clicked = None;
        for (i, (label, value)) in fact_labels.into_iter().zip(fact_values).enumerate() {
            let y0 = at(y_facts[i]);
            let lh = label.size().y;
            pv.galley(pos2(left, y0), label, DIM.c());
            let copy = Rect::from_min_size(
                pos2(left + inner_w - COPY_W, y0 - 2.0),
                vec2(COPY_W, lh + 4.0),
            );
            if let Some(r) = visible(copy) {
                let resp = ui.interact(r, Id::unique(("dlg-copy", id, i)), Sense::CLICK);
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                pv.text_t(
                    copy.right_center(),
                    egui::Align2::RIGHT_CENTER,
                    t::inputs::copy(),
                    small.clone(),
                    if resp.hovered() {
                        TEXT.c()
                    } else {
                        style::accent_text()
                    },
                );
                if resp.clicked() {
                    // Copying never answers the question and never moves the keyboard.
                    ui.ctx().copy_text(self.facts[i].value.clone());
                }
            }
            let r = Rect::from_min_size(
                pos2(left, y0 + lh + 2.0),
                vec2(inner_w, value.size().y + FACT_PAD),
            );
            let fid = fact_id(id, i);
            if self.select_fact == Some(i) {
                let n = self.facts[i].value.chars().count();
                let mut st = egui::TextEdit::load_state(ui.ctx(), fid).unwrap_or_default();
                st.cursor
                    .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(n))));
                st.store(ui.ctx(), fid);
                if ui.memory(|m| m.has_focus(fid)) {
                    self.select_fact = None;
                }
            }
            let shown = self.facts[i].value.clone();
            let mut buf: &str = &shown;
            let field = crate::inputs::Field::new(
                fid,
                egui::TextEdit::multiline(&mut buf)
                    .font(mono.clone())
                    .desired_width(inner_w)
                    .desired_rows(1)
                    .min_size(r.size()),
            );
            let resp = wui.put(r, field);
            if crate::inputs::taken_by_pointer(&resp) && focused_fact != Some(i) {
                clicked = Some(self.first_fact() + i);
            }
            ids.push(fid);
        }
        if let (Some(a), Some(g)) = (&self.after, after) {
            let _ = a;
            pv.galley(pos2(left, at(y_after)), g, TEXT.c());
        }
        if let Some(e) = error {
            pv.galley(pos2(left, at(y_error)), e, ERROR.c());
        }
        for (i, label) in labels.into_iter().enumerate() {
            let y0 = at(y_fields[i]);
            let lh = label.size().y;
            pv.galley(pos2(left, y0), label, DIM.c());
            let r = Rect::from_min_size(pos2(left, y0 + lh + 2.0), vec2(inner_w, FIELD_H));
            let fid = field_id(id, i);
            let f = &mut self.fields[i];
            let mut field = crate::inputs::Field::new(
                fid,
                egui::TextEdit::singleline(&mut f.value).min_size(r.size()),
            );
            if !f.echo {
                field = field.password();
            }
            let resp = wui.put(r, field);
            if crate::inputs::taken_by_pointer(&resp) && focused_field != Some(i) {
                clicked = Some(i);
            }
            ids.push(fid);
        }
        if let Some(i) = clicked {
            self.cursor = i;
            self.select_fact = None;
        }
        let focus_id = focused_field
            .map(|i| field_id(id, i))
            .or_else(|| focused_fact.map(|i| fact_id(id, i)));
        let want = match focus_id {
            Some(f) if active && clicked.is_none() => crate::inputs::Want::Field(f),
            _ if clicked.is_some() => crate::inputs::Want::Keep,
            _ => crate::inputs::Want::Nothing,
        };
        crate::inputs::sync_focus(ui.ctx(), owner, &ids, want);
        if let Some(c) = &self.check {
            let row = Rect::from_min_size(pos2(left, at(y_check)), vec2(inner_w, CHECK_H));
            let focused = self.cursor == self.fields.len();
            let resp =
                visible(row).map(|r| ui.interact(r, Id::unique(("dlg-check", id)), Sense::CLICK));
            let bx = Rect::from_center_size(pos2(left + 8.0, row.center().y), vec2(14.0, 14.0));
            pv.rect_filled(bx, 2.0, FIELD);
            pv.rect_stroke(
                bx,
                2.0,
                Stroke::new(1.0, if focused { style::accent() } else { DIM.c() }),
                StrokeKind::Inside,
            );
            if c.checked {
                // Drawn as lines: the check mark glyph is no part of the UI font.
                let c0 = bx.center();
                pv.add(egui::Shape::line(
                    vec![
                        c0 + vec2(-3.5, 0.5),
                        c0 + vec2(-1.0, 3.0),
                        c0 + vec2(3.5, -3.0),
                    ],
                    Stroke::new(1.6, TEXT.c()),
                ));
            }
            let label = pv.layout_t(&c.label, font.clone(), TEXT.c(), inner_w - 24.0);
            let lh = label.size().y;
            pv.galley(
                pos2(left + 22.0, row.center().y - lh / 2.0),
                label,
                TEXT.c(),
            );
            if focused && active {
                pv.rect_stroke(
                    row,
                    style::round(style::RADIUS_SM),
                    Stroke::new(1.0, style::accent()),
                    StrokeKind::Outside,
                );
            }
            if resp.is_some_and(|r| r.clicked()) {
                self.cursor = self.fields.len();
                self.toggle_check();
            }
        }

        if max_scroll > 0.0 {
            // The standard bar of the drawn views at the right edge of the content (the dialog is not
            // zoomed).
            let strip = Rect::from_x_y_ranges(view.min.x..=rect.max.x, view.y_range());
            let bar = ScrollBar::new(
                scrollbar::track_in(strip, 1.0),
                view_h,
                content_h,
                scroll,
                max_scroll,
            )
            .look(BarLook::zoomed(1.0));
            // Dragging moves the thumb like in the menu; takes effect in the next frame.
            if let Some(pos) = bar.show(ui, pv, Id::unique(("dlg-scroll", id)), BarDrag::Follow) {
                self.scroll = (pos * max_scroll).clamp(0.0, max_scroll);
            }
        }
        if more {
            // "There is more below": a fade at the lower edge with a chevron; a click scrolls on.
            let fade = Rect::from_min_max(
                pos2(rect.min.x + 1.0, view.max.y - 24.0),
                pos2(rect.max.x - 1.0, view.max.y),
            );
            let solid = PANEL.c();
            let clear = egui::Color32::TRANSPARENT;
            let mut mesh = egui::Mesh::default();
            mesh.colored_vertex(fade.left_top(), clear);
            mesh.colored_vertex(fade.right_top(), clear);
            mesh.colored_vertex(fade.right_bottom(), solid);
            mesh.colored_vertex(fade.left_bottom(), solid);
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            pv.add(egui::Shape::mesh(mesh));
            let c = pos2(rect.max.x - 30.0, view.max.y - 9.0);
            pv.circle_filled(c, 9.0, BTN);
            crate::icons::paint(pv, "chevron-down", c, 13.0, TEXT.c());
            let cue = Rect::from_center_size(c, vec2(20.0, 18.0));
            let resp = ui
                .interact(cue, Id::unique(("dlg-more", id)), Sense::CLICK)
                .on_hover_t(t::dialog::more_below());
            if resp.clicked() {
                self.scroll += (view_h * 0.8).max(TEXT_PAGE);
            }
        }
        // The title and the buttons never scroll away.
        if let Some(h) = hint {
            let hy = rect.max.y - 12.0 - buttons_h - 6.0 - h.size().y;
            p.galley(pos2(left, hy), h, DIM.c());
        }

        // Buttons, right-aligned per row in their order; the rows sit at the bottom edge, so
        // they stay visible.
        let mut galleys: Vec<_> = galleys.into_iter().map(Some).collect();
        let mut y = rect.max.y - 12.0 - buttons_h;
        for row in &rows {
            let total: f32 =
                row.iter().map(|&i| button_w[i]).sum::<f32>() + BUTTON_GAP * (row.len() - 1) as f32;
            let mut x = (rect.max.x - 12.0 - total).max(left);
            for &i in row {
                let (Some(g), Some(b)) = (galleys[i].take(), self.buttons.get(i)) else {
                    continue;
                };
                let (enabled, danger) = (b.enabled, b.danger);
                let w = button_w[i];
                let r = Rect::from_min_size(pos2(x, y), vec2(w, BUTTON_H));
                x += w + BUTTON_GAP;
                let resp = ui.interact(r, Id::unique(("dlg-button", id, i)), Sense::CLICK);
                let fill = if danger && enabled {
                    DANGER.c()
                } else if primary == Some(i) {
                    let accent = style::accent();
                    if resp.hovered() {
                        style::mix(accent, egui::Color32::WHITE, 0.18)
                    } else {
                        accent
                    }
                } else if resp.hovered() && enabled {
                    BTN_HOVER.c()
                } else {
                    BTN.c()
                };
                p.rect_filled(r, style::round(style::RADIUS_SM), fill);
                if focused_button == Some(i) {
                    // On the filled main button the accent frame would vanish: use the text colour there.
                    let frame = if primary == Some(i) {
                        style::text_on(fill)
                    } else {
                        style::accent()
                    };
                    p.rect_stroke(
                        r,
                        style::round(style::RADIUS_SM),
                        Stroke::new(1.5, frame),
                        StrokeKind::Outside,
                    );
                }
                let gs = g.size();
                p.galley(r.center() - gs / 2.0, g, TEXT.c());
                if resp.clicked() {
                    action = self.click(i);
                }
            }
            y += BUTTON_H + BUTTON_GAP;
        }

        let pressed = ui.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|pos| rect.contains(pos))
        });
        (action, pressed, rect)
    }
}

/// Buttons (indices, in order) per row so that no row is wider than `inner_w`; a button wider
/// than that gets a row of its own. Never returns an empty row; no buttons give no rows.
fn button_rows(widths: &[f32], inner_w: f32) -> Vec<Vec<usize>> {
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut used = 0.0;
    for (i, w) in widths.iter().enumerate() {
        match rows.last_mut() {
            Some(row) if used + BUTTON_GAP + w <= inner_w => {
                row.push(i);
                used += BUTTON_GAP + w;
            }
            _ => {
                rows.push(vec![i]);
                used = *w;
            }
        }
    }
    rows
}

/// The scroll offset that shows the item from `top` to `bottom` (content coordinates) in a view of
/// `view_h`: unchanged if it is visible already, else the nearest offset that shows it (the top edge wins
/// for an item taller than the view).
fn scroll_to_show(scroll: f32, top: f32, bottom: f32, view_h: f32) -> f32 {
    if top < scroll {
        top
    } else if bottom > scroll + view_h {
        (bottom - view_h).min(top)
    } else {
        scroll
    }
}

/// Scroll offset that shows an error and the first field below it: both when they fit, else the field.
fn scroll_for_error(err_top: f32, err_bottom: f32, field: Option<(f32, f32)>, view_h: f32) -> f32 {
    match field {
        Some((_, bottom)) if bottom - err_top <= view_h => err_top,
        Some((top, bottom)) => (bottom - view_h).min(top).max(0.0),
        None => scroll_to_show(0.0, err_top, err_bottom, view_h),
    }
}

/// Id of fact `i` of dialog `dialog`.
fn fact_id(dialog: u64, i: usize) -> Id {
    Id::unique(("dlg-fact", dialog, i))
}

/// Id of text field `i` of dialog `dialog`.
fn field_id(dialog: u64, i: usize) -> Id {
    Id::unique(("dlg-field", dialog, i))
}

fn kbd_text(host: &str, name: &str, instructions: &str) -> Text {
    let mut text = t::prompt::kbd_text(Text::data(host.to_owned()));
    // Title and instructions come from the server: shown as they are.
    for line in [name.trim(), instructions.trim()] {
        if !line.is_empty() {
            text = concat(text, t::prompt::kbd_line(Text::data(line.to_owned())));
        }
    }
    concat(text, t::prompt::kbd_cancel())
}

fn kbd_fields(prompts: &[KbdPrompt]) -> Vec<Field> {
    prompts
        .iter()
        .map(|p| {
            // The question comes from the server: shown as it is.
            let label = p.text.trim().trim_end_matches(':').trim();
            let label = if label.is_empty() {
                t::prompt::field_answer()
            } else {
                Text::data(label.to_owned())
            };
            Field::new(label, p.echo)
        })
        .collect()
}

/// `host:port` of an RDP target (IPv6 in brackets).
pub(crate) fn rdp_target(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// A fingerprint as two lines of 16 hex pairs (the 95 characters of one line would wrap anywhere).
pub(crate) fn fingerprint_lines(fp: &tangram_rdp::Fingerprint) -> String {
    let text = fp.to_string();
    // 16 pairs with their separators: 16 * 3 characters, the last ':' ends the first line.
    match text.split_at_checked(16 * 3) {
        Some((a, b)) => format!("{}\n{b}", a.trim_end_matches(':')),
        None => text,
    }
}

/// What a dialog is about.
pub(crate) enum DialogKind {
    /// A question of `tangram-ssh`; the request is answered exactly once (taken then).
    Prompt(Option<PromptRequest>),
    /// The host key changed: warning, then the confirmation to remove the old key.
    HostKeyChanged(HostKeyMismatch),
    /// The password of a block as another user; run by `run_as_ui.rs`, never answers an
    /// SSH question.
    RunAsPassword(tangram_remote::HelperKey),
    /// "Benutzer wechseln" of a block: the quick choices of the buttons.
    RunAsUser(Vec<crate::run_as_ui::UserChoice>),
    /// User name and password of an RDP block before it connects; run by `rdp.rs`.
    RdpLogin,
    /// The certificate question of the RDP session that asked. Answered exactly once: the session is
    /// taken then; a dialog dropped unanswered rejects the certificate (no credential leaves the machine).
    RdpCertificate(Option<std::sync::Arc<tangram_rdp::RdpSession>>),
    /// The warning about the insecure legacy encryption (RC4) with the server's key; answered exactly once like
    /// [`DialogKind::RdpCertificate`], unanswered means "reject" (no credential leaves the machine).
    RdpLegacy(Option<std::sync::Arc<tangram_rdp::RdpSession>>),
}

/// A dialog over a block.
pub(crate) struct Dialog {
    /// Own id (egui ids).
    pub id: u64,
    /// The block it is shown over.
    pub block: BlockId,
    pub connection: ConnectionKey,
    pub kind: DialogKind,
    pub form: Form,
}

impl Dialog {
    pub fn prompt(id: u64, block: BlockId, req: PromptRequest) -> Self {
        Self {
            id,
            block,
            connection: req.connection.clone(),
            form: Form::for_prompt(&req),
            kind: DialogKind::Prompt(Some(req)),
        }
    }

    pub fn host_key_changed(
        id: u64,
        block: BlockId,
        connection: ConnectionKey,
        m: Box<HostKeyMismatch>,
    ) -> Self {
        Self {
            id,
            block,
            connection,
            form: Form::host_key_changed(&m),
            kind: DialogKind::HostKeyChanged(*m),
        }
    }

    /// The password question of block `block` as another user.
    pub fn run_as_password(
        id: u64,
        block: BlockId,
        key: tangram_remote::HelperKey,
        form: Form,
    ) -> Self {
        Self {
            id,
            block,
            connection: key.conn.clone(),
            form,
            kind: DialogKind::RunAsPassword(key),
        }
    }

    /// "Benutzer wechseln" of block `block`.
    pub fn run_as_user(
        id: u64,
        block: BlockId,
        connection: ConnectionKey,
        choices: Vec<crate::run_as_ui::UserChoice>,
        form: Form,
    ) -> Self {
        Self {
            id,
            block,
            connection,
            form,
            kind: DialogKind::RunAsUser(choices),
        }
    }

    /// A dialog of RDP block `block`. `connection` only keeps dialogs of different targets apart; RDP
    /// dialogs belong to their block and are never moved to another one.
    pub fn rdp(
        id: u64,
        block: BlockId,
        connection: ConnectionKey,
        kind: DialogKind,
        form: Form,
    ) -> Self {
        Self {
            id,
            block,
            connection,
            form,
            kind,
        }
    }

    /// Id of the `tangram-ssh` question, if this is one.
    pub fn prompt_id(&self) -> Option<PromptId> {
        match &self.kind {
            DialogKind::Prompt(Some(r)) => Some(r.id),
            _ => None,
        }
    }

    /// Cancels an open question (the attempt ends); for a warning nothing happens.
    pub fn cancel(&mut self) {
        match &mut self.kind {
            DialogKind::Prompt(req) => {
                if let Some(r) = req.take() {
                    r.cancel();
                }
            }
            DialogKind::RdpCertificate(session) => {
                if let Some(s) = session.take() {
                    s.answer_certificate(tangram_rdp::TrustDecision::Reject);
                }
            }
            DialogKind::RdpLegacy(session) => {
                if let Some(s) = session.take() {
                    s.answer_legacy_security(tangram_rdp::TrustDecision::Reject);
                }
            }
            _ => {}
        }
    }
}

impl Drop for Dialog {
    fn drop(&mut self) {
        // An unanswered question counts as cancelled (dropping the request does that too; this
        // makes it explicit).
        self.cancel();
    }
}

/// What the app does after a dialog action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DialogResult {
    /// Keep the dialog open.
    Keep,
    /// Close it.
    Close,
    /// Close it and remove the old host key, then connect the block again.
    RemoveKey(Box<HostKeyMismatch>),
}

impl Dialog {
    /// Runs `action`: answers the question or changes the warning's stage.
    pub fn act(&mut self, action: FormAction) -> DialogResult {
        match &mut self.kind {
            DialogKind::Prompt(req) => {
                let Some(r) = req.take() else {
                    return DialogResult::Close;
                };
                match (action, &r.kind) {
                    (FormAction::TrustAndSave, PromptKind::HostKeyUnknown { .. }) => {
                        r.answer_host_key(tangram_ssh::HostKeyDecision::TrustAndSave);
                    }
                    (FormAction::TrustOnce, PromptKind::HostKeyUnknown { .. }) => {
                        r.answer_host_key(tangram_ssh::HostKeyDecision::TrustOnce);
                    }
                    (FormAction::OpenKey, PromptKind::ForeignKeyFile { .. }) => {
                        r.answer_key_file(true);
                    }
                    (FormAction::SkipKey, PromptKind::ForeignKeyFile { .. }) => {
                        r.answer_key_file(false);
                    }
                    (FormAction::Submit, PromptKind::ForeignKeyFile { .. }) => {
                        // No fields: Enter without a button selected does nothing.
                        *req = Some(r);
                        return DialogResult::Keep;
                    }
                    (FormAction::Submit, PromptKind::Password { .. })
                    | (FormAction::Submit, PromptKind::Passphrase { .. }) => {
                        let remember = self.form.remember();
                        let secret = self.form.take_values().into_iter().next();
                        r.answer_secret_remember(secret.unwrap_or_default(), remember);
                    }
                    (FormAction::Submit, PromptKind::KeyboardInteractive { .. }) => {
                        let remember = self.form.remember();
                        r.answer_responses_remember(self.form.take_values(), remember);
                    }
                    (FormAction::Submit, PromptKind::HostKeyUnknown { .. }) => {
                        // No fields: Enter without a button selected does nothing.
                        *req = Some(r);
                        return DialogResult::Keep;
                    }
                    _ => r.cancel(),
                }
                DialogResult::Close
            }
            // Run by `run_as_ui.rs` (`TangramApp::dialog_action` hands them over before).
            // Run by `run_as_ui.rs` and `rdp.rs` before they get here.
            DialogKind::RunAsPassword(_)
            | DialogKind::RunAsUser(_)
            | DialogKind::RdpLogin
            | DialogKind::RdpCertificate(_)
            | DialogKind::RdpLegacy(_) => DialogResult::Keep,
            DialogKind::HostKeyChanged(m) => match action {
                FormAction::AskRemove => {
                    self.form = Form::confirm_remove(m);
                    DialogResult::Keep
                }
                FormAction::Back => {
                    self.form = Form::host_key_changed(m);
                    DialogResult::Keep
                }
                FormAction::Remove => DialogResult::RemoveKey(Box::new(m.clone())),
                _ => DialogResult::Close,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tangram_i18n::Lang;

    fn tx(s: &str) -> Text {
        Text::data(s.to_owned())
    }
    fn de(t: &Text) -> String {
        t.resolve_in(Lang::De)
    }
    fn en(t: &Text) -> String {
        t.resolve_in(Lang::En)
    }

    const NONE: egui::Modifiers = egui::Modifiers::NONE;

    fn password_form() -> Form {
        Form::new(
            tx("Passwort"),
            tx("t"),
            vec![Field::new(tx("Passwort"), false)],
            vec![
                button(tx("Verbinden"), FormAction::Submit),
                button(tx("Abbrechen"), FormAction::Cancel),
            ],
        )
    }

    #[test]
    fn the_answer_is_the_main_button_and_danger_or_cancel_never() {
        assert_eq!(password_form().primary_button(), Some(0));
        let key = Form::host_key_unknown("nobody@h:22", "ssh-ed25519", "SHA256:x", &[], None);
        // nothing can be saved: "Trust and save" is off, "Only this time" is the answer
        assert_eq!(key.primary_button(), Some(1));
        let mut danger = password_form();
        danger.buttons[0].danger = true;
        assert_eq!(danger.primary_button(), None);
    }

    /// The question before a key file of a linked file or an import on another computer names the path,
    /// where it comes from and the server; Enter and Esc never open it.
    #[test]
    fn the_key_file_question_names_path_origin_and_server_and_defaults_to_no() {
        let p = std::path::Path::new(r"\\srv\share\k");
        let mut f =
            Form::foreign_key_file("ops@web", p, tangram_ssh::KeyOrigin::TeamFile, Some("srv"));
        assert_eq!(f.facts[0].value, r"\\srv\share\k");
        let text = de(&f.text);
        assert!(text.contains("eingebundenen Verbindungsdatei"), "{text}");
        assert!(text.contains("„srv“"), "{text}");
        assert!(en(&f.title).contains("ops@web"));
        assert_eq!(f.key(egui::Key::Escape, NONE), Some(FormAction::SkipKey));
        assert_eq!(f.cursor, 1, "the keyboard starts on \"Nicht öffnen\"");
        assert_eq!(f.key(egui::Key::Enter, NONE), Some(FormAction::SkipKey));
        let imported = Form::foreign_key_file("web", p, tangram_ssh::KeyOrigin::Import, None);
        assert!(en(&imported.text).contains("an import"));
    }

    #[test]
    fn the_host_key_text_names_the_host_not_the_user() {
        let key = Form::host_key_unknown(
            "nobody@127.0.0.1:2222",
            "ssh-ed25519",
            "SHA256:x",
            &[],
            None,
        );
        let text = en(&key.text);
        assert!(text.starts_with("127.0.0.1:2222 "), "{text}");
        assert!(en(&key.title).contains("nobody@127.0.0.1:2222"));
    }

    #[test]
    fn password_typing_and_submit() {
        let mut f = password_form();
        assert_eq!(f.focused_field(), Some(0));
        f.text("geh\u{8}eim");
        assert_eq!(f.fields[0].value(), "geheim");
        assert_eq!(f.fields[0].len(), 6);
        // Editing keys in the field are egui's: the form leaves them alone.
        assert_eq!(f.key(egui::Key::Backspace, NONE), None);
        assert_eq!(f.key(egui::Key::Space, NONE), None);
        assert_eq!(f.fields[0].value(), "geheim");
        assert_eq!(f.key(egui::Key::Enter, NONE), Some(FormAction::Submit));
        let v = f.take_values();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].expose(), "geheim");
        assert_eq!(f.fields[0].len(), 0);
        // Esc cancels.
        assert_eq!(f.key(egui::Key::Escape, NONE), Some(FormAction::Cancel));
        // Tab to the buttons; Enter there activates the button.
        f.key(egui::Key::Tab, NONE);
        assert_eq!(f.focused_button(), Some(0));
        f.key(egui::Key::ArrowRight, NONE);
        assert_eq!(f.focused_button(), Some(1));
        assert_eq!(f.key(egui::Key::Enter, NONE), Some(FormAction::Cancel));
        // Wraps back to the field.
        f.key(egui::Key::Tab, NONE);
        assert_eq!(f.focused_field(), Some(0));
        f.key(egui::Key::Tab, egui::Modifiers::SHIFT);
        assert_eq!(f.focused_button(), Some(1));
        // Text only goes into fields.
        f.text("zzz");
        assert_eq!(f.fields[0].len(), 0);
    }

    #[test]
    fn remember_checkbox_keyboard_and_hints() {
        let mut f = password_form();
        f.apply_remember(
            &Remember {
                available: true,
                checked: false,
                rejected: None,
            },
            SecretNoun::Password,
        );
        assert!(f.error.is_none());
        assert!(!f.remember());
        f.text("pw");
        // Tab: field -> checkbox -> first button.
        f.key(egui::Key::Tab, NONE);
        assert!(f.check_focused());
        assert_eq!(f.focused_field(), None);
        assert_eq!(f.focused_button(), None);
        f.key(egui::Key::Space, NONE);
        assert!(f.remember());
        assert_eq!(f.fields[0].value(), "pw", "space toggles, it is not typed");
        f.text("x");
        assert_eq!(f.fields[0].value(), "pw");
        assert_eq!(f.key(egui::Key::Enter, NONE), Some(FormAction::Submit));
        f.key(egui::Key::Tab, NONE);
        assert_eq!(f.focused_button(), Some(0));
        f.key(egui::Key::Tab, egui::Modifiers::SHIFT);
        assert!(f.check_focused());
        f.toggle_check();
        assert!(!f.remember());

        // Refused stored value: hint, box ticked.
        let mut f = password_form();
        f.apply_remember(
            &Remember {
                available: true,
                checked: true,
                rejected: Some(StoredSource::Remembered),
            },
            SecretNoun::Password,
        );
        assert!(f.remember());
        assert_eq!(
            f.error.as_ref().map(de).as_deref(),
            Some("Gespeichertes Passwort wurde abgelehnt.")
        );
        let mut f = password_form();
        f.apply_remember(
            &Remember {
                available: true,
                checked: false,
                rejected: Some(StoredSource::Named("db".into())),
            },
            SecretNoun::Passphrase,
        );
        assert_eq!(
            f.error.as_ref().map(de).as_deref(),
            Some("Gespeicherte Passphrase wurde abgelehnt (Geheimnis „db“).")
        );

        // No store: no checkbox, a note in the text.
        let mut f = password_form();
        f.apply_remember(&Remember::default(), SecretNoun::Password);
        assert!(f.check.is_none());
        assert!(de(&f.text).contains("nicht gespeichert werden"));
        assert!(en(&f.text).contains("cannot be stored"));
        f.key(egui::Key::Tab, NONE);
        assert_eq!(f.focused_button(), Some(0));
    }

    #[test]
    fn several_answers_move_on_with_enter() {
        let mut f = Form::new(
            tx("x"),
            tx(""),
            kbd_fields(&[
                KbdPrompt {
                    text: "Password: ".into(),
                    echo: false,
                },
                KbdPrompt {
                    text: "Code:".into(),
                    echo: true,
                },
            ]),
            vec![button(tx("Verbinden"), FormAction::Submit)],
        );
        assert_eq!(de(&f.fields[0].label), "Password");
        assert_eq!(de(&f.fields[1].label), "Code");
        assert!(f.fields[1].echo);
        f.text("a");
        assert_eq!(f.key(egui::Key::Enter, NONE), None);
        assert_eq!(f.focused_field(), Some(1));
        f.text("123");
        assert_eq!(f.key(egui::Key::Enter, NONE), Some(FormAction::Submit));
        let v: Vec<String> = f
            .take_values()
            .iter()
            .map(|s| s.expose().to_owned())
            .collect();
        assert_eq!(v, ["a", "123"]);
    }

    fn mismatch() -> HostKeyMismatch {
        HostKeyMismatch {
            host: "u@web".into(),
            lookup_name: "web".into(),
            key_type: "ssh-ed25519".into(),
            new_fingerprint: "SHA256:new".into(),
            old_fingerprint: "SHA256:old".into(),
            old_key_openssh: "ssh-ed25519 AAAA".into(),
            file: PathBuf::from("kh"),
            line: 7,
            read_only: false,
            record_in: Some(PathBuf::from("own")),
            hash_known_hosts: false,
        }
    }

    #[test]
    fn changed_key_needs_two_explicit_steps() {
        let m = mismatch();
        let mut d = Dialog::host_key_changed(
            1,
            BlockId(1),
            ConnectionKey::new("web", "u", "web", 22),
            Box::new(m.clone()),
        );
        // The fingerprints stand in lines of their own (comparable, selectable), the entry below them.
        let values: Vec<_> = d.form.facts.iter().map(|f| f.value.as_str()).collect();
        assert_eq!(values, ["SHA256:new", "SHA256:old"]);
        let after = d.form.after.clone().expect("text under the fingerprints");
        assert!(de(&after).contains("Zeile 7"));
        assert!(en(&after).contains("line 7"));
        // Enter on the default button only closes.
        assert_eq!(d.form.focused_button(), Some(1));
        let a = d.form.key(egui::Key::Enter, NONE);
        assert_eq!(a, Some(FormAction::Cancel));
        // First step: the question.
        let a = d.form.click(0).unwrap();
        assert_eq!(d.act(a), DialogResult::Keep);
        assert!(de(&d.form.title).contains("wirklich"));
        // Enter/Esc there go back, they never remove.
        assert_eq!(d.form.key(egui::Key::Enter, NONE), Some(FormAction::Back));
        assert_eq!(d.form.key(egui::Key::Escape, NONE), Some(FormAction::Back));
        assert_eq!(d.act(FormAction::Back), DialogResult::Keep);
        assert!(de(&d.form.title).starts_with("WARNUNG"));
        assert!(en(&d.form.title).starts_with("WARNING"));
        // Both steps: remove.
        let a = d.form.click(0).unwrap();
        d.act(a);
        let a = d.form.click(0).unwrap();
        assert_eq!(a, FormAction::Remove);
        assert_eq!(d.act(a), DialogResult::RemoveKey(Box::new(m)));
    }

    #[test]
    fn changed_key_in_read_only_file_says_it_stays_unchanged() {
        let normal = Form::confirm_remove(&mismatch());
        assert!(de(&normal.text).contains("wird gelöscht"));
        assert!(en(&normal.text).contains("will be deleted"));
        let mut m = mismatch();
        m.read_only = true;
        let f = Form::confirm_remove(&m);
        for text in [de(&f.text), en(&f.text)] {
            assert!(
                !text.contains("gelöscht") && !text.contains("deleted"),
                "{text}"
            );
            assert!(text.contains("kh") && text.contains("own"), "{text}");
        }
        assert_eq!(f.facts.len(), 1);
        assert_eq!(f.facts[0].value, "SHA256:new");
        assert!(de(&f.text).contains("bleibt unverändert"));
        assert!(en(&f.title).contains("replace"));
        // The action is the same: the app hands the mismatch to tangram-ssh, which records it.
        let mut d = Dialog::host_key_changed(
            1,
            BlockId(1),
            ConnectionKey::new("web", "u", "web", 22),
            Box::new(m.clone()),
        );
        assert_eq!(de(&d.form.buttons[0].label), "Alten Schlüssel ersetzen …");
        assert_eq!(en(&d.form.buttons[0].label), "Replace old key …");
        assert_eq!(
            en(&Form::host_key_changed(&mismatch()).buttons[0].label),
            "Remove old key …"
        );
        let a = d.form.click(0).unwrap();
        d.act(a);
        assert!(de(&d.form.title).contains("ersetzen"));
        let a = d.form.click(0).unwrap();
        assert_eq!(d.act(a), DialogResult::RemoveKey(Box::new(m)));
    }

    #[test]
    fn unknown_key_without_file_cannot_be_saved() {
        let mut f = Form::new(
            tx(""),
            tx(""),
            Vec::new(),
            vec![
                button(tx("Vertrauen und speichern"), FormAction::TrustAndSave),
                button(tx("Nur diesmal"), FormAction::TrustOnce),
                button(tx("Abbrechen"), FormAction::Cancel),
            ],
        );
        f.buttons[0].enabled = false;
        f.cursor = 1;
        assert_eq!(f.click(0), None);
        f.key(egui::Key::ArrowLeft, NONE);
        assert_eq!(f.focused_button(), Some(2), "disabled button is skipped");
        f.key(egui::Key::ArrowRight, NONE);
        assert_eq!(f.focused_button(), Some(1));
        assert_eq!(f.key(egui::Key::Enter, NONE), Some(FormAction::TrustOnce));
        assert_eq!(f.key(egui::Key::Escape, NONE), Some(FormAction::Cancel));
    }

    #[test]
    fn scrolling_shows_the_focused_item() {
        // Visible already: nothing moves.
        assert_eq!(scroll_to_show(10.0, 20.0, 40.0, 100.0), 10.0);
        // Above the view: its top edge.
        assert_eq!(scroll_to_show(50.0, 20.0, 40.0, 100.0), 20.0);
        // Below the view: its bottom edge at the bottom of the view.
        assert_eq!(scroll_to_show(0.0, 150.0, 180.0, 100.0), 80.0);
        // Taller than the view: the top edge shows.
        assert_eq!(scroll_to_show(0.0, 150.0, 300.0, 100.0), 150.0);
    }

    #[test]
    fn an_error_and_the_field_are_in_view_or_the_field_is() {
        // Both fit: the error is at the top.
        assert_eq!(
            scroll_for_error(60.0, 80.0, Some((90.0, 130.0)), 100.0),
            60.0
        );
        // They do not fit together: the field is at the bottom of the view.
        assert_eq!(
            scroll_for_error(60.0, 80.0, Some((90.0, 190.0)), 100.0),
            90.0
        );
        // The field itself is taller than the view: its top.
        assert_eq!(
            scroll_for_error(60.0, 80.0, Some((90.0, 300.0)), 100.0),
            90.0
        );
        // No field: the error.
        assert_eq!(scroll_for_error(60.0, 80.0, None, 100.0), 0.0);
        assert_eq!(scroll_for_error(160.0, 180.0, None, 100.0), 80.0);
    }

    #[test]
    fn buttons_wrap_into_rows() {
        assert!(button_rows(&[], 300.0).is_empty());
        assert_eq!(button_rows(&[100.0, 90.0, 80.0], 400.0), [vec![0, 1, 2]]);
        assert_eq!(
            button_rows(&[100.0, 90.0, 80.0], 200.0),
            [vec![0, 1], vec![2]]
        );
        // Wider than the row: still shown, alone in its row.
        assert_eq!(button_rows(&[300.0, 50.0], 200.0), [vec![0], vec![1]]);
    }

    /// Presses every key the hints name at every keyboard position of `make()` and checks that the key does
    /// what the hint says (the label of the button it presses, moving on, scrolling).
    fn hints_tell_the_truth(make: impl Fn() -> Form) {
        let n = make().positions();
        for pos in 0..n {
            let mut f = make();
            f.cursor = pos;
            f.more_below = true;
            for (key, effect) in f.key_effects() {
                let mut g = make();
                g.cursor = pos;
                g.more_below = true;
                let before = (g.cursor, g.scroll);
                let got = g.key(key, NONE);
                match effect {
                    KeyEffect::Run(a) => {
                        assert_eq!(got, Some(a), "{key:?} at position {pos}");
                        // The label shown is the label of a button with that action.
                        assert!(f.buttons.iter().any(|b| b.action == a));
                    }
                    KeyEffect::Next => {
                        assert_eq!(got, None);
                        assert_ne!(g.cursor, before.0, "{key:?} at position {pos}");
                    }
                    KeyEffect::NextField => {
                        assert_eq!(got, None);
                        assert_eq!(g.cursor, before.0 + 1, "{key:?} at position {pos}");
                    }
                    KeyEffect::More => {
                        assert_eq!(got, None);
                        assert!(g.scroll > before.1, "{key:?} at position {pos}");
                    }
                    KeyEffect::Copy => {}
                }
            }
            // No hint for Enter means Enter answers nothing here.
            if !f.key_effects().iter().any(|(k, _)| *k == egui::Key::Enter) {
                let mut g = make();
                g.cursor = pos;
                assert_eq!(g.key(egui::Key::Enter, NONE), None, "position {pos}");
            }
        }
    }

    fn unknown_key_form() -> Form {
        Form::host_key_unknown(
            "web",
            "ssh-ed25519",
            "SHA256:abc",
            &["ssh-rsa".to_owned()],
            Some(std::path::Path::new("kh")),
        )
    }

    #[test]
    fn key_hints_match_what_the_keys_do_in_every_form() {
        hints_tell_the_truth(password_form);
        hints_tell_the_truth(unknown_key_form);
        hints_tell_the_truth(|| Form::host_key_changed(&mismatch()));
        hints_tell_the_truth(|| Form::confirm_remove(&mismatch()));
        hints_tell_the_truth(|| {
            let mut f = Form::run_as_password(tx("t"), tx("x"), tx("Passwort"), None, true);
            f.cursor = 0;
            f
        });
        hints_tell_the_truth(|| Form::run_as_user(tx("t"), tx("x"), &[tx("root"), tx("admin")]));
        hints_tell_the_truth(|| {
            let mut f = Form::new(
                tx("t"),
                tx("x"),
                vec![Field::new(tx("a"), true), Field::new(tx("b"), false)],
                vec![
                    button(tx("OK"), FormAction::Submit),
                    button(tx("Nein"), FormAction::Cancel),
                ],
            );
            f.check = Some(Check {
                label: tx("merken"),
                checked: false,
            });
            f
        });
    }

    #[test]
    fn the_hint_line_names_the_buttons_in_both_languages() {
        let f = unknown_key_form();
        let line = crate::dialog_keys::line(&f.key_hints()).expect("hints");
        assert_eq!(en(&line), "Enter: Trust and save · Esc: Cancel · Tab: next");
        assert_eq!(
            de(&line),
            "Eingabe: Vertrauen und speichern · Esc: Abbrechen · Tab: weiter"
        );
        // The changed key: Enter closes (the default), the dangerous button is only reached on purpose.
        let c = Form::host_key_changed(&mismatch());
        let line = crate::dialog_keys::line(&c.key_hints()).expect("hints");
        assert_eq!(en(&line), "Enter: Close · Esc: Close · Tab: next");
    }

    #[test]
    fn the_hint_enter_follows_the_keyboard_position() {
        let mut f = password_form();
        // In the only field: Enter sends.
        let line = |f: &Form| en(&crate::dialog_keys::line(&f.key_hints()).unwrap());
        assert_eq!(line(&f), "Enter: Verbinden · Esc: Abbrechen · Tab: next");
        f.cursor = 2;
        assert_eq!(line(&f), "Enter: Abbrechen · Esc: Abbrechen · Tab: next");
        // A scrolled-off rest is announced.
        f.more_below = true;
        assert!(line(&f).ends_with("PgDn: more"));
    }

    #[test]
    fn a_retry_names_the_reason_as_the_error_and_not_in_the_text() {
        let first = Form::password("web", false);
        assert!(first.error.is_none());
        let again = Form::password("web", true);
        assert_eq!(en(again.error.as_ref().unwrap()), "Wrong password.");
        assert_eq!(en(&again.text), en(&first.text), "the text is the same");
        assert!(!en(&again.text).contains("Wrong"));
        // The offer to remember the value does not wipe the reason.
        let mut kept = Form::password("web", true);
        kept.apply_remember(
            &Remember {
                available: true,
                checked: false,
                rejected: None,
            },
            SecretNoun::Password,
        );
        assert_eq!(en(kept.error.as_ref().unwrap()), "Wrong password.");
        let key = Text::data("id".to_owned());
        let phrase = Form::passphrase("web", key, true);
        assert_eq!(en(phrase.error.as_ref().unwrap()), "Wrong passphrase.");
        assert!(!en(&phrase.text).contains("Wrong"));
    }

    #[test]
    fn keys_of_another_type_are_named_in_the_visible_text() {
        let other = vec!["ssh-rsa".to_owned()];
        let f = Form::host_key_unknown("web", "ssh-ed25519", "SHA256:abc", &other, None);
        let shown = de(&f.text);
        assert!(shown.contains("ssh-rsa"), "{shown}");
        assert!(shown.contains("anderen Typs"), "{shown}");
        let details = de(f.details.as_ref().unwrap());
        assert!(
            !details.contains("ssh-rsa"),
            "the warning is not only a tooltip"
        );
        let plain = Form::host_key_unknown("web", "ssh-ed25519", "SHA256:abc", &[], None);
        assert!(!de(&plain.text).contains("anderen Typs"));
        assert!(!de(&plain.text).contains("Abbrechen"));
    }

    #[test]
    fn unknown_host_key_shows_the_fingerprint_in_its_own_line() {
        let f = unknown_key_form();
        assert_eq!(f.facts.len(), 1);
        assert_eq!(f.facts[0].value, "SHA256:abc");
        assert!(en(&f.facts[0].label).contains("ssh-ed25519"));
        // Short explanation; the rest is the tooltip.
        assert!(!en(&f.text).contains("SHA256:abc"));
        assert!(
            en(&f.text).contains("ssh-rsa"),
            "keys of another type are visible"
        );
        let details = f.details.clone().expect("tooltip");
        assert!(en(&details).contains("kh"));
        assert!(en(&details).contains("Trust and save"));
        // The preselection stays: "Vertrauen und speichern", or "Nur diesmal" when nothing can be saved.
        assert_eq!(f.focused_button(), Some(0));
        let unsaved = Form::host_key_unknown("web", "ssh-ed25519", "SHA256:abc", &[], None);
        assert_eq!(unsaved.focused_button(), Some(1));
        assert!(!unsaved.buttons[0].enabled);
    }

    #[test]
    fn changed_host_key_keeps_the_whole_warning_in_view() {
        let f = Form::host_key_changed(&mismatch());
        for text in [de(&f.text), en(&f.text)] {
            // Eavesdropping, refused connection and no credentials sent: nothing is moved to a tooltip.
            assert!(text.contains("Man-in-the-Middle") || text.contains("man-in-the-middle"));
        }
        assert!(en(&f.text).contains("no sign-in data was sent"));
        assert!(de(&f.text).contains("keine Anmeldedaten gesendet"));
        assert!(f.details.is_none());
        let after = f.after.clone().unwrap();
        assert!(en(&after).contains("Remove the old key only if you are sure"));
        assert!(de(&after).contains("Entferne den alten Schlüssel nur"));
        assert!(f.warning);
        // The default stays on the harmless button.
        assert_eq!(f.focused_button(), Some(1));
        assert_eq!(f.escape, FormAction::Cancel);
    }

    #[test]
    fn a_fingerprint_can_be_selected_but_never_answers_the_question() {
        let mut f = Form::host_key_changed(&mismatch());
        // Tab: Close -> the new key's line (selected, so Ctrl+C copies it) -> the stored key's line.
        f.key(egui::Key::Tab, NONE);
        assert_eq!(f.focused_button(), None);
        assert_eq!(f.focused_fact(), Some(0));
        assert_eq!(f.select_fact, Some(0));
        // Enter and Space on a fingerprint do nothing at all (they never trust, remove or close).
        assert_eq!(f.key(egui::Key::Enter, NONE), None);
        assert_eq!(f.key(egui::Key::Space, NONE), None);
        assert_eq!(f.focused_fact(), Some(0));
        // Arrow keys do not step the buttons from there; Tab goes on, Esc still closes.
        f.key(egui::Key::Tab, NONE);
        assert_eq!(f.focused_fact(), Some(1));
        assert_eq!(f.key(egui::Key::Escape, NONE), Some(FormAction::Cancel));
        // The hint says Ctrl+C copies, and does not promise Enter.
        let line = en(&crate::dialog_keys::line(&f.key_hints()).unwrap());
        assert!(
            line.contains("Ctrl+C: Copy") && !line.contains("Enter"),
            "{line}"
        );
        // Around the loop: fact -> first button.
        f.key(egui::Key::Tab, NONE);
        assert_eq!(f.focused_button(), Some(0));
        // A default that was moved by a click on a fingerprint is no button any more.
        f.cursor = f.first_fact();
        assert_eq!(f.focused_button(), None);
        assert_eq!(f.click(5), None);
    }

    #[test]
    fn a_fingerprint_is_never_a_text_field_for_typing() {
        let mut f = Form::host_key_changed(&mismatch());
        f.cursor = f.first_fact();
        f.text("x");
        assert!(f.facts.iter().all(|t| !t.value.contains('x')));
    }

    #[test]
    fn the_confirm_step_names_the_new_key_in_its_own_line() {
        let f = Form::confirm_remove(&mismatch());
        assert_eq!(f.facts[0].value, "SHA256:new");
        assert_eq!(f.escape, FormAction::Back);
        assert_eq!(f.focused_button(), Some(1));
        assert!(en(&f.after.clone().unwrap()).contains("leaves everything unchanged"));
    }

    #[test]
    fn page_keys_scroll_the_text() {
        let mut f = password_form();
        f.key(egui::Key::PageDown, egui::Modifiers::NONE);
        assert_eq!(f.scroll, TEXT_PAGE);
        f.key(egui::Key::PageUp, egui::Modifiers::NONE);
        assert_eq!(f.scroll, 0.0);
    }

    #[test]
    fn field_debug_hides_the_value() {
        let mut f = Field::new(tx("Passwort"), false);
        f.value.push_str("geheim");
        assert!(!format!("{f:?}").contains("geheim"));
    }

    // ----- the guard of the trust dialogs (`trustguard.rs`) -----

    use crate::trustguard::KeyTiming;
    use std::time::{Duration, Instant};

    const QUIET_KEY: KeyTiming = KeyTiming {
        repeat: false,
        since_prev: Some(Duration::from_secs(5)),
    };
    const TYPING: KeyTiming = KeyTiming {
        repeat: false,
        since_prev: Some(Duration::from_millis(100)),
    };
    const HELD: KeyTiming = KeyTiming {
        repeat: true,
        since_prev: Some(Duration::from_millis(30)),
    };

    /// `Enter` (and Space) on the button the keyboard starts on: refused while new, while typing goes on and
    /// for a held key; the same key answers after that. Mouse (`click`) and Esc are never refused.
    fn check_guarded(mut f: Form, answer: FormAction, name: &str) {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        // Not drawn yet (also: the key came in the frame that opened the dialog).
        assert_eq!(
            f.key_at(egui::Key::Enter, NONE, QUIET_KEY, at(0)),
            None,
            "{name}: not drawn"
        );
        f.guard.shown(at(0));
        assert_eq!(
            f.key_at(egui::Key::Enter, NONE, QUIET_KEY, at(799)),
            None,
            "{name}: new"
        );
        assert_eq!(
            f.key_at(egui::Key::Space, NONE, QUIET_KEY, at(799)),
            None,
            "{name}: new (Space)"
        );
        assert_eq!(
            f.key_at(egui::Key::Enter, NONE, TYPING, at(3000)),
            None,
            "{name}: typing"
        );
        assert_eq!(
            f.key_at(egui::Key::Enter, NONE, HELD, at(3000)),
            None,
            "{name}: held"
        );
        // The keyboard did not move by refused keys.
        assert_eq!(
            f.key_at(egui::Key::Enter, NONE, QUIET_KEY, at(800)),
            Some(answer),
            "{name}: ok"
        );
        assert_eq!(
            f.key_at(egui::Key::Space, NONE, QUIET_KEY, at(800)),
            Some(answer),
            "{name}: ok (Space)"
        );
        // Esc and the mouse at once.
        let mut g = Form::new(tx("t"), tx("x"), vec![], f.buttons.clone());
        g.cursor = f.cursor;
        assert!(
            g.key_at(egui::Key::Escape, NONE, HELD, at(0)).is_some(),
            "{name}: Esc"
        );
        assert_eq!(g.click(g.cursor), Some(answer), "{name}: mouse");
    }

    fn rdp_pair() -> (tangram_rdp::Fingerprint, tangram_rdp::Fingerprint) {
        (
            tangram_rdp::Fingerprint([1; 32]),
            tangram_rdp::Fingerprint([2; 32]),
        )
    }

    #[test]
    fn ssh_unknown_host_key_is_guarded() {
        check_guarded(unknown_key_form(), FormAction::TrustAndSave, "ssh unknown");
    }

    #[test]
    fn ssh_changed_host_key_removal_is_guarded() {
        // Default button "Close": Enter on it is not guarded (it trusts nothing) ...
        let mut f = Form::host_key_changed(&mismatch());
        f.guard.shown(Instant::now());
        assert_eq!(
            f.key_at(egui::Key::Enter, NONE, TYPING, Instant::now()),
            Some(FormAction::Cancel)
        );
        // ... "Alten Schlüssel entfernen" (first button) is.
        f.cursor = 0;
        check_guarded(f, FormAction::AskRemove, "ssh changed");
        // The confirmation: the remove button is guarded, too.
        let mut c = Form::confirm_remove(&mismatch());
        c.cursor = 0;
        check_guarded(c, FormAction::Remove, "ssh remove");
    }

    #[test]
    fn rdp_certificate_is_guarded() {
        let (new, old) = rdp_pair();
        let prompt = |previous| tangram_rdp::CertificatePrompt {
            host: "pc".into(),
            port: 3389,
            fingerprint: new,
            previous,
        };
        check_guarded(
            Form::rdp_certificate("pc", &prompt(None), "f"),
            FormAction::TrustAndSave,
            "rdp unknown",
        );
        let mut changed = Form::rdp_certificate("pc", &prompt(Some(old)), "f");
        changed.cursor = 0;
        check_guarded(changed, FormAction::TrustAndSave, "rdp changed");
    }

    #[test]
    fn rdp_legacy_key_is_guarded() {
        let (new, _) = rdp_pair();
        let prompt = tangram_rdp::LegacyPrompt {
            host: "pc".into(),
            port: 3389,
            fingerprint: new,
            key_bits: 512,
            source: tangram_rdp::ServerKeySource::Proprietary,
            strength: tangram_rdp::KeyStrength::Bits128,
            level: tangram_rdp::LegacyLevel::High,
            pinned: false,
            previous: None,
        };
        let mut f = Form::rdp_legacy("pc", &prompt, "f");
        f.cursor = 0;
        check_guarded(f, FormAction::TrustAndSave, "rdp legacy");
    }

    #[test]
    fn other_dialogs_and_keys_are_not_guarded() {
        // A password question answers at once (not a trust question).
        let mut f = Form::password("web", false);
        f.text("x");
        assert_eq!(
            f.key_at(egui::Key::Enter, NONE, HELD, Instant::now()),
            Some(FormAction::Submit)
        );
        // Tab moves the keyboard in a trust dialog at once.
        let mut u = unknown_key_form();
        let before = u.cursor;
        u.key_at(egui::Key::Tab, NONE, HELD, Instant::now());
        assert_ne!(u.cursor, before);
    }
}
