//! The commands of the connection lists about linked connection files: folding a file's block, linking and
//! managing files (settings), and saving or removing the own overrides of one of their connections with the
//! binding of its password to the connection's target.

use eframe::egui;
use tangram_config::{Connections, OwnRdp, OwnSsh, TeamKind};
use tangram_i18n::{Text, t};
use tangram_layout::BlockId;

use crate::app::TangramApp;
use crate::connview::TeamSave;

/// The connections as they are once override `entry` of a `kind` connection of a linked file is saved (`None`:
/// removed), to learn the connection's target after saving.
pub(super) fn with_override(
    connections: &Connections,
    kind: TeamKind,
    id: &str,
    ssh: Option<&OwnSsh>,
    rdp: Option<&OwnRdp>,
) -> Connections {
    let mut c = connections.clone();
    match kind {
        TeamKind::Ssh => {
            c.own.ssh.retain(|e| !e.name.eq_ignore_ascii_case(id));
            c.own.ssh.extend(ssh.cloned());
        }
        TeamKind::Rdp => {
            c.own.rdp.retain(|e| !e.name.eq_ignore_ascii_case(id));
            c.own.rdp.extend(rdp.cloned());
        }
    }
    c
}

/// The binding to write for an override with secret `secret`: to the target after saving, none without a secret.
pub(super) fn binding_after(
    after: &Connections,
    kind: TeamKind,
    id: &str,
    secret: Option<&str>,
) -> Option<String> {
    secret?;
    after.password_target(kind, id)
}

impl TangramApp {
    /// "Verbindungsdatei einbinden …": the settings, section "Verbindungen", with the form open.
    pub(super) fn link_file_form(&mut self) {
        self.open_settings(Some(crate::settings::SectionId::Connections));
        if let Some(tab) = self.tab_id()
            && let Some(v) = self.settings_ui.views.get_mut(&tab)
        {
            v.connections.files.open_link_form();
        }
    }

    /// Saves the own overrides of a connection of a linked file (an override that sets nothing is removed) and
    /// binds its password: to the target after saving when `bind` says so, removed without a secret.
    pub(super) fn save_team(
        &mut self,
        block: Option<BlockId>,
        save: TeamSave,
        ctx: &egui::Context,
    ) {
        let paths = self.config.paths.clone();
        let (kind, id, secret, bind) = match &save {
            TeamSave::Ssh { entry, bind } => (
                TeamKind::Ssh,
                entry.name.clone(),
                entry.password_secret.clone(),
                *bind,
            ),
            TeamSave::Rdp { entry, bind, .. } => (
                TeamKind::Rdp,
                entry.name.clone(),
                entry.password_secret.clone(),
                *bind,
            ),
        };
        let shown = Text::data(tangram_config::linked_display_name(&id).to_owned());
        let (after, result) = match &save {
            TeamSave::Ssh { entry, .. } => {
                let empty = crate::connview::is_empty_override(entry);
                let after = with_override(
                    &self.config.connections,
                    kind,
                    &id,
                    (!empty).then_some(entry),
                    None,
                );
                let r = if empty {
                    tangram_config::remove_ssh(&paths, &id).map(|_| ())
                } else {
                    tangram_config::upsert_ssh(&paths, entry.clone())
                };
                (after, r)
            }
            TeamSave::Rdp { entry, .. } => {
                let empty = crate::connview::team_form::is_empty_rdp_override(entry);
                let after = with_override(
                    &self.config.connections,
                    kind,
                    &id,
                    None,
                    (!empty).then_some(entry),
                );
                let r = if empty {
                    tangram_config::remove_rdp(&paths, &id).map(|_| ())
                } else {
                    tangram_config::upsert_rdp(&paths, entry.clone())
                };
                (after, r)
            }
        };
        if let Err(e) = result {
            self.team_form_error(block, t::conn::err_not_saved(e.text()));
            return;
        }
        let mut late_problem = None;
        if bind || secret.is_none() {
            let target = binding_after(&after, kind, &id, secret.as_deref());
            if let Err(e) = tangram_config::bind_password(&paths, kind, &id, target.as_deref()) {
                late_problem = Some(t::conn::err_not_saved(e.text()));
            }
        }
        if let TeamSave::Rdp {
            password,
            one_shot,
            forget_pin,
            ..
        } = &save
        {
            // The remembered password of a connection of a linked file is stored with its target: one typed now
            // is for the target after saving; "forget" forgets the one of the target before.
            let before = crate::connview::rdp_store_name(&self.config.connections, &id);
            let now = crate::connview::rdp_store_name(&after, &id);
            self.rdp.rejected.remove(&before);
            self.rdp.rejected.remove(&now);
            self.rdp.one_shot_passwords.apply(Some(&id), &id, one_shot);
            let store = self.remote.secrets.store();
            let r = match password {
                crate::rdpcred::PasswordChange::Keep => Ok(()),
                crate::rdpcred::PasswordChange::Set(p) => {
                    crate::rdpcred::remember_after_login(store.as_deref(), &now, &p.0, true)
                        // The ones remembered for targets the file named before can never be offered again.
                        .and_then(|()| {
                            crate::rdpcred::forget_other_targets(store.as_deref(), &id, Some(&now))
                        })
                        .map(|_| ())
                }
                crate::rdpcred::PasswordChange::Forget => {
                    crate::rdpcred::forget_password(store.as_deref(), &before)
                }
            };
            if let Err(e) = r {
                late_problem = Some(t::conn::err_saved_password_failed(e));
            }
            self.remote.secrets.invalidate();
            if let Some((host, port)) = forget_pin
                && let Err(e) =
                    tangram_rdp::KnownHosts::new(paths.rdp_known_hosts_file()).remove(host, *port)
            {
                // The error of the pin file is English text for logs: shown as data.
                late_problem
                    .get_or_insert(t::conn::err_saved_pin_failed(Text::data(e.to_string())));
            }
        }
        match late_problem {
            None => {
                if let Some(v) = block.and_then(|b| self.conn_views.get_mut(&b)) {
                    v.form = None;
                    v.select_after_save(&id);
                }
                self.set_conn_info(block, t::conn::info_saved(shown), false);
            }
            Some(p) => self.team_form_error(block, p),
        }
        self.reload_connections(ctx);
    }

