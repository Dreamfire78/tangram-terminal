//! Durable sessions in the app's surface:
//!
//! - The session ID goes into the block's spec as soon as it is chosen (restored after a restart).
//! - Chip "durable" in the header; over a block that is not attached a bar "Disconnected – reconnecting …" with
//!   "Connect now", or "Session lost" with "New shell"; a short hint when input was dropped.
//! - Closing a block with a running session asks "End" / "Keep running" (`app.rs`, `request_close`).
//!   "End" while offline remembers the ID and closes it at the next connect ([`CloseLater`]).
//! - Block menu: "Turn durable session on/off" (asks, the shell starts again). The running sessions of a host are a
//!   tree below the connection in the connections block (`sesstree.rs`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::PainterText;

use eframe::egui::{self, Id, Rect, Stroke, StrokeKind, pos2, vec2};
use tangram_layout::{BlockId, BlockSpec, DurableRef};
use tangram_proto::Request;
use tangram_ssh::ConnectionKey;
use tangram_state::JsonFile;

use crate::app::TangramApp;
use crate::durable::{Phase, bar_text};
use crate::style;
use crate::sync::lock;
use crate::tiles::BlockGeom;
use crate::view::ui;
use crate::view::ui::ButtonLook;

/// The file of [`CloseLater`] in the state folder.
const CLOSE_FILE: &str = "durable-close.json";

/// Sessions to close at the next connect, per connection name (closed while offline). Kept in the state folder
/// (`durable-close.json`), so a restart in between does not forget them.
#[derive(Default, Clone)]
pub(crate) struct CloseLater {
    inner: Arc<Mutex<CloseFile>>,
}

/// The file (once loaded) and its content: connection name → session IDs.
type CloseFile = (Option<JsonFile<CloseMap>>, CloseMap);
type CloseMap = BTreeMap<String, Vec<String>>;

impl CloseLater {
    fn load(&self, dir: &std::path::Path) {
        let mut g = lock(&self.inner);
        if g.0.is_some() {
            return;
        }
        let file = JsonFile::in_dir(dir, CLOSE_FILE);
        g.1 = file.load();
        g.0 = Some(file);
    }

    fn save(g: &CloseFile) {
        // Best effort; an empty list removes the file.
        if let Some(file) = &g.0 {
            let _ = file.save(&g.1);
        }
    }

    pub fn add(&self, dir: &std::path::Path, name: &str, id: String) {
        self.load(dir);
        let mut g = lock(&self.inner);
        let list = g.1.entry(name.to_owned()).or_default();
        if !list.contains(&id) {
            list.push(id);
        }
        Self::save(&g);
    }

    pub fn take(&self, dir: &std::path::Path, name: &str) -> Vec<String> {
        self.load(dir);
        lock(&self.inner).1.get(name).cloned().unwrap_or_default()
    }

    /// The sessions still to be closed, of every connection.
    pub fn all(&self, dir: &std::path::Path) -> Vec<String> {
        self.load(dir);
        lock(&self.inner).1.values().flatten().cloned().collect()
    }

    /// No session of connection `name` is left to close.
    pub fn forget(&self, dir: &std::path::Path, name: &str) {
        self.load(dir);
        let mut g = lock(&self.inner);
        if g.1.remove(name).is_some() {
            Self::save(&g);
        }
    }

    pub fn done(&self, name: &str, id: &str) {
        let mut g = lock(&self.inner);
        if let Some(list) = g.1.get_mut(name) {
            list.retain(|i| i != id);
            if list.is_empty() {
                g.1.remove(name);
            }
        }
        Self::save(&g);
    }
}

/// The question before switching a running block durable ↔ normal.
pub(crate) struct ToggleAsk {
    pub block: BlockId,
    pub to: bool,
    pub seen: bool,
}

/// Whether the helper of a connection just became usable: it was not in the last frame (`before`, `None`: not
/// watched yet) and is now. A first sight does not count (nothing waited for it).
pub(crate) fn helper_became_usable(before: Option<bool>, now: bool) -> bool {
    before == Some(false) && now
}

