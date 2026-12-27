//! The fields of the edit form: their identities and groups, the choices of the selection fields, and the helpers that turn settings into field values and back.

use tangram_i18n::{Text, t};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FieldId {
    Name,
    Host,
    User,
    Port,
    Identity,
    ProxyJump,
    Shell,
    Font,
    FontSize,
    Theme,
    /// Named secret with the password, chosen from a list.
    PasswordSecret,
    /// Named secret with the key passphrase, chosen from a list.
    PassphraseSecret,
    /// Remote helper: ask / use / never (`helper`).
    Helper,
    /// Updates of the helper: automatic / ask every time (`helper_update`).
    HelperUpdate,
    /// Durable sessions on / off (`durable`).
    Durable,
    /// When a detached durable session ends (`durable_orphan`).
    DurableOrphan,
    /// Tags of the connection (separated by spaces or commas); a text field with suggestions.
    Tags,
    /// Where new blocks of the connection open (`open_in_tab`): as in the settings / in a tab / beside the active block.
    OpenInTab,
    /// RDP form: Windows domain.
    Domain,
    /// RDP form: the password to remember (masked, empty = unchanged).
    Password,
    /// RDP form: remember the password in the secret store (Ja/Nein).
    Remember,
    /// RDP form: keyboard layout.
    Keyboard,
    /// RDP form: share the text clipboard.
    Clipboard,
    /// RDP form: send the navigation keys to the session.
    NavKeys,
    /// RDP form: keep or forget the pinned server certificate.
    Fingerprint,
    /// RDP form: allow the insecure legacy encryption (RC4 without TLS).
    LegacySecurity,
    /// RDP form: send the user name before TLS (for a connection broker).
    SendUserName,
    /// Not a value: the row "Erweitert" that folds the rarely needed fields of the form in and out.
    Advanced,
    /// Form of several connections: what the field "Tags" does (add, remove, replace).
    TagMode,
    /// Form of the overrides of a connection of a linked file: bind the chosen secret to the current target.
    Rebind,
    /// Whom the form's connection is for: only me (own connection, override) or everyone using a connection file.
    AppliesTo,
    /// Copy form: the connection file to copy into (or "Neue Datei anlegen …").
    CopyFile,
    /// Copy form: path of the new file.
    CopyPath,
    /// Copy form: name of the new file's block.
    CopyName,
    /// Copy form: take the user name along.
    CopyUser,
    /// Copy form: take the key file along.
    CopyKey,
    /// Copy form: what happens with a name the file has already.
    CopySame,
    CopyMove,
    /// Copy form: what goes along with one connection (only shown).
    Preview,
}

/// The groups of the SSH and RDP forms, in the order they are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum FormGroup {
    /// Host, user, port, name, tags.
    Connection,
    /// Key file, domain, password and secrets.
    SignIn,
    /// Folded away until it is opened (or holds values or an error).
    Advanced,
}

impl FieldId {
    /// The group of the field and its place in it (the order of the form).
    pub(super) fn slot(self) -> (FormGroup, u8) {
        use FormGroup::{Advanced, Connection, SignIn};
        match self {
            Self::AppliesTo => (Connection, 0),
            Self::Host => (Connection, 1),
            Self::User => (Connection, 2),
            Self::Port => (Connection, 3),
            Self::Name => (Connection, 4),
            Self::Tags => (Connection, 5),
            Self::TagMode => (Connection, 6),
            Self::CopyFile => (Connection, 7),
            Self::CopyPath => (Connection, 8),
            Self::CopyName => (Connection, 9),
            Self::CopyUser => (Connection, 10),
            Self::CopyKey => (Connection, 11),
            Self::CopySame => (Connection, 12),
            Self::CopyMove => (Connection, 13),
            Self::Preview => (Connection, 13),
            Self::Identity => (SignIn, 0),
            Self::Domain => (SignIn, 1),
            Self::Password => (SignIn, 2),
            Self::Remember => (SignIn, 3),
            Self::PasswordSecret => (SignIn, 4),
            Self::Rebind => (SignIn, 5),
            Self::PassphraseSecret => (SignIn, 6),
            Self::Advanced => (Advanced, 0),
            Self::ProxyJump => (Advanced, 1),
            Self::Shell => (Advanced, 2),
            Self::Font => (Advanced, 3),
            Self::FontSize => (Advanced, 4),
            Self::Theme => (Advanced, 5),
            Self::Helper => (Advanced, 6),
            Self::HelperUpdate => (Advanced, 7),
            Self::Durable => (Advanced, 8),
            Self::DurableOrphan => (Advanced, 9),
            Self::Keyboard => (Advanced, 10),
            Self::Clipboard => (Advanced, 11),
            Self::NavKeys => (Advanced, 12),
            Self::LegacySecurity => (Advanced, 13),
            Self::SendUserName => (Advanced, 14),
            Self::OpenInTab => (Advanced, 15),
            Self::Fingerprint => (Advanced, 16),
        }
    }

