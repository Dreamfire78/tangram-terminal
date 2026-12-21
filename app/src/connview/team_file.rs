//! Forms that write into a linked connection file whose "Änderungen erlauben" is on: a connection of the file
//! changed "für alle", a new connection saved into a file (field "Gilt für"), and own connections copied into a file
//! ("In Verbindungsdatei kopieren …", also into a new one). The forms only build what to write; the app writes on a
//! thread of its own (the file may be on a network drive) and reports what a colleague changed meanwhile.
//!
//! Stored passwords never go into a file: the file forms have no secret fields, a new connection saved into a file
//! must not name one, and a copy leaves them out together with the program's answers (remote helper, durable
//! sessions). User name and key file of a copy can be switched off (they are often personal).

use tangram_config::{
    ConnectionEntry, ConnectionKind, ConnectionSource, Connections, OwnRdp, OwnSsh, TeamEntry,
};
use tangram_i18n::{Text, t};

use super::{
    ConnCmd, ConnView, EditForm, FieldChoice, FieldId, FormField, ListCtx, ManageItem, SWITCH_OFF,
    ValidateCtx,
};

/// Value of the field "Verbindungsdatei" of the copy form for "Neue Datei anlegen …" (file ids never start so).
pub(crate) const NEW_FILE: &str = "*new";

/// Values of the field "Gleicher Name in der Datei".
const SAME_SKIP: &str = "skip";
const SAME_REPLACE: &str = "replace";
const SAME_RENAME: &str = "rename";

/// What a copy does with a connection whose name the file has already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SameName {
    Skip,
    Replace,
    Rename,
}

/// Where a copy goes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CopyDest {
    /// A linked file (its id).
    File(String),
    /// A new file at `path` (as typed), linked afterwards as `name` with changes allowed.
    New { path: String, name: String },
}

/// What a form that writes into a linked file is about.
#[derive(Debug, Clone)]
pub(crate) enum FileWhat {
    /// Connection `base` of file `file`, changed for everyone.
    Entry { file: String, base: Box<TeamEntry> },
    /// A new connection: the field "Gilt für" says whether it is an own one or one of a file.
    New,
    /// Own connections copied into a file.
    Copy { ssh: Vec<OwnSsh>, rdp: Vec<OwnRdp> },
}

/// The part of a form that writes into a linked file.
#[derive(Debug, Clone)]
pub(crate) struct FileForm {
    pub what: FileWhat,
    /// The write is under way: the form waits for its result (saving again is not possible meanwhile).
    pub busy: bool,
}

/// The own connections a copy is made from, when the copy moves them: they are removed after the file was
/// written (what is not copied stays as the user's overrides of the connection of the file).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MoveOwn {
    pub ssh: Vec<OwnSsh>,
    pub rdp: Vec<OwnRdp>,
    /// The copy took the user name / the key file along (they are overrides otherwise).
    pub with_user: bool,
    pub with_key: bool,
}

/// The linked files the program may change: (id, name).
pub(crate) fn writable_files(connections: &Connections) -> Vec<(String, String)> {
    connections
        .linked
        .files
        .files
        .iter()
        .filter(|f| connections.linked.may_change(&f.id))
        .map(|f| (f.id.clone(), f.name.clone()))
        .collect()
}

/// Whether the program may change linked file `id`: "Allow changes" is on and the file is not write-protected.
pub(crate) fn file_writable(connections: &Connections, id: &str) -> bool {
    connections.linked.may_change(id)
}

/// Whether "Allow changes" is on for linked file `id` but the file itself is write-protected for this user.
pub(crate) fn file_write_protected(connections: &Connections, id: &str) -> bool {
    connections
        .linked
        .files
        .find(id)
        .is_some_and(|f| f.allow_changes)
        && connections.linked.is_write_protected(id)
}

/// The name of the block of linked file `id` (its id if it is not linked any more).
pub(crate) fn file_name(connections: &Connections, id: &str) -> String {
    connections
        .linked
        .files
        .find(id)
        .map_or_else(|| id.to_owned(), |f| f.name.clone())
}

