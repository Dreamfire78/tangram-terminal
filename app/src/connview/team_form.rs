//! The form of the own overrides of a connection of a linked connection file: the same form as for an own
//! connection, the values of the file are the placeholders, an empty field keeps the value of the file. The name is
//! fixed (it is the file's), "Auf Team-Wert zurücksetzen" empties all fields.
//!
//! A named secret for the password is bound to the target it was chosen for (`[[password_target]]`): when the
//! file points the connection elsewhere, the form says why the password is no longer used and offers to bind it
//! to the new target.

use tangram_config::{
    ConnectionEntry, ConnectionKind, ConnectionSource, Connections, OwnRdp, TeamKind,
};
use tangram_i18n::{Text, t};

use super::{ConnView, EditForm, FieldId, FormField, ListCtx, ManageItem, SWITCH_ON, switch_of};

/// What the form of the overrides of a connection of a linked file knows beyond its fields.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TeamMeta {
    /// The connection's id (`team:<file>/<name>`), the name its overrides are saved under.
    pub id: String,
    pub kind: TeamKind,
    /// The target the password of the override is bound to (`None`: none).
    pub bound: Option<String>,
    /// The connection's target now.
    pub target: Option<String>,
    /// The named secret of the override when the form opened.
    pub secret: Option<String>,
}

impl TeamMeta {
    pub fn new(id: &str, kind: TeamKind) -> Self {
        Self {
            id: id.to_owned(),
            kind,
            bound: None,
            target: None,
            secret: None,
        }
    }

    /// The override names a secret that is not bound to the current target: it is not used.
    pub fn stale(&self) -> bool {
        self.secret.is_some() && (self.bound.is_none() || self.bound != self.target)
    }
}

/// Whether the password binding is written when the form is saved: a newly chosen secret, a binding that was
/// valid (the user's own change of user, host or port takes it along), or the switch to bind it to the new target.
pub(crate) fn may_bind(meta: &TeamMeta, secret: Option<&str>, rebind: bool) -> bool {
    secret.is_none() || secret != meta.secret.as_deref() || !meta.stale() || rebind
}

/// The value of field `f` of a form of the file's values as a placeholder: the text of a choice, else the value.
fn placeholder_of(f: &FormField) -> Option<Text> {
    let v = f.value.trim();
    if v.is_empty() || f.switch.is_some() {
        return None;
    }
    Some(match &f.choices {
        Some(cs) => cs
            .iter()
            .find(|c| c.value == v)
            .map_or_else(|| Text::data(v.to_owned()), |c| f.choice_text(c)),
        None => Text::data(v.to_owned()),
    })
}

impl EditForm {
    /// Shows the values of `file_form` (the same form filled with the file's values) as what applies while a
    /// field is empty: as placeholders, and as the default of the switches.
    pub(super) fn with_team_values(mut self, file_form: &EditForm) -> Self {
        for f in &mut self.fields {
            if matches!(
                f.id,
                FieldId::Name | FieldId::Password | FieldId::Remember | FieldId::Fingerprint
            ) {
                continue;
            }
            let Some(src) = file_form.fields.iter().find(|x| x.id == f.id) else {
                continue;
            };
            if f.switch.is_some() {
                if let Some(on) = switch_of(&src.value) {
                    f.switch = Some(on);
                }
                continue;
            }
            if let Some(ph) = placeholder_of(src) {
                f.placeholder = ph;
            }
        }
        self
    }

    /// The form of the overrides of SSH connection `entry` of a linked file.
    pub(super) fn edit_team_ssh(entry: &ConnectionEntry, connections: &Connections) -> Self {
        let mut form = Self::edit(
            &ConnectionEntry {
                source: tangram_config::ConnectionSource::Own,
                ..entry.clone()
            },
            connections,
        );
        let team = connections.team_ssh(&entry.id).cloned().map(|mut e| {
            // Without a host the name is the host.
            if e.host.as_deref().is_none_or(|h| h.trim().is_empty()) {
                e.host = Some(e.name.clone());
            }
            e.name = entry.id.clone();
            e
        });
        if let Some(team) = team {
            let mut plain = Connections::default();
            plain.own.ssh.push(team);
            let file_form = Self::edit(
                &ConnectionEntry {
                    source: tangram_config::ConnectionSource::Own,
                    ..entry.clone()
                },
                &plain,
            );
            form = form.with_team_values(&file_form);
        }
        form.title = t::linked::title_overrides(Text::data(entry.name.clone()));
        form.source = Some(tangram_config::ConnectionSource::Linked);
        form.team = Some(TeamMeta::new(&entry.id, TeamKind::Ssh));
        form.show_team_name(&entry.name);
        form
    }

