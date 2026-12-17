//! Downloads, uploads and copies in the directory block: the menu entries with the system's file dialogs,
//! the progress strip at the bottom of the block, the conflict question over it, dragging entries out of the list
//! and the highlight where dragged entries would land.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui::{self, Align2, Id, Pos2, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use tangram_fs::transfer::{Answer, Question, TransferSpec};
use tangram_fs::{FileSystem, LocalFs};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::PainterText;

use super::paint::ROW_H;
use super::{Banner, DirView, Mode};
use crate::dnd::{FileDrag, FileDrop};
use crate::filedlg::{self, Ask};
use crate::style;
use crate::transfers::{self, Verb};
use crate::view::Host;
use crate::view::KeyPress;
use crate::view::dir::format::{modified_cell, size_text};
use crate::view::ui::{self, font};
use crate::view::zscale::sc;

/// Height of one transfer in the progress strip.
pub(super) const STRIP_ROW_H: f32 = 40.0;
/// Transfers shown at most in the strip (more are counted).
const STRIP_MAX: usize = 3;

/// What a file dialog was opened for.
pub(super) enum DialogFor {
    /// Download `paths`; a single file was asked with "Speichern unter".
    Download { paths: Vec<String>, save_as: bool },
    /// Upload into `dir` (files or one folder).
    Upload { dir: String },
}

/// A file dialog that is open.
pub(super) struct OpenDialog {
    rx: Receiver<filedlg::Answer>,
    what: DialogFor,
}

/// Buttons of the conflict question, in order (`None`: cancel the transfer); labels: [`answer_label`].
const ANSWERS: [Option<Answer>; 4] = [
    Some(Answer::Replace),
    Some(Answer::Skip),
    Some(Answer::KeepBoth),
    None,
];

/// The key hints under the conflict question, read from the same table as [`DirView::key_question`]: Enter
/// answers with the button under the keyboard (`focus`), Esc cancels the transfer, Space ticks "für alle".
fn question_hints(focus: usize) -> Vec<crate::dialog_keys::KeyHint> {
    let cancel = ANSWERS.iter().position(Option::is_none).unwrap_or(0);
    vec![
        crate::dialog_keys::KeyHint::new(egui::Key::Enter, answer_label(focus)),
        crate::dialog_keys::KeyHint::new(egui::Key::Escape, answer_label(cancel)),
        crate::dialog_keys::KeyHint::new(egui::Key::Tab, t::dialog::hint_next()),
        crate::dialog_keys::KeyHint::new(egui::Key::Space, t::dir::q_all()),
    ]
}

fn answer_label(i: usize) -> Text {
    match i {
        0 => t::dir::answer_replace(),
        1 => t::dir::answer_skip(),
        2 => t::dir::answer_keep_both(),
        _ => t::dir::cancel(),
    }
}

impl DirView {
    /// "Herunterladen…": a single file asks "Speichern unter", otherwise for a target folder.
    pub(super) fn ask_download(&mut self, host: &mut Host) {
        let targets: Vec<_> = self.model.targets().into_iter().cloned().collect();
        if targets.is_empty() || self.local {
            return;
        }
        let paths: Vec<String> = targets.iter().map(|e| e.path.clone()).collect();
        let (ask, save_as) = match targets.as_slice() {
            [one] if !one.is_dir_like() => (
                Ask::SaveAs {
                    title: t::dir::dlg_download_to(),
                    name: one.name.clone(),
                },
                true,
            ),
            _ => (
                Ask::Folder {
                    title: t::dir::dlg_download_folder(),
                    ok: t::dir::dlg_download_here(),
                },
                false,
            ),
        };
        self.open_dialog(host, ask, DialogFor::Download { paths, save_as });
    }

