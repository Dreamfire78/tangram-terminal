//! The rows of the lists of the connections block: the open rows, the session rows, the rows of the
//! manage view (files, tags, connections), their menus, chips and tooltips.

use std::time::SystemTime;

use super::*;
use crate::sesslast::LastSessions;

/// Tone of the status chip of an open connection.
pub(super) fn link_tone(l: Link) -> Tone {
    match l {
        Link::Up => Tone::Ok,
        Link::Busy => Tone::Warn,
        Link::Down => Tone::Err,
    }
}

/// What of the right-hand columns of an "Open" row fits next to the status chip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum BlocksFit {
    Full,
    /// Shortened with an ellipsis to at most this width.
    Cut(f32),
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct OpenRowFit {
    duration: bool,
    blocks: BlocksFit,
}

/// `room`: width left for duration column and block count after the minimum chip and the title;
/// `dur_col`: the duration column with its gap; `blocks_w`: natural width of the block count. The
/// duration goes first when it is tight, then the block count is shortened, then dropped.
pub(super) fn open_row_fit(room: f32, dur_col: f32, gap: f32, blocks_w: f32) -> OpenRowFit {
    let blocks_col = blocks_w.max(60.0) + gap;
    let mut room = room;
    let duration = room >= dur_col + blocks_col;
    if duration {
        room -= dur_col;
    }
    let blocks = if blocks_col <= room {
        BlocksFit::Full
    } else if room - gap >= 30.0 {
        BlocksFit::Cut(room - gap)
    } else {
        BlocksFit::Hidden
    };
    OpenRowFit { duration, blocks }
}

/// Returns `true` if the row shows a running duration. Layout from the right: duration, block
/// count, status chip (never clipped); title and detail share the rest and are clipped.
/// The second value tells that the status text was shortened (the row gets a tooltip).
pub(super) fn paint_open_row(
    p: &egui::Painter,
    r: Rect,
    row: &OpenRow,
    now: Instant,
    folded: bool,
    sel: bool,
    last: Option<&LastSessions>,
) -> (bool, bool, Option<Rect>) {
    let cy = r.center().y;
    // On the tinted selected row the secondary colours are lightened so that it stays readable.
    let dim_text = if sel { DIM_SELECTED.c() } else { DIM.c() };
    let muted = if sel { DIM_SELECTED.c() } else { MUTED.c() };
    if !row.children.is_empty() {
        // The tree of sessions below: a triangle that points right when folded, down when unfolded.
        let c = pos2(r.min.x + sc(FOLD_W) / 2.0, cy);
        let pts = if folded {
            vec![
                c + vec2(-sc(2.5), -sc(4.0)),
                c + vec2(-sc(2.5), sc(4.0)),
                c + vec2(sc(3.0), 0.0),
            ]
        } else {
            vec![
                c + vec2(-sc(4.0), -sc(2.5)),
                c + vec2(sc(4.0), -sc(2.5)),
                c + vec2(0.0, sc(3.0)),
            ]
        };
        p.add(egui::Shape::convex_polygon(pts, dim_text, Stroke::NONE));
    }
    p.circle_filled(
        pos2(r.min.x + sc(FOLD_W) + sc(8.0), cy),
        sc(4.5),
        link_color(row.link),
    );
    let right_edge = r.max.x - sc(10.0);
    let gap = sc(10.0);
    let left_min = r.min.x + sc(FOLD_W) + sc(22.0);
    let mut right = right_edge;
    let mut ticking = false;
    let mut cut = false;
    // Width the right-hand parts may take together; the title keeps a minimum. Nothing may
    // cover the title or the dot: when it is tight the running time goes first, then the
    // block count is shortened (or dropped), the status chip is shortened last.
    let budget = (right_edge - left_min - sc(90.0)).max(0.0);
    let chip_pad = style::chip_width(p, &Text::data(String::new()));
    let chip_floor = chip_pad + sc(34.0);
    let blocks_full = blocks_text(row).resolve();
    let blocks_w = text_width(p, &blocks_full, 12.5);
    let since_text = row
        .since
        .map(|since| format_duration(now.saturating_duration_since(since)));
    let dur_col = since_text
        .as_ref()
        .map_or(sc(80.0), |d| text_width(p, d, 12.5).max(70.0) + gap);
    let fit = open_row_fit(budget - chip_floor - gap, dur_col, gap, blocks_w);
    if fit.duration {
        if let Some(d) = &since_text {
            let g = p.layout_no_wrap_data(d, font(12.5), dim_text);
            // Fixed width column so that the other columns do not jump while the time counts.
            p.galley(pos2(right - g.size().x, cy - g.size().y / 2.0), g, dim_text);
            ticking = true;
        }
        right -= dur_col;
    } else {
        cut |= since_text.is_some();
    }
    let blocks_shown = match fit.blocks {
        BlocksFit::Full => blocks_full.clone(),
        BlocksFit::Cut(w) => {
            cut = true;
            fit_text(p, &blocks_full, 12.5, w)
        }
        BlocksFit::Hidden => {
            cut = true;
            String::new()
        }
    };
    if !blocks_shown.is_empty() {
        let bg = p.layout_no_wrap_data(&blocks_shown, font(12.5), dim_text);
        let col_w = bg.size().x.max(if fit.blocks == BlocksFit::Full {
            60.0
        } else {
            0.0
        });
        p.galley(
            pos2(right - bg.size().x, cy - bg.size().y / 2.0),
            bg,
            dim_text,
        );
        right -= col_w + gap;
    }
    // The status chip takes what is left after a minimum for the title.
    let chip_max = (right - left_min - sc(90.0)).max(chip_floor) - chip_pad;
    let full_status = row.status.resolve();
    let status = fit_text(p, &full_status, style::CHIP_FONT, chip_max);
    cut |= status != full_status;
    let chip = style::paint_chip_right(p, right, cy, &Text::data(status), link_tone(row.link));
    let text_right = chip.min.x - sc(10.0);
    let clip = Rect::from_min_max(
        pos2(r.min.x + sc(FOLD_W) + sc(12.0), r.min.y),
        pos2(text_right, r.max.y),
    );
    let tp = p.with_clip_rect(clip.intersect(r));
    let title = tp.layout_no_wrap_data(&row.title, font(14.0), TEXT.c());
    let tx = left_min;
    let tw = title.size().x;
    tp.galley(pos2(tx, cy - title.size().y / 2.0), title, TEXT.c());
    // What was last seen there goes left of the status chip.
    let last_at = last.and_then(|l| {
        let detail = Text::data(row.detail.clone());
        let room = last_room(p, &detail, 12.0, text_right - (tx + tw + sc(8.0)), l);
        paint_last(p, (text_right, room, cy), l, dim_text)
    });
    let detail_right = last_at.map_or(text_right, |r| r.min.x - sc(10.0));
    let tp =
        p.with_clip_rect(Rect::from_min_max(clip.min, pos2(detail_right, clip.max.y)).intersect(r));
    tp.text_t(
        pos2(tx + tw + sc(8.0), cy),
        Align2::LEFT_CENTER,
        Text::data(row.detail.clone()),
        font(12.0),
        muted,
    );
    (ticking, cut, last_at)
}

