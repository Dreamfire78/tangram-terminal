//! `ConnView::activate`: what a button of the block does for the selected row.

use super::{
    BtnAct, Confirm, ConnCmd, ConnView, EditForm, ImportState, ListCtx, ManageItem,
    OPEN_ALL_ASK_ABOVE, Section, Target, rdp_store_name, tags, team_file, team_form,
};
use crate::sessmanage::Purpose;
use tangram_config::{ConnectionKind, ConnectionSource, TeamKind};
use tangram_i18n::t;

impl ConnView {
    /// Runs button `act` for the selected row.
    pub fn activate(&mut self, act: BtnAct, cx: &ListCtx) -> Option<ConnCmd> {
        self.info = None;
        match act {
            BtnAct::EditMany => {
                self.edit_many(cx);
                None
            }
            BtnAct::DeleteMany => {
                self.ask_delete_many(cx);
                None
            }
            BtnAct::ClearSelection => {
                self.clear_picked();
                None
            }
            BtnAct::OpenBlock => self
                .selected_open(cx)
                .map(|r| ConnCmd::OpenBlock(r.target.clone())),
            BtnAct::Reconnect => self
                .selected_open(cx)
                .map(|r| ConnCmd::Reconnect(r.target.clone())),
            BtnAct::Disconnect => self
                .selected_open(cx)
                .map(|r| ConnCmd::Disconnect(r.target.clone())),
            BtnAct::DisconnectAll => Some(ConnCmd::DisconnectAll),
            BtnAct::Spread => Some(ConnCmd::Spread),
            BtnAct::GoManage => self.set_section(Section::Manage),
            BtnAct::ConnectNewTab => self
                .selected_manage(cx)
                .and_then(ManageItem::target)
                .map(ConnCmd::OpenNewTab),
            BtnAct::ToggleFile => {
                let id = self.selected_file(cx)?;
                self.toggle_file(&id, cx)
            }
            BtnAct::LinkFile => Some(ConnCmd::LinkFile),
            BtnAct::ManageFiles => Some(ConnCmd::ManageFiles),
            BtnAct::Duplicate => self.duplicate_selected(cx),
            BtnAct::CancelBackground => {
                let r = self.selected_open(cx).filter(|r| r.in_background())?;
                match &r.target {
                    Target::Ssh { key: Some(k), .. } => Some(ConnCmd::CancelBackground(k.clone())),
                    _ => None,
                }
            }
            BtnAct::SessionOpen => self
                .selected_session(cx)
                .and_then(|(r, s)| Self::session_cmd(r, s)),
            BtnAct::SessionEnd => self.ask_end_session(cx),
            BtnAct::ConnectShow => self.connect_show(cx),
            BtnAct::New => self.new_ssh_form(cx),
            BtnAct::CopyToFile => {
                let items: Vec<&ManageItem> = if self.is_multi() {
                    self.picked_items(cx)
                } else {
                    self.selected_manage(cx).into_iter().collect()
                };
                self.copy_form(&items, cx);
                None
            }
            BtnAct::Import => {
                self.import = Some(ImportState::Start);
                None
            }
            BtnAct::NewRdp => self.new_rdp_form(cx),
            BtnAct::Adopt => self.adopt_selected(cx),
            BtnAct::Edit => self.edit_selected(cx),
            BtnAct::OpenAll => self.open_all_in_tag(cx),
            BtnAct::ToggleTag => {
                if let Some((g, file)) = self.selected_tag(cx) {
                    self.toggle_tag(&g, file.as_deref());
                }
                None
            }
            BtnAct::Connect => self
                .selected_manage(cx)
                .and_then(ManageItem::target)
                .map(ConnCmd::OpenBlock),
            BtnAct::Delete => self.ask_delete(cx),
            BtnAct::RemoveOverrides => self.ask_remove_overrides(cx),
            BtnAct::ForgetPassword => {
                self.selected_manage(cx)
                    .filter(|i| i.remembered)
                    .map(|i| match i.entry.kind {
                        ConnectionKind::Rdp => {
                            ConnCmd::ForgetRdpPassword(rdp_store_name(cx.connections, &i.entry.id))
                        }
                        _ => ConnCmd::ForgetPassword(i.entry.id.clone()),
                    })
            }
        }
    }