    /// "Hochladen…" (`folder`: "Ordner hochladen…") into `dir`.
    pub(super) fn ask_upload(&mut self, host: &mut Host, dir: String, folder: bool) {
        if self.local {
            return;
        }
        let ask = if folder {
            Ask::Folder {
                title: t::dir::dlg_upload_folder(),
                ok: t::dir::dlg_upload_ok(),
            }
        } else {
            Ask::OpenFiles {
                title: t::dir::dlg_upload_files(),
            }
        };
        self.open_dialog(host, ask, DialogFor::Upload { dir });
    }

    fn open_dialog(&mut self, host: &mut Host, ask: Ask, what: DialogFor) {
        if self.dialog.is_some() {
            return; // one at a time per block
        }
        let waker = host.app.waker.clone();
        let rx = filedlg::show(ask, move || waker());
        self.dialog = Some(OpenDialog { rx, what });
    }

    /// Picks up the answer of an open file dialog and starts the transfer.
    pub(super) fn poll_dialog(&mut self, host: &mut Host) {
        let Some(d) = &self.dialog else {
            return;
        };
        let answer = match d.rx.try_recv() {
            Ok(a) => a,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Ok(Vec::new()),
        };
        let Some(d) = self.dialog.take() else {
            return;
        };
        let paths = match answer {
            Ok(p) if p.is_empty() => return, // cancelled
            Ok(p) => p,
            Err(e) => {
                self.banner = Some(Banner {
                    text: e.text(),
                    error: true,
                });
                return;
            }
        };
        let local: Arc<dyn FileSystem> = Arc::new(LocalFs::new());
        let remote = self.src.fs().fs().clone();
        let (verb, spec, into_block) = match d.what {
            DialogFor::Download {
                paths: items,
                save_as,
            } => {
                let Some(chosen) = paths.first() else {
                    return;
                };
                let (dir, rename) = if save_as {
                    let dir = chosen
                        .parent()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let name = chosen.file_name().map(|n| n.to_string_lossy().into_owned());
                    (dir, name)
                } else {
                    (chosen.to_string_lossy().into_owned(), None)
                };
                let spec = TransferSpec {
                    src: remote,
                    items,
                    dst: local,
                    dst_dir: dir,
                    rename,
                    // Windows' "Speichern unter" asked before replacing.
                    replace_without_asking: save_as,
                    same_fs: false,
                };
                (Verb::Download, spec, false)
            }
            DialogFor::Upload { dir } => {
                let into = dir == self.model.path();
                let spec = TransferSpec {
                    src: local,
                    items: paths
                        .iter()
                        .map(|p| p.to_string_lossy().into_owned())
                        .collect(),
                    dst: remote,
                    dst_dir: dir,
                    rename: None,
                    replace_without_asking: false,
                    same_fs: false,
                };
                (Verb::Upload, spec, into)
            }
        };
        let waker = host.app.waker.clone();
        if let Err(e) = host.app.transfers.start(
            host.block,
            None,
            verb,
            spec,
            into_block,
            self.src.connection_key().into_iter().collect(),
            Arc::new(move || waker()),
        ) {
            self.banner = Some(Banner {
                text: e,
                error: true,
            });
        }
    }

    /// Results of finished transfers of this block: banner, reload, select what was created.
    pub(super) fn take_transfer_results(&mut self, host: &mut Host) {
        for o in host.app.transfers.take_done(host.block) {
            self.banner = Some(Banner {
                text: o.text,
                error: o.error,
            });
            if let Some((dir, names)) = o.reload
                && dir == self.model.path()
            {
                if let Some(first) = names.first() {
                    self.model.select_after_load(first);
                }
                self.reload();
            }
        }
    }

    /// Whether a conflict question of this block is open.
    pub(super) fn question_open(host: &mut Host) -> bool {
        let block = host.block;
        host.app
            .transfers
            .of_block(block)
            .any(|j| j.snapshot().question.is_some())
    }

