//! The edit form of an own SSH connection (or the deviations for a host of `~/.ssh/config`): building it, its keyboard handling and its validation.

use super::{
    FieldChoice, FieldId, FormField, FormGroup, HELPER_NEVER, HELPER_USE, KeyPick, MultiForm,
    ORPHAN_CHOICES, advanced_field, durable_choices, durable_of, durable_text, field_is_set, guard,
    helper_choices, helper_text, no_secret, open_in_tab_field, open_in_tab_of, open_in_tab_text,
    orphan_choices, orphan_text, rdp_form, switch_of, tags_field, team_file, team_form,
    update_text,
};
use eframe::egui;
use tangram_config::{ConnectionEntry, ConnectionKind, ConnectionSource, Connections, OwnSsh};
use tangram_i18n::{Text, t};

/// What a key or click in the form wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FormOutcome {
    Save,
    Cancel,
}

/// What the validation needs to know.
#[derive(Debug, Clone, Default)]
pub(crate) struct ValidateCtx {
    /// Names of the own entries (`connections.toml`).
    pub own_names: Vec<String>,
    /// Names of the colour schemes.
    pub themes: Vec<String>,
    /// Names of the own RDP entries (`connections.toml`).
    pub rdp_names: Vec<String>,
}

/// The form to create or change an own SSH connection (or the deviations for a host of
/// `~/.ssh/config`).
#[derive(Debug, Clone)]
pub(crate) struct EditForm {
    pub title: Text,
    /// Name of the entry being changed; `None`: a new one.
    pub original: Option<String>,
    /// Where the entry comes from (`None`: new).
    pub source: Option<ConnectionSource>,
    /// The entry before editing: fields without a form field are kept.
    pub(super) base: OwnSsh,
    pub fields: Vec<FormField>,
    /// Keyboard position: the fields, then "Speichern" and "Abbrechen".
    pub cursor: usize,
    /// Shown in red above the buttons (e.g. the file could not be written).
    pub error: Option<Text>,
    /// Scroll offset of the field rows in pixels (wheel, scroll bar, keyboard focus).
    pub scroll_y: f32,
    /// Keyboard position the rows were last scrolled to (the focused row is brought into view
    /// when `cursor` differs).
    pub scrolled_to: Option<usize>,
    /// Set for the form of an RDP connection (`rdp_form.rs`); `base` is unused then.
    pub rdp: Option<rdp_form::RdpMeta>,
    /// Set for the form of a WSL distribution (its name): only the tags can be changed.
    pub wsl: Option<String>,
    /// The tags in use: suggestions for the field "Tags".
    pub known_tags: Vec<String>,
    /// The fields are shown in groups (`arrange`); not so for the form of a WSL distribution.
    pub grouped: bool,
    /// The group "Erweitert" is open.
    pub advanced_open: bool,
    /// The file dialog for the key file is open.
    pub key_pick: Option<KeyPick>,
    /// Set for the form of several connections ("n Verbindungen bearbeiten"): which fields are written for all.
    pub multi: Option<Box<MultiForm>>,
    /// Set for the form of the overrides of a connection of a linked file.
    pub team: Option<team_form::TeamMeta>,
    /// Set for a form that writes into a linked connection file (a connection "für alle", "Gilt für" of a new
    /// connection, a copy into a file).
    pub file: Option<Box<team_file::FileForm>>,
    /// Set for the form of one connection of a file that may be changed: "Gilt für" switches between the user's own
    /// overrides and the file itself, which are two different forms.
    pub pair: Option<Box<guard::AppliesPair>>,
    /// The values the form showed when it opened: a form that still has them is closed by Esc without a question.
    pub baseline: Option<guard::Baseline>,
}

impl Drop for EditForm {
    /// The typed RDP password does not stay in memory after the form is closed.
    fn drop(&mut self) {
        use zeroize::Zeroize;
        for f in &mut self.fields {
            if f.id == FieldId::Password {
                f.value.zeroize();
            }
        }
    }
}

pub(super) const NAME_FORBIDDEN: &[char] = &['*', '?', '!', ','];

