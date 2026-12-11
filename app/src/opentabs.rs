//! "Open new blocks in tabs" (`window.new_blocks_in_tabs`, `open_in_tab` of a connection).
//!
//! Where it applies, a new block does not split the active block but goes to the tab of its connection
//! ([`BlockSpec::place`]): a tab of this window that already shows a block of that connection (several: the user is
//! asked, [`TangramApp::paint_open_choice`]), else a new tab named after the connection ("Lokal" for this machine).
//! The tab is then arranged automatically and the new block is focused.
//!
//! Which blocks: everything that opens through [`TangramApp::open_by_tab_rule`], that is `open_beside`
//! (`opening.rs`: views, shortcuts, `tangram view`, "Verzeichnis hier öffnen"), the new block (Alt+N), the
//! widgets, the connection picker (Alt+G) and "Block öffnen" of the connections block. Splitting (Alt+D, block menu,
//! drag) does not come here. A detached window and a block opened in a chosen tab are not asked.
//! The decision is pure ([`tab_plan`], [`in_tabs`]) and tested.

use eframe::egui::{self, Rect};
use tangram_config::{Connections, OpenInTab};
use tangram_i18n::t;
use tangram_layout::{BlockId, BlockPlace, BlockSpec, Session, TabId, WindowId};

use crate::app::{GAP, NoticeSource, TangramApp, to_layout};
use crate::render::Metrics;
use crate::tabchoice::{ChoiceKey, OpenWhat, TabChoice, TabDest};

/// What happens to a block of one connection when blocks open in tabs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TabPlan {
    /// Into this tab (the only one with blocks of the connection).
    Add(TabId),
    /// Into a new tab with this name.
    New(String),
    /// Several tabs show the connection: ask which one.
    Ask(Vec<TabId>),
}

/// Where a block of connection `place` goes in window `window`; `local_name` names the tab of this machine.
pub(crate) fn tab_plan(
    session: &Session,
    window: WindowId,
    place: &BlockPlace,
    local_name: &str,
) -> TabPlan {
    let tabs = session.tabs_with_place(window, place);
    match tabs.as_slice() {
        [] => TabPlan::New(
            place
                .name()
                .map_or_else(|| local_name.to_owned(), str::to_owned),
        ),
        [one] => TabPlan::Add(*one),
        _ => TabPlan::Ask(tabs),
    }
}

/// The active tab of `window` if it is a block tab without any block (a tab the user just made): the first block
/// opens there, whatever its connection.
pub(crate) fn empty_active_tab(session: &Session, window: WindowId) -> Option<TabId> {
    session
        .window(window)
        .and_then(|w| w.active())
        .filter(|t| t.holds_blocks() && t.blocks().is_empty())
        .map(|t| t.id)
}

/// Whether blocks of connection `place` open in tabs: the connection's own `open_in_tab` or else the global setting.
pub(crate) fn in_tabs(connections: &Connections, global: bool, place: &BlockPlace) -> bool {
    let own = match place {
        BlockPlace::Local => None,
        BlockPlace::Wsl(n) => connections.wsl_open_in_tab(n),
        BlockPlace::Ssh(n) => connections.ssh_open_in_tab(n),
        BlockPlace::Rdp(n) => connections.rdp_open_in_tab(n),
    };
    OpenInTab::effective(own, global)
}

/// What has to happen once a block is open (or, when nothing opens, to be undone): it belongs to the open job and
/// waits with it for the answer to the tab question, so a block that opens later is set up like one that opens now.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Follow {
    /// A user was just switched to: the password question opens by itself while the block waits for a password.
    pub ask_password: bool,
    /// (connection, user) to remember for the list of users once the helper runs as them.
    pub recent: Option<(String, String)>,
    /// A typed SSH target to put into `connections.toml` once the connection works.
    pub remember: Option<String>,
    /// RDP connection whose "connect at once" mark was set for this block: dropped when nothing opens.
    pub rdp_mark: Option<String>,
}