    /// Keys while the conflict question is open: arrows/Tab move, Space ticks "für alle", Enter answers, Esc
    /// cancels the transfer.
    pub(super) fn key_question(host: &mut Host, k: &KeyPress) -> bool {
        let block = host.block;
        let Some(job) = host
            .app
            .transfers
            .of_block(block)
            .find(|j| j.snapshot().question.is_some())
        else {
            return false;
        };
        match k.key {
            egui::Key::ArrowRight | egui::Key::Tab if !k.mods.shift => {
                job.focus = (job.focus + 1) % ANSWERS.len();
            }
            egui::Key::ArrowLeft | egui::Key::Tab => {
                job.focus = (job.focus + ANSWERS.len() - 1) % ANSWERS.len();
            }
            egui::Key::Space => job.all = !job.all,
            egui::Key::Enter => match ANSWERS[job.focus.min(ANSWERS.len() - 1)] {
                Some(a) => job.answer(a),
                None => job.cancel(),
            },
            egui::Key::Escape => job.cancel(),
            _ => {}
        }
        true
    }

    /// The entries to drag (the row `i` alone if it is not selected): all paths, and those of
    /// them that are files (no folders, no links to folders; they can open as tabs).
    pub(super) fn drag_entries(&mut self, i: usize) -> (Vec<String>, Vec<String>) {
        let name = self.model.row(i).map(|r| r.entry.name.clone());
        if let Some(n) = &name
            && !self.model.is_selected(n)
        {
            self.model.select_only(n);
        }
        let targets = self.model.targets();
        let files = targets
            .iter()
            .filter(|e| !e.is_dir_like())
            .map(|e| e.path.clone())
            .collect();
        (targets.into_iter().map(|e| e.path.clone()).collect(), files)
    }

    /// Start dragging the entries of row `i` at `pos`.
    pub(super) fn start_drag(&mut self, host: &mut Host, i: usize, pos: Pos2) {
        let (paths, files) = self.drag_entries(i);
        host.app.start_file_drag(
            host.block,
            FileDrag {
                src: self.src.clone(),
                paths,
                files,
            },
            pos,
        );
    }

    /// Where dropped entries go at `pos` (last frame's layout): the folder row under it, else the shown folder.
    pub(super) fn drop_target(&self, pos: Pos2) -> Option<FileDrop> {
        if !self.body_rect.contains(pos) || !matches!(self.mode, Mode::List) || self.error.is_some()
        {
            return None;
        }
        let dir = self
            .row_at(pos)
            .and_then(|i| self.model.row(i))
            .filter(|r| r.entry.is_dir_like())
            .map(|r| r.entry.path.clone())
            .unwrap_or_else(|| self.model.path().to_owned());
        Some(FileDrop {
            dst: self.src.clone(),
            dir,
        })
    }

    /// Height of a list row at the zoom (global times block; valid outside painting, too).
    pub(super) fn row_h(&self) -> f32 {
        ROW_H * crate::view::zscale::combined(crate::view::zscale::global(), self.model.zoom)
    }

    /// The row under `pos` in the list.
    fn row_at(&self, pos: Pos2) -> Option<usize> {
        if !self.list_rect.contains(pos) {
            return None;
        }
        let i = ((pos.y - self.list_rect.min.y + self.scroll) / self.row_h()).floor();
        (i >= 0.0 && (i as usize) < self.model.len()).then_some(i as usize)
    }
}

/// Highlight where entries dragged over this block would land (another block's entries only).
pub(super) fn paint_drop_hint(v: &DirView, host: &Host, ui: &egui::Ui) {
    let Some(pos) = host.app.file_drag_pos() else {
        return;
    };
    let from = host.app.drag.as_ref().map(|d| d.kind);
    if from == Some(crate::dnd::DragKind::Files(host.block)) {
        return;
    }
    let Some(target) = v.drop_target(pos) else {
        return;
    };
    let p = ui.painter_at(v.body_rect);
    let stroke = Stroke::new(2.0, ui::ACCENT.c());
    let row = v
        .row_at(pos)
        .filter(|&i| v.model.row(i).is_some_and(|r| r.entry.is_dir_like()));
    let r = match row {
        Some(i) => Rect::from_min_size(
            pos2(
                v.list_rect.min.x + 4.0,
                v.list_rect.min.y + i as f32 * v.row_h() - v.scroll,
            ),
            vec2(v.list_rect.width() - sc(12.0), v.row_h()),
        )
        .intersect(v.list_rect),
        None => v.list_rect.shrink(sc(2.0)),
    };
    p.rect_filled(
        r,
        style::round(style::RADIUS_SM),
        crate::palette::Tok(crate::palette::AppColor::DropZone).c(),
    );
    p.rect_stroke(
        r,
        style::round(style::RADIUS_SM),
        stroke,
        StrokeKind::Inside,
    );
    let _ = target;
}

