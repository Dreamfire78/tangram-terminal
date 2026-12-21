//! Drawing and effects of the selection of several connections in "Verwalten" (`connview/multi.rs`): the check
//! boxes of the rows, the frame of the keyboard position, the menu of a chosen row, the box "für alle
//! überschreiben" of the form, and writing or deleting all of them at once.

use crate::blockstate::ConnHost;
use eframe::egui::{self, Id, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use tangram_config::{BatchOutcome, ConfigIssue, Paths};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::ResponseText;
use tangram_secrets::SecretStore;

use super::import_ui::paint_box;
use super::manage_row_left;
use crate::app::TangramApp;
use crate::connview::{Btn, BtnAct, MRow, MultiForm, names_text};
use crate::style;
use crate::view::ui::ACCENT;
use crate::view::ui::HOVER;
use crate::view::zscale::sc;

/// Width of the column of the boxes "für alle überschreiben" in the form (points before scaling).
pub(super) const OVERRIDE_W: f32 = 28.0;
/// Width the check box of a row takes before the name (points before scaling).
const ROW_CHECK_W: f32 = 22.0;

/// The frame of the keyboard position while connections are chosen with Ctrl/Shift.
pub(super) fn paint_cursor_frame(p: &egui::Painter, r: Rect) {
    p.rect_stroke(
        r.shrink(1.0),
        style::round(style::RADIUS_SM),
        Stroke::new(1.5, ACCENT),
        StrokeKind::Inside,
    );
}

/// Where the check box of a row at `depth` is.
fn row_check_rect(r: Rect, depth: usize) -> Rect {
    Rect::from_min_size(
        pos2(manage_row_left(r, depth) - sc(4.0), r.min.y),
        vec2(sc(ROW_CHECK_W), r.height()),
    )
}

/// The click area of the check box of row `idx` (only rows of connections have one).
pub(super) fn check_hit(
    ui: &egui::Ui,
    rows: &[MRow],
    idx: usize,
    r: Rect,
    id: ConnHost,
) -> Option<egui::Response> {
    let MRow::Entry { depth, .. } = rows.get(idx)? else {
        return None;
    };
    let hit = ui.interact(
        row_check_rect(r, *depth).intersect(r),
        Id::unique(("conn-check", id, idx)),
        Sense::CLICK,
    );
    Some(hit.on_hover_t(t::connmulti::tip_check()))
}

/// Paints the check box of a row; returns how far the name moves to the right.
pub(super) fn paint_row_check(p: &egui::Painter, r: Rect, depth: usize, on: bool) -> f32 {
    let b = row_check_rect(r, depth);
    paint_box(p, pos2(b.min.x + sc(11.0), b.center().y), on, true);
    sc(ROW_CHECK_W)
}

/// The box "für alle überschreiben" left of a field of the form of several connections.
pub(super) fn paint_override(p: &egui::Painter, b: Rect, on: bool, hovered: bool) {
    if hovered {
        p.rect_filled(b, style::round(style::RADIUS_SM), HOVER.c());
    }
    paint_box(p, pos2(b.min.x + sc(10.0), b.center().y), on, true);
}

/// The context menu of a chosen row while several are chosen: what the buttons offer for the selection.
pub(super) fn multi_menu(resp: &egui::Response, buttons: &[Btn]) -> Option<BtnAct> {
    let mut chosen = None;
    crate::menu::context_menu(resp, |ui| {
        for b in buttons.iter().filter(|b| {
            matches!(
                b.act,
                BtnAct::EditMany | BtnAct::DeleteMany | BtnAct::CopyToFile | BtnAct::ClearSelection
            )
        }) {
            let item = ui.add_enabled(b.enabled, tangram_i18n_egui::button(b.label.clone()));
            if let Some(tip) = b.tip.clone().filter(|_| !b.enabled) {
                item.clone().on_disabled_hover_t(tip);
            }
            if item.clicked() {
                chosen = Some(b.act);
                ui.close();
            }
        }
    });
    chosen
}

/// The hint of the form of several connections: how the boxes work, and what is left out.
/// `applies`: the value of "Gilt für" (connections of files that may be changed).
pub(super) fn form_hint(m: &MultiForm, applies: &str) -> Text {
    let mut hint = if !m.files.is_empty() && applies == crate::connview::team_file::ALL_FILES {
        t::teamwrite::hint_multi_file(
            m.files.len(),
            crate::connview::names_quoted(&m.files),
            t::connmulti::head_override(),
        )
    } else {
        t::connmulti::hint(t::connmulti::head_override())
    };
    if m.mixed_files {
        hint = t::conn::lines(hint, t::teamwrite::hint_multi_mixed());
    }
    if m.mixed_kinds {
        hint = t::conn::lines(hint, t::connmulti::hint_kinds());
    }
    if !m.skipped.is_empty() {
        hint = t::conn::lines(hint, t::connmulti::hint_skipped(names_text(&m.skipped)));
    }
    hint
}

/// What deleting several connections did.
#[derive(Debug)]
pub(super) struct Deleted {
    pub outcome: BatchOutcome,
    /// RDP connections whose remembered password could not be removed, with the reason.
    pub password_left: Vec<(String, Text)>,
}

/// Deletes the connections of `plan`: `connections.toml` in one write, and only after it succeeded the
/// remembered passwords of the deleted RDP connections (`store`; `None`: there is no secret store).
pub(super) fn run_delete(
    paths: &Paths,
    plan: &crate::connview::DeleteMany,
    store: Option<&dyn SecretStore>,
) -> Result<Deleted, ConfigIssue> {
    let outcome = tangram_config::apply_batch(paths, &plan.ops())?;
    let mut password_left = Vec::new();
    if let Some(store) = store {
        for name in plan
            .rdp
            .iter()
            .filter(|n| !outcome.missing.iter().any(|m| m.eq_ignore_ascii_case(n)))
        {
            if let Err(e) = crate::rdpcred::forget_password(Some(store), name) {
                password_left.push((name.clone(), e));
            }
        }
    }
    Ok(Deleted {
        outcome,
        password_left,
    })
}

/// The message after saving or deleting: the parts joined by a blank.
fn join(parts: Vec<Text>) -> Text {
    parts
        .into_iter()
        .reduce(|a, b| t::conn::concat(a, t::conn::concat(Text::data(" "), b)))
        .unwrap_or_else(|| Text::data(String::new()))
}

impl TangramApp {
    /// Writes the changes of the form of several connections in one go; the form closes, the selection stays.
    pub(super) fn save_many(
        &mut self,
        block: Option<ConnHost>,
        ops: &[tangram_config::BatchOp],
        skipped: usize,
        ctx: &egui::Context,
    ) {
        let paths = self.config.paths.clone();
        match tangram_config::apply_batch(&paths, ops) {
            Ok(outcome) => {
                if let Some(v) = block.and_then(|b| self.blocks.conn_mut(b)) {
                    // The changed list may show the rows elsewhere: the keyboard position follows its connection.
                    if let Some(id) = v
                        .form
                        .take()
                        .and_then(|mut f| f.multi.take())
                        .and_then(|m| m.cursor)
                    {
                        v.select_pending = Some((id, 3));
                    }
                }
                let changed = ops.len() - outcome.missing.len().min(ops.len());
                let mut parts = vec![if changed == 0 {
                    t::connmulti::info_nothing_changed()
                } else {
                    t::connmulti::info_changed(changed)
                }];
                if skipped > 0 {
                    parts.push(t::connmulti::info_skipped(skipped));
                }
                if !outcome.missing.is_empty() {
                    parts.push(t::connmulti::info_missing(names_text(&outcome.missing)));
                }
                self.set_conn_info(block, join(parts), !outcome.missing.is_empty());
                if outcome.written {
                    self.reload_connections(ctx);
                }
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

    /// Deletes the chosen connections (after the question): one write, then the remembered RDP passwords.
    pub(super) fn delete_many(
        &mut self,
        block: Option<ConnHost>,
        plan: &crate::connview::DeleteMany,
        ctx: &egui::Context,
    ) {
        // Connections of files that may be changed go from their files (on threads of their own; the message
        // comes when they are written).
        if !plan.team_file.is_empty() {
            self.delete_team_entries(block, &plan.team_file, ctx);
            if !plan.any_own() {
                return;
            }
        }
        let paths = self.config.paths.clone();
        let store = self.remote.secrets.store();
        let result = run_delete(&paths, plan, store.as_deref());
        match result {
            Ok(done) => {
                for name in &plan.rdp {
                    self.rdp.one_shot_passwords.remove(name);
                }
                self.remote.secrets.invalidate();
                let missing = |n: &String| {
                    done.outcome
                        .missing
                        .iter()
                        .any(|m| m.eq_ignore_ascii_case(n))
                };
                let deleted = plan.deleted().iter().filter(|n| !missing(n)).count();
                let overrides = plan.overrides.iter().filter(|n| !missing(n)).count();
                let team = plan
                    .team_ssh
                    .iter()
                    .chain(&plan.team_rdp)
                    .filter(|n| !missing(n))
                    .count();
                // A password of an override that went is bound to nothing any more (a binding left behind
                // because the write failed harms nothing: it binds no secret).
                let unbind: Vec<(tangram_config::TeamKind, String)> = plan
                    .team_ssh
                    .iter()
                    .map(|n| (tangram_config::TeamKind::Ssh, n.clone()))
                    .chain(
                        plan.team_rdp
                            .iter()
                            .map(|n| (tangram_config::TeamKind::Rdp, n.clone())),
                    )
                    .collect();
                for (kind, id) in unbind {
                    let _ = tangram_config::bind_password(&paths, kind, &id, None);
                }
                let mut parts = Vec::new();
                if deleted > 0 {
                    parts.push(t::connmulti::info_deleted(deleted));
                }
                if overrides > 0 {
                    parts.push(t::connmulti::info_overrides_removed(overrides));
                }
                if team > 0 {
                    parts.push(t::connmulti::info_team_overrides_removed(team));
                }
                if !plan.skipped.is_empty() {
                    parts.push(t::connmulti::info_skipped(plan.skipped.len()));
                }
                if !done.outcome.missing.is_empty() {
                    parts.push(t::connmulti::info_missing(names_text(
                        &done.outcome.missing,
                    )));
                }
                if let Some((_, e)) = done.password_left.first() {
                    let names: Vec<String> =
                        done.password_left.iter().map(|(n, _)| n.clone()).collect();
                    parts.push(t::connmulti::info_password_left(
                        e.clone(),
                        names_text(&names),
                    ));
                }
                let error = !done.password_left.is_empty() || !done.outcome.missing.is_empty();
                self.set_conn_info(block, join(parts), error);
                if done.outcome.written {
                    self.reload_connections(ctx);
                }
            }
            Err(e) => self.set_conn_info(block, t::conn::err_not_saved(e.text()), true),
        }
    }
}

#[cfg(test)]
#[path = "multi_ui_tests.rs"]
mod tests;