/// The state a [`Follow`] works on.
pub(crate) struct FollowSinks<'a> {
    pub run_as: &'a mut crate::run_as_ui::RunAsUi,
    pub remember: &'a mut std::collections::HashMap<tangram_ssh::ConnectionKey, String>,
    pub autoconnect: &'a mut std::collections::BTreeSet<String>,
}

impl Follow {
    /// The block `id` (of connection `key`) is open: the follow-up steps run.
    pub fn opened(
        &self,
        id: BlockId,
        key: Option<tangram_ssh::ConnectionKey>,
        s: &mut FollowSinks<'_>,
    ) {
        if let Some(r) = &self.recent {
            s.run_as.pending_recent.insert(id, r.clone());
        }
        if self.ask_password {
            s.run_as.auto_ask.insert(id);
        }
        if let (Some(name), Some(key)) = (&self.remember, key) {
            s.remember.insert(key, name.clone());
        }
    }

    /// Nothing opens (the question was cancelled, the tab is gone, opening failed): nothing is remembered and the
    /// RDP mark goes away.
    pub fn dropped(&self, s: &mut FollowSinks<'_>) {
        if let Some(name) = &self.rdp_mark {
            s.autoconnect.remove(name);
        }
    }
}

/// A block to open with what follows it.
#[derive(Clone, Debug)]
pub(crate) struct OpenJob {
    pub spec: BlockSpec,
    pub follow: Follow,
}

impl From<BlockSpec> for OpenJob {
    fn from(spec: BlockSpec) -> Self {
        Self {
            spec,
            follow: Follow::default(),
        }
    }
}

/// What [`TangramApp::open_by_tab_rule`] did.
pub(crate) enum ByRule {
    /// The rule does not apply: the job, to open as usual.
    NotApplied(Box<OpenJob>),
    /// The block opened (its id), or it waits for the answer to the question or failed.
    Done(Option<BlockId>),
}

/// The open question in which tab a new block opens: the list of the tabs that show its connection (the block's spec
/// is in the choice).
pub(crate) struct OpenChoice {
    pub choice: TabChoice,
    /// What follows the block once it opens (nothing when cancelled).
    pub follow: Follow,
    /// The first frame only shows the question: the key that made it must not answer it.
    pub seen: bool,
}

impl OpenChoice {
    /// The spec waiting for the answer (for the connections still in use).
    pub fn spec(&self) -> Option<&BlockSpec> {
        match &self.choice.what {
            OpenWhat::Spec(s) => Some(s),
            _ => None,
        }
    }
}

/// State key of the question's list (never a real block id).
const CHOICE_ID: BlockId = BlockId(u64::MAX - 2);

impl TangramApp {
    /// Whether blocks of `place` open in tabs now.
    pub(crate) fn opens_in_tabs(&self, place: &BlockPlace) -> bool {
        in_tabs(
            &self.config.connections,
            self.config.settings.window.new_blocks_in_tabs,
            place,
        )
    }

    /// Applies "open in tabs" to a block that is about to open in this window. [`ByRule::NotApplied`]: the rule does
    /// not apply (off, or the slim window of a detached block), the caller opens the block as before.
    /// `Done(Some(id))`: opened and focused. `Done(None)`: waits for the answer of the question, or failed (a notice
    /// says so).
    pub(crate) fn open_by_tab_rule(
        &mut self,
        job: OpenJob,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) -> ByRule {
        let win = self.win.id;
        let place = job.spec.place();
        if self.window_is_detached(win) || !self.opens_in_tabs(&place) {
            return ByRule::NotApplied(Box::new(job));
        }
        let OpenJob { spec, follow } = job;
        if let Some(tab) = empty_active_tab(&self.session, win) {
            return ByRule::Done(self.open_into_tab(tab, spec, &follow, area, m, ppp));
        }
        let plan = tab_plan(&self.session, win, &place, &Self::local_tab_name());
        ByRule::Done(match plan {
            TabPlan::Add(tab) => self.open_into_tab(tab, spec, &follow, area, m, ppp),
            TabPlan::New(name) => self.open_in_new_tab(&name, spec, &follow, area, m, ppp),
            TabPlan::Ask(tabs) => {
                if self.win.open_choice.is_some() {
                    // One question at a time: this block waits, with what follows it.
                    self.win.pending_open.push(OpenJob { spec, follow });
                    return ByRule::Done(None);
                }
                let dests = crate::tabchoice::dests_among(&self.session, win, &tabs);
                self.win.open_choice = Some(OpenChoice {
                    choice: TabChoice::new(OpenWhat::Spec(Box::new(spec)), dests),
                    follow,
                    seen: false,
                });
                (self.waker)();
                None
            }
        })
    }