/// Height the progress strip of this block needs.
pub(super) fn strip_height(host: &mut Host) -> f32 {
    let block = host.block;
    let n = host.app.transfers.of_block(block).count().min(STRIP_MAX);
    n as f32 * sc(STRIP_ROW_H)
}

/// The progress strip: one row per transfer (name, counts, %, speed, bar, "Abbrechen").
pub(super) fn paint_strip(host: &mut Host, ui: &egui::Ui, p: &egui::Painter, r: Rect, modal: bool) {
    let block = host.block;
    let total = host.app.transfers.of_block(block).count();
    let mut y = r.min.y;
    for (k, job) in host
        .app
        .transfers
        .of_block(block)
        .take(STRIP_MAX)
        .enumerate()
    {
        let row = Rect::from_min_size(pos2(r.min.x, y), vec2(r.width(), sc(STRIP_ROW_H)));
        y += sc(STRIP_ROW_H);
        p.line_segment(
            [row.left_top(), row.right_top()],
            Stroke::new(1.0, ui::LINE),
        );
        let snap = job.snapshot();
        let btn_w = 84.0f32.min(row.width() * 0.35);
        let btn = Rect::from_min_size(
            pos2(row.max.x - btn_w - sc(8.0), row.min.y + sc(6.0)),
            vec2(btn_w, sc(24.0)),
        );
        let text_w = (btn.min.x - row.min.x - 18.0).max(20.0);
        let mut title = t::dir::strip_title(snap.current.as_str(), job.verb.noun());
        if job.cancelling() {
            title = t::dir::strip_cancelling(job.verb.noun());
        }
        if k + 1 == STRIP_MAX && total > STRIP_MAX {
            title = t::dir::strip_more(total - STRIP_MAX, title);
        }
        let tp = p.with_clip_rect(Rect::from_min_size(
            pos2(row.min.x + sc(10.0), row.min.y),
            vec2(text_w, row.height()),
        ));
        tp.text_t(
            pos2(row.min.x + sc(10.0), row.min.y + sc(11.0)),
            Align2::LEFT_CENTER,
            &title,
            font(12.5),
            ui::TEXT.c(),
        );
        tp.text_t(
            pos2(row.min.x + sc(10.0), row.min.y + sc(25.0)),
            Align2::LEFT_CENTER,
            transfers::progress_text(&snap),
            font(11.5),
            ui::DIM.c(),
        );
        let bar = Rect::from_min_size(
            pos2(row.min.x + sc(10.0), row.max.y - sc(6.0)),
            vec2(text_w, sc(3.0)),
        );
        p.rect_filled(bar, 1.5, ui::SCROLLBAR.c());
        let done = Rect::from_min_size(
            bar.min,
            vec2(bar.width() * transfers::fraction(&snap), bar.height()),
        );
        p.rect_filled(done, 1.5, ui::ACCENT.c());
        if ui::button(
            ui,
            p,
            btn,
            Id::unique(("dir-transfer-cancel", block, job.id)),
            &t::dir::cancel(),
            false,
            false,
            !modal && !job.cancelling(),
        ) {
            job.cancel();
        }
    }
}