/// Width of the fold triangle's column in the "Offen" rows.
pub(super) const FOLD_W: f32 = 20.0;

/// The SSH part of the context menu of a connection: "Dauerhafte Sitzungen anzeigen", "Alle dauerhaften Sitzungen
/// beenden …", "Helfer entfernen …" (`sessmanage.rs`).
pub(super) struct SshMenu<'a> {
    name: &'a str,
    key: Option<&'a ConnectionKey>,
    /// `Some(false)` when the helper is known not to be there (then it cannot be removed).
    installed: Option<bool>,
    /// The connection is not up and sessions were last seen on it: "show" says that it connects first.
    seen: bool,
}

/// The context menu of a connection (a row of "Offen" or an entry of "Verwalten"): first the commands that act
/// on the row (`acts`: the same as the buttons), below the SSH commands. Returns the chosen command of `acts`;
/// the SSH commands go to `out` themselves.
pub(super) fn row_menu(
    resp: &egui::Response,
    acts: &[(BtnAct, bool)],
    ssh: Option<SshMenu>,
    out: &mut Painted,
) -> Option<BtnAct> {
    let mut chosen = None;
    crate::menu::context_menu(resp, |ui| {
        for &(act, enabled) in acts {
            if let Some(label) = act.menu_label()
                && ui
                    .add_enabled(enabled, tangram_i18n_egui::button(label))
                    .clicked()
            {
                chosen = Some(act);
                ui.close();
            }
        }
        let Some(ssh) = ssh else {
            return;
        };
        if !acts.is_empty() {
            ui.separator();
        }
        let survey = |purpose| ConnCmd::Survey {
            name: ssh.name.to_owned(),
            key: ssh.key.cloned(),
            purpose,
        };
        let show = if ssh.seen {
            t::sesswatch::connect_show()
        } else {
            t::conn::menu_show_sessions()
        };
        if ui.button_t(show).clicked() {
            out.cmds.push(survey(Purpose::Show));
            ui.close();
        }
        if ui.button_t(t::conn::menu_end_all_sessions()).clicked() {
            out.cmds.push(survey(Purpose::EndAll));
            ui.close();
        }
        // Not known while the connection is down: the program connects first.
        let can_remove = ssh.installed != Some(false);
        let b = ui.add_enabled(
            can_remove,
            tangram_i18n_egui::button(t::conn::menu_remove_helper()),
        );
        if !can_remove {
            b.clone().on_disabled_hover_t(t::conn::tip_no_helper());
        }
        if b.clicked() {
            out.cmds.push(survey(Purpose::Remove));
            ui.close();
        }
    });
    chosen
}

/// The context menu of a row of "Offen": open, reconnect, disconnect, and for an SSH connection its sessions and
/// helper.
pub(super) fn connection_menu(
    resp: &egui::Response,
    row: &OpenRow,
    seen: bool,
    out: &mut Painted,
) -> Option<BtnAct> {
    let can_end = row.live && matches!(row.target, Target::Ssh { .. } | Target::Rdp(_));
    let acts = [
        (BtnAct::OpenBlock, true),
        (BtnAct::Reconnect, true),
        (BtnAct::Disconnect, can_end),
    ];
    let ssh = match &row.target {
        Target::Ssh { name, key } => Some(SshMenu {
            name,
            key: key.as_ref(),
            installed: row.helper,
            seen,
        }),
        _ => None,
    };
    row_menu(resp, &acts, ssh, out)
}