    /// `spec` into the existing tab `tab` of this window: added, the tab arranged automatically, shown and focused.
    fn open_into_tab(
        &mut self,
        tab: TabId,
        spec: BlockSpec,
        follow: &Follow,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) -> Option<BlockId> {
        if self.session.window_of_tab(tab) != Some(self.win.id) {
            self.notify(NoticeSource::Connection, true, t::conn::info_tab_gone());
            self.drop_follow(follow);
            return None;
        }
        if let Some(w) = self.session.window_mut(self.win.id)
            && w.active_tab != Some(tab)
        {
            let _ = w.activate(tab);
        }
        let created = self
            .session
            .add_block_balanced(tab, spec, to_layout(area), GAP)
            .and_then(|id| {
                let size = tangram_layout::Size::new(area.width(), area.height());
                self.session.auto_arrange_tab(tab, size).map(|()| id)
            });
        self.finish_opened(created, follow, area, m, ppp)
    }

    /// `spec` into a new tab called `name`.
    fn open_in_new_tab(
        &mut self,
        name: &str,
        spec: BlockSpec,
        follow: &Follow,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) -> Option<BlockId> {
        let created = self
            .session
            .add_tab(self.win.id, Some(name), spec, true)
            .map(|(_, b)| b);
        self.finish_opened(created, follow, area, m, ppp)
    }

    /// The block was added to the session: starts it and focuses it, or tells why it did not open.
    fn finish_opened(
        &mut self,
        created: Result<BlockId, tangram_layout::SessionError>,
        follow: &Follow,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) -> Option<BlockId> {
        match created {
            Ok(id) => {
                let size = self.size_of_block(id, area, m, ppp);
                self.spawn_block(id, size);
                if let Some(tab) = self.tab_mut() {
                    let _ = tab.focus(id);
                }
                self.win.scroll_to_active = true;
                self.apply_follow(id, follow);
                Some(id)
            }
            Err(e) => {
                self.notify(NoticeSource::Files, true, t::app::block_open_failed(e));
                self.drop_follow(follow);
                None
            }
        }
    }

    /// The follow-up steps of an open job whose block `id` is open now.
    pub(crate) fn apply_follow(&mut self, id: BlockId, follow: &Follow) {
        let key = self
            .blocks
            .get(&id)
            .and_then(crate::block::BlockView::connection);
        follow.opened(
            id,
            key,
            &mut FollowSinks {
                run_as: &mut self.run_as_ui,
                remember: &mut self.remote.remember,
                autoconnect: &mut self.rdp.autoconnect,
            },
        );
    }

    /// An open job whose block does not open: what was prepared for it goes away.
    pub(crate) fn drop_follow(&mut self, follow: &Follow) {
        follow.dropped(&mut FollowSinks {
            run_as: &mut self.run_as_ui,
            remember: &mut self.remote.remember,
            autoconnect: &mut self.rdp.autoconnect,
        });
    }