    pub(crate) fn group(self) -> FormGroup {
        self.slot().0
    }
}

/// The pseudo field that opens and closes the group "Erweitert".
pub(super) fn advanced_field() -> FormField {
    FormField {
        id: FieldId::Advanced,
        label: t::conn::group_advanced(),
        value: String::new(),
        placeholder: Text::data(String::new()),
        error: None,
        choices: None,
        switch: None,
    }
}

/// Whether a field holds a value the user set (then the group "Erweitert" starts open).
pub(super) fn field_is_set(f: &FormField) -> bool {
    match f.id {
        FieldId::Advanced => false,
        // "Forget the certificate" is an action, off by default.
        FieldId::Fingerprint => f.value == SWITCH_ON,
        _ => !f.value.trim().is_empty(),
    }
}

type PickRx = std::sync::mpsc::Receiver<crate::filedlg::Answer>;

/// The file dialog of the key file: its answer arrives on a channel (shared by the clones of the form).
#[derive(Clone)]
pub(crate) struct KeyPick(pub std::sync::Arc<std::sync::Mutex<PickRx>>);

impl std::fmt::Debug for KeyPick {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyPick")
    }
}

impl KeyPick {
    /// The answer, once it is there.
    pub fn poll(&self) -> Option<crate::filedlg::Answer> {
        self.0.lock().ok()?.try_recv().ok()
    }
}

/// Values of the helper fields (language-neutral keys; the labels come from the catalog). The empty
/// value is the default, shown as the placeholder.
pub(super) const HELPER_USE: &str = "use";
pub(super) const HELPER_NEVER: &str = "never";

/// Values of the durable fields (empty = default: ask at every new shell).
pub(super) const DURABLE_ALWAYS: &str = "always";
pub(super) const DURABLE_NEVER: &str = "never";
pub(super) const ORPHAN_CHOICES: [(&str, tangram_config::DurableOrphan); 4] = [
    ("never", tangram_config::DurableOrphan::Never),
    ("day", tangram_config::DurableOrphan::Day),
    ("week", tangram_config::DurableOrphan::Week),
    ("month", tangram_config::DurableOrphan::Month),
];

pub(super) fn durable_text(v: Option<bool>) -> String {
    match v {
        Some(true) => DURABLE_ALWAYS.to_owned(),
        Some(false) => DURABLE_NEVER.to_owned(),
        None => String::new(),
    }
}

/// `durable` of the entry for the value `key` of the field.
pub(super) fn durable_of(key: &str) -> Option<bool> {
    match key {
        DURABLE_ALWAYS => Some(true),
        DURABLE_NEVER => Some(false),
        _ => None,
    }
}

pub(super) fn orphan_text(v: Option<tangram_config::DurableOrphan>) -> String {
    ORPHAN_CHOICES
        .iter()
        .find(|(_, o)| Some(*o) == v)
        .map_or_else(String::new, |(k, _)| (*k).to_owned())
}

pub(super) fn helper_text(v: Option<bool>) -> String {
    match v {
        Some(true) => HELPER_USE.to_owned(),
        Some(false) => HELPER_NEVER.to_owned(),
        None => String::new(),
    }
}

/// The switch "ask before every update": on = `ask`, off = `auto` (what the file says).
pub(super) fn update_text(v: Option<tangram_config::HelperUpdate>) -> String {
    switch_text(v.map(|u| u == tangram_config::HelperUpdate::Ask))
}

/// One possible value of a selection field.
#[derive(Debug, Clone)]
pub(crate) struct FieldChoice {
    /// What the field's `value` is when this is chosen (`""` = none: the placeholder is shown).
    pub value: String,
    /// The shown text; `None`: the value itself (a name from the data).
    pub label: Option<Text>,
}

impl FieldChoice {
    /// The empty choice (shown as the placeholder).
    pub fn none() -> Self {
        Self {
            value: String::new(),
            label: None,
        }
    }

    /// A choice with a fixed key and a catalog text.
    pub fn keyed(value: &str, label: Text) -> Self {
        Self {
            value: value.to_owned(),
            label: Some(label),
        }
    }

    /// A choice that is shown as it is (a name from the data).
    pub fn named(value: String) -> Self {
        Self { value, label: None }
    }
}

pub(super) fn helper_choices() -> Vec<FieldChoice> {
    vec![
        FieldChoice::none(),
        FieldChoice::keyed(HELPER_USE, t::conn::helper_use()),
        FieldChoice::keyed(HELPER_NEVER, t::conn::helper_never()),
    ]
}

pub(super) fn durable_choices() -> Vec<FieldChoice> {
    vec![
        FieldChoice::none(),
        FieldChoice::keyed(DURABLE_ALWAYS, t::conn::durable_always()),
        FieldChoice::keyed(DURABLE_NEVER, t::conn::durable_never()),
    ]
}