/// The name of a copy of `id`: `id-copy`, `id-copy-2` … the first one not in `taken` (ignoring case). Names take no
/// blanks, so the word is attached with a hyphen.
pub(super) fn copy_name(id: &str, taken: &[String]) -> String {
    let base = format!("{id}-{}", t::conn::duplicate_suffix().resolve());
    let mut name = base.clone();
    let mut n = 2;
    while taken.iter().any(|x| x.eq_ignore_ascii_case(&name)) {
        name = format!("{base}-{n}");
        n += 1;
    }
    name
}

/// The placeholders of the form of an SSH entry: the values of `~/.ssh/config` alone (without the deviations stored
/// here), or the general hints when the entry is an own one.
fn config_placeholders(
    entry: &ConnectionEntry,
    connections: &Connections,
    from_config: bool,
) -> (Text, Text, Text, Text, Text) {
    let (mut ph_host, mut ph_user, mut ph_port, mut ph_key, mut ph_jump) = (
        t::conn::ph_host(),
        t::conn::ph_user(),
        Text::data("22"),
        t::conn::ph_identity(),
        t::conn::ph_proxy_jump(),
    );
    if from_config {
        let mut plain = connections.clone();
        plain.own = tangram_config::OwnConnections::default();
        if let Ok(h) = plain.resolve_ssh(&entry.id) {
            ph_host = Text::data(h.hostname.clone());
            if !h.user.is_empty() {
                ph_user = Text::data(h.user.clone());
            }
            ph_port = Text::data(h.port.to_string());
            if let Some(k) = h.identity_files.first() {
                ph_key = Text::data(k.display().to_string());
            }
        }
        if let Some(j) = plain
            .ssh_config
            .lookup(&entry.id)
            .first_value("proxyjump")
            .filter(|j| !j.eq_ignore_ascii_case("none"))
        {
            ph_jump = Text::data(j.to_owned());
        }
    }
    (ph_host, ph_user, ph_port, ph_key, ph_jump)
}

impl EditForm {
    fn fields(values: [(FieldId, Text, String, Text); 12]) -> Vec<FormField> {
        let mut out: Vec<FormField> = values
            .into_iter()
            .map(|(id, label, value, placeholder)| {
                let choice = matches!(
                    id,
                    FieldId::PasswordSecret | FieldId::PassphraseSecret | FieldId::Theme
                );
                FormField {
                    id,
                    label,
                    choices: choice.then(|| vec![FieldChoice::none()]),
                    switch: None,
                    value,
                    placeholder,
                    error: None,
                }
            })
            .collect();
        out.insert(1, tags_field(String::new()));
        // The helper settings, from `base` via `with_helper`.
        out.push(FormField {
            id: FieldId::Helper,
            label: t::conn::label_helper(),
            value: String::new(),
            placeholder: t::conn::ph_helper_ask(),
            error: None,
            choices: Some(helper_choices()),
            switch: None,
        });
        out.push(FormField {
            id: FieldId::HelperUpdate,
            label: t::conn::label_helper_update(),
            value: String::new(),
            placeholder: t::conn::ph_helper_update(),
            error: None,
            choices: None,
            switch: Some(false),
        });
        out.push(FormField {
            id: FieldId::Durable,
            label: t::conn::label_durable(),
            value: String::new(),
            placeholder: t::conn::ph_durable_ask(),
            error: None,
            choices: Some(durable_choices()),
            switch: None,
        });
        out.push(FormField {
            id: FieldId::DurableOrphan,
            label: t::conn::label_orphan(),
            value: String::new(),
            placeholder: t::conn::ph_orphan_never(),
            error: None,
            choices: Some(orphan_choices()),
            switch: None,
        });
        out.push(open_in_tab_field(None));
        out
    }

    /// The tags in use, offered while typing the tags.
    pub fn with_tags(mut self, known: Vec<String>) -> Self {
        self.known_tags = known;
        self
    }

    /// The suggestions for the tag typed last.
    ///
    /// All of them, the most used first (the form shows as many as fit and counts the rest). The field is taken as
    /// typed, not trimmed: after "web " the next tag is being typed, so all tags not yet in the field are offered.
    pub fn tag_suggestions(&self) -> Vec<String> {
        let typed = self
            .fields
            .iter()
            .find(|f| f.id == FieldId::Tags)
            .map_or("", |f| f.value.trim_start());
        tangram_config::tag_suggestions(&self.known_tags, typed, usize::MAX)
    }