    /// Removes the own overrides of a connection of a linked file and the binding of its password.
    pub(super) fn remove_team_overrides(
        &mut self,
        block: Option<BlockId>,
        kind: TeamKind,
        id: &str,
        ctx: &egui::Context,
    ) {
        let paths = self.config.paths.clone();
        let removed = match kind {
            TeamKind::Ssh => tangram_config::remove_ssh(&paths, id),
            TeamKind::Rdp => tangram_config::remove_rdp(&paths, id),
        };
        let shown = Text::data(tangram_config::linked_display_name(id).to_owned());
        match removed.and_then(|_| tangram_config::bind_password(&paths, kind, id, None)) {
            Ok(()) => {
                // Passwords remembered for this connection (any target) go with the overrides.
                if kind == TeamKind::Rdp {
                    let store = self.remote.secrets.store();
                    let forgot = crate::rdpcred::forget_other_targets(store.as_deref(), id, None);
                    self.remote.secrets.invalidate();
                    if let Err(e) = forgot {
                        self.set_conn_info(block, t::conn::err_saved_password_failed(e), true);
                        self.reload_connections(ctx);
                        return;
                    }
                }
                self.set_conn_info(block, t::linked::info_overrides_removed(shown), false);
                self.reload_connections(ctx);
            }
            Err(e) => self.set_conn_info(block, t::conn::err_not_saved(e.text()), true),
        }
    }

    fn team_form_error(&mut self, block: Option<BlockId>, text: Text) {
        if let Some(f) = block
            .and_then(|b| self.conn_views.get_mut(&b))
            .and_then(|v| v.form.as_mut())
        {
            f.error = Some(text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tangram_config::{LinkedFile, LinkedFiles, LinkedSet, TeamFile};

    fn team() -> Connections {
        let files = LinkedFiles {
            files: vec![LinkedFile {
                id: "abc".into(),
                name: "Team".into(),
                path: "team.toml".into(),
                allow_changes: false,
                folded: false,
            }],
            bindings: Vec::new(),
        };
        let mut c = Connections {
            linked: LinkedSet::new(files, std::path::Path::new("."), None),
            ..Connections::default()
        };
        let data = TeamFile {
            ssh: vec![OwnSsh {
                name: "db".into(),
                host: Some("db.example".into()),
                user: Some("ops".into()),
                ..OwnSsh::default()
            }],
            rdp: vec![OwnRdp {
                name: "db".into(),
                host: Some("win.example".into()),
                user: Some("admin".into()),
                ..OwnRdp::default()
            }],
            issues: Vec::new(),
        };
        c.set_linked_data(vec![("abc".into(), Arc::new(data))]);
        c
    }

    #[test]
    fn the_binding_follows_the_target_after_saving() {
        let c = team();
        let id = "team:abc/db";
        // A user of one's own: the password is bound to the new target.
        let o = OwnSsh {
            name: id.into(),
            user: Some("me".into()),
            password_secret: Some("pw".into()),
            ..OwnSsh::default()
        };
        let after = with_override(&c, TeamKind::Ssh, id, Some(&o), None);
        assert_eq!(
            binding_after(&after, TeamKind::Ssh, id, Some("pw")).as_deref(),
            Some("me@db.example:22")
        );
        // Without a secret there is nothing to bind.
        assert_eq!(binding_after(&after, TeamKind::Ssh, id, None), None);
        // The RDP connection of the same name is bound on its own (to its own target).
        let r = OwnRdp {
            name: id.into(),
            password_secret: Some("pw".into()),
            ..OwnRdp::default()
        };
        let after = with_override(&c, TeamKind::Rdp, id, None, Some(&r));
        assert_eq!(
            binding_after(&after, TeamKind::Rdp, id, Some("pw")).as_deref(),
            Some("admin@win.example:3389")
        );
        // Removing the override takes it out again.
        let after = with_override(&after, TeamKind::Rdp, id, None, None);
        assert!(after.own.rdp.is_empty());
    }
}
