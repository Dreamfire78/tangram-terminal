//! The connections block as a view of the app: the open rows, the state of a block, the tab
//! "Geheimnisse" and the keyboard entry point (the `impl TangramApp` part of the connections block).

use super::*;

impl TangramApp {
    /// The open connections, for the block and the status bar.
    pub(crate) fn open_rows(&self) -> Vec<OpenRow> {
        let mut ssh: BTreeMap<ConnectionKey, SshInfo> = BTreeMap::new();
        let mut wsl: BTreeMap<String, (usize, usize)> = BTreeMap::new();
        for (id, b) in self.blocks.terms() {
            if let (Some(key), Some(s)) = (b.connection(), b.ssh.as_ref()) {
                let info = ssh.entry(key).or_insert_with(|| SshInfo {
                    name: s.name.clone(),
                    blocks: 0,
                    ended: 0,
                });
                info.blocks += 1;
                if matches!(s.slot.status(), Some(ShellStatus::Exited(_))) {
                    info.ended += 1;
                }
            }
            if let Some(BlockSpec::Terminal {
                connection: Connection::Wsl { distro },
                ..
            }) = self.session.spec(*id)
            {
                let e = wsl.entry(distro.clone()).or_default();
                e.0 += 1;
                if b.is_running() {
                    e.1 += 1;
                }
            }
        }
        let mut rows = open_rows(&self.remote.states, &self.remote.since, &ssh, &wsl);
        // RDP blocks per connection.
        rows.extend(crate::connview::rdp_rows(&self.rdp_open_info()));
        let waiting = self.waiting_blocks();
        for r in &mut rows {
            if let crate::connview::Target::Ssh { key: Some(k), .. } = &r.target {
                // Remote views count as blocks of their connection.
                r.views = self.view_blocks_on(k).len();
                // A restored command waiting for Enter holds the connection and counts as its block.
                let n = waiting.get(k).copied().unwrap_or(0);
                r.background = self.background_of(k);
                count_waiting(r, n);
            }
        }
        rows
    }

    /// Blocks that run WSL distribution `distro`.
    pub(crate) fn blocks_of_wsl(&self, distro: &str) -> Vec<BlockId> {
        self.blocks
            .term_ids()
            .copied()
            .filter(|id| {
                matches!(
                    self.session.spec(*id),
                    Some(BlockSpec::Terminal { connection: Connection::Wsl { distro: d }, .. })
                        if d.eq_ignore_ascii_case(distro)
                )
            })
            .collect()
    }

    /// Runs `f` with the state of connections block `id` and the data its lists show.
    pub(super) fn with_conn<R>(
        &mut self,
        id: ConnHost,
        f: impl FnOnce(&mut ConnView, &ListCtx) -> R,
    ) -> Option<R> {
        let mut view = self.blocks.take_conn(id)?;
        if view.wsl.is_none() {
            // The registry is read when the block is first used, never at program start.
            view.wsl = Some(tangram_config::list_wsl_distributions());
            // The sessions of PuTTY and SuperPuTTY are read again in the background.
            self.refresh_foreign();
        }
        let last = self.last_sessions();
        let mut open = self.open_rows();
        // The durable sessions below each connection (asked in the background, never blocks).
        self.add_session_tree(&mut open);
        // "Verbindungen auf Tabs verteilen": in the block and the status bar popup, not in the settings.
        let spread = id != ConnHost::Settings && self.can_spread_connections(id.block());
        let mut manage = manage_items(
            &self.config.shells,
            view.wsl.as_deref().unwrap_or(&[]),
            &self.config.connections,
        );
        let secrets = &mut self.remote.secrets;
        crate::connview::mark_remembered(&mut manage, &self.config.connections, |u, h, p| {
            secrets.has_password(u, h, p)
        });
        // RDP entries with a remembered password (the listing is cached for a moment).
        let rdp_has = self.remote.secrets.rdp_remembered();
        crate::connview::mark_remembered_rdp(&mut manage, &self.config.connections, |name| {
            rdp_has.iter().any(|n| n.eq_ignore_ascii_case(name))
        });
        let files = self.linked.heads(&self.config.connections);
        let rdp_known_hosts = self.config.paths.rdp_known_hosts_file();
        let rdp_one_shot_passwords = self.rdp.one_shot_passwords.names();
        let secret_names = self.remote.secrets.named();
        let visible = filter_manage(&manage, &view.search);
        let validate = ValidateCtx {
            own_names: self
                .config
                .connections
                .own
                .ssh
                .iter()
                .map(|e| e.name.clone())
                .collect(),
            rdp_names: self
                .config
                .connections
                .own
                .rdp
                .iter()
                .map(|e| e.name.clone())
                .collect(),
            themes: self
                .config
                .themes
                .names()
                .into_iter()
                .map(str::to_owned)
                .collect(),
        };
        let cx = ListCtx {
            open: &open,
            last: &last,
            manage: &manage,
            visible: &visible,
            validate: &validate,
            connections: &self.config.connections,
            secret_names: &secret_names,
            rdp_known_hosts: &rdp_known_hosts,
            rdp_one_shot_passwords: &rdp_one_shot_passwords,
            spread,
            flat: self.config.settings.window.connections_flat,
            superputty_folder: &self.config.settings.window.superputty_folder,
            files: &files,
        };
        view.clamp(&cx);
        if let Some(p) = view.sessions.as_mut() {
            self.fill_session_panel(p);
        }
        let r = f(&mut view, &cx);
        self.blocks.put_conn(id, view);
        Some(r)
    }