    /// The form of a WSL distribution: its name (fixed) and its tags.
    pub fn edit_wsl(
        entry: &ConnectionEntry,
        open_in_tab: Option<tangram_config::OpenInTab>,
    ) -> Self {
        let name = Text::data(entry.name.clone());
        Self {
            title: t::conn::title_edit(name),
            original: Some(entry.id.clone()),
            source: Some(ConnectionSource::Wsl),
            base: OwnSsh::default(),
            fields: vec![
                FormField {
                    id: FieldId::Name,
                    label: t::conn::label_name(),
                    value: entry.id.clone(),
                    placeholder: Text::data(String::new()),
                    error: None,
                    choices: None,
                    switch: None,
                },
                tags_field(tangram_config::tags_text(&entry.tags)),
                open_in_tab_field(open_in_tab),
            ],
            cursor: 1,
            error: None,
            scroll_y: 0.0,
            scrolled_to: None,
            rdp: None,
            wsl: Some(entry.id.clone()),
            known_tags: Vec::new(),
            grouped: false,
            advanced_open: false,
            key_pick: None,
            multi: None,
            team: None,
            file: None,
            pair: None,
            baseline: None,
        }
    }

    /// Shows the helper settings of `base` in their fields.
    fn with_helper(mut self) -> Self {
        let (h, u) = (
            helper_text(self.base.helper),
            update_text(self.base.helper_update),
        );
        let (d, o) = (
            durable_text(self.base.durable),
            orphan_text(self.base.durable_orphan),
        );
        for f in &mut self.fields {
            match f.id {
                FieldId::Helper => f.value.clone_from(&h),
                FieldId::HelperUpdate => f.value.clone_from(&u),
                FieldId::Durable => f.value.clone_from(&d),
                FieldId::DurableOrphan => f.value.clone_from(&o),
                FieldId::Tags => f.value = tangram_config::tags_text(&self.base.tags),
                FieldId::OpenInTab => f.value = open_in_tab_text(self.base.open_in_tab),
                _ => {}
            }
        }
        self
    }

    /// Fills the secret selections with the names of the named secrets. A name the entry
    /// refers to that no longer exists stays selectable (and is marked).
    pub fn with_secrets(mut self, names: &[String]) -> Self {
        for f in &mut self.fields {
            if !matches!(f.id, FieldId::PasswordSecret | FieldId::PassphraseSecret) {
                continue;
            }
            let Some(choices) = &mut f.choices else {
                continue;
            };
            *choices = std::iter::once(FieldChoice::none())
                .chain(names.iter().cloned().map(FieldChoice::named))
                .collect();
            f.placeholder = if names.is_empty() {
                t::conn::ph_no_secrets_yet()
            } else {
                no_secret()
            };
            if !f.value.is_empty() && !names.contains(&f.value) {
                choices.push(FieldChoice::named(f.value.clone()));
                f.error = Some(t::conn::err_secret_missing(Text::data(f.value.clone())));
            }
        }
        self
    }

    /// Fills the selection of the terminal colour scheme with the names of all schemes. The
    /// first choice is empty and means "Standard" (the global scheme). A scheme the entry
    /// names that no longer exists (deleted, renamed) counts as "Standard", without an error;
    /// saving the entry then drops the stale name.
    pub fn with_themes(mut self, names: &[String]) -> Self {
        for f in &mut self.fields {
            if f.id != FieldId::Theme {
                continue;
            }
            f.choices = Some(
                std::iter::once(FieldChoice::none())
                    .chain(names.iter().cloned().map(FieldChoice::named))
                    .collect(),
            );
            f.placeholder = t::conn::ph_theme_default();
            if let Some(n) = names.iter().find(|n| n.eq_ignore_ascii_case(&f.value)) {
                f.value.clone_from(n);
            } else {
                f.value.clear();
            }
        }
        self
    }

    /// Goes to the next (previous) value of selection field `i`.
    pub fn cycle(&mut self, i: usize, forward: bool) {
        self.touch(i);
        let Some(f) = self.fields.get_mut(i) else {
            return;
        };
        if f.switch.is_some() {
            let on = f.switch_on();
            f.set_switch(!on);
            return;
        }
        let Some(choices) = &f.choices else {
            return;
        };
        let n = choices.len();
        if n == 0 {
            return;
        }
        let at = choices.iter().position(|c| c.value == f.value).unwrap_or(0);
        let next = if forward {
            (at + 1) % n
        } else {
            (at + n - 1) % n
        };
        f.value = choices[next].value.clone();
        f.error = None;
    }