/// Whether a block starts again as a durable session after the helper was installed: it runs a normal shell for lack
/// of the helper, not by the user's choice (`block`: its `durable_mode`).
pub(crate) fn restart_durable_after_install(phase: &Phase, block: Option<bool>) -> bool {
    block.is_none()
        && matches!(phase, Phase::Plain(why) if !matches!(why, crate::durable::Why::Chosen))
}

/// The spec of a new block on connection `name` attached to durable session `id` (the tree of the connections
/// block), as the user the session runs as (`run_as` like the block that made it; with a
/// session the block attaches as it is, without switching or a password, `run_as_term::attach_only`).
pub(crate) fn attach_spec(
    name: String,
    id: String,
    run_as: Option<tangram_layout::RunAs>,
) -> BlockSpec {
    BlockSpec::ssh_terminal(name)
        .with_durable(Some(DurableRef { id }))
        .with_run_as(run_as)
}

/// Work for the frame (needs sizes).
pub(crate) enum DurableAction {
    /// Restart a block (switched durable ↔ normal, "Neue Shell").
    Restart(BlockId),
    /// A new block next to `from` ("Benutzer wechseln …" in an SSH terminal).
    OpenBeside { from: BlockId, spec: Box<BlockSpec> },
}

impl TangramApp {
    /// Each frame: the session IDs into the blocks' specs; when to repaint (countdown in the bar).
    pub(crate) fn poll_durable(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let mut wake: Option<Instant> = None;
        let mut ids: Vec<(BlockId, Option<String>)> = Vec::new();
        let mut warnings: Vec<(ConnectionKey, Text)> = Vec::new();
        // Back from sleep or a new network: blocks waiting for their next attempt try now.
        let event = crate::sysevents::SystemEvents::start(Arc::clone(&self.waker)).take();
        crate::durable::on_system_event(
            event,
            self.blocks.term_views().filter_map(|b| b.durable()),
        );
        // ... and the established SSH connections are checked at once: a connection that died silently meanwhile
        // ends within its check time (`HostParams::alive_check`), and its durable blocks reconnect.
        if event.is_some() {
            self.remote.probe_connected();
        }
        // The helper became usable (installed or updated after the question): waiting blocks of that connection
        // try at once instead of after their backoff.
        if let Some(h) = self.remote.helpers_if_running().cloned() {
            let mut keys: Vec<ConnectionKey> = Vec::new();
            for b in self.blocks.term_views() {
                if let (Some(_), Some(k)) = (b.durable(), b.connection())
                    && !keys.contains(&k)
                {
                    keys.push(k);
                }
            }
            let seen = &mut self.remote.durable_helper_usable;
            seen.retain(|k, _| keys.contains(k));
            for k in keys {
                let usable = matches!(
                    h.state(&k),
                    tangram_remote::HelperState::Idle | tangram_remote::HelperState::Ready { .. }
                );
                if helper_became_usable(seen.insert(k.clone(), usable), usable) {
                    for b in self.blocks.term_views() {
                        if let Some(d) = b.durable()
                            && b.connection().as_ref() == Some(&k)
                        {
                            d.network_changed();
                        }
                    }
                }
            }
        }
        for (id, b) in self.blocks.terms() {
            let Some(d) = b.durable() else { continue };
            ids.push((*id, d.id()));
            if let (Some(w), Some(k)) = (d.warning(), b.connection())
                && !self.remote.durable_warned.contains(&k)
            {
                warnings.push((k, w));
            }
            let next = match d.phase() {
                Phase::Disconnected { .. } => Some(now + Duration::from_secs(1)),
                _ if d.dropped_recently(now) => Some(now + Duration::from_millis(500)),
                _ => None,
            };
            if let Some(n) = next {
                wake = Some(wake.map_or(n, |w| w.min(n)));
            }
        }
        for (k, w) in warnings {
            if self.remote.durable_warned.insert(k) {
                self.notify(crate::app::NoticeSource::Connection, true, w);
            }
        }
        for (id, sid) in ids {
            if let Some(BlockSpec::Terminal {
                durable, resume, ..
            }) = self.session.spec_mut(id)
            {
                // A block that has its session no longer needs the one of its saved tab.
                if sid.is_some() && resume.is_some() {
                    *resume = None;
                }
                let want = sid.map(|id| DurableRef { id });
                if *durable != want {
                    *durable = want;
                }
            }
        }
        // Blocks that wait to take up a session that runs on.
        self.poll_resume();
        wake
    }