    /// Connects the selected connection and lists its durable sessions.
    fn connect_show(&mut self, cx: &ListCtx) -> Option<ConnCmd> {
        let name = match self.section {
            Section::Open => match &self.selected_open(cx)?.target {
                Target::Ssh { name, .. } => name.clone(),
                _ => return None,
            },
            Section::Manage => self.selected_manage(cx)?.entry.id.clone(),
            Section::Secrets => return None,
        };
        Some(ConnCmd::Survey {
            name,
            key: None,
            purpose: Purpose::Show,
        })
    }

    /// Opens the form for a copy of the selected own or linked connection.
    fn duplicate_selected(&mut self, cx: &ListCtx) -> Option<ConnCmd> {
        let item = self.selected_manage(cx)?;
        if !matches!(
            item.entry.source,
            ConnectionSource::Own | ConnectionSource::Linked
        ) {
            return None;
        }
        let taken: Vec<String> = cx
            .validate
            .own_names
            .iter()
            .chain(&cx.validate.rdp_names)
            .cloned()
            .collect();
        if item.entry.source == ConnectionSource::Linked {
            self.form = team_form::duplicate(item, cx, &taken);
            return None;
        }
        match item.entry.kind {
            ConnectionKind::Ssh => {
                self.form = Some(
                    EditForm::duplicate(&item.entry, cx.connections, &taken)
                        .with_tags(cx.tags())
                        .with_secrets(cx.secret_names)
                        .with_themes(&cx.validate.themes),
                );
            }
            ConnectionKind::Rdp => {
                self.form = Some(
                    EditForm::duplicate_rdp(&item.entry, cx.connections, &taken)
                        .with_tags(cx.tags())
                        .with_secrets(cx.secret_names),
                );
            }
            ConnectionKind::Wsl | ConnectionKind::Local => {}
        }
        None
    }

    /// Asks whether to end the selected durable session.
    fn ask_end_session(&mut self, cx: &ListCtx) -> Option<ConnCmd> {
        let (r, s) = self.selected_session(cx)?;
        if let Target::Ssh {
            name,
            key: Some(key),
        } = &r.target
        {
            self.confirm = Some(Confirm::end_session(name, key, &s.id, s.text()));
        }
        None
    }

    /// Opens the form for a new SSH connection.
    fn new_ssh_form(&mut self, cx: &ListCtx) -> Option<ConnCmd> {
        let file = self.file_of_selection(cx);
        self.form = Some(
            EditForm::new_entry()
                .with_tags(cx.tags())
                .with_secrets(cx.secret_names)
                .with_themes(&cx.validate.themes)
                .with_applies_to(cx.connections, file.as_deref()),
        );
        None
    }

    /// Opens the form for a new RDP connection.
    fn new_rdp_form(&mut self, cx: &ListCtx) -> Option<ConnCmd> {
        let file = self.file_of_selection(cx);
        self.form = Some(
            EditForm::new_rdp()
                .with_tags(cx.tags())
                .with_secrets(cx.secret_names)
                .with_applies_to(cx.connections, file.as_deref()),
        );
        None
    }

    /// Opens the form that adopts a host of `~/.ssh/config` as an own connection.
    fn adopt_selected(&mut self, cx: &ListCtx) -> Option<ConnCmd> {
        let item = self.selected_manage(cx)?;
        let taken: Vec<String> = cx
            .validate
            .own_names
            .iter()
            .chain(&cx.validate.rdp_names)
            .cloned()
            .chain(cx.connections.ssh_config.host_aliases())
            .collect();
        let form = EditForm::adopt(&item.entry, cx.connections, &taken)?;
        self.form = Some(
            form.with_tags(cx.tags())
                .with_secrets(cx.secret_names)
                .with_themes(&cx.validate.themes),
        );
        None
    }

