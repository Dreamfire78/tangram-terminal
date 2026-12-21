//! Opening blocks from the connections block: what a target or group opens, in which tab,
//! and the question about the tab (the `impl TangramApp` part of the connections block).

use super::*;

impl TangramApp {
    /// Opens a new block with the connection of `target` in the active tab and focuses it.
    pub(crate) fn open_target_block(&mut self, target: &Target, area: Rect, m: &Metrics, ppp: f32) {
        let follow = self.rdp_opening(&OpenWhat::Target(target.clone()));
        let spec = target.spec();
        self.open_spec_in(self.win.id, spec, follow, area, m, ppp);
    }

    /// The spec of a block that shows `what`. A session attaches as the user it runs as.
    pub(super) fn spec_of(&self, what: &OpenWhat) -> BlockSpec {
        match what {
            OpenWhat::Target(t) => t.spec(),
            OpenWhat::Session { name, key, id } => {
                crate::durable_ui::attach_spec(name.clone(), id.clone(), self.session_user(key, id))
            }
            // A group opens one block per target (`open_group_in`), never through one spec.
            OpenWhat::All { .. } => BlockSpec::Unknown,
            OpenWhat::Spec(spec) => (**spec).clone(),
        }
    }

    /// An RDP block opened from the connections block connects at once (a restored one waits). The mark is part of
    /// the returned follow-up: it goes away when the block does not open.
    pub(super) fn rdp_opening(&mut self, what: &OpenWhat) -> crate::opentabs::Follow {
        let mut follow = crate::opentabs::Follow::default();
        if let OpenWhat::Target(Target::Rdp(name)) = what {
            self.rdp.autoconnect.insert(name.clone());
            follow.rdp_mark = Some(name.clone());
        }
        follow
    }

    /// "In neuem Block öffnen" (button, Enter, double click, a session of the tree) in connections block `block`:
    /// in the status bar popup and in a tab the block goes to the active tab of that window;
    /// a detached connections block asks for the tab first.
    pub(super) fn open_from_connections(
        &mut self,
        block: Option<ConnHost>,
        what: OpenWhat,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        let win = block
            .and_then(ConnHost::block)
            .and_then(|b| self.session.locate_block(b))
            .map_or(self.win.id, |(w, _)| w);
        if self.window_is_detached(win) {
            let tabs = crate::tabchoice::tab_dests(&self.session);
            if !tabs.is_empty()
                && let Some(v) = block.and_then(|b| self.blocks.conn_mut(b))
            {
                v.tab_choice = Some(crate::tabchoice::TabChoice::new(what, tabs));
                v.info = None;
                return;
            }
        }
        // A session attaches next to the active block, like other blocks opened from a block.
        if matches!(what, OpenWhat::Session { .. }) && win == self.win.id {
            self.open_beside(self.spec_of(&what), area, m, ppp);
            return;
        }
        // No tab to choose from (only a settings tab is open): a new tab, as the other ways of opening do.
        let follow = self.rdp_opening(&what);
        self.open_spec_in(win, self.spec_of(&what), follow, area, m, ppp);
    }