    /// The form of the overrides of RDP connection `entry` of a linked file (`remembered`: a password is stored
    /// for its current target).
    pub(super) fn edit_team_rdp(
        entry: &ConnectionEntry,
        connections: &Connections,
        remembered: bool,
        pin: Option<(String, u16)>,
    ) -> Self {
        let mut form = Self::edit_rdp(entry, connections, remembered, pin);
        if let Some(team) = connections.team_rdp(&entry.id) {
            let mut team = team.clone();
            if team.host.as_deref().is_none_or(|h| h.trim().is_empty()) {
                team.host = Some(team.name.clone());
            }
            let file_form = Self::rdp_form(Text::data(String::new()), None, team, false, None);
            form = form.with_team_values(&file_form);
        }
        form.title = t::linked::title_overrides(Text::data(entry.name.clone()));
        form.source = Some(tangram_config::ConnectionSource::Linked);
        form.team = Some(TeamMeta::new(&entry.id, TeamKind::Rdp));
        form.show_team_name(&entry.name);
        form
    }

    /// The name field shows the connection's name (fixed), never its id.
    fn show_team_name(&mut self, name: &str) {
        if let Some(f) = self.fields.iter_mut().find(|f| f.id == FieldId::Name) {
            f.value = name.to_owned();
        }
    }

    /// For the form of the overrides of a connection of a linked file: the password binding. A secret bound to
    /// another target than the current one gets a line that says why it is not used, and a switch to bind it to
    /// the current target. Other forms stay as they are.
    pub fn with_password_binding(mut self, connections: &Connections) -> Self {
        let secret = Some(self.value(FieldId::PasswordSecret).to_owned()).filter(|s| !s.is_empty());
        let Some(meta) = self.team.as_mut() else {
            return self;
        };
        meta.bound = connections
            .linked
            .files
            .binding(meta.kind, &meta.id)
            .map(str::to_owned);
        meta.target = connections.password_target(meta.kind, &meta.id);
        meta.secret = secret;
        if !meta.stale() {
            return self;
        }
        let text = match (&meta.bound, &meta.target) {
            (Some(was), Some(now)) => {
                t::linked::password_target_changed(Text::data(now.clone()), Text::data(was.clone()))
            }
            _ => t::linked::password_not_bound(),
        };
        if let Some(f) = self
            .fields
            .iter_mut()
            .find(|f| f.id == FieldId::PasswordSecret)
        {
            f.error = Some(text);
        }
        self.fields.push(FormField {
            id: FieldId::Rebind,
            label: t::linked::label_rebind(),
            value: String::new(),
            placeholder: match &meta.target {
                Some(now) => t::linked::switch_rebind(Text::data(now.clone())),
                None => t::linked::switch_rebind_plain(),
            },
            error: None,
            choices: None,
            switch: Some(false),
        });
        self.fields.sort_by_key(|f| f.id.slot());
        self.cursor = 0;
        self
    }

    /// "Auf Team-Wert zurücksetzen": every field empty, so the values of the file apply once saved.
    pub fn reset_to_team(&mut self) {
        if self.team.is_none() {
            return;
        }
        for f in &mut self.fields {
            if matches!(
                f.id,
                FieldId::Name
                    | FieldId::Advanced
                    | FieldId::Password
                    | FieldId::Remember
                    | FieldId::Fingerprint
                    | FieldId::Rebind
            ) {
                continue;
            }
            f.value.clear();
            f.error = None;
        }
    }

    /// Whether the switch "dem neuen Ziel zuordnen" is on.
    pub(super) fn rebind_on(&self) -> bool {
        self.value(FieldId::Rebind) == SWITCH_ON
    }
}