/// The connection of a linked file `item` stands for, as its file has it, and the file's id; `None`: not such a
/// connection, or its file is read-only here.
pub(crate) fn writable_team_entry(
    item: &ManageItem,
    connections: &Connections,
) -> Option<(String, TeamEntry)> {
    if item.entry.source != ConnectionSource::Linked {
        return None;
    }
    let file = item.entry.file.as_ref()?.id.clone();
    if !file_writable(connections, &file) {
        return None;
    }
    let entry = match item.entry.kind {
        ConnectionKind::Ssh => TeamEntry::Ssh(connections.team_ssh(&item.entry.id)?.clone()),
        ConnectionKind::Rdp => TeamEntry::Rdp(connections.team_rdp(&item.entry.id)?.clone()),
        ConnectionKind::Wsl | ConnectionKind::Local => return None,
    };
    Some((file, entry))
}

/// The names in use in linked file `id`: what a new name there is checked against (SSH, RDP).
fn file_names(connections: &Connections, id: &str) -> (Vec<String>, Vec<String>) {
    connections
        .linked
        .data(id)
        .map_or_else(Default::default, |d| {
            (
                d.ssh.iter().map(|e| e.name.clone()).collect(),
                d.rdp.iter().map(|e| e.name.clone()).collect(),
            )
        })
}

/// A field that only shows text (cannot be focused or typed into).
fn note_field(id: FieldId, label: Text, value: String) -> FormField {
    FormField {
        id,
        label,
        value,
        placeholder: Text::data(String::new()),
        error: None,
        choices: None,
        switch: None,
    }
}

/// The field "Gilt für" with `choices` (the first one chosen unless `value` says otherwise).
pub(super) fn applies_field(choices: Vec<FieldChoice>, value: &str) -> FormField {
    FormField {
        id: FieldId::AppliesTo,
        label: t::teamwrite::label_applies_to(),
        value: value.to_owned(),
        placeholder: t::teamwrite::applies_me_own(),
        error: None,
        choices: Some(choices),
        switch: None,
    }
}

impl EditForm {
    /// For a new connection while files may be changed: the field "Gilt für" (only me, or everyone using one of
    /// these files), set to `preselect` (a file id) if given.
    pub(super) fn with_applies_to(
        mut self,
        connections: &Connections,
        preselect: Option<&str>,
    ) -> Self {
        let files = writable_files(connections);
        if files.is_empty() {
            return self;
        }
        let choices = std::iter::once(FieldChoice::none())
            .chain(files.iter().map(|(id, name)| {
                FieldChoice::keyed(id, t::teamwrite::applies_file(Text::data(name.clone())))
            }))
            .collect();
        let value = preselect
            .filter(|p| files.iter().any(|(id, _)| id == p))
            .unwrap_or_default();
        self.fields.push(applies_field(choices, value));
        self.fields.sort_by_key(|f| f.id.slot());
        self.file = Some(Box::new(FileForm {
            what: FileWhat::New,
            busy: false,
        }));
        self.cursor = 0;
        self
    }

    /// "Bearbeiten" of connection `base` of file `file` ("für alle"): its values as the file has them, the name
    /// can be changed, no fields for stored passwords.
    pub(super) fn edit_team_file(file: &str, base: &TeamEntry, connections: &Connections) -> Self {
        let file_name = Text::data(file_name(connections, file));
        let mut plain = Connections::default();
        let entry = |kind| ConnectionEntry {
            id: base.name().to_owned(),
            name: base.name().to_owned(),
            source: ConnectionSource::Own,
            kind,
            tags: Vec::new(),
            file: None,
        };
        let mut form = match base {
            TeamEntry::Ssh(e) => {
                plain.own.ssh.push(e.clone());
                Self::edit(&entry(ConnectionKind::Ssh), &plain)
            }
            TeamEntry::Rdp(e) => {
                plain.own.rdp.push(e.clone());
                Self::edit_rdp(&entry(ConnectionKind::Rdp), &plain, false, None)
            }
        };
        form.fields.retain(|f| {
            !matches!(
                f.id,
                FieldId::PasswordSecret
                    | FieldId::PassphraseSecret
                    | FieldId::Password
                    | FieldId::Remember
                    | FieldId::Fingerprint
            )
        });
        form.title =
            t::teamwrite::title_edit_file(file_name.clone(), Text::data(base.name().to_owned()));
        let choice = FieldChoice::keyed(file, t::teamwrite::applies_file(file_name));
        form.fields.push(applies_field(vec![choice], file));
        form.fields.sort_by_key(|f| f.id.slot());
        form.file = Some(Box::new(FileForm {
            what: FileWhat::Entry {
                file: file.to_owned(),
                base: Box::new(base.clone()),
            },
            busy: false,
        }));
        form.cursor = 0;
        form
    }