pub(super) fn orphan_choices() -> Vec<FieldChoice> {
    vec![
        FieldChoice::none(),
        FieldChoice::keyed("never", t::conn::orphan_never()),
        FieldChoice::keyed("day", t::conn::orphan_day()),
        FieldChoice::keyed("week", t::conn::orphan_week()),
        FieldChoice::keyed("month", t::conn::orphan_month()),
    ]
}

/// Values of the field "Neue Blöcke öffnen" (empty = as in the settings).
const OPEN_TAB: &str = "tab";
const OPEN_BESIDE: &str = "beside";

/// The value of the field for `open_in_tab` of the entry.
pub(crate) fn open_in_tab_text(v: Option<tangram_config::OpenInTab>) -> String {
    v.map_or_else(String::new, |o| o.as_str().to_owned())
}

/// `open_in_tab` of the entry for the value of the field.
pub(crate) fn open_in_tab_of(value: &str) -> Option<tangram_config::OpenInTab> {
    match value {
        OPEN_TAB => Some(tangram_config::OpenInTab::Tab),
        OPEN_BESIDE => Some(tangram_config::OpenInTab::Beside),
        _ => None,
    }
}

/// The selection "Neue Blöcke öffnen" of the forms of SSH, RDP and WSL connections.
pub(crate) fn open_in_tab_field(v: Option<tangram_config::OpenInTab>) -> FormField {
    FormField {
        id: FieldId::OpenInTab,
        label: t::conn::label_open_in_tab(),
        value: open_in_tab_text(v),
        placeholder: t::conn::ph_open_in_tab(),
        error: None,
        choices: Some(vec![
            FieldChoice::none(),
            FieldChoice::keyed(OPEN_TAB, t::conn::open_in_tab_tab()),
            FieldChoice::keyed(OPEN_BESIDE, t::conn::open_in_tab_beside()),
        ]),
        switch: None,
    }
}

/// The text field "Tags" (the suggestions come from `EditForm::known_tags`).
pub(crate) fn tags_field(value: String) -> FormField {
    FormField {
        id: FieldId::Tags,
        label: t::conn::label_tags(),
        value,
        placeholder: t::conn::ph_tags(),
        error: None,
        choices: None,
        switch: None,
    }
}

#[derive(Debug, Clone)]
pub(crate) struct FormField {
    pub id: FieldId,
    pub label: Text,
    pub value: String,
    /// Dim text of an empty field: the value of `~/.ssh/config`, or what applies if empty.
    pub placeholder: Text,
    pub error: Option<Text>,
    /// A selection instead of free text: the possible values (`""` = none). In the app it is an
    /// `inputs::Dropdown` (Up/Down, F4/Alt+Down, type-ahead or a click; Space and Left/Right do nothing, like
    /// a Windows drop-down); `ConnView::key` cycles with Space/Left/Right only without egui focus.
    pub choices: Option<Vec<FieldChoice>>,
    /// A two-valued option shown as a switch: the value when the field is empty. The
    /// field's `value` is `""` (never touched: the key stays as it was), `"1"` (on) or `"0"` (off).
    pub switch: Option<bool>,
}

/// `value` of a switch field that is on / off.
pub(crate) const SWITCH_ON: &str = "1";
pub(crate) const SWITCH_OFF: &str = "0";

impl FormField {
    /// The effective state of a switch field (an untouched one shows its default).
    pub fn switch_on(&self) -> bool {
        match self.value.as_str() {
            SWITCH_ON => true,
            SWITCH_OFF => false,
            _ => self.switch.unwrap_or(false),
        }
    }

    /// The text a choice is shown with: its label, the placeholder for the empty choice, else the value.
    pub fn choice_text(&self, c: &FieldChoice) -> Text {
        match (&c.label, c.value.is_empty()) {
            (Some(l), _) => l.clone(),
            (None, true) => self.placeholder.clone(),
            (None, false) => Text::data(c.value.clone()),
        }
    }

    /// Sets the switch of the field; the value is written from then on.
    pub fn set_switch(&mut self, on: bool) {
        self.value = if on { SWITCH_ON } else { SWITCH_OFF }.to_owned();
        self.error = None;
    }
}

/// Field value of a switch for an optional boolean (`None`: untouched).
pub(crate) fn switch_text(v: Option<bool>) -> String {
    match v {
        Some(true) => SWITCH_ON.to_owned(),
        Some(false) => SWITCH_OFF.to_owned(),
        None => String::new(),
    }
}

/// The optional boolean of a switch field value (`None`: untouched).
pub(crate) fn switch_of(text: &str) -> Option<bool> {
    match text {
        SWITCH_ON => Some(true),
        SWITCH_OFF => Some(false),
        _ => None,
    }
}

/// Placeholder of an empty secret selection.
pub(super) fn no_secret() -> Text {
    t::conn::ph_no_secret()
}
