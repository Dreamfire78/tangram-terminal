//! Taking up durable sessions that run on: before a block makes a new durable session, it looks which sessions
//! of its connection are free, i.e. shown by no block of this program and attached by no other program.
//!
//! - A block of a saved tab or workspace remembers the session it showed (`resume` in its spec): it takes that one
//!   up again without asking, if it is free.
//! - Otherwise: no free session → a new one as before; exactly one that runs as the block's user → it is taken up
//!   at once; else a list over the block ([`PickUi`]) with "Take up", "New session", "Open all" and "End session"
//!   (asks first; the list stays). Esc leaves the block not connected.
//! - The worker of the block (`durable.rs`) asks the list on the target and hands it to the program as an [`Offer`];
//!   the program decides on its own thread ([`schedule`]), so no session goes to two blocks, blocks with a
//!   remembered session go first, and each connection shows at most one list at a time.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Align2, Id, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::PainterText;
use tangram_layout::{BlockId, BlockSpec, Connection, DurableRef, RunAs};
use tangram_proto::SessionInfo;
use tangram_proto::session::SessionState;
use tangram_ssh::ConnectionKey;

use crate::app::TangramApp;
use crate::durable_ui::DurableAction;
use crate::sesslist::PanelRow;
use crate::style;
use crate::tiles::BlockGeom;
use crate::view::ui;
use crate::view::ui::ButtonLook;

/// How long a block without a remembered session waits for the blocks of its connection that have one (they
/// decide first) before it decides anyway.
pub(crate) const HINT_WAIT: Duration = Duration::from_secs(10);
/// How long sessions handed to new blocks ("Open all") count as taken before those blocks show them.
const RESERVED_FOR: Duration = Duration::from_secs(30);
const ROW_H: f32 = 26.0;
const BTN_H: f32 = 26.0;

/// The sessions a block's worker found on the target (running and attached by nobody), for the program to decide.
#[derive(Debug, Clone)]
pub(crate) struct Offer {
    pub list: Vec<SessionInfo>,
    /// The session the block remembers (saved tab or workspace).
    pub hint: Option<String>,
    /// When the worker handed it over.
    pub since: Instant,
    /// Show the list whatever it holds (it was asked again after "End session").
    pub keep: bool,
}

/// The program's answer to an [`Offer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Pick {
    /// Take up this session.
    Take(String),
    /// The block starts again from its spec, which now names this session (a session of another user); the
    /// worker lets go.
    Handover(String),
    /// Make a new session (as before).
    New,
    /// Esc: the block stays not connected.
    Cancel,
    /// End this session on the target, then ask the list again (the list stays open).
    Close(String),
    /// Ask the list again (another block took or ended sessions meanwhile).
    Relist,
}

/// What the program decides for one offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Decision {
    Take(String),
    New,
    /// Show the list of free sessions.
    Choose,
}

/// Whether `s` is free: it runs, nobody is attached and no block of this program has it (`held`).
pub(crate) fn is_free(s: &SessionInfo, held: &HashSet<String>) -> bool {
    matches!(s.state, SessionState::Running) && !s.attached && !held.contains(&s.id)
}

/// The decision for one block: its remembered session if free; else none free → new; exactly one free that runs
/// as the block's user (`block_user`, `None`: the login user; `user_of` tells a session's) → take it; else the list.
pub(crate) fn decide(
    list: &[SessionInfo],
    hint: Option<&str>,
    held: &HashSet<String>,
    block_user: Option<&str>,
    user_of: impl Fn(&SessionInfo) -> Option<String>,
) -> Decision {
    let free: Vec<&SessionInfo> = list.iter().filter(|s| is_free(s, held)).collect();
    if let Some(h) = hint
        && free.iter().any(|s| s.id == h)
    {
        return Decision::Take(h.to_owned());
    }
    match free.as_slice() {
        [] => Decision::New,
        [one] if user_of(one).as_deref() == block_user => Decision::Take(one.id.clone()),
        _ => Decision::Choose,
    }
}

/// One block whose worker waits for the program's decision.
#[derive(Debug, Clone)]
pub(crate) struct Waiting {
    pub block: BlockId,
    pub key: ConnectionKey,
    pub offer: Offer,
    /// The block's user (`None`: the login user).
    pub user: Option<String>,
}

/// What to do with a waiting block this frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    Pick(Pick),
    /// Show the list over the block.
    Show,
}