    /// "In Verbindungsdatei kopieren …" for own connections `ssh` and `rdp`: the file (one that may be changed,
    /// or a new one), what goes along, what happens with names the file has, and a preview.
    pub(super) fn copy_to_file(
        ssh: Vec<OwnSsh>,
        rdp: Vec<OwnRdp>,
        connections: &Connections,
        preselect: Option<&str>,
    ) -> Self {
        let files = writable_files(connections);
        let mut choices: Vec<FieldChoice> = files
            .iter()
            .map(|(id, name)| FieldChoice::keyed(id, Text::data(name.clone())))
            .collect();
        choices.push(FieldChoice::keyed(NEW_FILE, t::teamwrite::copy_new_file()));
        let first = preselect
            .filter(|p| files.iter().any(|(id, _)| id == p))
            .map(str::to_owned)
            .or_else(|| files.first().map(|(id, _)| id.clone()))
            .unwrap_or_else(|| NEW_FILE.to_owned());
        let any_key = ssh.iter().any(|e| e.identity_file.is_some());
        let mut fields = vec![
            FormField {
                id: FieldId::CopyFile,
                label: t::teamwrite::label_copy_file(),
                value: first,
                placeholder: t::teamwrite::copy_new_file(),
                error: None,
                choices: Some(choices),
                switch: None,
            },
            FormField {
                id: FieldId::CopyPath,
                label: t::teamwrite::label_new_path(),
                value: String::new(),
                placeholder: t::teamwrite::ph_new_path(),
                error: None,
                choices: None,
                switch: None,
            },
            FormField {
                id: FieldId::CopyName,
                label: t::teamwrite::label_new_name(),
                value: String::new(),
                placeholder: t::teamwrite::ph_new_name(),
                error: None,
                choices: None,
                switch: None,
            },
            FormField {
                id: FieldId::CopyUser,
                label: t::conn::label_user(),
                value: String::new(),
                placeholder: t::teamwrite::switch_copy_user(),
                error: None,
                choices: None,
                switch: Some(true),
            },
        ];
        if any_key {
            fields.push(FormField {
                id: FieldId::CopyKey,
                label: t::conn::label_identity(),
                value: String::new(),
                placeholder: t::teamwrite::switch_copy_key(),
                error: None,
                choices: None,
                switch: Some(true),
            });
        }
        fields.push(FormField {
            id: FieldId::CopyMove,
            label: t::teamwrite::label_move(),
            value: String::new(),
            placeholder: t::teamwrite::switch_move(),
            error: None,
            choices: None,
            // Off: a copy leaves the own connections where they are.
            switch: Some(false),
        });
        fields.push(FormField {
            id: FieldId::CopySame,
            label: t::teamwrite::label_same(),
            value: SAME_SKIP.to_owned(),
            placeholder: t::teamwrite::same_skip(),
            error: None,
            choices: Some(vec![
                FieldChoice::keyed(SAME_SKIP, t::teamwrite::same_skip()),
                FieldChoice::keyed(SAME_REPLACE, t::teamwrite::same_replace()),
                FieldChoice::keyed(SAME_RENAME, t::teamwrite::same_rename()),
            ]),
            switch: None,
        });
        for e in &ssh {
            fields.push(note_field(
                FieldId::Preview,
                Text::data(e.name.clone()),
                String::new(),
            ));
        }
        for e in &rdp {
            fields.push(note_field(
                FieldId::Preview,
                Text::data(e.name.clone()),
                String::new(),
            ));
        }
        let n = ssh.len() + rdp.len();
        let mut form = Self::new_entry();
        form.title = t::teamwrite::title_copy(n);
        form.fields = fields;
        form.grouped = false;
        form.advanced_open = false;
        form.cursor = 0;
        form.file = Some(Box::new(FileForm {
            what: FileWhat::Copy { ssh, rdp },
            busy: false,
        }));
        form.sync_file(connections);
        form
    }