    /// The question in which tab the block opens, over the tile area: keys (Up/Down/Tab, Enter, Esc) and clicks.
    /// Cancelling opens nothing.
    pub(crate) fn paint_open_choice(
        &mut self,
        ui: &egui::Ui,
        area: Rect,
        m: &Metrics,
        ppp: f32,
        overlays: &mut Vec<Rect>,
    ) {
        let focused = self.win.focused;
        let Some(q) = self.win.open_choice.as_mut() else {
            return;
        };
        let seen = std::mem::replace(&mut q.seen, true);
        let cursor = q.choice.cursor;
        let mut answer: Option<Option<TabDest>> = None;
        if seen && focused {
            let keys: Vec<(egui::Key, egui::Modifiers)> = ui.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::Key {
                            key,
                            pressed: true,
                            modifiers,
                            ..
                        } => Some((*key, *modifiers)),
                        _ => None,
                    })
                    .collect()
            });
            for (key, mods) in keys {
                match q.choice.key(key, mods) {
                    ChoiceKey::None => {}
                    ChoiceKey::Cancel => answer = Some(None),
                    ChoiceKey::Chosen(d) => answer = Some(Some(d)),
                }
                if answer.is_some() {
                    break;
                }
            }
        }
        if answer.is_none() {
            let painter = ui.painter().clone();
            match crate::connui::paint_choice(ui, &painter, area, CHOICE_ID, &mut q.choice) {
                crate::connui::ChoicePainted::Open => {}
                crate::connui::ChoicePainted::Chosen(d) => answer = Some(Some(d)),
                crate::connui::ChoicePainted::Cancelled => answer = Some(None),
            }
            overlays.push(area);
        }
        let moved = self
            .win
            .open_choice
            .as_ref()
            .is_some_and(|q| q.choice.cursor != cursor);
        if answer.is_some() || moved || !seen {
            ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
        }
        let Some(answer) = answer else {
            return;
        };
        let Some(q) = self.win.open_choice.take() else {
            return;
        };
        match (answer, q.choice.what) {
            (Some(dest), OpenWhat::Spec(spec)) => {
                self.open_in_chosen_tab(&dest, *spec, &q.follow, area, m, ppp);
            }
            // "Alle Treffer öffnen" of the picker: one block per connection in the chosen tab.
            (Some(dest), OpenWhat::All { targets }) => {
                self.open_group_in(None, &targets, &dest, area, m, ppp);
            }
            // Cancelled: nothing opens, nothing is remembered.
            _ => self.drop_follow(&q.follow),
        }
    }

    /// The tab chosen in the question: the block opens there (the tab may be gone meanwhile).
    fn open_in_chosen_tab(
        &mut self,
        dest: &TabDest,
        spec: BlockSpec,
        follow: &Follow,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        match dest.tab {
            Some(tab)
                if dest.window == self.win.id
                    && self.session.tab(tab).is_some_and(|t| t.holds_blocks()) =>
            {
                self.open_into_tab(tab, spec, follow, area, m, ppp);
            }
            _ => {
                self.notify(NoticeSource::Connection, true, t::conn::info_tab_gone());
                self.drop_follow(follow);
            }
        }
    }

    /// The connections that waiting questions still need (kept open by the automatic disconnect, `autodisc.rs`).
    pub(crate) fn open_choice_specs(&self) -> impl Iterator<Item = &BlockSpec> {
        std::iter::once(&self.win)
            .chain(self.windows.values())
            .filter_map(|w| w.open_choice.as_ref().and_then(OpenChoice::spec))
    }
}