    /// The tab "Geheimnisse" of connections view `id`: the settings section, drawn into `rect` (`None`:
    /// the tab is not shown; what was typed there is dropped).
    pub(crate) fn paint_conn_secrets(&mut self, ui: &egui::Ui, id: ConnHost, rect: Option<Rect>) {
        let Some(rect) = rect else {
            self.drop_conn_secrets(ui.ctx(), id);
            return;
        };
        let mut tab = self
            .blocks
            .take_secrets(id)
            .unwrap_or_else(|| SecretsTab::new(id));
        let mut effects = Vec::new();
        {
            let mut cx = crate::settings::Cx {
                config: &self.config,
                rows: &mut tab.rows,
                fonts: &self.settings_ui.fonts,
                effects: &mut effects,
                secrets: &mut self.remote.secrets,
                linked: &[],
            };
            crate::settings::secrets_tab(ui, rect, secrets_place(id), &mut cx, &mut tab.state);
        }
        self.blocks.put_secrets(id, tab);
        for e in effects {
            // Only a written configuration file matters here: reload it.
            if matches!(e, crate::settings::Effect::Changed)
                && let Some(w) = &self.watcher
            {
                w.check_now();
            }
        }
        ui.ctx().request_repaint();
    }

    /// Forgets the state (and what was typed) of the tab "Geheimnisse" of view `id`.
    pub(crate) fn drop_conn_secrets(&mut self, ctx: &egui::Context, id: ConnHost) {
        if let Some(mut tab) = self.blocks.take_secrets(id) {
            tab.state.forget_inputs(ctx);
        }
    }

    /// Draws the body of connections block `g`.
    pub(crate) fn conn_body(
        &mut self,
        ui: &egui::Ui,
        g: &crate::tiles::BlockGeom,
        focused: bool,
        now: Instant,
    ) -> Option<Duration> {
        // The view's text fields only keep egui's focus while the block has the keyboard.
        let active =
            focused && self.win.focused && self.views_have_keyboard() && !self.win.status_popup;
        let host = ConnHost::Block(g.id);
        let painted = self.with_conn(host, |view, cx| {
            paint(ui, g.body, host, view, cx, active, now, true)
        })?;
        self.paint_conn_secrets(ui, host, painted.secrets);
        if painted.pressed
            && let Some(t) = self.tab_mut()
        {
            let _ = t.focus(g.id);
        }
        if !painted.cmds.is_empty() {
            self.pending_conn
                .extend(painted.cmds.into_iter().map(|c| (Some(host), c)));
            ui.ctx().request_repaint_of(ViewportId::ROOT);
        }
        // No repaints while the window is minimised.
        painted.wait.filter(|_| !self.win.minimized)
    }