    /// Whether the focused field is a selection.
    fn on_choice(&self) -> Option<usize> {
        self.fields
            .get(self.cursor)
            .is_some_and(|f| f.choices.is_some() || f.switch.is_some())
            .then_some(self.cursor)
    }

    /// A new, empty own connection.
    pub fn new_entry() -> Self {
        let f = |id, label, ph| (id, label, String::new(), ph);
        Self {
            title: t::conn::title_new_ssh(),
            original: None,
            source: None,
            base: OwnSsh::default(),
            fields: Self::fields([
                f(FieldId::Name, t::conn::label_name(), t::conn::ph_name_ssh()),
                f(FieldId::Host, t::conn::label_host(), t::conn::ph_host()),
                f(FieldId::User, t::conn::label_user(), t::conn::ph_user()),
                f(FieldId::Port, t::conn::label_port(), Text::data("22")),
                f(
                    FieldId::Identity,
                    t::conn::label_identity(),
                    t::conn::ph_identity(),
                ),
                f(
                    FieldId::ProxyJump,
                    t::conn::label_proxy_jump(),
                    t::conn::ph_proxy_jump(),
                ),
                f(FieldId::Shell, t::conn::label_shell(), t::conn::ph_shell()),
                f(FieldId::Font, t::conn::label_font(), t::conn::ph_font()),
                f(
                    FieldId::FontSize,
                    t::conn::label_font_size(),
                    t::conn::ph_font_size(),
                ),
                f(
                    FieldId::Theme,
                    t::conn::label_theme(),
                    t::conn::ph_default(),
                ),
                f(
                    FieldId::PasswordSecret,
                    t::conn::label_password_secret(),
                    no_secret(),
                ),
                f(
                    FieldId::PassphraseSecret,
                    t::conn::label_passphrase_secret(),
                    no_secret(),
                ),
            ]),
            cursor: 0,
            error: None,
            scroll_y: 0.0,
            scrolled_to: None,
            rdp: None,
            wsl: None,
            known_tags: Vec::new(),
            grouped: false,
            advanced_open: false,
            key_pick: None,
            multi: None,
            team: None,
            file: None,
            pair: None,
            baseline: None,
        }
        .arrange()
    }

    /// Edits an SSH entry of the list: an own one, or a host of `~/.ssh/config` (then the
    /// fields hold the deviations; its values are the placeholders).
    pub fn edit(entry: &ConnectionEntry, connections: &Connections) -> Self {
        let own = connections.own.find_ssh(&entry.id).cloned();
        let base = own.unwrap_or_else(|| OwnSsh {
            name: entry.id.clone(),
            ..OwnSsh::default()
        });
        let from_config = entry.source != ConnectionSource::Own;
        let (ph_host, ph_user, ph_port, ph_key, ph_jump) =
            config_placeholders(entry, connections, from_config);
        let v = |o: &Option<String>| o.clone().unwrap_or_default();
        let f = |id, label, value: String, ph: Text| (id, label, value, ph);
        let name = Text::data(entry.name.clone());
        let mut form = Self {
            title: match entry.source {
                ConnectionSource::Own => t::conn::title_edit(name),
                _ => t::conn::title_overrides(name),
            },
            original: Some(entry.id.clone()),
            source: Some(entry.source),
            fields: Self::fields([
                f(
                    FieldId::Name,
                    t::conn::label_name(),
                    entry.id.clone(),
                    Text::data(String::new()),
                ),
                f(FieldId::Host, t::conn::label_host(), v(&base.host), ph_host),
                f(FieldId::User, t::conn::label_user(), v(&base.user), ph_user),
                f(
                    FieldId::Port,
                    t::conn::label_port(),
                    base.port.map(|p| p.to_string()).unwrap_or_default(),
                    ph_port,
                ),
                f(
                    FieldId::Identity,
                    t::conn::label_identity(),
                    v(&base.identity_file),
                    ph_key,
                ),
                f(
                    FieldId::ProxyJump,
                    t::conn::label_proxy_jump(),
                    v(&base.proxy_jump),
                    ph_jump,
                ),
                f(
                    FieldId::Shell,
                    t::conn::label_shell(),
                    v(&base.shell),
                    t::conn::ph_shell(),
                ),
                f(
                    FieldId::Font,
                    t::conn::label_font(),
                    v(&base.font_family),
                    t::conn::ph_font(),
                ),
                f(
                    FieldId::FontSize,
                    t::conn::label_font_size(),
                    base.font_size.map(|s| s.to_string()).unwrap_or_default(),
                    t::conn::ph_font_size(),
                ),
                f(
                    FieldId::Theme,
                    t::conn::label_theme(),
                    v(&base.theme),
                    t::conn::ph_default(),
                ),
                f(
                    FieldId::PasswordSecret,
                    t::conn::label_password_secret(),
                    v(&base.password_secret),
                    no_secret(),
                ),
                f(
                    FieldId::PassphraseSecret,
                    t::conn::label_passphrase_secret(),
                    v(&base.passphrase_secret),
                    no_secret(),
                ),
            ]),
            base,
            cursor: 1,
            error: None,
            scroll_y: 0.0,
            scrolled_to: None,
            rdp: None,
            wsl: None,
            known_tags: Vec::new(),
            grouped: false,
            advanced_open: false,
            key_pick: None,
            multi: None,
            team: None,
            file: None,
            pair: None,
            baseline: None,
        }
        .with_helper()
        .arrange();
        form.cursor = 0;
        form
    }