/// The context menu of an entry of "Verwalten".
pub(super) fn manage_menu(
    resp: &egui::Response,
    item: &ManageItem,
    connections: &tangram_config::Connections,
    seen: bool,
    out: &mut Painted,
) -> Option<BtnAct> {
    let acts: Vec<(BtnAct, bool)> = item
        .menu_acts_in(connections)
        .into_iter()
        .map(|a| (a, true))
        .collect();
    let ssh = match item.target() {
        Some(Target::Ssh { name, key }) => Some((name, key)),
        _ => None,
    };
    row_menu(
        resp,
        &acts,
        ssh.as_ref().map(|(name, key)| SshMenu {
            name,
            key: key.as_ref(),
            installed: None,
            seen,
        }),
        out,
    )
}

/// Which parts at the right of a session row are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RowParts {
    run_as: bool,
    open: bool,
    since: bool,
}

/// The title of a session row keeps at least this much room (or its own width if that is less).
pub(super) const SESSION_TITLE_MIN_W: f32 = 140.0;

/// Which of the parts next to the title of a session row fit in `avail` (width between the title's
/// left edge and the right edge). The title has priority: while it would get less than
/// `SESSION_TITLE_MIN_W` (or its whole width), the parts are dropped: first "als root", then
/// "offen", last the duration. Widths include the gap to the next part; `None`: not present.
pub(super) fn session_row_parts(
    avail: f32,
    title_w: f32,
    since_w: f32,
    open_w: Option<f32>,
    run_as_w: Option<f32>,
) -> RowParts {
    let need = title_w.min(sc(SESSION_TITLE_MIN_W));
    let mut parts = RowParts {
        run_as: run_as_w.is_some(),
        open: open_w.is_some(),
        since: true,
    };
    let used = |p: &RowParts| {
        (if p.run_as {
            run_as_w.unwrap_or(0.0)
        } else {
            0.0
        }) + (if p.open { open_w.unwrap_or(0.0) } else { 0.0 })
            + (if p.since { since_w } else { 0.0 })
    };
    if avail - used(&parts) >= need {
        return parts;
    }
    parts.run_as = false;
    if avail - used(&parts) >= need {
        return parts;
    }
    parts.open = false;
    if avail - used(&parts) >= need {
        return parts;
    }
    parts.since = false;
    parts
}

/// A durable session below its connection: a branch mark, the title, "offen" when a block shows it, how long it
/// runs. In a narrow block the title keeps its room and the parts at the right are left out;
/// returns the text for the tooltip then.
pub(super) fn paint_session_row(
    p: &egui::Painter,
    r: Rect,
    s: &crate::connview::SessionRow,
    sel: bool,
) -> Option<Text> {
    // On the tinted selected row the secondary colours are lightened so that it stays readable.
    let dim_text = if sel { DIM_SELECTED.c() } else { DIM.c() };
    let muted = if sel { DIM_SELECTED.c() } else { MUTED.c() };
    let cy = r.center().y;
    let x0 = r.min.x + sc(FOLD_W) + sc(8.0);
    let line = Stroke::new(1.0, LINE);
    p.line_segment([pos2(x0, r.min.y), pos2(x0, cy)], line);
    p.line_segment([pos2(x0, cy), pos2(x0 + sc(9.0), cy)], line);
    let title_x = x0 + sc(14.0);
    let g = p.layout_no_wrap_t(s.since.clone(), font(12.5), dim_text);
    let since_w = g.size().x.max(70.0) + sc(10.0);
    let open_w = s
        .open
        .then(|| style::chip_width(p, &t::conn::chip_open()) + sc(8.0));
    let run_as = crate::run_as_ui::chip_for(s.user());
    let run_as_w = run_as
        .as_ref()
        .map(|(text, _)| style::chip_width(p, text) + sc(8.0));
    let right_edge = r.max.x - sc(10.0);
    let title = s.text();
    let title_w = p
        .layout_no_wrap_t(title.clone(), font(13.5), TEXT.c())
        .size()
        .x;
    let parts = session_row_parts(right_edge - title_x, title_w, since_w, open_w, run_as_w);
    let mut right = right_edge;
    if parts.since {
        p.galley(
            pos2(right - g.size().x, cy - g.size().y / 2.0),
            g.clone(),
            dim_text,
        );
        right -= since_w;
    }
    if parts.open {
        let chip = style::paint_chip_right(p, right, cy, &t::conn::chip_open(), Tone::Info);
        right = chip.min.x - sc(8.0);
    }
    // The user it runs as, like the chip on the block ("als root").
    if parts.run_as
        && let Some((text, tone)) = &run_as
    {
        let chip = style::paint_chip_right(p, right, cy, text, *tone);
        right = chip.min.x - sc(8.0);
    }
    let clip = Rect::from_min_max(pos2(title_x, r.min.y), pos2(right.max(title_x), r.max.y));
    let color = if s.ended { muted } else { TEXT.c() };
    p.with_clip_rect(clip.intersect(r)).text_t(
        pos2(title_x, cy),
        Align2::LEFT_CENTER,
        title.clone(),
        font(13.5),
        color,
    );
    // What is not drawn (or cut) is named in the tooltip.
    (title_x + title_w > right
        || (s.open && !parts.open)
        || (run_as.is_some() && !parts.run_as)
        || !parts.since)
        .then(|| {
            let mut tip = title.clone();
            if let Some((c, _)) = &run_as {
                tip = t::conn::lines(tip, c.clone());
            }
            if s.open {
                tip = t::conn::lines(tip, t::conn::chip_open());
            }
            t::conn::lines(tip, s.since.clone())
        })
}