    /// Whether field `i` belongs to the copy form's new file and is hidden while a linked file is chosen.
    pub(super) fn hidden_for_copy(&self, i: usize) -> bool {
        self.fields.get(i).is_some_and(|f| {
            matches!(f.id, FieldId::CopyPath | FieldId::CopyName)
                && self.value(FieldId::CopyFile) != NEW_FILE
        })
    }

    /// Whether the form of several connections writes "for everyone" into their files: stored passwords have
    /// no place there, so their fields are not offered.
    pub(super) fn multi_for_all(&self) -> bool {
        self.multi.as_ref().is_some_and(|m| !m.files.is_empty())
            && self.value(FieldId::AppliesTo) == ALL_FILES
    }

    /// Whether field `i` is a stored-password field that is left out while the form writes for everyone.
    pub(super) fn hidden_for_all(&self, i: usize) -> bool {
        self.fields
            .get(i)
            .is_some_and(|f| matches!(f.id, FieldId::PasswordSecret | FieldId::PassphraseSecret))
            && self.multi_for_all()
    }

    /// Fills the preview rows of the copy form from the switches and the chosen file (every frame: the texts
    /// follow the switches and the language).
    pub(crate) fn sync_file(&mut self, connections: &Connections) {
        let Some(FileWhat::Copy { ssh, rdp }) = self.file.as_ref().map(|f| f.what.clone()) else {
            return;
        };
        let entries = self.copy_entries(&ssh, &rdp);
        let file = self.value(FieldId::CopyFile).to_owned();
        let (ssh_names, rdp_names) = file_names(connections, &file);
        let same = self.same_name();
        let mut taken: Vec<(bool, String)> = Vec::new();
        let previews: Vec<String> = entries
            .iter()
            .map(|e| {
                let names = match e {
                    TeamEntry::Ssh(_) => &ssh_names,
                    TeamEntry::Rdp(_) => &rdp_names,
                };
                let ssh_kind = matches!(e, TeamEntry::Ssh(_));
                let exists = names.iter().any(|n| n.eq_ignore_ascii_case(e.name()));
                let mut text = preview_text(e);
                if exists {
                    let note = match same {
                        SameName::Skip => t::teamwrite::preview_skip(),
                        SameName::Replace => t::teamwrite::preview_replace(),
                        SameName::Rename => {
                            let free = free_name(e.name(), names, &taken, ssh_kind);
                            taken.push((ssh_kind, free.clone()));
                            t::teamwrite::preview_rename(Text::data(free))
                        }
                    };
                    text = t::conn::concat(text, t::conn::concat(Text::data(" — "), note));
                }
                text.resolve()
            })
            .collect();
        for (f, p) in self
            .fields
            .iter_mut()
            .filter(|f| f.id == FieldId::Preview)
            .zip(previews)
        {
            f.value = p;
        }
    }

    fn same_name(&self) -> SameName {
        match self.value(FieldId::CopySame) {
            SAME_REPLACE => SameName::Replace,
            SAME_RENAME => SameName::Rename,
            _ => SameName::Skip,
        }
    }

    fn switch_value(&self, id: FieldId) -> bool {
        self.fields
            .iter()
            .find(|f| f.id == id)
            .is_none_or(|f| f.switch_on() && f.value != SWITCH_OFF)
    }

    /// What the copy writes: never passwords or the program's answers; user name and key file as switched.
    fn copy_entries(&self, ssh: &[OwnSsh], rdp: &[OwnRdp]) -> Vec<TeamEntry> {
        let user = self.switch_value(FieldId::CopyUser);
        let key = self.switch_value(FieldId::CopyKey);
        ssh.iter()
            .map(|e| TeamEntry::Ssh(tangram_config::team_copy_of_ssh(e, user, key)))
            .chain(
                rdp.iter()
                    .map(|e| TeamEntry::Rdp(tangram_config::team_copy_of_rdp(e, user))),
            )
            .collect()
    }