/// Whether `e` sets nothing beyond its name (an override that only repeats the file).
pub(crate) fn is_empty_rdp_override(e: &OwnRdp) -> bool {
    *e == OwnRdp {
        name: e.name.clone(),
        ..OwnRdp::default()
    }
}

impl ConnView {
    /// "Bearbeiten" of a connection of a linked file: the form of its own overrides.
    pub(super) fn team_form(&self, item: &ManageItem, cx: &ListCtx) -> Option<EditForm> {
        let entry = &item.entry;
        match entry.kind {
            ConnectionKind::Ssh => Some(
                EditForm::edit_team_ssh(entry, cx.connections)
                    .with_tags(cx.tags())
                    .with_secrets(cx.secret_names)
                    .with_themes(&cx.validate.themes)
                    .with_password_binding(cx.connections),
            ),
            ConnectionKind::Rdp => {
                // The pin file is read here, once, never per frame.
                let pin = cx.connections.find_rdp(&entry.id).and_then(|r| {
                    let (host, port) = (r.host.clone()?, r.port.unwrap_or(3389));
                    tangram_rdp::KnownHosts::new(cx.rdp_known_hosts)
                        .get(&host, port)
                        .ok()
                        .flatten()
                        .map(|_| (host, port))
                });
                let one_shot = cx
                    .rdp_one_shot_passwords
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(&entry.id));
                Some(
                    EditForm::edit_team_rdp(entry, cx.connections, item.remembered, pin)
                        .with_tags(cx.tags())
                        .with_one_shot_password(one_shot)
                        .with_secrets(cx.secret_names)
                        .with_password_binding(cx.connections),
                )
            }
            ConnectionKind::Wsl | ConnectionKind::Local => None,
        }
    }
}

/// "Duplizieren" of a connection of a linked file: the form of a new own connection with its values (with the own
/// overrides) under a free name (`taken`: the names in use). A secret that is not bound to the current target is
/// left out; nothing is written until the form is saved.
pub(super) fn duplicate(item: &ManageItem, cx: &ListCtx, taken: &[String]) -> Option<EditForm> {
    let entry = &item.entry;
    let name = super::copy_name(&entry.name, taken);
    let mut plain = cx.connections.clone();
    let mut form = match entry.kind {
        ConnectionKind::Ssh => {
            let mut own = cx.connections.linked_ssh(&entry.id)?;
            let target = cx.connections.password_target(TeamKind::Ssh, &entry.id);
            let bound = cx
                .connections
                .linked
                .files
                .binding(TeamKind::Ssh, &entry.id)
                .map(str::to_owned);
            if target.is_none() || target != bound {
                own.password_secret = None;
            }
            own.name = name.clone();
            plain.own.ssh.push(own);
            let new_entry = ConnectionEntry {
                id: name.clone(),
                name: name.clone(),
                source: ConnectionSource::Own,
                kind: ConnectionKind::Ssh,
                tags: Vec::new(),
                file: None,
            };
            EditForm::edit(&new_entry, &plain)
                .with_tags(cx.tags())
                .with_secrets(cx.secret_names)
                .with_themes(&cx.validate.themes)
        }
        ConnectionKind::Rdp => {
            // An unbound secret is already left out here.
            let mut own = cx.connections.find_rdp(&entry.id)?;
            own.name = name.clone();
            plain.own.rdp.push(own);
            let new_entry = ConnectionEntry {
                id: name.clone(),
                name: name.clone(),
                source: ConnectionSource::Own,
                kind: ConnectionKind::Rdp,
                tags: Vec::new(),
                file: None,
            };
            EditForm::edit_rdp(&new_entry, &plain, false, None)
                .with_tags(cx.tags())
                .with_secrets(cx.secret_names)
        }
        ConnectionKind::Wsl | ConnectionKind::Local => return None,
    };
    form.title = t::conn::title_duplicate(Text::data(entry.name.clone()));
    form.original = None;
    form.source = None;
    form.cursor = 0;
    Some(form)
}

#[cfg(test)]
#[path = "team_form_tests.rs"]
mod tests;