/// How far the rows below a tag section move to the right.
pub(super) const GROUP_INDENT: f32 = 16.0;

/// A tag section row: the fold triangle, the name of the tag and the number of connections in it (`counts`: in
/// it, and how many of them are chosen while it is folded).
pub(super) fn paint_tag_row(
    p: &egui::Painter,
    r: Rect,
    name: &str,
    (count, picked): (usize, usize),
    folded: bool,
    sel: bool,
) {
    let muted = if sel { DIM_SELECTED.c() } else { MUTED.c() };
    let cy = r.center().y;
    let x0 = r.min.x;
    paint_fold_triangle(p, r, folded, sel);
    let title = p.layout_no_wrap_data(name, font(14.0), TEXT.c());
    let tx = x0 + sc(FOLD_W) + sc(10.0);
    let tw = title.size().x;
    p.galley(pos2(tx, cy - title.size().y / 2.0), title, TEXT.c());
    let n = p.text_t(
        pos2(tx + tw + sc(8.0), cy),
        Align2::LEFT_CENTER,
        Text::data(count.to_string()),
        font(12.0),
        muted,
    );
    if picked > 0 {
        // The chosen connections stay chosen while the section is folded: say how many.
        style::paint_chip(
            p,
            n.max.x + sc(8.0),
            cy,
            &t::connmulti::tag_selected(picked),
            Tone::Info,
        );
    }
}

/// The fold triangle at the left of a section head row (pointing right while folded).
pub(super) fn paint_fold_triangle(p: &egui::Painter, r: Rect, folded: bool, sel: bool) {
    let dim_text = if sel { DIM_SELECTED.c() } else { DIM.c() };
    let c = pos2(r.min.x + sc(FOLD_W) / 2.0 + sc(4.0), r.center().y);
    let pts = if folded {
        vec![
            c + vec2(-sc(2.5), -sc(4.0)),
            c + vec2(-sc(2.5), sc(4.0)),
            c + vec2(sc(3.0), 0.0),
        ]
    } else {
        vec![
            c + vec2(-sc(4.0), -sc(2.5)),
            c + vec2(sc(4.0), -sc(2.5)),
            c + vec2(0.0, sc(3.0)),
        ]
    };
    p.add(egui::Shape::convex_polygon(pts, dim_text, Stroke::NONE));
}

/// The tooltip of the head of the block of a linked file: its name, path and problem, whether the file may be
/// changed from here, what was left out of it, and how it folds.
pub(crate) fn file_tip(head: &crate::connview::FileHead) -> Text {
    let mut tip = head.tip.clone();
    let mut add = |line: Text| {
        tip = Some(match tip.take() {
            Some(t) => t::dir::join_lines(t, line),
            None => line,
        });
    };
    add(access_tip(head.extra.access));
    if !head.extra.notes.is_empty() {
        add(t::linked::tip_skipped());
        for n in &head.extra.notes {
            add(n.clone());
        }
    }
    add(t::linked::tip_fold());
    tip.unwrap_or_else(t::linked::tip_fold)
}

/// What the access chip of a block head says in its tooltip.
pub(super) fn access_tip(access: crate::connview::FileAccess) -> Text {
    use crate::connview::FileAccess as A;
    match access {
        A::ReadOnly => t::linked::tip_access_read_only(),
        A::Changeable => t::linked::tip_access_changeable(),
        A::Protected => t::linked::tip_access_protected(),
    }
}

/// The chip of a block head that tells whether the file may be changed from here.
pub(super) fn access_chip(access: crate::connview::FileAccess) -> (Text, Tone) {
    use crate::connview::FileAccess as A;
    match access {
        A::ReadOnly => (t::linked::chip_read_only(), Tone::Neutral),
        A::Changeable => (t::linked::chip_changeable(), Tone::Info),
        A::Protected => (t::linked::chip_protected(), Tone::Warn),
    }
}