    /// A connection is up: close what was ended while it was offline.
    pub(crate) fn durable_connected(&mut self, key: &ConnectionKey, name: &str) {
        let dir = self.config.paths.state_dir.clone();
        let ids = self.remote.durable_close.take(&dir, name);
        if ids.is_empty() {
            return;
        }
        let Some(links) = self.remote.sessions_if_running().cloned() else {
            return;
        };
        let (key, name, later) = (
            key.clone(),
            name.to_owned(),
            self.remote.durable_close.clone(),
        );
        // Also once they are done: a list asked before may still have them.
        for id in &ids {
            self.remote.watch.ends(id.clone(), Instant::now());
        }
        // Not cut off when the last block closes meanwhile.
        let hold = self.hold_connection(&key);
        let _ = std::thread::Builder::new()
            .name("tangram-durable-close".into())
            .spawn(move || {
                let _hold = hold;
                let Ok(conn) = links.connection(&key, Duration::from_secs(30)) else {
                    return;
                };
                for id in ids {
                    let r = conn.request_timeout(
                        &Request::SessionClose { id: id.clone() },
                        Duration::from_secs(10),
                    );
                    // Gone already counts as done.
                    if r.is_ok() || matches!(&r, Err(tangram_proto::RemoteError::Session(_))) {
                        later.done(&name, &id);
                    }
                }
            });
    }

    /// Blocks among `blocks` whose durable session still runs on the target.
    pub(crate) fn live_durable(&self, blocks: &[BlockId]) -> Vec<BlockId> {
        blocks
            .iter()
            .copied()
            .filter(|b| {
                self.blocks
                    .term(b)
                    .and_then(|v| v.durable())
                    .is_some_and(|d| d.is_live())
            })
            .collect()
    }

    /// "Beenden": the sessions of `blocks` end on the target (now, or at the next connect).
    pub(crate) fn end_durable(&mut self, blocks: &[BlockId]) {
        let dir = self.config.paths.state_dir.clone();
        for b in blocks {
            let Some(v) = self.blocks.term(b) else {
                continue;
            };
            let Some(d) = v.durable() else { continue };
            let name = v.ssh.as_ref().map(|s| s.name.clone()).unwrap_or_default();
            let key = v.connection();
            if let Some(id) = d.id()
                && !matches!(d.phase(), Phase::Attached)
            {
                self.remote.durable_close.add(&dir, &name, id);
            }
            if let Some(id) = d.id() {
                self.remote.watch.ends(id, Instant::now());
            }
            d.close_session();
            // The worker closes the session over the connection: it stays until then, also when this was the
            // connection's last block.
            if let Some(key) = key {
                self.remote
                    .auto
                    .keep_while(key, Instant::now(), move || d.closing());
            }
        }
    }

    /// Whether block `id` shows the chip "dauerhaft".
    pub(crate) fn durable_chip(&self, id: BlockId) -> bool {
        self.blocks
            .term(&id)
            .and_then(|b| b.durable())
            .is_some_and(|d| d.id().is_some() && !matches!(d.phase(), Phase::Plain(_)))
    }