    /// A new own SSH connection with the values of the own entry `entry` ("Duplizieren"): the name is free
    /// (`taken`: the names in use), nothing is written until the form is saved.
    pub fn duplicate(entry: &ConnectionEntry, connections: &Connections, taken: &[String]) -> Self {
        let mut form = Self::edit(entry, connections);
        let name = copy_name(&entry.id, taken);
        form.title = t::conn::title_duplicate(Text::data(entry.name.clone()));
        form.original = None;
        form.source = None;
        form.base.name = name.clone();
        if let Some(f) = form.fields.iter_mut().find(|f| f.id == FieldId::Name) {
            f.value = name;
        }
        form.cursor = 0;
        form
    }

    /// A new own SSH connection with the values of a session of PuTTY or SuperPuTTY ("Als eigene Verbindung
    /// übernehmen"): its name if free (`taken`: the names in use), else a free one; nothing is written until the
    /// form is saved. `None`: not such a session (any more).
    pub fn adopt(
        entry: &ConnectionEntry,
        connections: &Connections,
        taken: &[String],
    ) -> Option<Self> {
        let mut own = connections.foreign_as_own(&entry.id)?;
        if taken.iter().any(|t| t.eq_ignore_ascii_case(&own.name)) {
            own.name = copy_name(&own.name, taken);
        }
        let name = own.name.clone();
        let mut plain = connections.clone();
        plain.own.ssh.push(own);
        let new_entry = ConnectionEntry {
            id: name.clone(),
            name: name.clone(),
            source: ConnectionSource::Own,
            kind: ConnectionKind::Ssh,
            tags: Vec::new(),
            file: None,
        };
        let mut form = Self::edit(&new_entry, &plain);
        form.title = t::putty::title_adopt(Text::data(entry.name.clone()));
        form.original = None;
        form.source = None;
        Some(form)
    }

    /// Puts the fields in the order of the groups and adds the row "Erweitert"; the group starts open if it holds a
    /// value. Call it when the fields are filled.
    pub(super) fn arrange(mut self) -> Self {
        self.fields.push(advanced_field());
        self.fields.sort_by_key(|f| f.id.slot());
        self.grouped = true;
        self.advanced_open = self.advanced_has_values();
        self.cursor = 0;
        self
    }

    /// Whether a field of the group "Erweitert" holds a value or an error.
    fn advanced_has_values(&self) -> bool {
        self.fields.iter().any(|f| {
            f.id.group() == FormGroup::Advanced
                && f.id != FieldId::Advanced
                && (field_is_set(f) || f.error.is_some())
        })
    }

    /// Whether field `i` is shown (the fields of "Erweitert" only while it is open).
    pub fn is_shown(&self, i: usize) -> bool {
        let Some(f) = self.fields.get(i) else {
            return false;
        };
        if self.hidden_for_copy(i) || self.hidden_for_all(i) {
            return false;
        }
        !self.grouped
            || self.advanced_open
            || f.id.group() != FormGroup::Advanced
            || f.id == FieldId::Advanced
    }

