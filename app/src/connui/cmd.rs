//! Commands of the connections block (`ConnCmd`) and the status bar: running them, reconnecting
//! and forgetting passwords (the `impl TangramApp` part of the connections block).

use super::*;

impl TangramApp {
    /// `block:connections`: focuses the connections block of the active tab or opens one.
    pub(crate) fn open_connections_block(&mut self, area: Rect, m: &Metrics, ppp: f32) {
        let Some(tab) = self.tab_id() else {
            return;
        };
        let existing = self.tab().and_then(|t| {
            t.blocks()
                .into_iter()
                .find(|b| self.blocks.has_conn(ConnHost::Block(*b)))
        });
        if let Some(id) = existing {
            if let Some(t) = self.tab_mut() {
                let _ = t.focus(id);
            }
            return;
        }
        // A new connections block belongs to this machine: where blocks open in tabs it follows the rule.
        let spec = match self.open_by_tab_rule(BlockSpec::connections().into(), area, m, ppp) {
            crate::opentabs::ByRule::Done(_) => return,
            crate::opentabs::ByRule::NotApplied(job) => job.spec,
        };
        if let Ok(id) = self.add_beside_active(tab, spec, area) {
            let size = self.size_of_block(id, area, m, ppp);
            self.spawn_block(id, size);
            if let Some(t) = self.tab_mut() {
                let _ = t.focus(id);
            }
        }
    }

    /// Runs the commands that blocks and the status bar queued.
    pub(crate) fn run_conn_cmds(&mut self, ctx: &egui::Context, area: Rect, m: &Metrics, ppp: f32) {
        // Connections that ended for "Neu verbinden": their blocks connect again.
        for key in std::mem::take(&mut self.remote.reconnect_ready) {
            for b in self.blocks_on(&key) {
                self.restart_block(b, m, ppp, area);
            }
            // Remote views too (without prompts, like a restored block); with a terminal on it they join its
            // connection. Needed when only a view opened on a connection that was just closed.
            for b in self.view_blocks_on(&key) {
                if let Some(link) = self.blocks.view(&b).and_then(|st| st.remote()?.link()) {
                    link.connect(false);
                }
            }
        }
        // "Verbinden" in a remote view block: the disconnected SSH terminals of that connection
        // connect with it instead of waiting for Enter.
        let asked = self
            .remote
            .view_connects
            .lock()
            .map(|mut a| std::mem::take(&mut *a))
            .unwrap_or_default();
        for key in asked {
            for b in self.blocks_on(&key) {
                let down = self
                    .blocks
                    .term(&b)
                    .and_then(|v| v.term.as_ref())
                    .and_then(|t| t.exit_status())
                    .is_some_and(|s| s.is_disconnected());
                if down {
                    self.restart_block(b, m, ppp, area);
                }
            }
        }
        let cmds = std::mem::take(&mut self.pending_conn);
        if cmds.is_empty() {
            return;
        }
        for (block, cmd) in cmds {
            self.run_conn_cmd(block, cmd, ctx, area, m, ppp);
        }
        ctx.request_repaint_of(ViewportId::ROOT);
    }