    /// The helper was installed after the user's answer: the connection gets "durable" (all later blocks), and its
    /// blocks that run a normal shell only because there was no helper start again as durable sessions.
    pub(crate) fn enable_durable_after_install(&mut self, key: &ConnectionKey) {
        let name = self.helper_name(key);
        for v in self.blocks.conn_views_mut() {
            v.info = None;
        }
        if let Err(e) = tangram_config::set_ssh_durable(&self.config.paths, &name, Some(true)) {
            self.notify(
                crate::app::NoticeSource::Connection,
                true,
                t::durable::ask_not_saved(e.text(), Text::data(name.as_str())),
            );
        }
        let blocks: Vec<BlockId> = self
            .blocks
            .terms()
            .filter(|(id, b)| {
                b.connection().as_ref() == Some(key)
                    && b.durable().is_some_and(|d| {
                        let mode = match self.session.spec(**id) {
                            Some(BlockSpec::Terminal { durable_mode, .. }) => *durable_mode,
                            _ => Some(false),
                        };
                        restart_durable_after_install(&d.phase(), mode)
                    })
            })
            .map(|(id, _)| *id)
            .collect();
        for id in blocks {
            if let Some(BlockSpec::Terminal {
                durable,
                durable_mode,
                ..
            }) = self.session.spec_mut(id)
            {
                *durable = None;
                *durable_mode = Some(true);
            }
            self.durable_restart.push(id);
        }
    }

    /// Block menu rows of an SSH block.
    pub(crate) fn durable_menu_rows(&self, id: BlockId) -> Vec<crate::menu::MenuRow> {
        use crate::menu::{MenuCmd, MenuRow};
        let row = |label: Text, icon, cmd| MenuRow {
            label: Some(label),
            icon,
            shortcut: String::new(),
            cmd: Some(cmd),
        };
        let on = crate::durable::durable_on(
            self.blocks
                .term(&id)
                .and_then(|b| b.durable())
                .map(|d| d.phase())
                .as_ref(),
        );
        vec![
            MenuRow::sep(),
            if on {
                row(
                    t::durable::menu_turn_off(),
                    "toggle-on",
                    MenuCmd::DurableToggle(id),
                )
            } else {
                row(
                    t::durable::menu_turn_on(),
                    "toggle-off",
                    MenuCmd::DurableToggle(id),
                )
            },
        ]
    }

    /// "Dauerhafte Sitzung ein/aus": asks if a shell runs, else switches at once.
    pub(crate) fn request_durable_toggle(&mut self, id: BlockId) {
        let on = crate::durable::durable_on(
            self.blocks
                .term(&id)
                .and_then(|b| b.durable())
                .map(|d| d.phase())
                .as_ref(),
        );
        self.win.durable_toggle = Some(ToggleAsk {
            block: id,
            to: !on,
            seen: false,
        });
    }

    fn apply_toggle(&mut self, a: &ToggleAsk) {
        if !a.to {
            // Off: the running durable session ends (the new normal shell replaces it).
            self.end_durable(&[a.block]);
        }
        if let Some(BlockSpec::Terminal {
            durable,
            durable_mode,
            ..
        }) = self.session.spec_mut(a.block)
        {
            *durable = None;
            *durable_mode = Some(a.to);
        }
        self.win
            .durable_pending
            .push(DurableAction::Restart(a.block));
    }

    /// Opens what the dialogs asked for (needs the sizes of this frame).
    pub(crate) fn apply_durable_actions(
        &mut self,
        m: &crate::render::Metrics,
        ppp: f32,
        area: Rect,
    ) {
        // From outside the frame: the blocks of this window.
        let wid = self.win.id;
        let (mine, other): (Vec<BlockId>, Vec<BlockId>) = std::mem::take(&mut self.durable_restart)
            .into_iter()
            .partition(|b| self.session.locate_block(*b).map(|(w, _)| w) == Some(wid));
        self.durable_restart = other;
        self.win
            .durable_pending
            .extend(mine.into_iter().map(DurableAction::Restart));
        for a in std::mem::take(&mut self.win.durable_pending) {
            match a {
                DurableAction::Restart(b) => {
                    // A new view from the (changed) spec: the old terminal is dropped (detached or closed).
                    let size = self.size_of_block(b, area, m, ppp);
                    self.spawn_block(b, size);
                }
                DurableAction::OpenBeside { from, spec } => {
                    if let Some(tab) = self.tab_mut() {
                        let _ = tab.focus(from);
                    }
                    self.open_terminal_beside(from, *spec, area, m, ppp);
                }
            }
        }
    }