/// The head row of the block of a linked file: fold triangle, name, number of connections (`picked` of them chosen
/// while folded), its state if it is not current, the number of entries left out, whether the file may be changed
/// from here (right) and, for an empty block with a problem, why.
pub(crate) fn paint_file_row(
    p: &egui::Painter,
    r: Rect,
    head: &crate::connview::FileHead,
    (count, picked): (usize, usize),
    folded: bool,
    sel: bool,
) {
    let muted = if sel { DIM_SELECTED.c() } else { MUTED.c() };
    // A line above the head separates the blocks.
    p.hline(r.x_range(), r.min.y + 0.5, Stroke::new(1.0, LINE.c()));
    paint_fold_triangle(p, r, folded, sel);
    let cy = r.center().y;
    let tx = r.min.x + sc(FOLD_W) + sc(10.0);
    // The access chip stands at the right edge, so it is always in the same place.
    let (access_text, access_tone) = access_chip(head.extra.access);
    let access = style::paint_chip_right(p, r.max.x - sc(10.0), cy, &access_text, access_tone);
    let limit = access.min.x - sc(8.0);
    let title = p.layout_no_wrap_data(&head.name, font(14.0), TEXT.c());
    let tw = title.size().x;
    p.galley(pos2(tx, cy - title.size().y / 2.0), title, TEXT.c());
    // Only the number, as in the heads of the tag sections.
    let n = p.text_t(
        pos2(tx + tw + sc(8.0), cy),
        Align2::LEFT_CENTER,
        Text::data(count.to_string()),
        font(12.0),
        muted,
    );
    let mut x = n.max.x + sc(8.0);
    let chip = |text: &Text, tone: Tone, x: f32| {
        let w = style::chip_width(p, text);
        (x + w <= limit).then(|| style::paint_chip(p, x, cy, text, tone).max.x + sc(8.0))
    };
    if let Some(state) = &head.state {
        let tone = if head.problem {
            Tone::Warn
        } else {
            Tone::Neutral
        };
        x = chip(state, tone, x).unwrap_or(x);
    }
    if head.extra.skipped > 0 {
        x = chip(&t::linked::chip_skipped(head.extra.skipped), Tone::Warn, x).unwrap_or(x);
    }
    if picked > 0 {
        x = chip(&t::connmulti::tag_selected(picked), Tone::Info, x).unwrap_or(x);
    }
    // An empty block with a problem says why (the whole text is in the tooltip).
    if let Some(reason) = &head.extra.reason
        && limit - x >= sc(60.0)
    {
        let clip = Rect::from_min_max(pos2(x, r.min.y), pos2(limit, r.max.y));
        p.with_clip_rect(clip).text_t(
            pos2(x, cy),
            Align2::LEFT_CENTER,
            reason.clone(),
            font(12.0),
            muted,
        );
    }
}

/// How the name and the source chip share a row of "Verwalten": the room for the name and whether the chip is
/// drawn. `left`/`right`: the free span of the row; the name keeps its whole width, or at least `min_name`, and
/// the chip only appears where it leaves that much room (a chip never covers the name).
pub(super) fn name_and_chip(
    name_w: f32,
    chip_w: f32,
    left: f32,
    right: f32,
    min_name: f32,
) -> (f32, bool) {
    let gap = sc(8.0);
    let with_chip = right - chip_w - gap - left;
    if with_chip >= name_w.min(min_name) {
        (with_chip.min(name_w.max(0.0)).max(0.0), true)
    } else {
        ((right - left).max(0.0), false)
    }
}

/// Where the name of a row of "Verwalten" at `depth` starts.
pub(super) fn manage_row_left(r: Rect, depth: usize) -> f32 {
    r.min.x
        + sc(10.0)
        + if depth > 0 {
            sc(GROUP_INDENT) * depth as f32 + sc(FOLD_W) - sc(10.0)
        } else {
            0.0
        }
}

/// The room for what was last seen, of the `free` width that it shares with the address of the connection: the
/// address keeps its own width, but at most half; the indicator always gets at least its shortest form.
fn last_room(p: &egui::Painter, detail: &Text, size: f32, free: f32, last: &LastSessions) -> f32 {
    // The shortest form of an expired limit is a word, wider than a number.
    let zoom = crate::view::zscale::get();
    let shortest = last.variants().pop().map_or(0.0, |t| {
        16.0 * zoom + p.layout_no_wrap_t(t, font(12.0), Color32::WHITE).size().x
    });
    let detail_w = p
        .layout_no_wrap_t(detail.clone(), font(size), Color32::WHITE)
        .size()
        .x;
    (free - (detail_w + sc(10.0)).min(free * 0.5)).max(free.min(sc(44.0).max(shortest)))
}

/// Draws what was last seen on a connection that is not up (an icon and a dim text), ending at `right`, with the
/// longest of its texts that fits into `room`. Returns where it was drawn (for the tooltip and the click), `None`
/// if nothing fits.
pub(super) fn paint_last(
    p: &egui::Painter,
    (right, room, cy): (f32, f32, f32),
    last: &LastSessions,
    color: Color32,
) -> Option<Rect> {
    // One redraw when the time limit passes, if nothing else draws before.
    if let Some(wait) = last.expires_in(SystemTime::now()) {
        p.ctx().request_repaint_after(wait);
    }
    let color = if last.root_shell() {
        style::chip_colors(Tone::Warn).text
    } else {
        color
    };
    let zoom = crate::view::zscale::get();
    let icon = 12.0 * zoom;
    let lead = icon + 4.0 * zoom;
    let g = last
        .variants()
        .iter()
        .map(|t| p.layout_no_wrap_t(t.clone(), font(12.0), color))
        .find(|g| lead + g.size().x <= room)?;
    let size = vec2(lead + g.size().x, g.size().y);
    let at = pos2(right - size.x, cy - size.y / 2.0);
    crate::icons::paint(p, "infinity", pos2(at.x + icon / 2.0, cy), icon, color);
    p.galley(pos2(at.x + lead, at.y), g, color);
    Some(Rect::from_min_size(at, size))
}

