//! The remaining actions of the block's state: saving the form, the import, the sessions panel, the open choice and the answers to a question.

use super::{
    ChoiceAct, Confirm, ConfirmKind, ConnCmd, ConnView, FieldId, Focus, FormOutcome, ImportAct,
    ImportChoice, ImportPanel, ImportSource, ImportState, ListCtx, LoadOutcome, Section, TeamSave,
    import, is_empty_override, open_in_tab_of, team_form,
};
use crate::sesslist::PanelAct;
use crate::tabchoice::TabDest;
use tangram_config::{ConnectionSource, Connections};

impl ConnView {
    /// The search field of "Verwalten" has the keyboard: the list has the focus and the field holds text (the
    /// field then takes the keys; it is the same rule as `Want::Field` in the drawing).
    pub(super) fn search_has_keys(&self) -> bool {
        self.section == Section::Manage && self.focus == Focus::List && !self.search.is_empty()
    }

    /// Ctrl+A in the search field: with an empty search (no text to mark) it chooses all shown connections; with
    /// text, the second one (its whole text is marked already) chooses all connections found. Returns whether it did.
    pub fn select_found_from_search(&mut self, cx: &ListCtx) -> bool {
        if self.section != Section::Manage
            || self.form.is_some()
            || self.is_modal()
            || (!self.search.is_empty() && !self.search_all_marked)
        {
            return false;
        }
        self.select_all(cx);
        true
    }

    /// Typed or pasted text: into the form's field, or the search of "Verwalten".
    pub fn text(&mut self, text: &str) {
        if let Some(f) = &mut self.form {
            f.text(text);
        } else if !self.is_modal() && self.section == Section::Manage {
            self.search.extend(text.chars().filter(|c| !c.is_control()));
            self.manage_sel = 0;
            self.focus = Focus::List;
        }
    }

    /// Validates the form; the command that writes the entry if it is fine.
    pub fn save_form(&mut self, cx: &ListCtx) -> Option<ConnCmd> {
        let form = self.form.as_mut()?;
        // A form that writes into a linked file (a new connection only when "Gilt für" names a file).
        if let Some(cmd) = form.save_file(cx) {
            return cmd;
        }
        if form.multi.is_some() {
            return form.save_multi(cx);
        }
        if let Some(name) = form.wsl.clone() {
            let tags = tangram_config::normalize_tags(form.value(FieldId::Tags));
            let open_in_tab = open_in_tab_of(form.value(FieldId::OpenInTab));
            return Some(ConnCmd::SaveWsl {
                name,
                tags,
                open_in_tab,
            });
        }
        if let Some(meta) = form.team.clone() {
            let rebind = form.rebind_on();
            if form.rdp.is_some() {
                let save = form.validate_rdp(cx.validate)?;
                let bind =
                    team_form::may_bind(&meta, save.entry.password_secret.as_deref(), rebind);
                return Some(ConnCmd::SaveTeam(Box::new(TeamSave::Rdp {
                    entry: save.entry,
                    password: save.password,
                    one_shot: save.one_shot,
                    forget_pin: save.forget_pin,
                    bind,
                })));
            }
            let entry = form.validate(cx.validate)?;
            let bind = team_form::may_bind(&meta, entry.password_secret.as_deref(), rebind);
            return Some(ConnCmd::SaveTeam(Box::new(TeamSave::Ssh { entry, bind })));
        }
        if form.rdp.is_some() {
            let save = form.validate_rdp(cx.validate)?;
            return Some(ConnCmd::SaveRdp {
                original: form.original.clone(),
                entry: Box::new(save.entry),
                password: save.password,
                one_shot: save.one_shot,
                forget_pin: save.forget_pin,
            });
        }
        let entry = form.validate(cx.validate)?;
        let from_config = matches!(
            form.source,
            Some(ConnectionSource::SshConfig | ConnectionSource::SshConfigWithOverrides)
        );
        let remove = from_config && is_empty_override(&entry);
        Some(ConnCmd::Save {
            original: form.original.clone(),
            entry: Box::new(entry),
            remove,
        })
    }

    /// Runs a button or key outcome of the form.
    pub fn form_outcome(&mut self, outcome: FormOutcome, cx: &ListCtx) -> Option<ConnCmd> {
        match outcome {
            FormOutcome::Cancel => {
                self.form = None;
                None
            }
            FormOutcome::Save => self.save_form(cx),
        }
    }

    /// Runs the answer of the confirmation.
    /// A question or the choice of a tab covers the lists (they take no input).
    pub fn is_modal(&self) -> bool {
        self.confirm.is_some()
            || self.tab_choice.is_some()
            || self.sessions.is_some()
            || self.import.is_some()
    }

    /// The preview of the import, if it is shown.
    pub fn import_panel(&mut self) -> Option<&mut ImportPanel> {
        match &mut self.import {
            Some(ImportState::Ready(p)) => Some(p),
            _ => None,
        }
    }

    /// The choice "Importieren aus", if it is shown.
    pub fn import_choice(&mut self) -> Option<&mut ImportChoice> {
        match &mut self.import {
            Some(ImportState::Choose(c)) => Some(c),
            _ => None,
        }
    }