    /// Saving a form that writes into a linked file: the command, or `None` (errors are in the form, or the
    /// form is not about a file: it is saved as usual then).
    pub(super) fn save_file(&mut self, cx: &ListCtx) -> Option<Option<ConnCmd>> {
        let what = self.file.as_ref()?.what.clone();
        if self.file.as_ref().is_some_and(|f| f.busy) {
            return Some(None);
        }
        let cmd = match what {
            FileWhat::Copy { ssh, rdp } => self.save_copy(&ssh, &rdp),
            FileWhat::Entry { file, base } => self.save_entry(cx, &file, Some(*base)),
            FileWhat::New => {
                let file = self.value(FieldId::AppliesTo).to_owned();
                if file.is_empty() {
                    // An own connection: saved as usual.
                    return None;
                }
                self.save_entry(cx, &file, None)
            }
        };
        if cmd.is_some()
            && let Some(f) = self.file.as_mut()
        {
            f.busy = true;
            self.error = Some(t::teamwrite::saving());
        }
        Some(cmd)
    }

    /// A connection of file `file` (changed from `base`, or new).
    fn save_entry(&mut self, cx: &ListCtx, file: &str, base: Option<TeamEntry>) -> Option<ConnCmd> {
        let (ssh_names, rdp_names) = file_names(cx.connections, file);
        let entry = if self.rdp.is_some() {
            let vcx = ValidateCtx {
                own_names: Vec::new(),
                themes: cx.validate.themes.clone(),
                rdp_names,
            };
            let save = self.validate_rdp(&vcx)?;
            if matches!(save.password, crate::rdpcred::PasswordChange::Set(_)) {
                self.field_error(FieldId::Password, t::teamwrite::err_no_secret());
                return None;
            }
            TeamEntry::Rdp(save.entry)
        } else {
            let vcx = ValidateCtx {
                own_names: ssh_names,
                themes: cx.validate.themes.clone(),
                rdp_names: Vec::new(),
            };
            let e = self.validate(&vcx)?;
            TeamEntry::Ssh(e)
        };
        let secret = match &entry {
            TeamEntry::Ssh(e) => [
                (FieldId::PasswordSecret, e.password_secret.is_some()),
                (FieldId::PassphraseSecret, e.passphrase_secret.is_some()),
            ]
            .into_iter()
            .find(|(_, set)| *set),
            TeamEntry::Rdp(e) => {
                Some((FieldId::PasswordSecret, e.password_secret.is_some())).filter(|(_, s)| *s)
            }
        };
        if let Some((field, _)) = secret {
            self.field_error(field, t::teamwrite::err_no_secret());
            return None;
        }
        let change = match base {
            Some(base) => tangram_config::TeamChange::Change { base, entry },
            None => tangram_config::TeamChange::Add(entry),
        };
        Some(ConnCmd::WriteTeam {
            file: file.to_owned(),
            changes: vec![change],
            form: true,
        })
    }

    fn save_copy(&mut self, ssh: &[OwnSsh], rdp: &[OwnRdp]) -> Option<ConnCmd> {
        for f in &mut self.fields {
            f.error = None;
        }
        self.error = None;
        let file = self.value(FieldId::CopyFile).to_owned();
        let dest = if file == NEW_FILE {
            let path = self.value(FieldId::CopyPath).trim_matches('"').to_owned();
            if path.is_empty() {
                self.field_error(FieldId::CopyPath, t::linked::err_path_empty());
                return None;
            }
            let name = match self.value(FieldId::CopyName) {
                "" => crate::settings::linked_files::suggested_name(&path),
                n => n.to_owned(),
            };
            CopyDest::New { path, name }
        } else if file.is_empty() {
            self.field_error(FieldId::CopyFile, t::teamwrite::err_no_file());
            return None;
        } else {
            CopyDest::File(file)
        };
        let remove_own = self
            .fields
            .iter()
            .any(|f| f.id == FieldId::CopyMove && f.switch_on())
            .then(|| MoveOwn {
                ssh: ssh.to_vec(),
                rdp: rdp.to_vec(),
                with_user: self.switch_value(FieldId::CopyUser),
                with_key: self.switch_value(FieldId::CopyKey),
            });
        Some(ConnCmd::CopyToTeam {
            dest,
            entries: self.copy_entries(ssh, rdp),
            same: self.same_name(),
            remove_own,
        })
    }

    fn field_error(&mut self, id: FieldId, text: Text) {
        if let Some(i) = self.fields.iter().position(|f| f.id == id) {
            self.fields[i].error = Some(text);
            self.cursor = i;
        } else {
            self.error = Some(text);
        }
    }