/// The tooltip and the click of the indicator drawn at `r` (by [`paint_last`]) for connection `name`: connect and
/// list the sessions.
pub(super) fn last_hit(
    ui: &egui::Ui,
    r: Rect,
    id: Id,
    name: &str,
    last: &LastSessions,
    modal: bool,
    out: &mut Painted,
) {
    let resp = ui
        .interact(r, id, if modal { Sense::hover() } else { Sense::CLICK })
        .on_hover_t(last.tip());
    if resp.hovered() && !modal {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.clicked() {
        out.cmds.push(ConnCmd::Survey {
            name: name.to_owned(),
            key: None,
            purpose: Purpose::Show,
        });
    }
}

/// A row of "Verwalten": name, detail, tags and the source chip; `(sel, check)`: the row is chosen, and with
/// several chosen its check box (before the name). `last`: the sessions last seen there. Returns the response of
/// the source chip (for its tooltip) when it is drawn and where the last sessions were drawn. The tooltip of the
/// chip "+N" of the tags is set here.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_manage_row(
    ui: &egui::Ui,
    p: &egui::Painter,
    r: Rect,
    item: &ManageItem,
    depth: usize,
    id: ConnHost,
    idx: usize,
    (sel, check): (bool, Option<bool>),
    last: Option<&LastSessions>,
) -> (Option<egui::Response>, Option<Rect>) {
    // On the tinted selected row the secondary colours are lightened so that it stays readable.
    let muted = if sel { DIM_SELECTED.c() } else { MUTED.c() };
    let cy = r.center().y;
    let mut left = manage_row_left(r, depth);
    if let Some(on) = check {
        left += multi_ui::paint_row_check(p, r, depth, on);
    }
    let right = r.max.x - sc(10.0);
    let chip_text = crate::connview::entry_chip(&item.entry);
    let chip_w = style::chip_width(p, &chip_text);
    let full = p.layout_no_wrap_data(&item.entry.name, font(14.0), TEXT.c());
    let (name_room, show_chip) = name_and_chip(full.size().x, chip_w, left, right, sc(100.0));
    // A name that does not fit ends with an ellipsis (the chip stays clear of it).
    let title = if full.size().x <= name_room {
        full
    } else {
        let cut = crate::view::status::ellipsize(&item.entry.name, name_room, &|t| {
            text_width(p, t, 14.0)
        });
        p.layout_no_wrap_data(&cut, font(14.0), TEXT.c())
    };
    let tw = title.size().x;
    p.galley(pos2(left, cy - title.size().y / 2.0), title, TEXT.c());
    let mut chip_hit = None;
    let mut tags_right = right;
    if show_chip {
        let chip = style::paint_chip_right(p, right, cy, &chip_text, Tone::Source);
        chip_hit = Some(ui.interact(chip, Id::unique(("conn-chip", id, idx)), Sense::hover()));
        tags_right = chip.min.x - sc(6.0);
    }
    let detail_x = (left + tw + sc(12.0)).max(r.min.x + r.width() * 0.30);
    // What was last seen there, between the tags and the chip.
    let mut last_at = None;
    if let Some(last) = last {
        let room = last_room(p, &item.detail, 12.5, tags_right - detail_x, last);
        last_at = paint_last(p, (tags_right, room, cy), last, muted);
        if let Some(r) = last_at {
            tags_right = r.min.x - sc(10.0);
        }
    }
    // The tags as chips left of it.
    let tags = paint_tag_chips(p, tags_right, cy, &item.entry.tags, left + tw + sc(12.0));
    if let Some((chip, hidden)) = tags.more {
        let chip = chip.intersect(p.clip_rect());
        let id = Id::unique(("conn-tags-more", id, idx));
        more_tags_tip(ui, chip, id, &item.entry.tags[..hidden]);
    }
    let tags_left = tags.left;
    let clip = Rect::from_min_max(pos2(detail_x, r.min.y), pos2(tags_left - sc(8.0), r.max.y));
    // A sliver of the detail is no information: it is left out below a few letters' width.
    if clip.width() >= sc(48.0) {
        p.with_clip_rect(clip.intersect(r)).text_t(
            pos2(detail_x, cy),
            Align2::LEFT_CENTER,
            item.detail.clone(),
            font(12.5),
            muted,
        );
    }
    (chip_hit, last_at)
}