    /// A line of the choice "Importieren aus": the file dialog, the preview of PuTTY or SuperPuTTY (or a
    /// message below the list), or nothing.
    pub fn choice_act(&mut self, act: ChoiceAct, connections: &Connections) {
        let Some(c) = self.import_choice() else {
            return;
        };
        let outcome = match act {
            ChoiceAct::Cancel => LoadOutcome::Cancelled,
            ChoiceAct::Pick(ImportSource::MobaXterm) => {
                self.import = Some(ImportState::PickFile);
                return;
            }
            ChoiceAct::Pick(source) => c.outcome(source, connections),
        };
        self.take_outcome(outcome);
    }

    fn take_outcome(&mut self, outcome: LoadOutcome) {
        match outcome {
            LoadOutcome::Pending => {}
            LoadOutcome::Cancelled => self.import = None,
            LoadOutcome::Info(text, error) => {
                self.import = None;
                self.info = Some((text, error));
            }
            LoadOutcome::Ready(p) => self.import = Some(ImportState::Ready(p)),
        }
    }

    /// Takes the answer of the search for PuTTY and SuperPuTTY (the choice, or at once the file dialog if
    /// neither is there) and of the file dialog and the read: the preview, a message below the list, or
    /// nothing.
    pub fn poll_import(&mut self, connections: &Connections) {
        if let Some(ImportState::Probing(rx)) = &self.import {
            if let Some(choice) = import::poll_probe(rx) {
                self.import = Some(if choice.is_needed() {
                    ImportState::Choose(choice)
                } else {
                    ImportState::PickFile
                });
            }
            return;
        }
        let Some(ImportState::Waiting(rx)) = &self.import else {
            return;
        };
        match import::poll(rx, connections) {
            LoadOutcome::Pending => {}
            LoadOutcome::Cancelled => self.import = None,
            LoadOutcome::Info(text, error) => {
                self.import = None;
                self.info = Some((text, error));
            }
            LoadOutcome::Ready(p) => self.import = Some(ImportState::Ready(p)),
        }
    }

    /// A button or key of the import preview.
    pub fn import_act(&mut self, act: ImportAct) -> Option<ConnCmd> {
        let p = self.import_panel()?;
        if !p.enabled(act) {
            return None;
        }
        match act {
            ImportAct::All => p.set_all(true),
            ImportAct::None => p.set_all(false),
            ImportAct::Apply => {
                p.error = None;
                return Some(ConnCmd::ImportApply(p.entries()));
            }
            ImportAct::Cancel => self.import = None,
        }
        None
    }

    /// A button or key of the list of sessions: the command to run, or a question.
    pub fn panel_act(&mut self, act: PanelAct) -> Option<ConnCmd> {
        let p = self.sessions.as_mut()?;
        if !p.enabled(act) {
            return None;
        }
        match act {
            PanelAct::Close => {
                self.sessions = None;
                None
            }
            PanelAct::Open => {
                let cmd = p.open_cmd();
                // The block comes forward (or opens) beside the list: the list is done.
                self.sessions = None;
                cmd
            }
            PanelAct::End => {
                let r = p.selected()?;
                self.confirm = Some(Confirm::end_session(
                    &p.name,
                    &p.key,
                    &r.row.id,
                    r.row.text(),
                ));
                None
            }
            PanelAct::EndAll => {
                self.confirm = Some(Confirm::end_all(&p.name, &p.key, p.rows.len()));
                None
            }
        }
    }

    /// Tab `dest` was chosen for what the open choice opens.
    pub fn tab_chosen(&mut self, dest: TabDest) -> Option<ConnCmd> {
        let c = self.tab_choice.take()?;
        Some(ConnCmd::OpenIn { what: c.what, dest })
    }

    pub fn confirm_answer(&mut self, yes: bool) -> Option<ConnCmd> {
        let c = self.confirm.take()?;
        if !yes {
            return None;
        }
        Some(match c.kind {
            ConfirmKind::DiscardForm => {
                self.form = None;
                return None;
            }
            ConfirmKind::Delete(n) => ConnCmd::Delete(n),
            ConfirmKind::RemoveOverrides(n) => ConnCmd::RemoveOverrides(n),
            ConfirmKind::RemoveTeamOverrides { kind, id } => {
                ConnCmd::RemoveTeamOverrides { kind, id }
            }
            ConfirmKind::DeleteRdp(n) => ConnCmd::DeleteRdp(n),
            ConfirmKind::EndSession { name, key, id } => ConnCmd::SessionEnd { name, key, id },
            ConfirmKind::RemoveHelper { name, key, mode } => {
                ConnCmd::RemoveHelperNow { name, key, mode }
            }
            ConfirmKind::EndAll { name, key } => ConnCmd::EndAllNow { name, key },
            ConfirmKind::UpdateHelper { name, key, purpose } => {
                ConnCmd::UpdateHelperNow { name, key, purpose }
            }
            ConfirmKind::OpenAll { targets } => ConnCmd::OpenAll { targets },
            ConfirmKind::DeleteMany(d) => ConnCmd::DeleteMany(d),
            ConfirmKind::DeleteTeam { file, entry } => ConnCmd::WriteTeam {
                file,
                changes: vec![tangram_config::TeamChange::Remove(*entry)],
                form: false,
            },
        })
    }
}