    /// The write of the form failed or was refused: the form can be saved again (after it was opened anew for a
    /// refused change, see the message).
    pub(crate) fn file_failed(&mut self, text: Text) {
        if let Some(f) = self.file.as_mut() {
            f.busy = false;
        }
        self.error = Some(text);
    }
}

/// What the preview says goes along with `e`: where it points, then the names of the other fields it sets.
fn preview_text(e: &TeamEntry) -> Text {
    let mut parts: Vec<Text> = Vec::new();
    let mut add = |set: bool, label: Text| {
        if set {
            parts.push(label);
        }
    };
    match e {
        TeamEntry::Ssh(s) => {
            add(s.identity_file.is_some(), t::conn::label_identity());
            add(s.proxy_jump.is_some(), t::conn::label_proxy_jump());
            add(
                s.shell.is_some() || s.init_script.is_some(),
                t::conn::label_shell(),
            );
            add(
                s.font_family.is_some() || s.font_size.is_some(),
                t::conn::label_font(),
            );
            add(s.theme.is_some(), t::conn::label_theme());
            add(!s.tags.is_empty(), t::conn::label_tags());
            add(s.open_in_tab.is_some(), t::conn::label_open_in_tab());
        }
        TeamEntry::Rdp(r) => {
            add(r.domain.is_some(), t::conn::label_domain());
            add(r.keyboard_layout.is_some(), t::conn::label_keyboard());
            add(r.clipboard.is_some(), t::conn::label_clipboard());
            add(!r.tags.is_empty(), t::conn::label_tags());
            add(r.open_in_tab.is_some(), t::conn::label_open_in_tab());
        }
    }
    let target = Text::data(e.target_text());
    parts
        .into_iter()
        .reduce(|a, b| t::conn::concat(a, t::conn::concat(Text::data(", "), b)))
        .map_or(target.clone(), |rest| {
            t::conn::concat(target, t::conn::concat(Text::data(" · "), rest))
        })
}

/// A name for a copy that `names` (the file) and `taken` (earlier copies of this kind) do not have: `name-2`, …
pub(crate) fn free_name(
    name: &str,
    names: &[String],
    taken: &[(bool, String)],
    ssh: bool,
) -> String {
    let used = |n: &str| {
        names.iter().any(|x| x.eq_ignore_ascii_case(n))
            || taken
                .iter()
                .any(|(k, x)| *k == ssh && x.eq_ignore_ascii_case(n))
    };
    let mut i = 2;
    loop {
        let candidate = format!("{name}-{i}");
        if !used(&candidate) {
            return candidate;
        }
        i += 1;
    }
}

/// The changes a copy makes in a file that holds `file` now (read right before writing).
pub(crate) fn copy_changes(
    file: Option<&tangram_config::TeamFile>,
    entries: &[TeamEntry],
    same: SameName,
) -> Vec<tangram_config::TeamChange> {
    use tangram_config::TeamChange;
    let (ssh_names, rdp_names) = file.map_or_else(Default::default, |d| {
        (
            d.ssh.iter().map(|e| e.name.clone()).collect::<Vec<_>>(),
            d.rdp.iter().map(|e| e.name.clone()).collect::<Vec<_>>(),
        )
    });
    let mut taken: Vec<(bool, String)> = Vec::new();
    entries
        .iter()
        .map(|e| {
            let ssh = matches!(e, TeamEntry::Ssh(_));
            let names = if ssh { &ssh_names } else { &rdp_names };
            let exists = names.iter().any(|n| n.eq_ignore_ascii_case(e.name()))
                || taken
                    .iter()
                    .any(|(k, n)| *k == ssh && n.eq_ignore_ascii_case(e.name()));
            let change = match (exists, same) {
                (false, _) | (true, SameName::Skip) => TeamChange::Add(e.clone()),
                (true, SameName::Replace) => TeamChange::Put(e.clone()),
                (true, SameName::Rename) => {
                    let free = free_name(e.name(), names, &taken, ssh);
                    TeamChange::Add(e.clone().with_name(&free))
                }
            };
            taken.push((ssh, change_name(&change).to_owned()));
            change
        })
        .collect()
}

