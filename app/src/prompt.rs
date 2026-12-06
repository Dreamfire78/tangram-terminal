//! Questions of a connection as dialogs over the affected block: unknown host key,
//! password, passphrase, keyboard-interactive, and the warning about a changed host key with
//! its second, explicit confirmation before the old key is removed.
//!
//! [`Form`] is the UI-independent state machine (fields, buttons, keyboard); [`Dialog`] ties it
//! to a block, a connection and the answer handle of `tangram-ssh`. There is no time limit; every
//! text says what "Abbrechen" does. Typed secrets live only in the form's fields, are never
//! logged and are overwritten when the field is dropped (`zeroize`); the answer is handed to
//! `tangram-ssh` as [`Secret`].

use eframe::egui::{self, FontFamily, FontId, Id, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::PainterText;
use tangram_layout::BlockId;
use tangram_ssh::{
    ConnectionKey, HostKeyMismatch, KbdPrompt, PromptId, PromptKind, PromptRequest, Remember,
    Secret, StoredSource,
};
use zeroize::Zeroize;

use crate::fit;
use crate::palette::{AppColor, Tok};
use crate::style;

const BG: Tok = Tok(AppColor::MenuBg);
const WARN_BORDER: Tok = Tok(AppColor::WarnBorder);
const WARN_TITLE: Tok = Tok(AppColor::ErrorText);
const TEXT: Tok = Tok(AppColor::Text);
const DIM: Tok = Tok(AppColor::TextSecondary);
const FIELD_BG: Tok = Tok(AppColor::PopupInputBg);
const BUTTON_BG: Tok = Tok(AppColor::ButtonBg);
const BUTTON_HOVER: Tok = Tok(AppColor::ButtonHover);
const DANGER_BG: Tok = Tok(AppColor::DangerBg);
const MAX_W: f32 = 560.0;
const FIELD_H: f32 = 26.0;
/// Shortest visible part of a long text before the whole dialog is cut off instead.
const MIN_TEXT_H: f32 = 36.0;
/// Scroll step of Page up/down in the text.
const TEXT_PAGE: f32 = 60.0;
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
    /// Red frame and title (changed host key).
    pub warning: bool,
    pub fields: Vec<Field>,
    /// "Im Windows-Anmeldeinformationsspeicher merken" (after the fields).
    pub check: Option<Check>,
    pub buttons: Vec<FormButton>,
    /// Keyboard position: the fields first, then the checkbox, then the buttons.
    pub cursor: usize,
    /// What Esc does.
    pub escape: FormAction,
    /// Shown in red below the text (e.g. the old key could not be removed).
    pub error: Option<Text>,
    /// Scroll offset of the text when it does not fit (points; clamped when drawn).
    text_scroll: f32,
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
            warning: false,
            fields,
            check: None,
            buttons,
            cursor: 0,
            escape: FormAction::Cancel,
            error: None,
            text_scroll: 0.0,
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
        self.error = r.rejected.as_ref().map(|src| {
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
    }

    /// Whether the "merken" checkbox is there and ticked.
    pub fn remember(&self) -> bool {
        self.check.as_ref().is_some_and(|c| c.checked)
    }

    fn for_kind(req: &PromptRequest) -> Self {
        match &req.kind {
            PromptKind::HostKeyUnknown {
                save_to,
                key_type,
                fingerprint,
                other_known_types,
                ..
            } => {
                let host = Text::data(req.host.clone());
                let mut text = t::prompt::hostkey_intro(
                    Text::data(fingerprint.clone()),
                    host.clone(),
                    Text::data(key_type.clone()),
                );
                if !other_known_types.is_empty() {
                    text = concat(
                        text,
                        t::prompt::hostkey_other(Text::data(other_known_types.join(", "))),
                    );
                }
                text = concat(text, t::prompt::hostkey_outro());
                if let Some(f) = save_to {
                    text = concat(
                        text,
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
                f
            }
            PromptKind::Password { retry, .. } => {
                let host = Text::data(req.host.clone());
                Self::new(
                    t::prompt::password_title(host.clone()),
                    if *retry {
                        t::prompt::password_text_retry(host)
                    } else {
                        t::prompt::password_text(host)
                    },
                    vec![Field::new(t::prompt::field_password(), false)],
                    vec![
                        button(t::prompt::btn_connect(), FormAction::Submit),
                        button(t::prompt::btn_cancel(), FormAction::Cancel),
                    ],
                )
            }
            PromptKind::Passphrase { key_file, retry } => {
                let host = Text::data(req.host.clone());
                let key = Text::data(key_file.display().to_string());
                Self::new(
                    t::prompt::passphrase_title(host),
                    if *retry {
                        t::prompt::passphrase_text_retry(key)
                    } else {
                        t::prompt::passphrase_text(key)
                    },
                    vec![Field::new(t::prompt::field_passphrase(), false)],
                    vec![
                        button(t::prompt::btn_connect(), FormAction::Submit),
                        button(t::prompt::btn_cancel(), FormAction::Cancel),
                    ],
                )
            }
            PromptKind::KeyboardInteractive {
                name,
                instructions,
                prompts,
            } => Self::new(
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
            ),
        }
    }

    /// Warning about a changed host key (the connection was refused).
    pub fn host_key_changed(m: &HostKeyMismatch) -> Self {
        let text = t::prompt::changed_text(
            Text::data(m.file.display().to_string()),
            Text::data(m.host.clone()),
            Text::data(m.key_type.clone()),
            m.line,
            Text::data(m.new_fingerprint.clone()),
            Text::data(m.old_fingerprint.clone()),
        );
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
        f
    }

    /// Second, explicit question before the old key is removed. If the old entry is in a file
    /// that is only read (the shared known_hosts in portable mode), it says that the file stays
    /// unchanged and the replacement is recorded in the own file.
    pub fn confirm_remove(m: &HostKeyMismatch) -> Self {
        let file = Text::data(m.file.display().to_string());
        let fingerprint = Text::data(m.new_fingerprint.clone());
        let lookup = Text::data(m.lookup_name.clone());
        let (title, text, action) = match (m.read_only, &m.record_in) {
            (true, Some(own)) => (
                t::prompt::confirm_title_read_only(),
                t::prompt::confirm_text_read_only(
                    file,
                    fingerprint,
                    m.line,
                    lookup,
                    Text::data(own.display().to_string()),
                ),
                t::prompt::btn_replace_reconnect(),
            ),
            _ => (
                t::prompt::confirm_title(),
                t::prompt::confirm_text(file, fingerprint, m.line, lookup),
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
        let name = Text::data(name.to_owned());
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
        let name = Text::data(name.to_owned());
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
            t::prompt::rdplogin_title(Text::data(name.to_owned())),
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

    fn positions(&self) -> usize {
        self.first_button() + self.buttons.len()
    }

    /// Whether keyboard position `i` can be reached (disabled buttons cannot).
    fn reachable(&self, i: usize) -> bool {
        match i.checked_sub(self.first_button()) {
            None => true,
            Some(b) => self.buttons.get(b).is_some_and(|b| b.enabled),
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
            if self.reachable(i) && (!only_buttons || i >= self.first_button()) {
                self.cursor = i;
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
        self.cursor.checked_sub(self.first_button())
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

    /// A key press. Returns the action to run, if any.
    pub fn key(&mut self, key: egui::Key, mods: egui::Modifiers) -> Option<FormAction> {
        match key {
            egui::Key::Escape => return Some(self.escape),
            egui::Key::Tab => self.step(!mods.shift, false),
            // Long text in a small window: scroll it (limits are applied when drawn).
            egui::Key::PageDown => self.text_scroll += TEXT_PAGE,
            egui::Key::PageUp => self.text_scroll -= TEXT_PAGE,
            egui::Key::ArrowLeft | egui::Key::ArrowUp if self.focused_button().is_some() => {
                self.step(false, true);
            }
            egui::Key::ArrowRight | egui::Key::ArrowDown if self.focused_button().is_some() => {
                self.step(true, true);
            }
            egui::Key::Space if self.check_focused() => self.toggle_check(),
            egui::Key::Enter if self.check_focused() => return Some(FormAction::Submit),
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
    pub fn paint(
        &mut self,
        ui: &egui::Ui,
        body: Rect,
        area: Rect,
        active: bool,
        id: u64,
    ) -> (Option<FormAction>, bool, Rect) {
        let p = ui.painter();
        let title_font = FontId::new(14.5, FontFamily::Proportional);
        let font = FontId::new(13.0, FontFamily::Proportional);
        let galleys: Vec<_> = self
            .buttons
            .iter()
            .map(|b| {
                let color = if b.enabled { TEXT } else { DIM };
                p.layout_no_wrap_t(&b.label, font.clone(), color.c())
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
        let title_color = if self.warning { WARN_TITLE } else { TEXT };
        let icon_w = if self.icon.is_empty() { 0.0 } else { 24.0 };
        let title = p.layout_t(&self.title, title_font, title_color.c(), inner_w - icon_w);
        let text = p.layout_t(&self.text, font.clone(), TEXT.c(), inner_w);
        let error = self
            .error
            .as_ref()
            .map(|e| p.layout_t(e, font.clone(), WARN_TITLE.c(), inner_w));
        let labels: Vec<_> = self
            .fields
            .iter()
            .map(|f| p.layout_t(&f.label, font.clone(), DIM.c(), inner_w))
            .collect();

        let text_h = text.size().y;
        let mut rest = 12.0 + title.size().y + 8.0 + 10.0;
        if let Some(e) = &error {
            rest += e.size().y + 8.0;
        }
        for l in &labels {
            rest += l.size().y + 2.0 + FIELD_H + 8.0;
        }
        if self.check.is_some() {
            rest += CHECK_H + 8.0;
        }
        let buttons_h =
            rows.len() as f32 * BUTTON_H + rows.len().saturating_sub(1) as f32 * BUTTON_GAP;
        rest += buttons_h + 12.0;
        // The dialog may reach over the block; a long text scrolls in the space left.
        let placed = fit::place(
            body,
            area,
            vec2(width, rest + text_h),
            fit::HAlign::Center,
            8.0,
        );
        let rect = placed.rect;
        let view_h = text_view_height(text_h, rest, rect.height());
        let max_scroll = (text_h - view_h).max(0.0);
        let over = ui
            .input(|i| i.pointer.hover_pos())
            .is_some_and(|pos| rect.contains(pos));
        if over && max_scroll > 0.0 {
            self.text_scroll -= ui.input(|i| i.smooth_scroll_delta.y);
        }
        self.text_scroll = self.text_scroll.clamp(0.0, max_scroll);
        let p = &p.with_clip_rect(rect);
        p.rect_filled(rect, style::round(style::RADIUS), BG);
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
        let mut y = rect.min.y + 12.0;
        let h = title.size().y;
        if !self.icon.is_empty() {
            crate::icons::paint(
                p,
                self.icon,
                pos2(left + 8.0, y + h.min(20.0) / 2.0),
                14.5,
                title_color.c(),
            );
        }
        p.galley(pos2(left + icon_w, y), title, title_color.c());
        y += h + 8.0;
        let view = Rect::from_min_size(pos2(left, y), vec2(inner_w, view_h));
        p.with_clip_rect(view.intersect(rect)).galley(
            pos2(left, y - self.text_scroll),
            text,
            TEXT.c(),
        );
        if max_scroll > 0.0 {
            // Thin scroll bar at the right edge of the text.
            let track = Rect::from_min_size(pos2(rect.max.x - 8.0, y), vec2(3.0, view_h));
            let thumb_h = (view_h * view_h / text_h).max(12.0);
            let thumb_y = track.min.y + (view_h - thumb_h) * self.text_scroll / max_scroll;
            p.rect_filled(track, 1.5, BUTTON_BG);
            p.rect_filled(
                Rect::from_min_size(pos2(track.min.x, thumb_y), vec2(3.0, thumb_h)),
                1.5,
                DIM,
            );
        }
        y += view_h + 10.0;
        if let Some(e) = error {
            let h = e.size().y;
            p.galley(pos2(left, y), e, WARN_TITLE.c());
            y += h + 8.0;
        }

        let mut action = None;
        let focused_field = self.focused_field();
        let focused_button = self.focused_button();
        // egui's text fields; a hidden answer is masked and keeps no undo history.
        let owner = Id::unique(("dlg-fields", id));
        let mut wui = crate::inputs::child_ui(ui, owner, rect, rect);
        let mut ids = Vec::with_capacity(self.fields.len());
        let mut clicked = None;
        for (i, label) in labels.into_iter().enumerate() {
            let h = label.size().y;
            p.galley(pos2(left, y), label, DIM.c());
            y += h + 2.0;
            let r = Rect::from_min_size(pos2(left, y), vec2(inner_w, FIELD_H));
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
            y += FIELD_H + 8.0;
        }
        if let Some(i) = clicked {
            self.cursor = i;
        }
        let want = match self.focused_field() {
            Some(i) if active && clicked.is_none() => crate::inputs::Want::Field(field_id(id, i)),
            _ if clicked.is_some() => crate::inputs::Want::Keep,
            _ => crate::inputs::Want::Nothing,
        };
        crate::inputs::sync_focus(ui.ctx(), owner, &ids, want);
        if let Some(c) = &self.check {
            let row = Rect::from_min_size(pos2(left, y), vec2(inner_w, CHECK_H));
            let resp = ui.interact(row, Id::unique(("dlg-check", id)), Sense::CLICK);
            let focused = self.cursor == self.fields.len();
            let bx = Rect::from_center_size(pos2(left + 8.0, row.center().y), vec2(14.0, 14.0));
            p.rect_filled(bx, 2.0, FIELD_BG);
            p.rect_stroke(
                bx,
                2.0,
                Stroke::new(1.0, if focused { style::accent() } else { DIM.c() }),
                StrokeKind::Inside,
            );
            if c.checked {
                // Drawn as lines: the check mark glyph is no part of the UI font.
                let c0 = bx.center();
                p.add(egui::Shape::line(
                    vec![
                        c0 + vec2(-3.5, 0.5),
                        c0 + vec2(-1.0, 3.0),
                        c0 + vec2(3.5, -3.0),
                    ],
                    Stroke::new(1.6, TEXT.c()),
                ));
            }
            let label = p.layout_t(&c.label, font.clone(), TEXT.c(), inner_w - 24.0);
            let lh = label.size().y;
            p.galley(
                pos2(left + 22.0, row.center().y - lh / 2.0),
                label,
                TEXT.c(),
            );
            if focused && active {
                p.rect_stroke(
                    row,
                    style::round(style::RADIUS_SM),
                    Stroke::new(1.0, style::accent()),
                    StrokeKind::Outside,
                );
            }
            if resp.clicked() {
                self.cursor = self.fields.len();
                self.toggle_check();
            }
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
                    DANGER_BG
                } else if resp.hovered() && enabled {
                    BUTTON_HOVER
                } else {
                    BUTTON_BG
                };
                p.rect_filled(r, style::round(style::RADIUS_SM), fill);
                if focused_button == Some(i) {
                    p.rect_stroke(
                        r,
                        style::round(style::RADIUS_SM),
                        Stroke::new(1.5, style::accent()),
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

/// Height of the visible part of the text: all of it if the dialog (`rest` plus the text)
/// fits in `avail`, else what is left, but at least [`MIN_TEXT_H`] (or the whole short text).
fn text_view_height(text_h: f32, rest: f32, avail: f32) -> f32 {
    let left = avail - rest;
    if left >= text_h {
        text_h
    } else {
        left.max(MIN_TEXT_H.min(text_h))
    }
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
        assert!(de(&d.form.text).contains("SHA256:new"));
        assert!(de(&d.form.text).contains("SHA256:old"));
        assert!(de(&d.form.text).contains("Zeile 7"));
        assert!(en(&d.form.text).contains("line 7"));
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
            assert!(text.contains("SHA256:new"), "{text}");
        }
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
    fn long_text_shrinks_to_the_space_left() {
        assert_eq!(text_view_height(100.0, 150.0, 400.0), 100.0);
        assert_eq!(text_view_height(300.0, 150.0, 350.0), 200.0);
        // Window too small: a minimum of the text stays visible.
        assert_eq!(text_view_height(300.0, 150.0, 160.0), MIN_TEXT_H);
        assert_eq!(text_view_height(20.0, 150.0, 160.0), 20.0);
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

    #[test]
    fn page_keys_scroll_the_text() {
        let mut f = password_form();
        f.key(egui::Key::PageDown, egui::Modifiers::NONE);
        assert_eq!(f.text_scroll, TEXT_PAGE);
        f.key(egui::Key::PageUp, egui::Modifiers::NONE);
        assert_eq!(f.text_scroll, 0.0);
    }

    #[test]
    fn field_debug_hides_the_value() {
        let mut f = Field::new(tx("Passwort"), false);
        f.value.push_str("geheim");
        assert!(!format!("{f:?}").contains("geheim"));
    }
}