    pub(super) fn run_conn_cmd(
        &mut self,
        block: Option<ConnHost>,
        cmd: ConnCmd,
        ctx: &egui::Context,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        match cmd {
            ConnCmd::OpenBlock(t) => {
                if block == Some(ConnHost::Popup) {
                    // The new block must not appear behind the popup.
                    self.close_status_popup();
                }
                self.open_from_connections(block, OpenWhat::Target(t), area, m, ppp);
            }
            ConnCmd::OpenNewTab(target) => {
                if block == Some(ConnHost::Popup) {
                    self.close_status_popup();
                }
                self.open_connect_tab(block, target, area, m, ppp);
            }
            ConnCmd::SetFlat(flat) => self.set_connections_flat(flat),
            ConnCmd::Reconnect(t) => self.reconnect(&t, area, m, ppp),
            ConnCmd::Disconnect(Target::Ssh { key: Some(k), .. }) => {
                self.request_disconnect_key(k);
            }
            ConnCmd::Disconnect(Target::Rdp(name)) => {
                for b in self.rdp_blocks_of(&name) {
                    self.rdp_disconnect(b);
                }
            }
            ConnCmd::Disconnect(_) => {}
            ConnCmd::CancelBackground(k) => self.cancel_background(&k),
            ConnCmd::Spread => {
                if block == Some(ConnHost::Popup) {
                    self.close_status_popup();
                }
                let from = block.and_then(ConnHost::block);
                self.spread_connections(ctx, from, area);
            }
            ConnCmd::DisconnectAll => self.disconnect_all(),
            ConnCmd::RefreshWsl => {
                if let Some(v) = block.and_then(|b| self.blocks.conn_mut(b)) {
                    v.wsl = Some(tangram_config::list_wsl_distributions());
                }
                // PuTTY and SuperPuTTY: in the background, the list shows the new state when it is read.
                self.refresh_foreign();
            }
            ConnCmd::Save {
                entry,
                original,
                remove,
            } => self.save_connection(block, entry, original, remove, ctx),
            ConnCmd::Delete(name) => {
                self.remove_connection(block, &name, t::conn::info_deleted(), ctx);
            }
            ConnCmd::RemoveOverrides(name) => {
                self.remove_connection(block, &name, t::conn::info_overrides_removed(), ctx);
            }
            ConnCmd::ForgetPassword(name) => self.forget_password(block, &name),
            ConnCmd::SaveTeam(save) => self.save_team(block, *save, ctx),
            ConnCmd::RemoveTeamOverrides { kind, id } => {
                self.remove_team_overrides(block, kind, &id, ctx);
            }
            ConnCmd::FoldFile { id, folded } => self.fold_linked_file(&id, folded),
            ConnCmd::WriteTeam {
                file,
                changes,
                form,
            } => self.write_team(block, &file, changes, form, ctx),
            ConnCmd::WriteTeamMany(writes) => self.write_team_many(block, writes, ctx),
            ConnCmd::CopyToTeam {
                dest,
                entries,
                same,
                remove_own,
            } => self.copy_to_team(block, dest, entries, same, remove_own, ctx),
            ConnCmd::LinkFile => self.link_file_form(),
            ConnCmd::ManageFiles => {
                self.open_settings(Some(crate::settings::SectionId::Connections));
            }
            ConnCmd::SaveRdp {
                entry,
                original,
                password,
                one_shot,
                forget_pin,
            } => self.save_rdp(
                block,
                *entry,
                original,
                (&password, &one_shot),
                forget_pin,
                ctx,
            ),
            ConnCmd::DeleteRdp(name) => self.delete_rdp(block, &name, ctx),
            ConnCmd::ForgetRdpPassword(name) => self.forget_rdp_password(block, &name),
            ConnCmd::SessionOpen { name, key, id } => {
                if block == Some(ConnHost::Popup) {
                    self.close_status_popup();
                }
                // A session a block shows: that block comes forward (never the choice of a tab).
                match self.block_showing_session(&id) {
                    Some(b) => self.jump_to_block(b),
                    None => self.open_from_connections(
                        block,
                        OpenWhat::Session { name, key, id },
                        area,
                        m,
                        ppp,
                    ),
                }
            }
            ConnCmd::OpenIn {
                what: OpenWhat::All { targets },
                dest,
            } => {
                self.open_group_in(block, &targets, &dest, area, m, ppp);
                // The new blocks must not appear behind the popup (a failure keeps it open with its notice).
                if block == Some(ConnHost::Popup)
                    && self
                        .blocks
                        .conn(ConnHost::Popup)
                        .is_none_or(|v| v.info.as_ref().is_none_or(|(_, err)| !*err))
                {
                    self.close_status_popup();
                }
            }
            ConnCmd::OpenIn { what, dest } => self.open_in_tab(block, &what, &dest),
            ConnCmd::ImportApply(entries) => self.import_connections(block, &entries, ctx),
            ConnCmd::SaveMany { ops, skipped } => self.save_many(block, &ops, skipped, ctx),
            ConnCmd::DeleteMany(plan) => self.delete_many(block, &plan, ctx),
            ConnCmd::OpenAll { targets } => {
                self.ask_group_tab(block, targets);
            }
            ConnCmd::SaveWsl {
                name,
                tags,
                open_in_tab,
            } => self.save_wsl_options(block, &name, &tags, open_in_tab, ctx),
            ConnCmd::SessionEnd { key, id, .. } => self.end_session_on_target(key, id),
            ConnCmd::Survey { name, key, purpose } => {
                self.begin_survey(block, name, key, purpose);
            }
            ConnCmd::RemoveHelperNow { name, key, mode } => {
                self.run_helper_removal(name, key, mode);
            }
            ConnCmd::EndAllNow { name, key } => self.run_end_all(block, name, key),
            ConnCmd::UpdateHelperNow { name, key, purpose } => {
                self.update_then(block, name, key, purpose);
            }
        }
    }