    /// Opens the form to edit the selected connection (by its kind and source).
    fn edit_selected(&mut self, cx: &ListCtx) -> Option<ConnCmd> {
        let item = self.selected_manage(cx)?;
        if item.entry.source.is_foreign() {
            return None;
        }
        if team_file::writable_team_entry(item, cx.connections).is_some() {
            // The file may be changed: "Gilt für" offers both, the safe one (only me) comes first.
            self.form = self.applies_pair_form(item, cx, false);
            return None;
        }
        if item.entry.source == ConnectionSource::Linked {
            self.form = self.team_form(item, cx);
            return None;
        }
        match item.entry.kind {
            ConnectionKind::Ssh => {
                self.form = Some(
                    EditForm::edit(&item.entry, cx.connections)
                        .with_tags(cx.tags())
                        .with_secrets(cx.secret_names)
                        .with_themes(&cx.validate.themes)
                        .with_password_binding(cx.connections),
                );
            }
            ConnectionKind::Rdp => {
                self.form = Some(Self::edit_rdp_form(item, cx));
            }
            ConnectionKind::Wsl => {
                let open_in_tab = cx.connections.wsl_open_in_tab(&item.entry.id);
                self.form = Some(EditForm::edit_wsl(&item.entry, open_in_tab).with_tags(cx.tags()));
            }
            ConnectionKind::Local => {}
        }
        None
    }

    /// The form to edit an RDP connection.
    fn edit_rdp_form(item: &ManageItem, cx: &ListCtx) -> EditForm {
        // The pin file is read here, once, never per frame.
        let pin = cx
            .connections
            .rdp()
            .iter()
            .find(|r| r.name.eq_ignore_ascii_case(&item.entry.id))
            .and_then(|r| {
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
            .any(|n| n.eq_ignore_ascii_case(&item.entry.id));
        EditForm::edit_rdp(&item.entry, cx.connections, item.remembered, pin)
            .with_tags(cx.tags())
            .with_one_shot_password(one_shot)
            .with_secrets(cx.secret_names)
            .with_password_binding(cx.connections)
    }

    /// Opens all connections of the selected tag section (asks first for a big tag).
    fn open_all_in_tag(&mut self, cx: &ListCtx) -> Option<ConnCmd> {
        let (tag, file) = self.selected_tag(cx)?;
        let targets = tags::member_targets(cx.manage, &tag, file.as_deref());
        if targets.is_empty() {
            self.info = Some((t::conn::info_tag_empty(), true));
            return None;
        }
        if targets.len() > OPEN_ALL_ASK_ABOVE {
            self.confirm = Some(Confirm::open_tag(&tag, targets));
            return None;
        }
        Some(ConnCmd::OpenAll { targets })
    }

    /// Asks whether to delete the selected connection.
    fn ask_delete(&mut self, cx: &ListCtx) -> Option<ConnCmd> {
        let item = self.selected_manage(cx)?;
        if let Some((file, base)) = team_file::writable_team_entry(item, cx.connections) {
            let name = team_file::file_name(cx.connections, &file);
            self.confirm = Some(Confirm::delete_team(&file, &name, base));
            return None;
        }
        self.confirm = Some(if item.entry.kind == ConnectionKind::Rdp {
            Confirm::delete_rdp(&item.entry.id, item.remembered)
        } else {
            Confirm::delete(&item.entry.id)
        });
        None
    }

    /// Asks whether to remove the overrides of the selected connection.
    fn ask_remove_overrides(&mut self, cx: &ListCtx) -> Option<ConnCmd> {
        let item = self.selected_manage(cx)?;
        self.confirm = Some(match (item.entry.source, item.entry.kind) {
            (ConnectionSource::Linked, ConnectionKind::Rdp) => {
                Confirm::remove_team_overrides(TeamKind::Rdp, &item.entry.id)
            }
            (ConnectionSource::Linked, _) => {
                Confirm::remove_team_overrides(TeamKind::Ssh, &item.entry.id)
            }
            _ => Confirm::remove_overrides(&item.entry.id),
        });
        None
    }
}