    /// Opens or closes the group "Erweitert". A field of it has the keyboard position only while it is open.
    pub fn set_advanced(&mut self, open: bool) {
        self.advanced_open = open;
        if !open
            && let Some(at) = self.fields.iter().position(|f| f.id == FieldId::Advanced)
            && self.cursor > at
            && self.cursor < self.fields.len()
        {
            self.cursor = at;
        }
    }

    /// Whether the keyboard position is on the row "Erweitert".
    pub fn on_advanced(&self) -> bool {
        self.fields
            .get(self.cursor)
            .is_some_and(|f| f.id == FieldId::Advanced)
    }

    /// Takes over the answer of the file dialog for the key file, if it came.
    pub fn poll_key_pick(&mut self) {
        let Some(answer) = self.key_pick.as_ref().and_then(KeyPick::poll) else {
            return;
        };
        self.key_pick = None;
        // The path of a new connection file (copy form) or the key file.
        let target = if self
            .file
            .as_deref()
            .is_some_and(|f| matches!(f.what, team_file::FileWhat::Copy { .. }))
        {
            FieldId::CopyPath
        } else {
            FieldId::Identity
        };
        if let Ok(paths) = answer
            && let Some(p) = paths.first()
            && let Some(f) = self.fields.iter_mut().find(|f| f.id == target)
        {
            f.value = p.display().to_string();
            f.error = None;
        }
    }

    /// The name of an entry from `~/.ssh/config` or a linked file cannot be changed.
    pub fn name_locked(&self) -> bool {
        self.team.is_some()
            || matches!(
                self.source,
                Some(
                    ConnectionSource::SshConfig
                        | ConnectionSource::SshConfigWithOverrides
                        | ConnectionSource::Wsl
                )
            )
    }

    /// Index of the button "Auf Team-Wert zurücksetzen" (only in the form of the overrides of a connection of a
    /// linked file).
    pub fn reset_position(&self) -> Option<usize> {
        self.team.as_ref().map(|_| self.fields.len() + 2)
    }

    pub fn value(&self, id: FieldId) -> &str {
        self.fields
            .iter()
            .find(|f| f.id == id)
            .map_or("", |f| f.value.trim())
    }

    /// Index of the "Speichern" position (the "Abbrechen" position follows).
    pub fn save_position(&self) -> usize {
        self.fields.len()
    }

    fn positions(&self) -> usize {
        self.fields.len() + if self.team.is_some() { 3 } else { 2 }
    }

    /// Whether the keyboard can stop at position `i` (a shown field that is not the fixed name, or a button).
    fn can_focus(&self, i: usize) -> bool {
        match self.fields.get(i) {
            Some(f) => self.is_shown(i) && !self.is_readonly(f.id),
            None => true,
        }
    }

    fn step(&mut self, forward: bool) {
        let n = self.positions();
        for _ in 0..n {
            self.cursor = if forward {
                (self.cursor + 1) % n
            } else {
                (self.cursor + n - 1) % n
            };
            if self.can_focus(self.cursor) {
                return;
            }
        }
    }

    fn editable(&self) -> Option<usize> {
        let i = self.cursor;
        (i < self.fields.len()
            && self.fields[i].choices.is_none()
            && self.fields[i].switch.is_none()
            && self.fields[i].id != FieldId::Advanced
            && !self.is_readonly(self.fields[i].id))
        .then_some(i)
    }

    /// A field that only shows its value: the fixed name, a line of the copy preview.
    pub fn is_readonly(&self, id: FieldId) -> bool {
        (id == FieldId::Name && self.name_locked()) || id == FieldId::Preview
    }

    /// Typed or pasted text into the focused field.
    pub fn text(&mut self, text: &str) {
        let Some(i) = self.editable() else {
            return;
        };
        let digits_only = self.fields[i].id == FieldId::Port;
        self.touch(i);
        let f = &mut self.fields[i];
        f.value.extend(
            text.chars()
                .filter(|c| !c.is_control() && (!digits_only || c.is_ascii_digit())),
        );
        f.error = None;
    }