    /// A key for the connections block with the keyboard focus. Returns whether the key was used (handled or
    /// run as a shortcut); `false`: it arrives as typed text (letters, digits, Space in the list).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn conn_key(
        &mut self,
        id: ConnHost,
        key: egui::Key,
        physical: Option<egui::Key>,
        mods: egui::Modifiers,
        area: Rect,
        m: &Metrics,
        ppp: f32,
        now: Instant,
    ) -> bool {
        if self.win.field_focus {
            // A text field or drop-down of the view has the keyboard.
            let altgr =
                mods.ctrl && mods.alt && crate::keys::ctrl_alt_char(physical, mods.shift).is_some();
            let form = match self.blocks.conn(id).and_then(|v| v.form.as_ref()) {
                None => Form::None,
                Some(f) if f.multi.is_some() => Form::Multi,
                Some(_) => Form::One,
            };
            // Ctrl+A in the search field marks its text; a second one (all text marked) chooses the connections
            // found. Delete belongs to the text (Ctrl+Backspace empties the search).
            let second_a = form == Form::None
                && mods.ctrl
                && !mods.shift
                && !mods.alt
                && key == egui::Key::A
                && self
                    .with_conn(id, |v, cx| v.select_found_from_search(cx))
                    .unwrap_or(false);
            if second_a {
                self.win.suppress_text = true;
                return true;
            }
            if altgr || inputs::field_uses(key, mods) {
                return true;
            }
            let on_secrets = self
                .blocks
                .conn(id)
                .is_some_and(|v| v.section == Section::Secrets);
            // The fields of the tab "Geheimnisse" are egui's: all keys stay with them.
            if !on_secrets && field_key_to_view(key, mods, form, self.win.popup_open) {
                self.win.suppress_text = true;
                let cmd = self.with_conn(id, |v, cx| v.key(key, mods, cx)).flatten();
                if let Some(c) = cmd {
                    self.pending_conn.push((Some(id), c));
                    (self.waker)();
                }
            } else if crate::keys::view_passes_to_shortcuts(key, mods) && id != ConnHost::Popup {
                self.overlay_shortcut(key, physical, mods, area, m, ppp, now);
            }
            return true;
        }
        if mods.ctrl
            && mods.alt
            && let Some(c) = crate::keys::ctrl_alt_char(physical, mods.shift)
        {
            // AltGr character (e.g. the at sign on German keyboards).
            if let Some(v) = self.blocks.conn_mut(id) {
                v.text(&c.to_string());
            }
            self.win.suppress_text = true;
            return true;
        }
        let paste = (mods.ctrl && !mods.alt && key == egui::Key::V)
            || (mods.shift && key == egui::Key::Insert);
        if paste {
            self.win.suppress_text = true;
            let text = self.clipboard.as_mut().and_then(|cb| cb.get_text().ok());
            if let (Some(text), Some(v)) = (text, self.blocks.conn_mut(id)) {
                v.text(&text);
            }
            return true;
        }
        let modal = self
            .blocks
            .conn(id)
            .is_some_and(|v| v.form.is_some() || v.is_modal());
        let on_secrets = self
            .blocks
            .conn(id)
            .is_some_and(|v| v.section == Section::Secrets);
        let list_key = if on_secrets {
            secrets_tab_key(key, mods)
        } else {
            conn_handles_key(key, mods, modal)
        };
        if list_key {
            self.win.suppress_text = true;
            let cmd = self.with_conn(id, |v, cx| v.key(key, mods, cx)).flatten();
            if let Some(c) = cmd {
                self.pending_conn.push((Some(id), c));
                (self.waker)();
            }
        } else if crate::keys::view_passes_to_shortcuts(key, mods) && id != ConnHost::Popup {
            // Like the view blocks: Ctrl/Alt combos and function keys run shortcuts.
            self.overlay_shortcut(key, physical, mods, area, m, ppp, now);
        } else {
            return false;
        }
        true
    }
}