/// For every entry of a copy (in order) the name it has in the file, if it was written (`done` of the report).
pub(crate) fn copy_written(
    changes: &[tangram_config::TeamChange],
    report: &tangram_config::TeamWriteReport,
) -> Vec<Option<String>> {
    changes
        .iter()
        .map(|c| {
            let name = change_name(c);
            let kind = match c {
                tangram_config::TeamChange::Add(e)
                | tangram_config::TeamChange::Put(e)
                | tangram_config::TeamChange::Remove(e) => e.kind(),
                tangram_config::TeamChange::Change { entry, .. } => entry.kind(),
            };
            report
                .done
                .iter()
                .any(|(k, n)| *k == kind && n.eq_ignore_ascii_case(name))
                .then(|| name.to_owned())
        })
        .collect()
}

/// What stays of own SSH connection `own` as the user's overrides (`id`: the connection of the file) after it
/// moved into a file: what the copy left out (answers of the program, stored passwords, user name and key file
/// when they were not copied).
pub(crate) fn move_override_ssh(own: &OwnSsh, id: &str, with_user: bool, with_key: bool) -> OwnSsh {
    OwnSsh {
        name: id.to_owned(),
        user: own.user.clone().filter(|_| !with_user),
        identity_file: own.identity_file.clone().filter(|_| !with_key),
        password_secret: own.password_secret.clone(),
        passphrase_secret: own.passphrase_secret.clone(),
        helper: own.helper,
        helper_update: own.helper_update,
        durable: own.durable,
        durable_orphan: own.durable_orphan,
        ..OwnSsh::default()
    }
}

/// Like [`move_override_ssh`] for an RDP connection.
pub(crate) fn move_override_rdp(own: &OwnRdp, id: &str, with_user: bool) -> OwnRdp {
    OwnRdp {
        name: id.to_owned(),
        user: own.user.clone().filter(|_| !with_user),
        password_secret: own.password_secret.clone(),
        ..OwnRdp::default()
    }
}

fn change_name(c: &tangram_config::TeamChange) -> &str {
    use tangram_config::TeamChange;
    match c {
        TeamChange::Add(e) | TeamChange::Put(e) | TeamChange::Remove(e) => e.name(),
        TeamChange::Change { entry, .. } => entry.name(),
    }
}

impl ConnView {
    /// "In Verbindungsdatei kopieren …": the own SSH and RDP connections among `items`.
    pub(super) fn copy_form(&mut self, items: &[&ManageItem], cx: &ListCtx) {
        let mut ssh = Vec::new();
        let mut rdp = Vec::new();
        for it in items
            .iter()
            .filter(|i| i.entry.source == ConnectionSource::Own)
        {
            match it.entry.kind {
                ConnectionKind::Ssh => {
                    ssh.extend(cx.connections.own.find_ssh(&it.entry.id).cloned())
                }
                ConnectionKind::Rdp => rdp.extend(
                    cx.connections
                        .own_rdp()
                        .find(|r| r.name.eq_ignore_ascii_case(&it.entry.id))
                        .cloned(),
                ),
                ConnectionKind::Wsl | ConnectionKind::Local => {}
            }
        }
        if ssh.is_empty() && rdp.is_empty() {
            self.info = Some((t::teamwrite::err_nothing_to_copy(), true));
            return;
        }
        self.form = Some(EditForm::copy_to_file(ssh, rdp, cx.connections, None));
    }
}

// ----- several connections of files "für alle" ---------------------------------------------------

/// Value of "Gilt für" in the form of several connections: written into their files, for everyone.
pub(crate) const ALL_FILES: &str = "*all";

/// The changes grouped by file, in the order the files first come.
pub(crate) fn by_file(
    changes: impl IntoIterator<Item = (String, tangram_config::TeamChange)>,
) -> Vec<(String, Vec<tangram_config::TeamChange>)> {
    let mut out: Vec<(String, Vec<tangram_config::TeamChange>)> = Vec::new();
    for (file, change) in changes {
        match out.iter_mut().find(|(f, _)| *f == file) {
            Some((_, list)) => list.push(change),
            None => out.push((file, vec![change])),
        }
    }
    out
}