    /// A key press. Returns what to do with the form, if anything.
    pub fn key(&mut self, key: egui::Key, mods: egui::Modifiers) -> Option<FormOutcome> {
        let on_buttons = self.cursor >= self.fields.len();
        match key {
            egui::Key::Escape => return Some(FormOutcome::Cancel),
            // Form of several connections: Ctrl+Space switches "für alle überschreiben" of the field.
            egui::Key::Space if mods.ctrl && self.multi.is_some() => {
                self.toggle_override(self.cursor);
            }
            // The row "Erweitert": Space and Enter fold it, Right opens, Left closes.
            egui::Key::Space | egui::Key::Enter if self.on_advanced() => {
                self.set_advanced(!self.advanced_open);
            }
            egui::Key::ArrowRight if self.on_advanced() => self.set_advanced(true),
            egui::Key::ArrowLeft if self.on_advanced() => self.set_advanced(false),
            egui::Key::Space | egui::Key::ArrowRight if self.on_choice().is_some() => {
                self.cycle(self.cursor, true);
            }
            egui::Key::ArrowLeft if self.on_choice().is_some() => self.cycle(self.cursor, false),
            egui::Key::Backspace if self.on_choice().is_some() => {
                self.touch(self.cursor);
                let f = &mut self.fields[self.cursor];
                f.value.clear();
                f.error = None;
            }
            egui::Key::Tab => self.step(!mods.shift),
            egui::Key::ArrowDown => self.step(true),
            egui::Key::ArrowUp => self.step(false),
            egui::Key::ArrowLeft | egui::Key::ArrowRight if on_buttons => {
                let n = self.positions() - self.save_position();
                let at = self.cursor - self.save_position();
                let next = if key == egui::Key::ArrowRight {
                    (at + 1) % n
                } else {
                    (at + n - 1) % n
                };
                self.cursor = self.save_position() + next;
            }
            egui::Key::Enter => {
                if self.cursor == self.save_position() {
                    return Some(FormOutcome::Save);
                }
                if self.cursor == self.save_position() + 1 {
                    return Some(FormOutcome::Cancel);
                }
                if Some(self.cursor) == self.reset_position() {
                    self.reset_to_team();
                    return None;
                }
                // Enter in a field saves (the fields are checked then; errors stay in the form).
                return Some(FormOutcome::Save);
            }
            // Space and Backspace in a text field are egui's.
            _ => {}
        }
        None
    }
    /// Opens "Erweitert" when one of its fields has an error (it must not stay hidden).
    pub(crate) fn open_advanced_for_errors(&mut self) {
        if self.grouped
            && self
                .fields
                .iter()
                .any(|f| f.id.group() == FormGroup::Advanced && f.error.is_some())
        {
            self.advanced_open = true;
        }
    }

    /// The name the entry is saved under: the typed one, or the host if the name is empty (`true`: derived).
    pub(super) fn effective_name(&self) -> (String, bool) {
        match self.value(FieldId::Name) {
            "" => (self.value(FieldId::Host).to_owned(), true),
            n => (n.to_owned(), false),
        }
    }

    /// Checks the fields; on success the entry to write. Errors go into the fields (the
    /// keyboard moves to the first one).
    pub fn validate(&mut self, cx: &ValidateCtx) -> Option<OwnSsh> {
        for f in &mut self.fields {
            f.error = None;
        }
        self.error = None;
        let mut errors: Vec<(FieldId, Text)> = Vec::new();
        let (name, derived) = match &self.team {
            // The overrides of a connection of a linked file are saved under its id.
            Some(m) => (m.id.clone(), false),
            None => self.effective_name(),
        };
        self.check_name(&name, derived, cx, &mut errors);
        let host = self.value(FieldId::Host).to_owned();
        if host.chars().any(|c| c.is_whitespace() || c.is_control()) {
            errors.push((FieldId::Host, t::conn::err_host_spaces()));
        }
        let user = self.value(FieldId::User).to_owned();
        if user.chars().any(|c| c.is_whitespace() || c.is_control()) || user.contains('@') {
            errors.push((FieldId::User, t::conn::err_user_chars()));
        }
        let size_text = self.value(FieldId::FontSize).replace(',', ".");
        let mut font_size = None;
        if !size_text.is_empty() {
            match size_text.parse::<f64>() {
                Ok(s) if s.is_finite() && (4.0..=200.0).contains(&s) => font_size = Some(s),
                _ => errors.push((FieldId::FontSize, t::conn::err_font_size())),
            }
        }
        let port_text = self.value(FieldId::Port).to_owned();
        let mut port = None;
        if !port_text.is_empty() {
            match port_text.parse::<u16>() {
                Ok(p) if p >= 1 => port = Some(p),
                _ => errors.push((FieldId::Port, t::conn::err_port())),
            }
        }
        let theme = self.value(FieldId::Theme).to_owned();
        if !theme.is_empty() && !cx.themes.iter().any(|t| t.eq_ignore_ascii_case(&theme)) {
            errors.push((
                FieldId::Theme,
                t::conn::err_theme_unknown(Text::data(theme.clone())),
            ));
        }
        for (id, e) in &errors {
            if let Some(f) = self.fields.iter_mut().find(|f| f.id == *id) {
                f.error = Some(e.clone());
            }
        }
        self.open_advanced_for_errors();
        if let Some((id, _)) = errors.first() {
            if let Some(i) = self.fields.iter().position(|f| f.id == *id) {
                self.cursor = i;
            }
            return None;
        }
        Some(self.own_entry(name, port, font_size))
    }