    /// The modal dialogs of this window (list of sessions, toggle question).
    pub(crate) fn durable_dialogs(&mut self, ctx: &egui::Context) {
        self.toggle_dialog(ctx);
    }

    fn toggle_dialog(&mut self, ctx: &egui::Context) {
        let Some(a) = &mut self.win.durable_toggle else {
            return;
        };
        let seen = std::mem::replace(&mut a.seen, true);
        let to = a.to;
        let (enter, esc) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Escape),
            )
        });
        let text = if to {
            t::durable::toggle_on_question()
        } else {
            t::durable::toggle_off_question()
        };
        let mut answer: Option<bool> = None;
        let modal =
            egui::Modal::new(Id::unique(("durable-toggle", self.win.id.0))).show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.add_space(4.0);
                ui.add(tangram_i18n_egui::label_styled(&text, |r| r.size(14.0)));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let label = if to {
                        t::durable::toggle_on_button()
                    } else {
                        t::durable::toggle_off_button()
                    };
                    if ui
                        .add(tangram_i18n_egui::button_styled(&label, |r| r.size(14.0)))
                        .clicked()
                    {
                        answer = Some(true);
                    }
                    if ui
                        .add(tangram_i18n_egui::button_styled(
                            t::durable::toggle_cancel(),
                            |r| r.size(14.0),
                        ))
                        .clicked()
                    {
                        answer = Some(false);
                    }
                    ui.add(tangram_i18n_egui::label_styled(
                        t::durable::toggle_esc(),
                        |r| r.size(12.0).color(crate::view::ui::DIM),
                    ));
                });
            });
        if seen && esc || modal.backdrop_response.clicked() {
            answer = answer.or(Some(false));
        }
        // Enter confirms (it used to go to the shell behind the dialog); not the Enter that chose the
        // menu row.
        if seen && enter {
            answer = answer.or(Some(true));
        }
        match answer {
            Some(true) => {
                if let Some(a) = self.win.durable_toggle.take() {
                    self.apply_toggle(&a);
                }
            }
            Some(false) => self.win.durable_toggle = None,
            None => {}
        }
        if answer.is_some() {
            ctx.request_repaint();
        }
    }

    /// Bars over durable blocks that are not attached (and the hint after dropped input).
    pub(crate) fn paint_durable_bars(
        &mut self,
        ui: &egui::Ui,
        geoms: &[BlockGeom],
        overlays: &mut Vec<Rect>,
    ) {
        let now = Instant::now();
        let mut actions: Vec<(BlockId, Phase)> = Vec::new();
        for g in geoms {
            let Some(d) = self.blocks.term(&g.id).and_then(|b| b.durable()) else {
                continue;
            };
            let phase = d.phase();
            let dropped = d.dropped_recently(now);
            let Some(mut text) = bar_text(&phase, now) else {
                continue;
            };
            if dropped {
                text = crate::closing::join_lines([text, t::durable::bar_dropped()]);
            }
            let button = match phase {
                Phase::Disconnected { .. } => Some(t::durable::bar_connect_now()),
                Phase::Lost => Some(t::durable::bar_new_shell()),
                // Waiting for the helper; the way out is a normal shell (as "turn off").
                Phase::Waiting(_) => Some(t::durable::bar_normal_shell()),
                _ => None,
            };
            if let Some(clicked) = paint_bar(ui, g, &text, button.as_ref(), overlays)
                && clicked
            {
                actions.push((g.id, phase));
            }
        }
        for (id, phase) in actions {
            match phase {
                Phase::Lost => self.win.durable_pending.push(DurableAction::Restart(id)),
                Phase::Waiting(_) => self.apply_toggle(&ToggleAsk {
                    block: id,
                    to: false,
                    seen: true,
                }),
                _ => {
                    if let Some(d) = self.blocks.term(&id).and_then(|b| b.durable()) {
                        d.retry_now(true);
                    }
                }
            }
            ui.ctx().request_repaint();
        }
    }
}