/// Decides the waiting blocks of this frame, in order: those with a remembered session first, then by age. Every
/// session taken goes into `held` at once, so the next block does not get it. A block waits (no step) while its
/// connection shows a list (`choosing`), or, without a remembered session, while a block of its connection with
/// one has not offered yet (`hints`), for at most [`HINT_WAIT`].
pub(crate) fn schedule(
    waiting: &[Waiting],
    held: &mut HashSet<String>,
    choosing: &mut HashSet<ConnectionKey>,
    hints: &HashSet<ConnectionKey>,
    now: Instant,
    user_of: impl Fn(&SessionInfo) -> Option<String>,
) -> Vec<(BlockId, Step)> {
    let mut order: Vec<&Waiting> = waiting.iter().collect();
    order.sort_by_key(|w| (w.offer.hint.is_none(), w.offer.since));
    let mut out = Vec::new();
    for w in order {
        if choosing.contains(&w.key) {
            continue;
        }
        if w.offer.keep {
            choosing.insert(w.key.clone());
            out.push((w.block, Step::Show));
            continue;
        }
        if w.offer.hint.is_none()
            && hints.contains(&w.key)
            && now.saturating_duration_since(w.offer.since) < HINT_WAIT
        {
            continue;
        }
        match decide(
            &w.offer.list,
            w.offer.hint.as_deref(),
            held,
            w.user.as_deref(),
            &user_of,
        ) {
            Decision::Take(id) => {
                held.insert(id.clone());
                out.push((w.block, Step::Pick(Pick::Take(id))));
            }
            Decision::New => out.push((w.block, Step::Pick(Pick::New))),
            Decision::Choose => {
                choosing.insert(w.key.clone());
                out.push((w.block, Step::Show));
            }
        }
    }
    out
}

/// The list over one block: keyboard position and the question before ending a session.
#[derive(Debug, Clone, Default)]
pub(crate) struct PickUi {
    pub cursor: usize,
    pub first: usize,
    /// "End session" asks: the session's ID.
    pub confirm: Option<String>,
    /// The login user of the connection: the user of sessions not started as another user.
    pub login: String,
}

/// What a key or button of the list does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PickAct {
    /// Take up the selected session.
    Take,
    New,
    /// Take up the selected one here and open each other free session in its own block beside this one.
    All,
    /// "End session": asks first.
    AskEnd,
    /// The answer "End" to the question.
    End,
    /// The answer "Cancel" to the question.
    KeepRunning,
    /// Esc: not connected.
    Cancel,
}

impl PickUi {
    /// A key while the list has the keyboard (`rows`: how many sessions it shows).
    pub fn key(&mut self, key: egui::Key, rows: usize) -> Option<PickAct> {
        use egui::Key;
        if self.confirm.is_some() {
            return match key {
                Key::Enter => Some(PickAct::End),
                Key::Escape => Some(PickAct::KeepRunning),
                _ => None,
            };
        }
        match key {
            Key::ArrowUp => {
                self.cursor = self.cursor.saturating_sub(1);
                None
            }
            Key::ArrowDown => {
                self.cursor = (self.cursor + 1).min(rows.saturating_sub(1));
                None
            }
            Key::Home => {
                self.cursor = 0;
                None
            }
            Key::End => {
                self.cursor = rows.saturating_sub(1);
                None
            }
            Key::Enter if rows > 0 => Some(PickAct::Take),
            Key::N => Some(PickAct::New),
            Key::A if rows > 0 => Some(PickAct::All),
            Key::Delete if rows > 0 => Some(PickAct::AskEnd),
            Key::Escape => Some(PickAct::Cancel),
            _ => None,
        }
    }
}

/// Sessions handed to new blocks that do not show them yet ("Open all").
#[derive(Debug, Default)]
pub(crate) struct Reserved(Vec<(String, Instant)>);

impl Reserved {
    pub fn add(&mut self, id: String, now: Instant) {
        self.0.push((id, now));
    }

    /// The reserved IDs (older ones go).
    pub fn ids(&mut self, now: Instant) -> impl Iterator<Item = &String> {
        self.0
            .retain(|(_, at)| now.saturating_duration_since(*at) < RESERVED_FOR);
        self.0.iter().map(|(id, _)| id)
    }
}

/// The user a session runs as, as a name (`None`: the login user).
fn user_name(r: Option<RunAs>) -> Option<String> {
    r.map(|r| r.user)
}