    /// The entry the validated form saves: the fields over the values the form does not show.
    fn own_entry(&self, name: String, port: Option<u16>, font_size: Option<f64>) -> OwnSsh {
        let opt = |id| {
            let v = self.value(id);
            (!v.is_empty()).then(|| v.to_owned())
        };
        OwnSsh {
            name,
            host: opt(FieldId::Host),
            user: opt(FieldId::User),
            port,
            identity_file: opt(FieldId::Identity),
            proxy_jump: opt(FieldId::ProxyJump),
            shell: opt(FieldId::Shell),
            font_family: opt(FieldId::Font),
            font_size,
            theme: opt(FieldId::Theme),
            password_secret: opt(FieldId::PasswordSecret),
            passphrase_secret: opt(FieldId::PassphraseSecret),
            helper: match self.value(FieldId::Helper) {
                HELPER_USE => Some(true),
                HELPER_NEVER => Some(false),
                _ => None,
            },
            helper_update: switch_of(self.value(FieldId::HelperUpdate)).map(|ask| {
                if ask {
                    tangram_config::HelperUpdate::Ask
                } else {
                    tangram_config::HelperUpdate::Auto
                }
            }),
            durable: durable_of(self.value(FieldId::Durable)),
            open_in_tab: open_in_tab_of(self.value(FieldId::OpenInTab)),
            tags: tangram_config::normalize_tags(self.value(FieldId::Tags)),
            durable_orphan: ORPHAN_CHOICES
                .iter()
                .find(|(t, _)| *t == self.value(FieldId::DurableOrphan))
                .map(|(_, o)| *o),
            ..self.base.clone()
        }
    }

    /// The checks of the name (or, when it is empty, of the host it is derived from).
    fn check_name(
        &self,
        name: &str,
        derived: bool,
        cx: &ValidateCtx,
        errors: &mut Vec<(FieldId, Text)>,
    ) {
        if self.team.is_some() {
        } else if name.is_empty() {
            errors.push((FieldId::Host, t::conn::err_host_or_name_missing()));
        } else if (!derived && name.chars().any(|c| c.is_whitespace() || c.is_control()))
            || name.contains(NAME_FORBIDDEN)
        {
            errors.push((
                FieldId::Name,
                if derived {
                    t::conn::err_name_host_chars()
                } else {
                    t::conn::err_name_chars()
                },
            ));
        } else {
            let renamed = self
                .original
                .as_ref()
                .is_none_or(|o| !o.eq_ignore_ascii_case(name));
            if renamed && cx.own_names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                errors.push((
                    FieldId::Name,
                    if derived {
                        t::conn::err_name_taken_host(Text::data(name.to_owned()))
                    } else {
                        t::conn::err_name_taken()
                    },
                ));
            }
        }
    }
}

/// Whether an entry only repeats `~/.ssh/config` (nothing set): it is then removed instead of
/// written.
pub(crate) fn is_empty_override(e: &OwnSsh) -> bool {
    *e == OwnSsh {
        name: e.name.clone(),
        ..OwnSsh::default()
    }
}

#[cfg(test)]
#[path = "form_tests.rs"]
mod tests;