    /// Opens `spec` in window `win`: its active tab, or its last tab with blocks, or a new tab; a detached window
    /// sends it to the tab its block came from (`opening`). Never without a word: a failure is a notice.
    pub(super) fn open_spec_in(
        &mut self,
        win: WindowId,
        spec: BlockSpec,
        follow: crate::opentabs::Follow,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        let job = crate::opentabs::OpenJob { spec, follow };
        if win != self.win.id || self.window_is_detached(win) {
            let current = self.win.id;
            if let Some(ws) = self.win_state_mut(win).filter(|_| win != current) {
                ws.pending_open.push(job);
                ws.bring_to_front = true;
                (self.waker)();
            } else {
                self.open_beside_job(job, area, m, ppp);
            }
            return;
        }
        // Where blocks open in tabs the block goes to the tab of its connection.
        let crate::opentabs::OpenJob { spec, follow } =
            match self.open_by_tab_rule(job, area, m, ppp) {
                crate::opentabs::ByRule::Done(_) => return,
                crate::opentabs::ByRule::NotApplied(job) => *job,
            };
        let recent = self.recent_windows();
        let last = |w: WindowId| self.win_state(w).and_then(|s| s.last_blocks_tab);
        let tab = crate::opening::target(&self.session, win, &last, &recent).and_then(|t| t.tab);
        let created = match tab {
            Some(tab) => {
                if let Some(w) = self.session.window_mut(win)
                    && w.active_tab != Some(tab)
                {
                    let _ = w.activate(tab);
                }
                // Next to the active block of that tab, as every new block (`opening.rs`).
                self.add_beside_active(tab, spec, area)
            }
            None => self.session.add_tab(win, None, spec, true).map(|(_, b)| b),
        };
        match created {
            Ok(id) => {
                let size = self.size_of_block(id, area, m, ppp);
                self.spawn_block(id, size);
                if let Some(t) = self.tab_mut() {
                    let _ = t.focus(id);
                }
                self.win.scroll_to_active = true;
                self.apply_follow(id, &follow);
            }
            Err(e) => {
                self.notify(
                    NoticeSource::Connection,
                    true,
                    // The error of the layout is English text for logs: shown as data.
                    t::conn::open_failed(Text::data(e.to_string())),
                );
                self.drop_follow(&follow);
            }
        }
    }

    /// The tab chosen in a detached connections block: the block opens there and its window comes forward.
    pub(super) fn open_in_tab(&mut self, block: Option<ConnHost>, what: &OpenWhat, dest: &TabDest) {
        let Some(dest_tab) = dest.tab else {
            // Only the choice of a group offers a new tab (`open_group_in`).
            return;
        };
        let here = self.session.window_of_tab(dest_tab);
        if here != Some(dest.window)
            || !self.session.tab(dest_tab).is_some_and(|t| t.holds_blocks())
        {
            self.set_conn_info(block, t::conn::info_tab_gone(), true);
            return;
        }
        if let Some(w) = self.session.window_mut(dest.window) {
            let _ = w.activate(dest_tab);
        }
        // That window's frame opens it (with its sizes) next to its active block and comes to the front.
        self.rdp_opening(what);
        let spec = self.spec_of(what);
        if let Some(ws) = self.win_state_mut(dest.window) {
            // The user chose the tab: no "open in tabs" for this block.
            ws.pending_place.push(spec);
            ws.bring_to_front = true;
            ws.scroll_to_active = true;
        }
        (self.waker)();
    }

    /// "Alle öffnen" on a tag: asks in which tab of the window the blocks go (or "Neuer Tab").
    pub(super) fn ask_group_tab(&mut self, block: Option<ConnHost>, targets: Vec<Target>) {
        // The popup stays open: it shows the choice of the tab (`open_group_in` closes it afterwards).
        let win = block
            .and_then(ConnHost::block)
            .and_then(|b| self.session.locate_block(b))
            .map_or(self.win.id, |(w, _)| w);
        // The slim window of a detached block has no tabs: the window worked in last takes them.
        let win = if self.window_is_detached(win) {
            self.recent_windows().first().copied().unwrap_or(win)
        } else {
            win
        };
        let tabs = crate::tabchoice::group_dests(&self.session, win);
        if tabs.is_empty() {
            self.set_conn_info(block, t::conn::info_tab_gone(), true);
            return;
        }
        if let Some(v) = block.and_then(|b| self.blocks.conn_mut(b)) {
            v.tab_choice = Some(crate::tabchoice::TabChoice::new_group(
                OpenWhat::All { targets },
                tabs,
            ));
            v.info = None;
        }
    }