impl TangramApp {
    /// IDs of the durable sessions this program has: in a block's spec, chosen by a block's worker, or just handed
    /// to a new block.
    pub(crate) fn held_sessions(&mut self, now: Instant) -> HashSet<String> {
        let mut held: HashSet<String> = self
            .session
            .blocks
            .values()
            .filter_map(|s| match s {
                BlockSpec::Terminal {
                    durable: Some(d), ..
                } => Some(d.id.clone()),
                _ => None,
            })
            .collect();
        held.extend(
            self.blocks
                .term_views()
                .filter_map(|b| b.durable())
                .filter_map(|d| d.id()),
        );
        held.extend(self.durable_reserved.ids(now).cloned());
        held
    }

    /// IDs of the sessions that are ending, now or at the next connect: no block takes them up.
    pub(crate) fn leaving_sessions(&self) -> HashSet<String> {
        let mut ids = self.remote.watch.ending_ids();
        ids.extend(self.remote.durable_close.all(&self.config.paths.state_dir));
        ids
    }

    /// The user session `s` runs as: what this program knows, else its start command.
    fn offer_user(&self, s: &SessionInfo) -> Option<RunAs> {
        self.known_session_user(&s.id)
            .or_else(|| crate::sesstree::script_run_as(&s.command))
    }

    /// The `run_as` of block `id` (`None`: the login user).
    fn block_run_as(&self, id: BlockId) -> Option<RunAs> {
        match self.session.spec(id) {
            Some(BlockSpec::Terminal { run_as, .. }) => run_as.clone(),
            _ => None,
        }
    }

    /// Each frame: decides the blocks that wait to take up a session, and opens the lists.
    pub(crate) fn poll_resume(&mut self) {
        let now = Instant::now();
        let mut waiting = Vec::new();
        let mut hints: HashSet<ConnectionKey> = HashSet::new();
        for (id, b) in self.blocks.terms() {
            let (Some(d), Some(key)) = (b.durable(), b.connection()) else {
                continue;
            };
            match d.offer() {
                Some(offer) => waiting.push(Waiting {
                    block: *id,
                    key,
                    offer,
                    user: user_name(self.block_run_as(*id)),
                }),
                None if d.awaits_hint() => {
                    hints.insert(key);
                }
                None => {}
            }
        }
        // Lists that are no longer wanted go (the block was closed or its worker went on).
        let shown: HashSet<BlockId> = waiting.iter().map(|w| w.block).collect();
        self.blocks.retain_picks(|b| shown.contains(&b));
        if waiting.is_empty() {
            return;
        }
        let mut choosing: HashSet<ConnectionKey> = waiting
            .iter()
            .filter(|w| self.blocks.has_pick(w.block))
            .map(|w| w.key.clone())
            .collect();
        let open: Vec<Waiting> = waiting
            .into_iter()
            .filter(|w| !self.blocks.has_pick(w.block))
            .collect();
        let mut held = self.held_sessions(now);
        held.extend(self.leaving_sessions());
        let steps = schedule(&open, &mut held, &mut choosing, &hints, now, |s| {
            user_name(self.offer_user(s))
        });
        for (block, step) in steps {
            let Some(b) = self.blocks.term(&block) else {
                continue;
            };
            let (Some(d), login) = (b.durable(), b.connection().map(|k| k.user)) else {
                continue;
            };
            match step {
                Step::Pick(p) => {
                    self.clear_resume(block);
                    d.pick(p);
                }
                Step::Show => {
                    d.show_choice();
                    self.blocks.set_pick(
                        block,
                        PickUi {
                            login: login.unwrap_or_default(),
                            ..PickUi::default()
                        },
                    );
                }
            }
        }
        (self.waker)();
    }

    /// The block decided: its remembered session is no longer needed.
    fn clear_resume(&mut self, block: BlockId) {
        if let Some(BlockSpec::Terminal { resume, .. }) = self.session.spec_mut(block)
            && resume.is_some()
        {
            *resume = None;
        }
    }

