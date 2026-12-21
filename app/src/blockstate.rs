//! What the app keeps for each block, in one place (AA-01): one [`BlockState`] per block in a map, instead of one
//! table per kind of state. `TangramApp::forget_block` removes a block's whole entry, so nothing kept here outlives
//! its block (block IDs are never used again).
//!
//! The connections view is also shown in the status bar popup and in the settings: those two places keep its state
//! next to the blocks; [`ConnHost`] names the place of a connections view.
//!
//! Callers that need the app while they work on a part of a block's state take that part out (`take_*`) and put it
//! back (`put_*`); putting back never brings a forgotten block back.

use std::collections::BTreeMap;

use tangram_layout::BlockId;

use crate::block::{BlockView, StartChoice};
use crate::connui::SecretsTab;
use crate::connview::ConnView;
use crate::durable_ask::DurableAsk;
use crate::durable_pick::PickUi;
use crate::view::ViewStack;
use crate::view::netask::NetAskFrom;

/// Where a connections view is shown: a connections block, the popup of the status bar or the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum ConnHost {
    Block(BlockId),
    /// The connections popup of the status bar.
    Popup,
    /// The connections section of the settings.
    Settings,
}

impl ConnHost {
    /// The block, if the view is a block of a tab.
    pub(crate) fn block(self) -> Option<BlockId> {
        match self {
            ConnHost::Block(b) => Some(b),
            ConnHost::Popup | ConnHost::Settings => None,
        }
    }
}

/// The state of a connections view in one place.
#[derive(Default)]
pub(crate) struct ConnState {
    view: Option<ConnView>,
    /// The tab "Geheimnisse" of the view, while it shows it.
    secrets: Option<SecretsTab>,
}

/// The state of one block. Each part is there only if the block has it: a terminal block has `term`, a view block
/// its views, and so on.
#[derive(Default)]
pub(crate) struct BlockState {
    /// The terminal of a terminal block.
    term: Option<BlockView>,
    /// The views of a block that is not a terminal (`view/`), e.g. a directory block.
    views: Option<ViewStack>,
    /// When the block was last focused (a counter, higher = later; `editblock.rs`).
    focus_rank: Option<u64>,
    /// The answer to the network-folder question of a terminal block, used by its next start.
    net_start: Option<StartChoice>,
    /// The view block asks before it touches its network paths (`view/netask.rs`), until "Öffnen";
    /// the views made again for the block (reconnect, release) ask as well.
    net_ask: Option<NetAskFrom>,
    /// The connections view of a connections block.
    conn: ConnState,
    /// The question "Dauerhafte Sitzung verwenden?" of a terminal block that asks (`durable_ask.rs`).
    durable_ask: Option<DurableAsk>,
    /// The list of durable sessions to take up, over a terminal block (`durable_pick.rs`).
    durable_pick: Option<PickUi>,
}

/// The state of all blocks of all windows.
#[derive(Default)]
pub(crate) struct Blocks {
    map: BTreeMap<BlockId, BlockState>,
    /// The connections view of the status bar popup.
    popup: ConnState,
    /// The connections view of the settings.
    settings: ConnState,
}

impl Blocks {
    /// Whether anything is kept for block `id`.
    #[cfg(test)]
    pub(crate) fn contains(&self, id: BlockId) -> bool {
        self.map.contains_key(&id)
    }

    /// Forgets everything kept for block `id` and returns it (dropping a terminal ends its program).
    pub(crate) fn forget(&mut self, id: BlockId) -> Option<BlockState> {
        self.map.remove(&id)
    }

    fn state_mut(&mut self, id: BlockId) -> &mut BlockState {
        self.map.entry(id).or_default()
    }

    // ----- terminals ---------------------------------------------------------------------------

    pub(crate) fn term(&self, id: &BlockId) -> Option<&BlockView> {
        self.map.get(id)?.term.as_ref()
    }

    pub(crate) fn term_mut(&mut self, id: &BlockId) -> Option<&mut BlockView> {
        self.map.get_mut(id)?.term.as_mut()
    }