/// One bar at the top of the block body; `Some(true)` when its button was clicked.
fn paint_bar(
    ui: &egui::Ui,
    g: &BlockGeom,
    text: &Text,
    button: Option<&Text>,
    overlays: &mut Vec<Rect>,
) -> Option<bool> {
    let body = g.body;
    if body.width() < 120.0 || body.height() < 50.0 {
        return None;
    }
    let p = ui.painter_at(body);
    let inner_w = (body.width() - 16.0 - 20.0).max(40.0);
    let galley = p.layout_t(text, ui::font(13.0), ui::TEXT.c(), inner_w);
    let bh = if button.is_some() { 26.0 + 8.0 } else { 0.0 };
    let h = (10.0 + galley.size().y + 8.0 + bh).min(body.height() - 8.0);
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
    let clip = p.with_clip_rect(r.intersect(body));
    let (x, y) = (r.min.x + 10.0, r.min.y + 10.0);
    let th = galley.size().y;
    clip.galley(pos2(x, y), galley, ui::TEXT.c());
    let label = button?;
    let w = ui::button_width(&p, label);
    let br = Rect::from_min_size(pos2(x, (y + th + 6.0).min(r.max.y - 32.0)), vec2(w, 26.0));
    Some(ui::button(
        ui,
        &clip,
        br,
        Id::unique(("durable-bar", g.id)),
        label,
        ButtonLook::PLAIN.focus(true),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_later_survives_a_restart() {
        let dir = tangram_testutil::TestDir::new("durable-close");
        let a = CloseLater::default();
        a.add(&dir, "web", "a".repeat(32));
        a.add(&dir, "web", "a".repeat(32));
        a.add(&dir, "db", "b".repeat(32));
        let b = CloseLater::default();
        assert_eq!(b.take(&dir, "web"), vec!["a".repeat(32)]);
        assert_eq!(b.take(&dir, "db"), vec!["b".repeat(32)]);
        b.done("web", &"a".repeat(32));
        b.done("db", &"b".repeat(32));
        assert!(
            !dir.join("durable-close.json").exists(),
            "empty list: no file"
        );
    }

    /// A file written by an earlier version (same name and format) is read; a broken one counts as empty and is
    /// replaced by the next change.
    #[test]
    fn close_later_reads_old_files_and_survives_broken_ones() {
        let dir = tangram_testutil::TestDir::new("durable-close");
        let path = dir.join("durable-close.json");
        std::fs::write(&path, r#"{"web":["s1","s2"],"db":["s3"]}"#).unwrap();
        let a = CloseLater::default();
        assert_eq!(a.take(&dir, "web"), vec!["s1", "s2"]);
        assert_eq!(a.take(&dir, "db"), vec!["s3"]);

        std::fs::write(&path, "{not json").unwrap();
        let b = CloseLater::default();
        assert!(b.take(&dir, "web").is_empty());
        b.add(&dir, "web", "s4".into());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), r#"{"web":["s4"]}"#);
    }

    /// Waiting blocks try at once when their helper was installed or updated.
    #[test]
    fn helper_usable_again_wakes_waiting_blocks() {
        assert!(helper_became_usable(Some(false), true));
        assert!(!helper_became_usable(None, true), "first sight");
        assert!(!helper_became_usable(Some(true), true));
        assert!(!helper_became_usable(Some(false), false));
        assert!(!helper_became_usable(Some(true), false));
    }

    /// After the helper was installed only blocks that ran a normal shell for lack of it start durable again.
    #[test]
    fn install_restarts_only_blocks_without_a_choice() {
        use crate::durable::Why;
        let plain = Phase::Plain(Why::NotInstalled);
        assert!(restart_durable_after_install(&plain, None));
        assert!(!restart_durable_after_install(&plain, Some(false)));
        assert!(!restart_durable_after_install(&plain, Some(true)));
        assert!(!restart_durable_after_install(
            &Phase::Plain(Why::Chosen),
            None
        ));
        assert!(!restart_durable_after_install(&Phase::Attached, None));
    }
}