    /// The free sessions block `id` lists now, oldest first (with their rows).
    fn pick_rows(&mut self, id: BlockId) -> Vec<PanelRow> {
        let Some(offer) = self
            .blocks
            .term(&id)
            .and_then(|b| b.durable())
            .and_then(|d| d.offer())
        else {
            return Vec::new();
        };
        let mut held = self.held_sessions(Instant::now());
        if let Some(own) = self
            .blocks
            .term(&id)
            .and_then(|b| b.durable())
            .and_then(|d| d.id())
        {
            held.remove(&own);
        }
        held.extend(self.leaving_sessions());
        let free: Vec<SessionInfo> = offer
            .list
            .into_iter()
            .filter(|s| is_free(s, &held))
            .collect();
        let mut rows = crate::sesslist::panel_rows(
            &free,
            &HashMap::new(),
            |sid| {
                self.known_session_user(sid).or_else(|| {
                    free.iter()
                        .find(|s| s.id == sid)
                        .and_then(|s| crate::sesstree::script_run_as(&s.command))
                })
            },
            SystemTime::now(),
            |t| crate::view::dir::format::modified_cell(Some(t)),
        );
        self.add_tt_shells(rows.iter_mut().map(|r| &mut r.row));
        rows
    }

    /// Whether block `id` shows the list now.
    pub(crate) fn durable_choosing(&self, id: BlockId) -> bool {
        self.blocks.has_pick(id)
    }

    /// A key in a block that shows the list: the list takes the keyboard. Returns whether it did.
    pub(crate) fn durable_pick_key(
        &mut self,
        id: BlockId,
        key: egui::Key,
        mods: egui::Modifiers,
    ) -> bool {
        if !self.durable_choosing(id) {
            return false;
        }
        if !mods.any() {
            let rows = self.pick_rows(id).len();
            let act = self.blocks.pick(id).and_then(|p| p.key(key, rows));
            if let Some(a) = act {
                self.apply_pick(id, a);
            }
        }
        true
    }

    /// Applies what was chosen in the list of block `id`.
    pub(crate) fn apply_pick(&mut self, id: BlockId, act: PickAct) {
        let Some(d) = self.blocks.term(&id).and_then(|b| b.durable()) else {
            return;
        };
        let rows = self.pick_rows(id);
        let Some(ui) = self.blocks.pick(id) else {
            return;
        };
        ui.cursor = ui.cursor.min(rows.len().saturating_sub(1));
        let selected = rows.get(ui.cursor).map(|r| r.row.clone());
        match act {
            PickAct::AskEnd => {
                ui.confirm = selected.map(|r| r.id);
                return;
            }
            PickAct::KeepRunning => {
                ui.confirm = None;
                return;
            }
            PickAct::End => {
                if let Some(sid) = ui.confirm.take() {
                    d.pick(Pick::Close(sid));
                }
                return;
            }
            PickAct::Cancel => d.pick(Pick::Cancel),
            PickAct::New => d.pick(Pick::New),
            PickAct::Take | PickAct::All => {
                let Some(row) = selected else { return };
                if act == PickAct::All {
                    let now = Instant::now();
                    let name = self.block_ssh_name(id);
                    for other in rows.iter().filter(|r| r.row.id != row.id) {
                        self.durable_reserved.add(other.row.id.clone(), now);
                        self.win.durable_pending.push(DurableAction::OpenBeside {
                            from: id,
                            spec: Box::new(crate::durable_ui::attach_spec(
                                name.clone(),
                                other.row.id.clone(),
                                other.row.run_as.clone(),
                            )),
                        });
                    }
                }
                self.take_session(id, &d, row.id, row.run_as);
            }
        }
        self.blocks.drop_pick(id);
        self.clear_resume(id);
        // The others of this connection look again: sessions were taken or ended meanwhile.
        if let Some(key) = self.blocks.term(&id).and_then(|b| b.connection()) {
            for (b, v) in self.blocks.terms() {
                if *b != id
                    && v.connection().as_ref() == Some(&key)
                    && let Some(o) = v.durable().filter(|o| o.offer().is_some())
                {
                    o.pick(Pick::Relist);
                }
            }
        }
        (self.waker)();
    }

    /// Block `id` takes up session `sid` (running as `user`): its own worker attaches if the session runs as the
    /// block's user; else the block starts again from its spec as that user (like a session opened from the list
    /// of the connections block).
    fn take_session(
        &mut self,
        id: BlockId,
        d: &std::sync::Arc<crate::durable::Durable>,
        sid: String,
        user: Option<RunAs>,
    ) {
        let mine = self.block_run_as(id);
        if user_name(user.clone()) == user_name(mine) {
            d.pick(Pick::Take(sid));
            return;
        }
        if let Some(BlockSpec::Terminal {
            durable, run_as, ..
        }) = self.session.spec_mut(id)
        {
            *durable = Some(DurableRef { id: sid.clone() });
            *run_as = user;
        }
        d.pick(Pick::Handover(sid));
        self.durable_restart.push(id);
    }