    pub(crate) fn has_term(&self, id: &BlockId) -> bool {
        self.term(id).is_some()
    }

    /// Gives block `id` its terminal; returns the one it had.
    pub(crate) fn set_term(&mut self, id: BlockId, view: BlockView) -> Option<BlockView> {
        self.state_mut(id).term.replace(view)
    }

    /// Takes the terminal of block `id` away (the block's other state stays).
    pub(crate) fn take_term(&mut self, id: &BlockId) -> Option<BlockView> {
        self.map.get_mut(id)?.term.take()
    }

    /// The blocks with a terminal, in the order of their IDs.
    pub(crate) fn terms(&self) -> impl Iterator<Item = (&BlockId, &BlockView)> + Clone {
        self.map
            .iter()
            .filter_map(|(id, s)| s.term.as_ref().map(|t| (id, t)))
    }

    pub(crate) fn terms_mut(&mut self) -> impl Iterator<Item = (&BlockId, &mut BlockView)> {
        self.map
            .iter_mut()
            .filter_map(|(id, s)| s.term.as_mut().map(|t| (id, t)))
    }

    pub(crate) fn term_ids(&self) -> impl Iterator<Item = &BlockId> {
        self.terms().map(|(id, _)| id)
    }

    pub(crate) fn term_views(&self) -> impl Iterator<Item = &BlockView> {
        self.terms().map(|(_, t)| t)
    }

    pub(crate) fn term_views_mut(&mut self) -> impl Iterator<Item = &mut BlockView> {
        self.terms_mut().map(|(_, t)| t)
    }

    #[cfg(test)]
    pub(crate) fn no_terms(&self) -> bool {
        self.terms().next().is_none()
    }

    /// Ends all terminals (at the end of the program); the other state stays.
    pub(crate) fn end_terms(&mut self) {
        for s in self.map.values_mut() {
            s.term = None;
        }
    }

    // ----- views ---------------------------------------------------------------------------------

    pub(crate) fn view(&self, id: &BlockId) -> Option<&ViewStack> {
        self.map.get(id)?.views.as_ref()
    }

    pub(crate) fn view_mut(&mut self, id: &BlockId) -> Option<&mut ViewStack> {
        self.map.get_mut(id)?.views.as_mut()
    }

    pub(crate) fn has_view(&self, id: &BlockId) -> bool {
        self.view(id).is_some()
    }

    /// Gives block `id` its views; returns the ones it had.
    pub(crate) fn set_view(&mut self, id: BlockId, stack: ViewStack) -> Option<ViewStack> {
        self.state_mut(id).views.replace(stack)
    }

    /// Takes the views of block `id` away (the block's other state stays).
    pub(crate) fn take_view(&mut self, id: &BlockId) -> Option<ViewStack> {
        self.map.get_mut(id)?.views.take()
    }

    /// The blocks with views, in the order of their IDs.
    pub(crate) fn views(&self) -> impl Iterator<Item = (&BlockId, &ViewStack)> {
        self.map
            .iter()
            .filter_map(|(id, s)| s.views.as_ref().map(|v| (id, v)))
    }

    pub(crate) fn views_mut(&mut self) -> impl Iterator<Item = (&BlockId, &mut ViewStack)> {
        self.map
            .iter_mut()
            .filter_map(|(id, s)| s.views.as_mut().map(|v| (id, v)))
    }

    pub(crate) fn view_ids(&self) -> impl Iterator<Item = &BlockId> {
        self.views().map(|(id, _)| id)
    }

    pub(crate) fn view_stacks_mut(&mut self) -> impl Iterator<Item = &mut ViewStack> {
        self.views_mut().map(|(_, v)| v)
    }

    // ----- focus order and start answer ----------------------------------------------------------

    /// When block `id` was last focused (`None`: never, or not since it opened).
    pub(crate) fn focus_rank(&self, id: &BlockId) -> Option<u64> {
        self.map.get(id)?.focus_rank
    }

    pub(crate) fn set_focus_rank(&mut self, id: BlockId, rank: u64) {
        self.state_mut(id).focus_rank = Some(rank);
    }