/// Lines of the conflict question.
fn question_lines(q: &Question) -> Vec<(Text, egui::Color32)> {
    let what = |e: &tangram_fs::Entry| {
        if e.is_dir_like() {
            t::dir::q_folder(modified_cell(e.modified))
        } else {
            t::dir::q_file(modified_cell(e.modified), size_text(e.size))
        }
    };
    let mut v = vec![
        (t::dir::q_existing(what(&q.existing)), ui::TEXT.c()),
        (t::dir::q_new(what(&q.source)), ui::TEXT.c()),
    ];
    if q.source.is_dir_like() && q.existing.is_dir_like() {
        v.push((t::dir::q_merge_note(), ui::DIM.c()));
    }
    v
}

/// The conflict question over the block (fits small blocks: the buttons wrap).
pub(super) fn paint_question(host: &mut Host, ui: &egui::Ui, body: Rect) {
    let block = host.block;
    let Some(job) = host
        .app
        .transfers
        .of_block(block)
        .find(|j| j.snapshot().question.is_some())
    else {
        return;
    };
    let Some(q) = job.snapshot().question else {
        return;
    };
    let p = ui.painter_at(body);
    let _cover = ui.interact(
        body,
        Id::unique(("dir-transfer-cover", block)),
        Sense::CLICK,
    );
    p.rect_filled(
        body,
        style::round_bottom(style::RADIUS),
        crate::palette::Tok(crate::palette::AppColor::DimOverlay).c(),
    );
    // A narrow block (about 160 pt) gets small margins; the question never exceeds the block.
    let narrow = body.width() < 260.0;
    let (outer, pad) = if narrow { (6.0, 10.0) } else { (12.0, 16.0) };
    let w = (body.width() - 2.0 * outer).clamp(60.0, 460.0);
    let inner_w = w - 2.0 * pad;
    let title = t::dir::q_title(t::dir::quoted(q.name.as_str()));
    let title_g = p.layout_t(&title, font(14.5), ui::STRONG.c(), inner_w);
    let lines: Vec<_> = question_lines(&q)
        .into_iter()
        .map(|(text, c)| (p.layout_t(&text, font(13.0), c, inner_w), c))
        .collect();
    // Buttons in rows that fit; in a narrow block a 2 × 2 grid of equal buttons (small blocks).
    let mut widths: Vec<f32> = (0..ANSWERS.len())
        .map(|i| ui::button_width(&p, &answer_label(i)).max(72.0))
        .collect();
    let mut rows: Vec<Vec<usize>> = vec![Vec::new()];
    let mut used = 0.0;
    for (i, bw) in widths.iter().enumerate() {
        let need = if used > 0.0 { bw + 8.0 } else { *bw };
        if used > 0.0 && used + need > inner_w {
            rows.push(Vec::new());
            used = 0.0;
        }
        used += if used > 0.0 { bw + 8.0 } else { *bw };
        if let Some(r) = rows.last_mut() {
            r.push(i);
        }
    }
    // If the labels do not fit a 2 × 2 grid either, one button per row.
    let mut pitch = 36.0;
    if rows.len() > 2 {
        let half = (inner_w - 8.0) / 2.0;
        let widest = (0..ANSWERS.len())
            .map(|i| ui::button_width(&p, &answer_label(i)))
            .fold(0.0_f32, f32::max);
        if half >= widest {
            widths = vec![half; ANSWERS.len()];
            rows = vec![vec![0, 1], vec![2, 3]];
        } else {
            widths = vec![inner_w; ANSWERS.len()];
            rows = (0..ANSWERS.len()).map(|i| vec![i]).collect();
            pitch = 32.0;
        }
    }
    // The keys of the question follow the lines (and are the first to be cut in a short block).
    let mut lines = lines;
    if let Some(h) =
        crate::dialog_keys::layout(&p, &question_hints(job.focus), ui::DIM.c(), inner_w)
    {
        lines.push((h, ui::DIM.c()));
    }
    let all_g = p.layout_t(t::dir::q_all(), font(13.0), ui::TEXT.c(), inner_w - 22.0);
    let cb_h = (all_g.size().y + 10.0).max(30.0);
    let text_h: f32 = lines.iter().map(|(g, _)| g.size().y + 6.0).sum();
    let h = 16.0 + title_g.size().y + 10.0 + text_h + cb_h + rows.len() as f32 * pitch + 12.0;
    let rect = Rect::from_center_size(body.center(), vec2(w, h.min(body.height() - sc(8.0))));
    let shape = style::round(style::RADIUS);
    p.rect_filled(rect, shape, ui::PANEL.c());
    p.rect_stroke(
        rect,
        shape,
        Stroke::new(1.0, ui::PANEL_BORDER),
        StrokeKind::Inside,
    );
    let pp = p.with_clip_rect(rect);
    // Check box and buttons are anchored at the bottom; in a short block the text above is cut, never the buttons.
    let buttons_top = rect.max.y - 12.0 - rows.len() as f32 * pitch;
    let cb_top = buttons_top - cb_h;
    let tp = p.with_clip_rect(Rect::from_min_max(rect.min, pos2(rect.max.x, cb_top)));
    let mut y = rect.min.y + pad;
    let th = title_g.size().y;
    tp.galley(pos2(rect.min.x + pad, y), title_g, ui::STRONG.c());
    y += th + 10.0;
    for (g, c) in lines {
        let gh = g.size().y;
        tp.galley(pos2(rect.min.x + pad, y), g, c);
        y += gh + 6.0;
    }
    // "Für alle weiteren Konflikte" check box.
    let cb = Rect::from_min_size(
        pos2(rect.min.x + pad, cb_top + sc(4.0)),
        vec2(inner_w, cb_h - sc(8.0)),
    );
    let resp = ui.interact(cb, Id::unique(("dir-transfer-all", block)), Sense::CLICK);
    if resp.clicked() {
        job.all = !job.all;
    }
    let bx = Rect::from_min_size(pos2(cb.min.x, cb.min.y + sc(3.0)), vec2(sc(14.0), sc(14.0)));
    p.rect_stroke(
        bx,
        style::round(3.0),
        Stroke::new(1.0, ui::FIELD_FOCUS),
        StrokeKind::Inside,
    );
    if job.all {
        p.rect_filled(bx.shrink(sc(3.0)), style::round(sc(2.0)), ui::ACCENT.c());
    }
    pp.galley(
        pos2(bx.max.x + sc(8.0), cb.min.y + sc(1.0)),
        all_g,
        ui::TEXT.c(),
    );
    let mut y = buttons_top;
    let mut clicked = None;
    for row in &rows {
        let row_w: f32 =
            row.iter().map(|&i| widths[i]).sum::<f32>() + 8.0 * (row.len() as f32 - 1.0);
        let mut x = rect.max.x - pad - row_w;
        for &i in row {
            let r = Rect::from_min_size(pos2(x, y), vec2(widths[i], sc(28.0)));
            x += widths[i] + 8.0;
            if ui::button(
                ui,
                &pp,
                r,
                Id::unique(("dir-transfer-q", block, i)),
                &answer_label(i),
                false,
                job.focus == i,
                true,
            ) {
                clicked = Some(i);
            }
        }
        y += pitch;
    }
    if let Some(i) = clicked {
        match ANSWERS[i] {
            Some(a) => job.answer(a),
            None => job.cancel(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_i18n::Lang;

    #[test]
    fn the_conflict_question_hints_name_the_button_under_the_keyboard() {
        for focus in 0..ANSWERS.len() {
            let line = crate::dialog_keys::line(&question_hints(focus))
                .expect("hints")
                .resolve_in(Lang::En);
            let cancel = answer_label(ANSWERS.iter().position(Option::is_none).unwrap_or(0));
            let enter = answer_label(focus);
            assert_eq!(
                line,
                format!(
                    "Enter: {} · Esc: {} · Tab: next · Space: {}",
                    enter.resolve_in(Lang::En),
                    cancel.resolve_in(Lang::En),
                    t::dir::q_all().resolve_in(Lang::En)
                )
            );
        }
        // Esc cancels the transfer: the `None` answer is the last button, "Abbrechen".
        assert_eq!(ANSWERS.iter().position(Option::is_none), Some(3));
    }
}