    /// The SSH connection name of block `id`.
    fn block_ssh_name(&self, id: BlockId) -> String {
        match self.session.spec(id) {
            Some(BlockSpec::Terminal {
                connection: Connection::Ssh { name },
                ..
            }) => name.clone(),
            _ => String::new(),
        }
    }

    /// The lists over the blocks shown; what is clicked is applied.
    pub(crate) fn paint_durable_picks(
        &mut self,
        ui: &egui::Ui,
        geoms: &[BlockGeom],
        overlays: &mut Vec<Rect>,
    ) {
        let mut acts = Vec::new();
        let shown_here: Vec<&BlockGeom> = geoms
            .iter()
            .filter(|g| self.blocks.has_pick(g.id))
            .collect();
        for g in shown_here {
            let rows = self.pick_rows(g.id);
            let name = self.block_ssh_name(g.id);
            let shown = tangram_config::putty::display_name(&name).to_owned();
            let Some(pick) = self.blocks.pick(g.id) else {
                continue;
            };
            pick.cursor = pick.cursor.min(rows.len().saturating_sub(1));
            if let Some(a) = paint_pick(ui, g, &shown, &rows, pick, overlays) {
                acts.push((g.id, a));
            }
        }
        for (id, a) in acts {
            self.apply_pick(id, a);
            ui.ctx().request_repaint();
        }
    }
}