    /// Remembers whether the list shows the connections flat (not grouped by tag).
    fn set_connections_flat(&mut self, flat: bool) {
        if let Err(e) =
            tangram_config::set_setting(&self.config.paths, "window", "connections_flat", flat)
        {
            self.notify(
                NoticeSource::Config,
                true,
                t::conn::list_view_not_saved(e.text()),
            );
        } else {
            self.config.settings.window.connections_flat = flat;
        }
    }

    /// Ends every RDP session and asks before ending the live SSH connections.
    fn disconnect_all(&mut self) {
        // RDP sessions end without a question: the Windows session stays on the server.
        let rdp: Vec<BlockId> = self.rdp.blocks.keys().copied().collect();
        for b in rdp {
            self.rdp_disconnect(b);
        }
        let keys: Vec<ConnectionKey> = self
            .remote
            .states
            .iter()
            .filter(|(_, s)| s.is_live())
            .map(|(k, _)| k.clone())
            .collect();
        if !keys.is_empty() {
            self.request_disconnect_all(keys);
        }
    }

    /// Deletes the remembered password of RDP connection `name`.
    fn forget_rdp_password(&mut self, block: Option<ConnHost>, name: &str) {
        let store = self.remote.secrets.store();
        let result = crate::rdpcred::forget_password(store.as_deref(), name);
        self.remote.secrets.invalidate();
        self.rdp.rejected.remove(name);
        self.rdp.one_shot_passwords.remove(name);
        self.password_forgotten(block, name, result);
    }

    /// Deletes the remembered password of SSH host `name`.
    pub(super) fn forget_password(&mut self, block: Option<ConnHost>, name: &str) {
        let result = match self.config.connections.resolve_ssh(name) {
            Ok(h) => {
                let p = remote::host_params(&h, None);
                self.remote
                    .secrets
                    .forget_password(&p.user, &p.hostname, p.port)
            }
            Err(e) => Err(e.text()),
        };
        self.password_forgotten(block, name, result);
    }

    /// The line below the list after "Vergessen" of the remembered password of `name`.
    pub(super) fn password_forgotten(
        &mut self,
        block: Option<ConnHost>,
        name: &str,
        result: Result<(), Text>,
    ) {
        match result {
            Ok(()) => self.set_conn_info(
                block,
                t::conn::info_password_forgotten(Text::data(name.to_owned())),
                false,
            ),
            Err(e) => self.set_conn_info(block, t::conn::info_password_not_forgotten(e), true),
        }
    }

    /// "Neu verbinden": a connection that is up is closed first (its blocks connect again once
    /// it ended); an ended one is connected again by restarting its blocks. Without a block a
    /// new one is opened (it needs a place for the questions).
    pub(crate) fn reconnect(&mut self, target: &Target, area: Rect, m: &Metrics, ppp: f32) {
        let blocks: Vec<BlockId> = match target {
            Target::Ssh { key: Some(k), .. } => self.blocks_on(k),
            Target::Wsl(d) => self.blocks_of_wsl(d),
            Target::Rdp(name) => self.rdp_blocks_of(name),
            _ => Vec::new(),
        };
        if blocks.is_empty() {
            self.open_target_block(target, area, m, ppp);
            return;
        }
        if let Target::Ssh { key: Some(k), .. } = target
            && self.remote.states.get(k).is_some_and(ConnState::is_live)
        {
            self.remote.reconnect_after.insert(k.clone());
            self.remote.disconnect(k);
            return;
        }
        for b in blocks {
            if self.rdp.blocks.contains_key(&b) {
                self.rdp_reconnect(b);
            } else {
                self.restart_block(b, m, ppp, area);
            }
        }
    }
}