    /// "In neuem Tab verbinden": a new tab with one block for `target` in the window of connections block `block`.
    pub(super) fn open_connect_tab(
        &mut self,
        block: Option<ConnHost>,
        target: Target,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        let win = block
            .and_then(ConnHost::block)
            .and_then(|b| self.session.locate_block(b))
            .map_or(self.win.id, |(w, _)| w);
        // The slim window of a detached block has no tabs: the window worked in last takes the new one.
        let window = if self.window_is_detached(win) {
            self.recent_windows().first().copied().unwrap_or(win)
        } else {
            win
        };
        let dest = TabDest {
            window,
            tab: None,
            window_tab: None,
            window_number: None,
            tab_label: String::new(),
            active: false,
        };
        self.open_group_in(block, std::slice::from_ref(&target), &dest, area, m, ppp);
    }

    /// The tab was chosen for many connections at once: one block per target there (a new tab for
    /// `dest.tab == None`), then the blocks of the tab are arranged automatically.
    pub(crate) fn open_group_in(
        &mut self,
        block: Option<ConnHost>,
        targets: &[Target],
        dest: &TabDest,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        if self.session.window(dest.window).is_none() {
            self.set_conn_info(block, t::conn::info_tab_gone(), true);
            return;
        }
        let mut tab = None;
        if let Some(t) = dest.tab {
            if self.session.window_of_tab(t) != Some(dest.window)
                || !self.session.tab(t).is_some_and(|x| x.holds_blocks())
            {
                self.set_conn_info(block, t::conn::info_tab_gone(), true);
                return;
            }
            if let Some(w) = self.session.window_mut(dest.window) {
                let _ = w.activate(t);
            }
            tab = Some(t);
        }
        let mut created: Vec<BlockId> = Vec::new();
        for target in targets {
            self.rdp_opening(&OpenWhat::Target(target.clone()));
            let spec = target.spec();
            let result = match tab {
                Some(t) => self
                    .session
                    .add_block_balanced(t, spec, to_layout(area), GAP),
                None => self
                    .session
                    .add_tab(dest.window, None, spec, true)
                    .map(|(t, b)| {
                        tab = Some(t);
                        b
                    }),
            };
            match result {
                Ok(id) => created.push(id),
                Err(e) => {
                    self.notify(
                        NoticeSource::Connection,
                        true,
                        // The error of the layout is English text for logs: shown as data.
                        t::conn::open_failed(Text::data(e.to_string())),
                    );
                    break;
                }
            }
        }
        let Some(tab) = tab else {
            return;
        };
        // Arrange first, so every block starts with the size it ends up with.
        let size = tangram_layout::Size::new(area.width(), area.height());
        let _ = self.session.auto_arrange_tab(tab, size);
        for id in &created {
            let size = self.size_of_block(*id, area, m, ppp);
            self.spawn_block(*id, size);
        }
        if dest.window == self.win.id {
            if let (Some(first), Some(t)) = (created.first(), self.tab_mut()) {
                let _ = t.focus(*first);
            }
            self.win.scroll_to_active = true;
        } else if let Some(ws) = self.win_state_mut(dest.window) {
            ws.bring_to_front = true;
            ws.scroll_to_active = true;
        }
        (self.waker)();
    }

    /// Writes the tags and `open_in_tab` of WSL distribution `name` into `connections.toml`.
    pub(super) fn save_wsl_options(
        &mut self,
        block: Option<ConnHost>,
        name: &str,
        tags: &[String],
        open_in_tab: Option<tangram_config::OpenInTab>,
        ctx: &egui::Context,
    ) {
        match tangram_config::set_wsl_options(&self.config.paths, name, tags, open_in_tab) {
            Ok(()) => {
                if let Some(v) = block.and_then(|b| self.blocks.conn_mut(b)) {
                    v.form = None;
                    v.select_after_save(name);
                }
                self.reload_connections(ctx);
                self.set_conn_info(
                    block,
                    t::conn::info_saved(Text::data(name.to_owned())),
                    false,
                );
            }
            Err(e) => {
                if let Some(f) = block
                    .and_then(|b| self.blocks.conn_mut(b))
                    .and_then(|v| v.form.as_mut())
                {
                    f.error = Some(t::conn::err_not_saved(e.text()));
                }
            }
        }
    }
}