/// How the chosen connections of the form of several connections relate to files that may be changed: the
/// names of their files when all of them come from such files (empty otherwise), and whether only some do.
pub(super) fn multi_files(
    targets: &[&ManageItem],
    connections: &Connections,
) -> (Vec<String>, bool) {
    let mut ids: Vec<String> = Vec::new();
    let mut found = 0;
    for it in targets {
        if let Some((file, _)) = writable_team_entry(it, connections) {
            found += 1;
            if !ids.contains(&file) {
                ids.push(file);
            }
        }
    }
    if found == 0 {
        return (Vec::new(), false);
    }
    if found < targets.len() {
        return (Vec::new(), true);
    }
    (
        ids.iter().map(|id| file_name(connections, id)).collect(),
        false,
    )
}

/// The field "Gilt für" of the form of several connections of files `files` (names): only me (the default) or
/// everyone using the files.
pub(super) fn multi_applies_field(files: &[String]) -> FormField {
    let all = match files {
        [one] => t::teamwrite::applies_file(Text::data(one.clone())),
        _ => t::teamwrite::applies_files(super::multi::names_quoted(files)),
    };
    let choices = vec![
        FieldChoice::keyed("", t::teamwrite::applies_me_override()),
        FieldChoice::keyed(ALL_FILES, all),
    ];
    applies_field(choices, "")
}

impl EditForm {
    /// Saving the form of several connections "für alle": every chosen connection is changed in its file (the
    /// switched-on fields, checked like the form of one connection of a file), one write per file.
    pub(super) fn save_multi_files(
        &mut self,
        targets: &[ManageItem],
        on: &[(FieldId, String)],
        tag_mode: super::multi::TagMode,
        cx: &ListCtx,
    ) -> Option<ConnCmd> {
        // Stored passwords never go into a file.
        if let Some((id, _)) = on.iter().find(|(id, v)| {
            matches!(id, FieldId::PasswordSecret | FieldId::PassphraseSecret)
                && !v.trim().is_empty()
        }) {
            self.field_error(*id, t::teamwrite::err_no_secret());
            self.error = Some(t::teamwrite::err_no_secret());
            if self.fields.get(self.cursor).map(|f| f.id.group())
                == Some(super::FormGroup::Advanced)
            {
                self.advanced_open = true;
            }
            return None;
        }
        let ids: Vec<FieldId> = on.iter().map(|(id, _)| *id).collect();
        let vcx = ValidateCtx {
            own_names: Vec::new(),
            themes: cx.validate.themes.clone(),
            rdp_names: Vec::new(),
        };
        let mut changes = Vec::new();
        for item in targets {
            let Some((file, base)) = writable_team_entry(item, cx.connections) else {
                continue;
            };
            let tags = match &base {
                TeamEntry::Ssh(e) => e.tags.clone(),
                TeamEntry::Rdp(e) => e.tags.clone(),
            };
            let mut values = on.to_vec();
            if let Some((_, v)) = values.iter_mut().find(|(id, _)| *id == FieldId::Tags) {
                *v = tangram_config::tags_text(&tag_mode.apply(&tags, v));
            }
            let mut f = EditForm::edit_team_file(&file, &base, cx.connections);
            super::multi::prepare(&mut f, &values);
            let entry = match &base {
                TeamEntry::Ssh(old) => {
                    let Some(v) = f.validate(&vcx) else {
                        self.report(&f, item);
                        return None;
                    };
                    TeamEntry::Ssh(super::multi::merge_ssh(old, &v, &ids))
                }
                TeamEntry::Rdp(old) => {
                    let Some(v) = f.validate_rdp(&vcx) else {
                        self.report(&f, item);
                        return None;
                    };
                    TeamEntry::Rdp(super::multi::merge_rdp(old, &v.entry, &ids))
                }
            };
            if entry != base {
                changes.push((file, tangram_config::TeamChange::Change { base, entry }));
            }
        }
        if changes.is_empty() {
            // Nothing to write: said as for own connections.
            return Some(ConnCmd::SaveMany {
                ops: Vec::new(),
                skipped: 0,
            });
        }
        self.error = Some(t::teamwrite::saving());
        Some(ConnCmd::WriteTeamMany(by_file(changes)))
    }
}

#[cfg(test)]
#[path = "team_file_tests.rs"]
mod tests;