/// The tooltip of the source chip.
pub(super) fn chip_tip(
    entry: &tangram_config::ConnectionEntry,
    connections: &tangram_config::Connections,
) -> Text {
    use tangram_config::ConnectionSource as S;
    // "Allow changes" is on, but the file is write-protected: it is only read, and the tooltip says why.
    if let Some(f) = entry.file.as_ref().filter(|f| {
        entry.source == S::Linked
            && crate::connview::team_file::file_write_protected(connections, &f.id)
    }) {
        return t::teamwrite::tip_chip_protected(Text::data(f.name.clone()));
    }
    // A file that may be changed: the tooltip does not say it is only read.
    if let Some(f) = entry.file.as_ref().filter(|f| {
        entry.source == S::Linked && crate::connview::team_file::file_writable(connections, &f.id)
    }) {
        return t::teamwrite::tip_chip(Text::data(f.name.clone()));
    }
    match entry.source {
        S::SshConfig => t::conn::tip_chip_ssh_config(),
        S::Own => t::conn::tip_chip_own(),
        S::SshConfigWithOverrides => t::conn::tip_chip_ssh_config_own(),
        S::Wsl => t::conn::tip_chip_wsl(),
        S::Local => t::conn::tip_chip_local(),
        S::Putty => t::putty::tip_chip_putty(),
        S::SuperPutty => t::putty::tip_chip_superputty(),
        S::Linked => t::linked::tip_chip(Text::data(
            entry
                .file
                .as_ref()
                .map(|f| f.name.clone())
                .unwrap_or_default(),
        )),
    }
}

/// "2 Blöcke"; blocks of a connection that is not up are marked, so that the number is not
/// read as "connected".
/// Tooltip of an "Open" row: title and full status, and how many blocks are not counted.
pub(super) fn row_tooltip(row: &OpenRow) -> Text {
    let mut tip = t::conn::tip_row(row.status.clone(), Text::data(row.title.clone()));
    if row.views > 0 {
        tip = t::conn::concat(tip, t::conn::tip_views(row.blocks, row.views));
    }
    if row.ended > 0 {
        tip = t::conn::concat(tip, t::conn::tip_ended(row.ended));
    }
    tip
}

/// Adds `n` blocks waiting for Enter (a restored command) to the row of their connection: counted like a
/// terminal, and like every block of a connection that is down among the disconnected ones.
pub(super) fn count_waiting(row: &mut OpenRow, n: usize) {
    if row.link == Link::Down {
        row.ended += n;
    } else {
        row.blocks += n;
    }
}