/// The list over one block; returns what was clicked.
fn paint_pick(
    ui: &egui::Ui,
    g: &BlockGeom,
    host: &str,
    rows: &[PanelRow],
    pick: &mut PickUi,
    overlays: &mut Vec<Rect>,
) -> Option<PickAct> {
    let body = g.body;
    if body.width() < 200.0 || body.height() < 100.0 {
        return None;
    }
    let p = ui.painter_at(body);
    let inner_w = (body.width() - 16.0 - 20.0).max(40.0);
    let title = t::durable::pick_title(Text::data(host));
    let confirm_row = pick
        .confirm
        .as_ref()
        .and_then(|c| rows.iter().find(|r| &r.row.id == c));
    let hint = match confirm_row {
        Some(r) => t::conn::confirm_end_session(
            t::durable::toggle_cancel(),
            Text::data(host),
            Text::data(r.row.title.as_str()),
        ),
        None => t::durable::pick_hint(),
    };
    let title_g = p.layout_t(&title, ui::font(14.0), ui::TEXT.c(), inner_w);
    let hint_g = p.layout_t(&hint, ui::font(11.5), ui::DIM.c(), inner_w);
    let list_h = ROW_H * rows.len().max(1) as f32;
    let want = 10.0 + title_g.size().y + 4.0 + hint_g.size().y + 8.0 + list_h + 10.0 + BTN_H + 10.0;
    let h = want.min(body.height() - 16.0);
    let r = Rect::from_min_max(
        pos2(body.min.x + 8.0, body.min.y + 8.0),
        pos2(body.max.x - 8.0, body.min.y + 8.0 + h),
    );
    overlays.push(r);
    p.rect_filled(r, style::round(style::RADIUS), ui::PANEL.c());
    p.rect_stroke(
        r,
        style::round(style::RADIUS),
        Stroke::new(1.0, ui::ACCENT.c()),
        StrokeKind::Inside,
    );
    // Clicks on the panel stay in it.
    let _ = ui.interact(r, Id::unique(("durable-pick-panel", g.id)), Sense::CLICK);
    let clip = p.with_clip_rect(r.intersect(body));
    let x = r.min.x + 10.0;
    let mut y = r.min.y + 10.0;
    let th = title_g.size().y;
    clip.galley(pos2(x, y), title_g, ui::TEXT.c());
    y += th + 4.0;
    let hh = hint_g.size().y;
    clip.galley(pos2(x, y), hint_g, ui::DIM.c());
    y += hh + 8.0;
    let by = r.max.y - 10.0 - BTN_H;
    let list = Rect::from_min_max(pos2(r.min.x + 4.0, y), pos2(r.max.x - 4.0, by - 10.0));
    let visible = ((list.height() / ROW_H).floor() as usize).max(1);
    if pick.cursor < pick.first {
        pick.first = pick.cursor;
    } else if pick.cursor >= pick.first + visible {
        pick.first = pick.cursor + 1 - visible;
    }
    pick.first = pick.first.min(rows.len().saturating_sub(visible));
    let lp = clip.with_clip_rect(list.intersect(r));
    let asking = pick.confirm.is_some();
    let mut act = None;
    if rows.is_empty() {
        lp.text_t(
            pos2(list.min.x + 6.0, list.min.y + ROW_H / 2.0),
            Align2::LEFT_CENTER,
            t::durable::pick_none(),
            ui::font(13.0),
            ui::DIM.c(),
        );
    }
    for (k, row) in rows.iter().enumerate().skip(pick.first).take(visible) {
        let rr = Rect::from_min_size(
            pos2(list.min.x, list.min.y + (k - pick.first) as f32 * ROW_H),
            vec2(list.width(), ROW_H),
        );
        let resp = ui.interact(
            rr,
            Id::unique(("durable-pick-row", g.id, k)),
            if asking { Sense::hover() } else { Sense::CLICK },
        );
        if k == pick.cursor {
            lp.rect_filled(rr, style::round(style::RADIUS_SM), ui::SELECTED.c());
        } else if resp.hovered() && !asking {
            lp.rect_filled(rr, style::round(style::RADIUS_SM), ui::HOVER.c());
        }
        if resp.clicked() {
            pick.cursor = k;
        }
        if resp.double_clicked() {
            pick.cursor = k;
            act = Some(PickAct::Take);
        }
        let cy = rr.center().y;
        let dim = ui::dim_on(k == pick.cursor);
        let mut right = rr.max.x - 8.0;
        let started = lp.layout_no_wrap_t(&row.started, ui::font(12.0), dim);
        let sw = started.size();
        lp.galley(pos2(right - sw.x, cy - sw.y / 2.0), started, dim);
        right -= sw.x + 10.0;
        if let Some((text, tone)) = crate::run_as_ui::chip_for(row.row.user()) {
            let chip = style::paint_chip_right(&lp, right, cy, &text, tone);
            right = chip.min.x - 8.0;
        } else if !pick.login.is_empty() {
            let user = lp.layout_no_wrap_t(Text::data(pick.login.as_str()), ui::font(12.0), dim);
            let uw = user.size();
            lp.galley(pos2(right - uw.x, cy - uw.y / 2.0), user, dim);
            right -= uw.x + 10.0;
        }
        let tx = rr.min.x + 8.0;
        let tclip = Rect::from_min_max(pos2(tx, rr.min.y), pos2(right.max(tx), rr.max.y));
        lp.with_clip_rect(tclip.intersect(list)).text_t(
            pos2(tx, cy),
            Align2::LEFT_CENTER,
            row.row.text(),
            ui::font(13.0),
            ui::TEXT.c(),
        );
    }
    // The buttons: the question's, or the list's.
    let buttons: Vec<(PickAct, Text, bool, bool)> = if asking {
        vec![
            (PickAct::End, t::conn::btn_end_session(), true, true),
            (
                PickAct::KeepRunning,
                t::durable::toggle_cancel(),
                false,
                true,
            ),
        ]
    } else {
        let some = !rows.is_empty();
        vec![
            (PickAct::Take, t::durable::pick_take(), false, some),
            (PickAct::New, t::durable::pick_new(), false, true),
            (PickAct::All, t::durable::pick_all(), false, some),
            (PickAct::AskEnd, t::conn::btn_end_session(), false, some),
        ]
    };
    let mut bx = x;
    for (i, (a, label, danger, enabled)) in buttons.iter().enumerate() {
        let w = ui::button_width(&clip, label);
        let br = Rect::from_min_size(pos2(bx, by), vec2(w, BTN_H));
        if ui::button(
            ui,
            &clip,
            br,
            Id::unique(("durable-pick-btn", g.id, asking, i)),
            label,
            ButtonLook::PLAIN
                .danger(*danger)
                .focus(i == 0 && *enabled)
                .enabled(*enabled),
        ) {
            act = Some(*a);
        }
        bx += w + 8.0;
    }
    act
}

#[cfg(test)]
#[path = "durable_pick_tests.rs"]
mod tests;