/// The name of a plan that makes a new tab.
#[cfg(test)]
fn plan_name(p: &TabPlan) -> Option<&str> {
    match p {
        TabPlan::New(n) => Some(n),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_layout::{Connection, Direction};

    fn ssh(name: &str) -> BlockSpec {
        let mut s = BlockSpec::terminal("");
        if let BlockSpec::Terminal { connection, .. } = &mut s {
            *connection = Connection::Ssh { name: name.into() };
        }
        s
    }

    fn connections(toml: &str) -> Connections {
        Connections {
            ssh_config: Default::default(),
            own: tangram_config::OwnConnections::parse(toml, std::path::Path::new("c.toml"))
                .unwrap(),
            locations: None,
            own_known_hosts: None,
            warnings: Vec::new(),
        }
    }

    #[test]
    fn the_connection_decides_and_the_setting_is_the_fallback() {
        let c = connections(
            "[[ssh]]\nname = \"web\"\nopen_in_tab = \"tab\"\n\
             [[ssh]]\nname = \"db\"\nopen_in_tab = \"beside\"\n\
             [[rdp]]\nname = \"pc\"\nopen_in_tab = \"tab\"\n\
             [[wsl]]\nname = \"Ubuntu\"\nopen_in_tab = \"tab\"\n",
        );
        let ssh = |n: &str| BlockPlace::Ssh(n.into());
        for global in [false, true] {
            // Own settings win in both directions.
            assert!(in_tabs(&c, global, &ssh("web")));
            assert!(!in_tabs(&c, global, &ssh("db")));
            assert!(in_tabs(&c, global, &BlockPlace::Rdp("pc".into())));
            assert!(in_tabs(&c, global, &BlockPlace::Wsl("ubuntu".into())));
            // Not set (and this machine): as in the settings.
            assert_eq!(in_tabs(&c, global, &ssh("other")), global);
            assert_eq!(in_tabs(&c, global, &BlockPlace::Local), global);
            assert_eq!(
                in_tabs(&c, global, &BlockPlace::Wsl("Debian".into())),
                global
            );
        }
    }

    #[test]
    fn a_connection_gets_its_tab_a_new_one_or_a_question() {
        let mut s = Session::new();
        let w = s.new_window(None, BlockSpec::terminal(""));
        let web = BlockPlace::Ssh("web".into());
        // Nothing of the connection yet: a new tab named after it, "Lokal" for this machine.
        let plan = tab_plan(&s, w.window, &web, "Lokal");
        assert_eq!(plan_name(&plan), Some("web"));
        assert_eq!(
            tab_plan(&s, w.window, &BlockPlace::Local, "Lokal"),
            TabPlan::Add(w.tab)
        );
        let (t2, _) = s.add_tab(w.window, None, ssh("web"), false).unwrap();
        assert_eq!(tab_plan(&s, w.window, &web, "Lokal"), TabPlan::Add(t2));
        // The same connection in a second tab: ask.
        let (t3, b3) = s
            .add_tab(w.window, None, BlockSpec::terminal(""), false)
            .unwrap();
        s.split_block(b3, Direction::Right, ssh("web")).unwrap();
        assert_eq!(
            tab_plan(&s, w.window, &web, "Lokal"),
            TabPlan::Ask(vec![t2, t3])
        );
        // The name of a local plan comes from the caller (the catalog).
        let mut empty = Session::new();
        let e = empty.new_window(None, ssh("web"));
        assert_eq!(
            plan_name(&tab_plan(&empty, e.window, &BlockPlace::Local, "Lokal")),
            Some("Lokal")
        );
    }

    #[test]
    fn an_empty_active_tab_takes_the_block() {
        let mut s = Session::new();
        let w = s.new_window(None, BlockSpec::terminal(""));
        assert_eq!(empty_active_tab(&s, w.window), None);
        let (t2, b2) = s
            .add_tab(w.window, None, BlockSpec::terminal(""), true)
            .unwrap();
        assert_eq!(empty_active_tab(&s, w.window), None);
        s.close_block(b2).unwrap();
        assert_eq!(empty_active_tab(&s, w.window), Some(t2));
        // Only while it is the active tab; a settings tab never counts.
        s.window_mut(w.window).unwrap().activate(w.tab).unwrap();
        assert_eq!(empty_active_tab(&s, w.window), None);
        let (st, _) = s.open_settings_tab(w.window, "S").unwrap();
        assert_eq!(s.window(w.window).unwrap().active_tab, Some(st));
        assert_eq!(empty_active_tab(&s, w.window), None);
    }

    #[test]
    fn the_question_lists_only_the_matching_tabs_with_the_active_one_first_chosen() {
        let mut s = Session::new();
        let w = s.new_window(None, ssh("web"));
        let (t2, _) = s
            .add_tab(w.window, None, BlockSpec::terminal(""), false)
            .unwrap();
        let (t3, b3) = s
            .add_tab(w.window, None, BlockSpec::terminal(""), true)
            .unwrap();
        s.split_block(b3, Direction::Right, ssh("web")).unwrap();
        let tabs = s.tabs_with_place(w.window, &BlockPlace::Ssh("web".into()));
        assert_eq!(tabs, vec![w.tab, t3]);
        let dests = crate::tabchoice::dests_among(&s, w.window, &tabs);
        assert_eq!(
            dests.iter().map(|d| d.tab).collect::<Vec<_>>(),
            vec![Some(w.tab), Some(t3)]
        );
        assert!(!dests.iter().any(|d| d.tab == Some(t2)));
        let c = TabChoice::new(OpenWhat::Spec(Box::new(ssh("web"))), dests);
        assert_eq!(c.cursor, 1, "the active tab is preselected");
    }

    /// The state a follow-up works on, and what it left there.
    #[derive(Default)]
    struct World {
        run_as: crate::run_as_ui::RunAsUi,
        remember: std::collections::HashMap<tangram_ssh::ConnectionKey, String>,
        autoconnect: std::collections::BTreeSet<String>,
    }

    impl World {
        fn sinks(&mut self) -> FollowSinks<'_> {
            FollowSinks {
                run_as: &mut self.run_as,
                remember: &mut self.remember,
                autoconnect: &mut self.autoconnect,
            }
        }

        fn is_clean(&self) -> bool {
            self.run_as.auto_ask.is_empty()
                && self.run_as.pending_recent.is_empty()
                && self.remember.is_empty()
                && self.autoconnect.is_empty()
        }
    }

    fn full_follow() -> Follow {
        Follow {
            ask_password: true,
            recent: Some(("web".into(), "root".into())),
            remember: Some("alice@web".into()),
            rdp_mark: Some("pc".into()),
        }
    }

    #[test]
    fn what_follows_a_block_runs_when_the_chosen_tab_opens_it() {
        let mut w = World::default();
        // The mark was set when the block was asked for; the answer opens the block.
        w.autoconnect.insert("pc".into());
        let key = tangram_ssh::ConnectionKey::new("web", "alice", "web", 22);
        full_follow().opened(BlockId(7), Some(key.clone()), &mut w.sinks());
        assert!(w.run_as.auto_ask.contains(&BlockId(7)));
        assert_eq!(
            w.run_as.pending_recent.get(&BlockId(7)),
            Some(&("web".to_owned(), "root".to_owned()))
        );
        assert_eq!(w.remember.get(&key).map(String::as_str), Some("alice@web"));
        // The RDP mark stays: the view consumes it when it starts.
        assert!(w.autoconnect.contains("pc"));
        // Without a connection nothing is remembered.
        let mut w2 = World::default();
        full_follow().opened(BlockId(1), None, &mut w2.sinks());
        assert!(w2.remember.is_empty());
    }

    #[test]
    fn cancelling_the_question_leaves_nothing_behind() {
        let mut w = World::default();
        w.autoconnect.insert("pc".into());
        full_follow().dropped(&mut w.sinks());
        assert!(
            w.is_clean(),
            "no mark, nothing remembered, no password question"
        );
        // A job without a follow-up changes nothing.
        let mut other = World::default();
        other.autoconnect.insert("other".into());
        Follow::default().dropped(&mut other.sinks());
        assert!(other.autoconnect.contains("other"));
    }

    #[test]
    fn a_job_keeps_its_follow_up_while_it_waits() {
        let job = OpenJob {
            spec: ssh("web"),
            follow: full_follow(),
        };
        let queued = job.clone();
        assert_eq!(queued.follow, full_follow());
        assert_eq!(OpenJob::from(ssh("web")).follow, Follow::default());
    }
}