pub(super) fn blocks_text(row: &OpenRow) -> Text {
    // Only background work keeps the connection: say which.
    if row.in_background() {
        return if row.background.transfers > 0 {
            t::conn::blocks_background_transfers(row.background.transfers)
        } else {
            t::conn::blocks_background_install()
        };
    }
    // Views count too, unless the connection is down (then only the ended terminals are named).
    let views = if row.link == Link::Down { 0 } else { row.views };
    let base = match row.blocks + views {
        // Only ended (but visible) blocks left: say so instead of "no block".
        0 if row.ended > 0 => return t::conn::blocks_ended(row.ended),
        0 => return t::conn::blocks_none(),
        n => t::conn::blocks(n),
    };
    match row.link {
        Link::Up | Link::Down => base,
        Link::Busy => t::conn::blocks_connecting(base),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_i18n::Lang;

    #[test]
    fn open_row_drops_the_duration_then_cuts_the_block_count() {
        let fit = |room| open_row_fit(room, 80.0, 10.0, 70.0);
        // Wide: both stay, as before.
        assert_eq!(
            fit(400.0),
            OpenRowFit {
                duration: true,
                blocks: BlocksFit::Full
            }
        );
        // Tight: the duration goes first.
        assert_eq!(
            fit(120.0),
            OpenRowFit {
                duration: false,
                blocks: BlocksFit::Full
            }
        );
        // Tighter: the block count is shortened, then dropped; never negative room.
        assert_eq!(fit(70.0).blocks, BlocksFit::Cut(60.0));
        assert_eq!(fit(20.0).blocks, BlocksFit::Hidden);
        assert_eq!(fit(-30.0).blocks, BlocksFit::Hidden);
    }

    #[test]
    fn session_row_keeps_the_title_and_drops_chips_first() {
        let all = RowParts {
            run_as: true,
            open: true,
            since: true,
        };
        // Wide row: everything stays (the look does not change).
        assert_eq!(
            session_row_parts(600.0, 80.0, 80.0, Some(50.0), Some(60.0)),
            all
        );
        // Narrow: "als root" goes first, then "offen", then the duration.
        let p = session_row_parts(250.0, 100.0, 80.0, Some(50.0), Some(60.0));
        assert_eq!((p.run_as, p.open, p.since), (false, true, true));
        let p = session_row_parts(200.0, 100.0, 80.0, Some(50.0), Some(60.0));
        assert_eq!((p.run_as, p.open, p.since), (false, false, true));
        let p = session_row_parts(150.0, 100.0, 80.0, Some(50.0), Some(60.0));
        assert_eq!((p.run_as, p.open, p.since), (false, false, false));
        // A long title needs only the minimum, never more.
        let p = session_row_parts(400.0, 900.0, 80.0, Some(50.0), Some(60.0));
        assert_eq!(p, all);
        let p = session_row_parts(300.0, 900.0, 80.0, Some(50.0), Some(60.0));
        assert!(!p.run_as);
    }

    #[test]
    fn ended_blocks_are_not_counted_but_named_in_the_tooltip() {
        let mut row = OpenRow {
            target: Target::Wsl("x".into()),
            title: "web".into(),
            detail: String::new(),
            status: Text::data("Getrennt: Server hat die Verbindung beendet"),
            link: Link::Down,
            live: false,
            blocks: 0,
            ended: 2,
            since: None,
            children: Vec::new(),
            helper: None,
            views: 0,
            background: Default::default(),
        };
        assert_eq!(blocks_text(&row).resolve_in(Lang::De), "2 getrennt");
        assert!(
            row_tooltip(&row)
                .resolve_in(Lang::De)
                .contains("Getrennte Blöcke (nicht mitgezählt): 2")
        );
        assert!(
            row_tooltip(&row)
                .resolve_in(Lang::De)
                .contains("Server hat die Verbindung beendet")
        );
        row.ended = 0;
        assert_eq!(blocks_text(&row).resolve_in(Lang::De), "kein Block");
        row.ended = 2;
        row.link = Link::Up;
        row.blocks = 1;
        row.ended = 0;
        assert_eq!(blocks_text(&row).resolve_in(Lang::De), "1 Block");
        assert!(!row_tooltip(&row).resolve_in(Lang::De).contains("Getrennte"));
        // Views count with the terminals while the connection is up.
        row.views = 4;
        assert_eq!(blocks_text(&row).resolve_in(Lang::De), "5 Blöcke");
        assert!(
            row_tooltip(&row)
                .resolve_in(Lang::De)
                .contains("Terminals: 1, Ansichten: 4")
        );
        row.link = Link::Down;
        row.blocks = 0;
        row.ended = 1;
        assert_eq!(blocks_text(&row).resolve_in(Lang::De), "1 getrennt");
    }

    /// A restored command waiting for Enter is a block of its connection (not "kein Block" while it
    /// holds the connection); on a connection that is down it is named with the disconnected ones.
    #[test]
    fn a_block_waiting_for_enter_counts_as_a_block() {
        let mut row = OpenRow {
            target: Target::Wsl("x".into()),
            title: "web".into(),
            detail: String::new(),
            status: t::conn::row_connected(),
            link: Link::Up,
            live: true,
            blocks: 0,
            ended: 0,
            since: None,
            children: Vec::new(),
            helper: None,
            views: 0,
            background: Default::default(),
        };
        assert_eq!(blocks_text(&row).resolve_in(Lang::De), "kein Block");
        count_waiting(&mut row, 1);
        assert_eq!(blocks_text(&row).resolve_in(Lang::De), "1 Block");
        count_waiting(&mut row, 0);
        assert_eq!(blocks_text(&row).resolve_in(Lang::De), "1 Block");
        row.views = 1;
        assert_eq!(blocks_text(&row).resolve_in(Lang::De), "2 Blöcke");
        let mut down = OpenRow {
            link: Link::Down,
            blocks: 0,
            views: 0,
            ..row
        };
        count_waiting(&mut down, 2);
        assert_eq!(blocks_text(&down).resolve_in(Lang::De), "2 getrennt");
    }

    /// Background work that keeps a connection without blocks is named instead of "kein Block".
    #[test]
    fn background_work_is_named_while_no_block_uses_the_connection() {
        let mut row = OpenRow {
            target: Target::Wsl("x".into()),
            title: "web".into(),
            detail: String::new(),
            status: t::conn::row_connected(),
            link: Link::Up,
            live: true,
            blocks: 0,
            ended: 0,
            since: None,
            children: Vec::new(),
            helper: None,
            views: 0,
            background: crate::connview::Background {
                transfers: 1,
                installing: true,
                cancelled: false,
            },
        };
        let text = |r: &OpenRow| {
            let t = blocks_text(r);
            (t.resolve_in(Lang::De), t.resolve_in(Lang::En))
        };
        assert_eq!(
            text(&row),
            (
                "kein Block · Übertragung läuft".into(),
                "no block · transfer running".into()
            )
        );
        row.background.transfers = 3;
        assert_eq!(text(&row).0, "kein Block · 3 Übertragungen laufen");
        row.background.transfers = 0;
        assert_eq!(
            text(&row),
            (
                "kein Block · Helfer wird installiert".into(),
                "no block · installing the helper".into()
            )
        );
        // A block uses it: blocks as usual.
        row.views = 1;
        assert_eq!(text(&row).0, "1 Block");
    }

    #[test]
    fn the_source_chip_never_covers_the_name() {
        let right = 400.0;
        // Plenty of room: the name whole, the chip drawn.
        let (room, chip) = name_and_chip(120.0, 70.0, 10.0, right, 100.0);
        assert!(chip);
        assert_eq!(room, 120.0);
        // Less room: the name is cut to what is left beside the chip.
        let (room, chip) = name_and_chip(300.0, 70.0, 10.0, right, 100.0);
        assert!(chip);
        assert!(room >= 100.0 && 10.0 + room + 70.0 + 8.0 <= right + 0.01);
        // A narrow row: the chip leaves, the name takes the whole row (it is cut at the end).
        let (room, chip) = name_and_chip(300.0, 70.0, 10.0, 150.0, 100.0);
        assert!(!chip);
        assert_eq!(room, 140.0);
        // A short name keeps its place beside the chip even in a narrow row.
        let (room, chip) = name_and_chip(50.0, 70.0, 10.0, 150.0, 100.0);
        assert!(chip);
        assert_eq!(room, 50.0);
        // Nothing negative, whatever the width.
        let (room, _) = name_and_chip(50.0, 70.0, 10.0, 5.0, 100.0);
        assert_eq!(room, 0.0);
    }
}