    /// Remembers the answer to the network-folder question of block `id` for its next start.
    pub(crate) fn set_net_start(&mut self, id: BlockId, choice: StartChoice) {
        self.state_mut(id).net_start = Some(choice);
    }

    /// The answer for the start of block `id`, used once.
    pub(crate) fn take_net_start(&mut self, id: &BlockId) -> Option<StartChoice> {
        self.map.get_mut(id)?.net_start.take()
    }

    /// Block `id` shows the network question before its views (`view/netask.rs`).
    pub(crate) fn set_net_ask(&mut self, id: BlockId, from: NetAskFrom) {
        self.state_mut(id).net_ask = Some(from);
    }

    /// Whether (and why) block `id` asks before its views touch its network paths.
    pub(crate) fn net_ask(&self, id: &BlockId) -> Option<NetAskFrom> {
        self.map.get(id)?.net_ask
    }

    /// The question of block `id` was answered with "Öffnen".
    pub(crate) fn clear_net_ask(&mut self, id: &BlockId) {
        if let Some(s) = self.map.get_mut(id) {
            s.net_ask = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn has_net_start(&self, id: &BlockId) -> bool {
        self.map.get(id).is_some_and(|s| s.net_start.is_some())
    }

    // ----- connections views ---------------------------------------------------------------------

    fn conn_state(&self, host: ConnHost) -> Option<&ConnState> {
        match host {
            ConnHost::Block(b) => self.map.get(&b).map(|s| &s.conn),
            ConnHost::Popup => Some(&self.popup),
            ConnHost::Settings => Some(&self.settings),
        }
    }

    /// The state of the view in `host`; `None` for a block without state.
    fn conn_state_mut(&mut self, host: ConnHost) -> Option<&mut ConnState> {
        match host {
            ConnHost::Block(b) => self.map.get_mut(&b).map(|s| &mut s.conn),
            ConnHost::Popup => Some(&mut self.popup),
            ConnHost::Settings => Some(&mut self.settings),
        }
    }

    /// The state of the view in `host`, made for a block that has none yet.
    fn conn_state_entry(&mut self, host: ConnHost) -> &mut ConnState {
        match host {
            ConnHost::Block(b) => &mut self.state_mut(b).conn,
            ConnHost::Popup => &mut self.popup,
            ConnHost::Settings => &mut self.settings,
        }
    }

    pub(crate) fn conn(&self, host: ConnHost) -> Option<&ConnView> {
        self.conn_state(host)?.view.as_ref()
    }

    pub(crate) fn conn_mut(&mut self, host: ConnHost) -> Option<&mut ConnView> {
        self.conn_state_mut(host)?.view.as_mut()
    }

    pub(crate) fn has_conn(&self, host: ConnHost) -> bool {
        self.conn(host).is_some()
    }

    /// Gives `host` its connections view; returns the one it had.
    pub(crate) fn set_conn(&mut self, host: ConnHost, view: ConnView) -> Option<ConnView> {
        self.conn_state_entry(host).view.replace(view)
    }

    /// The view of `host`, made with `make` if it has none.
    pub(crate) fn conn_or_insert_with(
        &mut self,
        host: ConnHost,
        make: impl FnOnce() -> ConnView,
    ) -> &mut ConnView {
        self.conn_state_entry(host).view.get_or_insert_with(make)
    }

    /// Takes the view of `host` away (a block's other state stays).
    pub(crate) fn take_conn(&mut self, host: ConnHost) -> Option<ConnView> {
        self.conn_state_mut(host)?.view.take()
    }

    /// Puts back a view taken with [`Blocks::take_conn`]; a block forgotten meanwhile stays forgotten.
    pub(crate) fn put_conn(&mut self, host: ConnHost, view: ConnView) {
        if let Some(s) = self.conn_state_mut(host) {
            s.view = Some(view);
        }
    }

    /// All connections views: the blocks in the order of their IDs, then the settings, then the popup.
    pub(crate) fn conns(&self) -> impl Iterator<Item = (ConnHost, &ConnView)> {
        let blocks = self
            .map
            .iter()
            .filter_map(|(id, s)| s.conn.view.as_ref().map(|v| (ConnHost::Block(*id), v)));
        let others = [
            (ConnHost::Settings, &self.settings),
            (ConnHost::Popup, &self.popup),
        ]
        .into_iter()
        .filter_map(|(h, s)| s.view.as_ref().map(|v| (h, v)));
        blocks.chain(others)
    }

    /// All connections views, in the order of [`Blocks::conns`].
    pub(crate) fn conn_views_mut(&mut self) -> impl Iterator<Item = &mut ConnView> {
        self.map
            .values_mut()
            .filter_map(|s| s.conn.view.as_mut())
            .chain(self.settings.view.as_mut())
            .chain(self.popup.view.as_mut())
    }

    pub(crate) fn conn_views(&self) -> impl Iterator<Item = &ConnView> {
        self.conns().map(|(_, v)| v)
    }

    /// Takes the tab "Geheimnisse" of the view in `host` away.
    pub(crate) fn take_secrets(&mut self, host: ConnHost) -> Option<SecretsTab> {
        self.conn_state_mut(host)?.secrets.take()
    }

    /// Puts back the tab "Geheimnisse" of the view in `host`; a block forgotten meanwhile stays forgotten.
    pub(crate) fn put_secrets(&mut self, host: ConnHost, tab: SecretsTab) {
        if let Some(s) = self.conn_state_mut(host) {
            s.secrets = Some(tab);
        }
    }

    // ----- durable sessions: question and list --------------------------------------------------

    /// The question of block `id`, made if it has none; `None` for a block without state (closed).
    pub(crate) fn durable_ask_entry(&mut self, id: BlockId) -> Option<&mut DurableAsk> {
        Some(self.map.get_mut(&id)?.durable_ask.get_or_insert_default())
    }

    #[cfg(test)]
    pub(crate) fn has_durable_ask(&self, id: BlockId) -> bool {
        self.map.get(&id).is_some_and(|s| s.durable_ask.is_some())
    }

    pub(crate) fn drop_durable_ask(&mut self, id: BlockId) {
        if let Some(s) = self.map.get_mut(&id) {
            s.durable_ask = None;
        }
    }

    /// Keeps the questions of the blocks for which `keep` is true.
    pub(crate) fn retain_durable_asks(&mut self, mut keep: impl FnMut(BlockId) -> bool) {
        for (id, s) in &mut self.map {
            if s.durable_ask.is_some() && !keep(*id) {
                s.durable_ask = None;
            }
        }
    }

    pub(crate) fn pick(&mut self, id: BlockId) -> Option<&mut PickUi> {
        self.map.get_mut(&id)?.durable_pick.as_mut()
    }

    pub(crate) fn has_pick(&self, id: BlockId) -> bool {
        self.map.get(&id).is_some_and(|s| s.durable_pick.is_some())
    }

    /// Shows list `pick` over block `id`; a block without state (closed) gets none.
    pub(crate) fn set_pick(&mut self, id: BlockId, pick: PickUi) {
        if let Some(s) = self.map.get_mut(&id) {
            s.durable_pick = Some(pick);
        }
    }

    pub(crate) fn drop_pick(&mut self, id: BlockId) {
        if let Some(s) = self.map.get_mut(&id) {
            s.durable_pick = None;
        }
    }

    /// Keeps the lists of the blocks for which `keep` is true.
    pub(crate) fn retain_picks(&mut self, mut keep: impl FnMut(BlockId) -> bool) {
        for (id, s) in &mut self.map {
            if s.durable_pick.is_some() && !keep(*id) {
                s.durable_pick = None;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn has_secrets(&self, host: ConnHost) -> bool {
        self.conn_state(host).is_some_and(|s| s.secrets.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_popup_and_the_settings_are_no_blocks() {
        let mut b = Blocks::default();
        b.set_conn(ConnHost::Popup, ConnView::default());
        b.set_conn(ConnHost::Settings, ConnView::default());
        b.set_conn(ConnHost::Block(BlockId(7)), ConnView::default());
        let hosts: Vec<ConnHost> = b.conns().map(|(h, _)| h).collect();
        // The order of the earlier table: the blocks, then the settings, then the popup.
        assert_eq!(
            hosts,
            [
                ConnHost::Block(BlockId(7)),
                ConnHost::Settings,
                ConnHost::Popup
            ]
        );
        assert_eq!(b.conn_views_mut().count(), 3);
        assert_eq!(b.map.keys().copied().collect::<Vec<_>>(), [BlockId(7)]);
        assert_eq!(ConnHost::Block(BlockId(7)).block(), Some(BlockId(7)));
        assert_eq!(ConnHost::Popup.block(), None);
        assert_eq!(ConnHost::Settings.block(), None);
    }

    #[test]
    fn putting_back_never_brings_a_forgotten_block_back() {
        let mut b = Blocks::default();
        let host = ConnHost::Block(BlockId(1));
        b.set_conn(host, ConnView::default());
        b.put_secrets(host, SecretsTab::new(host));
        let view = b.take_conn(host).expect("view");
        let tab = b.take_secrets(host).expect("tab");
        assert!(b.contains(BlockId(1)), "taking a part keeps the block");
        b.forget(BlockId(1));
        b.put_conn(host, view);
        b.put_secrets(host, tab);
        assert!(!b.contains(BlockId(1)));
        // The popup always has its place.
        b.put_conn(ConnHost::Popup, ConnView::default());
        assert!(b.has_conn(ConnHost::Popup));
    }

    #[test]
    fn forgetting_a_block_drops_all_its_parts() {
        let mut b = Blocks::default();
        let (one, two) = (BlockId(1), BlockId(2));
        for id in [one, two] {
            b.set_focus_rank(id, id.0);
            b.set_net_start(id, StartChoice::There);
            b.set_net_ask(id, NetAskFrom::Saved);
            b.set_conn(ConnHost::Block(id), ConnView::default());
            b.durable_ask_entry(id);
            b.set_pick(id, PickUi::default());
        }
        b.forget(one);
        assert!(!b.contains(one));
        assert_eq!(b.focus_rank(&one), None);
        assert!(!b.has_net_start(&one) && !b.has_pick(one) && !b.has_durable_ask(one));
        assert_eq!(b.net_ask(&one), None);
        assert_eq!(b.net_ask(&two), Some(NetAskFrom::Saved));
        assert_eq!(b.focus_rank(&two), Some(2));
        assert!(b.has_net_start(&two) && b.has_pick(two) && b.has_durable_ask(two));
        assert!(b.has_conn(ConnHost::Block(two)));
    }

    #[test]
    fn a_closed_block_gets_no_question_and_no_list() {
        let mut b = Blocks::default();
        assert!(b.durable_ask_entry(BlockId(3)).is_none());
        b.set_pick(BlockId(3), PickUi::default());
        assert!(!b.contains(BlockId(3)));
    }

    #[test]
    fn retain_keeps_the_questions_and_lists_of_the_others() {
        let mut b = Blocks::default();
        for id in [BlockId(1), BlockId(2)] {
            b.set_focus_rank(id, 1);
            b.durable_ask_entry(id);
            b.set_pick(id, PickUi::default());
        }
        b.retain_durable_asks(|id| id == BlockId(2));
        b.retain_picks(|id| id == BlockId(1));
        assert!(!b.has_durable_ask(BlockId(1)) && b.has_durable_ask(BlockId(2)));
        assert!(b.has_pick(BlockId(1)) && !b.has_pick(BlockId(2)));
        // The blocks themselves stay.
        assert!(b.contains(BlockId(1)) && b.contains(BlockId(2)));
    }

    #[test]
    fn the_answer_to_the_network_folder_question_is_used_once() {
        let mut b = Blocks::default();
        b.set_net_start(BlockId(1), StartChoice::Home);
        assert_eq!(b.take_net_start(&BlockId(1)), Some(StartChoice::Home));
        assert_eq!(b.take_net_start(&BlockId(1)), None);
    }
}
