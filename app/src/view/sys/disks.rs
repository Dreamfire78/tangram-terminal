//! The "Datenträger" panel of the System block: a list of the mounted file systems
//! (Linux: mount points, Windows: drives) with a fill bar, plus the pure rules behind it
//! (hiding, sorting, shortening, thresholds, what a row shows in little space).

use eframe::egui::{self, Align2, Color32, Id, Rect, Sense, Stroke, pos2, vec2};
use tangram_config::SystemSettings;
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText};
use tangram_layout::DiskSort;
use tangram_sys::{DiskState, DiskUsage};

use super::format;
use crate::palette::{AppColor, Tok};
use crate::style;
use crate::view::lineedit::text_width;
use crate::view::scrollbar::{self, BarLook, ScrollBar};
use crate::view::ui::{self, font};

pub(super) const ROW_H: f32 = 20.0;
const HEADER_H: f32 = 18.0;
/// Width reserved for the percentage ("100 %") of a row.
const PCT_W: f32 = 38.0;
/// Narrowest bar that still shows its percentage.
const BAR_MIN: f32 = 44.0;
const GAP: f32 = 8.0;

/// How full a disk is, for the colour of its bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fill {
    Ok,
    Warn,
    Crit,
}

/// Fill level in percent like `df` (`used / (used + free)`); `None` for a disk that did not
/// answer or has no size.
pub(super) fn fill_percent(d: &DiskUsage) -> Option<f32> {
    if d.state != DiskState::Ok {
        return None;
    }
    let all = d.used.saturating_add(d.free);
    (all > 0).then(|| (d.used as f64 / all as f64 * 100.0) as f32)
}

/// Colour class of a fill level; `crit` wins when it is set below `warn`.
pub(super) fn fill_level(pct: f32, warn: u32, crit: u32) -> Fill {
    if pct >= crit as f32 {
        Fill::Crit
    } else if pct >= warn as f32 {
        Fill::Warn
    } else {
        Fill::Ok
    }
}

/// Matches `text` against a pattern with `*` (any text, also `/`) and `?` (one character),
/// ignoring case.
pub(super) fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
    let t: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    // Iterative matching with one backtracking point (the last `*`).
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// A mount point matches one of the `;`-separated patterns. A trailing separator is ignored
/// on both sides (`C:\` and `C:`).
pub(super) fn is_hidden(patterns: &str, mount: &str) -> bool {
    let trim = |s: &str| {
        if s.len() > 1 {
            s.trim_end_matches(['/', '\\']).to_owned()
        } else {
            s.to_owned()
        }
    };
    let m = trim(mount);
    patterns
        .split(';')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .any(|p| glob_match(&trim(p), &m))
}

/// The disks to list: network file systems only when wanted, hidden mounts removed.
pub(super) fn select<'a>(list: &'a [DiskUsage], s: &SystemSettings) -> Vec<&'a DiskUsage> {
    list.iter()
        .filter(|d| (s.show_network_fs || !d.network) && !is_hidden(&s.disk_hide, &d.mount))
        .collect()
}

/// Whether a mount is the system disk (`/` or drive `C:`), which comes first.
fn is_root(mount: &str) -> bool {
    mount == "/" || mount.get(..2).is_some_and(|d| d.eq_ignore_ascii_case("C:"))
}

/// Sorts the list: by mount point (root first, then alphabetical) or by fill level, fullest
/// first (disks without a level last; ties by mount point).
pub(super) fn sort(list: &mut [&DiskUsage], by: DiskSort) {
    let by_mount = |a: &&DiskUsage, b: &&DiskUsage| {
        (!is_root(&a.mount))
            .cmp(&!is_root(&b.mount))
            .then_with(|| a.mount.to_lowercase().cmp(&b.mount.to_lowercase()))
    };
    match by {
        DiskSort::Mount => list.sort_by(by_mount),
        DiskSort::Fill => list.sort_by(|a, b| {
            let (fa, fb) = (fill_percent(a), fill_percent(b));
            match (fa, fb) {
                (Some(x), Some(y)) => y.total_cmp(&x),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
            .then_with(|| by_mount(a, b))
        }),
    }
}

/// What the list shows for a mount: `C:\` as `C:`, everything else unchanged.
pub(super) fn display_name(mount: &str) -> &str {
    if mount.len() == 3 && mount.ends_with(":\\") {
        &mount[..2]
    } else {
        mount
    }
}

/// Shortens a path in the middle to at most `max` characters: `/var/lib/docker/data` becomes
/// `/var/…/data`. Whole segments are dropped first; when even the last one is too long, its
/// start is cut.
pub(super) fn shorten_middle(path: &str, max: usize) -> String {
    if path.chars().count() <= max {
        return path.to_owned();
    }
    let sep = if path.contains('\\') && !path.contains('/') {
        '\\'
    } else {
        '/'
    };
    let lead = if path.starts_with(sep) {
        sep.to_string()
    } else {
        String::new()
    };
    let segs: Vec<&str> = path.split(sep).filter(|s| !s.is_empty()).collect();
    let join = |a: &[&str]| a.join(&sep.to_string());
    // Most segments first; more of the tail before more of the head.
    for kept in (2..segs.len()).rev() {
        for h in 1..kept {
            let t = kept - h;
            let s = format!(
                "{lead}{}{sep}…{sep}{}",
                join(&segs[..h]),
                join(&segs[segs.len() - t..])
            );
            if s.chars().count() <= max {
                return s;
            }
        }
    }
    let last = segs.last().copied().unwrap_or(path);
    let chars: Vec<char> = last.chars().collect();
    if max == 0 {
        return String::new();
    }
    let keep = max.saturating_sub(1).min(chars.len());
    let tail: String = chars[chars.len() - keep..].iter().collect();
    format!("…{tail}")
}

/// What a row shows in the width it has: the "used / total" text goes first, then the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Parts {
    pub text: bool,
    pub bar: bool,
}

/// Decides what fits: `avail` is the row width, `name_w` the name column, `text_w` the width
/// of the "used / total" text. Name and percentage always stay.
pub(super) fn row_parts(avail: f32, name_w: f32, text_w: f32) -> Parts {
    if avail >= name_w + GAP + BAR_MIN + GAP + text_w {
        Parts {
            text: true,
            bar: true,
        }
    } else if avail >= name_w + GAP + BAR_MIN {
        Parts {
            text: false,
            bar: true,
        }
    } else {
        Parts {
            text: false,
            bar: false,
        }
    }
}

/// Tooltip of a row: device, file system, fill, inodes (when known).
pub(super) fn tooltip_text(d: &DiskUsage) -> Text {
    let data = |s: &str| Text::data(s.to_owned());
    let mut out = vec![Text::data(d.mount.clone())];
    if !d.label.is_empty() {
        out.push(t::sys::tip_label(data(&d.label)));
    }
    if !d.device.is_empty() {
        out.push(t::sys::tip_device(data(&d.device)));
    }
    if !d.fs_type.is_empty() {
        let fs = data(&d.fs_type);
        out.push(if d.network {
            t::sys::tip_fs_network(fs)
        } else if d.windows_drive {
            t::sys::tip_fs_windows(fs)
        } else {
            t::sys::tip_fs(fs)
        });
    }
    match d.state {
        DiskState::Ok => {
            out.push(t::sys::tip_used(
                format::bytes(d.free as f64),
                format::bytes(d.total as f64),
                format::bytes(d.used as f64),
            ));
            if let (Some(total), Some(used)) = (d.inodes_total, d.inodes_used)
                && total > 0
            {
                out.push(t::sys::tip_inodes(
                    format::percent(used as f32 / total as f32 * 100.0),
                    total,
                    used,
                ));
            }
        }
        DiskState::Unreachable => out.push(t::sys::tip_unreachable()),
        DiskState::Error => out.push(t::sys::tip_unreadable()),
    }
    let mut lines = out.into_iter();
    let first = lines.next().unwrap_or_else(|| Text::data(""));
    lines.fold(first, t::sys::lines)
}

/// State of the list in a block.
#[derive(Debug, Default)]
pub(crate) struct ListState {
    pub scroll: f32,
}

/// What the user did in the list.
pub(super) struct ListOut {
    /// The header was clicked: switch the sort order.
    pub toggle_sort: bool,
}

pub(super) struct ListSpec<'a> {
    pub items: &'a [&'a DiskUsage],
    pub sort: DiskSort,
    pub warn: u32,
    pub crit: u32,
    /// No answer yet.
    pub pending: bool,
    /// The last query failed; the list is the last good one.
    pub stale: Option<&'a Text>,
    pub id: Id,
    /// Zoom as a factor (global zoom times block zoom).
    pub z: f32,
}

fn fill_color(f: Fill) -> Color32 {
    match f {
        Fill::Ok => Tok(AppColor::ChipLocalText).c(),
        Fill::Warn => Tok(AppColor::WarnText).c(),
        Fill::Crit => Tok(AppColor::ErrorText).c(),
    }
}

/// Draws the panel in `cell`.
pub(super) fn paint_list(
    ui: &egui::Ui,
    p: &egui::Painter,
    cell: Rect,
    st: &mut ListState,
    s: &ListSpec,
) -> ListOut {
    let (z, row_h, header_h) = (s.z, ROW_H * s.z, HEADER_H * s.z);
    let mut out = ListOut { toggle_sort: false };
    let frame = style::round(style::RADIUS_SM);
    p.rect_filled(cell, frame, ui::PANEL.c().gamma_multiply(0.6));
    p.rect_stroke(
        cell,
        frame,
        Stroke::new(1.0, ui::LINE),
        egui::StrokeKind::Inside,
    );
    let cp = p.with_clip_rect(cell);
    let header = cell.height() >= 64.0 && cell.width() >= 120.0;
    let mut top = cell.min.y + 4.0;
    if header {
        let title = t::sys::panel_disks();
        cp.text_t(
            cell.min + vec2(7.0, 4.0),
            Align2::LEFT_TOP,
            &title,
            font(11.5 * z),
            ui::DIM.c(),
        );
        let by = match s.sort {
            DiskSort::Mount => t::sys::sort_name(),
            DiskSort::Fill => t::sys::sort_used(),
        };
        let by_w = text_width(p, &by.resolve(), &font(11.0 * z)) + 12.0;
        // The sort switch is a button (chip look like the device selector of the I/O graphs).
        let btn = Rect::from_min_size(
            pos2(cell.max.x - 6.0 - by_w, cell.min.y + 2.0),
            vec2(by_w, header_h),
        );
        let resp = ui.interact(btn, s.id.with("head"), Sense::click());
        let bg = if resp.hovered() {
            ui::HOVER.c()
        } else {
            ui::LINE.c().gamma_multiply(0.35)
        };
        cp.rect_filled(btn, style::round(style::RADIUS_SM), bg);
        cp.text_t(
            btn.center(),
            Align2::CENTER_CENTER,
            &by,
            font(11.0 * z),
            ui::TEXT.c(),
        );
        if s.stale.is_some() {
            // A discreet note: the list is the last good one.
            let hint = t::sys::stale();
            let w = text_width(p, &hint.resolve(), &font(11.0 * z));
            let x = btn.min.x - 8.0;
            let title_w = text_width(p, &title.resolve(), &font(11.5 * z)) + 14.0;
            if x - w > cell.min.x + title_w {
                cp.text_t(
                    pos2(x, cell.min.y + 4.0),
                    Align2::RIGHT_TOP,
                    hint,
                    font(11.0 * z),
                    Tok(AppColor::WarnText).c().gamma_multiply(0.8),
                );
            }
        }
        let tip = match s.stale {
            Some(err) => t::sys::sort_tip_stale(err),
            None => t::sys::sort_tip(),
        };
        if resp.on_hover_t(tip).clicked() {
            out.toggle_sort = true;
        }
        top = cell.min.y + 4.0 + header_h + 2.0;
    } else if cell.height() >= 40.0 && cell.width() >= 56.0 {
        // No room for the header with the sort button: the title alone stays.
        let title = t::sys::panel_disks();
        let f = font(10.0 * z);
        if text_width(p, &title.resolve(), &f) <= cell.width() - 10.0 {
            cp.text_t(
                cell.min + vec2(5.0, 3.0),
                Align2::LEFT_TOP,
                &title,
                f,
                ui::DIM.c(),
            );
            top = cell.min.y + 3.0 + 13.0 * z;
        }
    }
    let list = Rect::from_min_max(
        pos2(cell.min.x + 6.0, top),
        pos2(cell.max.x - 6.0, cell.max.y - 4.0),
    );
    if list.width() < 50.0 || list.height() < row_h * 0.8 {
        return out;
    }
    if s.items.is_empty() {
        let msg = if s.pending {
            t::sys::reading()
        } else {
            t::sys::no_disks()
        };
        cp.with_clip_rect(list).text_t(
            list.min + vec2(2.0, 2.0),
            Align2::LEFT_TOP,
            msg,
            font(12.0 * z),
            ui::DIM.c(),
        );
        return out;
    }
    // Scrolling.
    let total_h = s.items.len() as f32 * row_h;
    let max_scroll = (total_h - list.height()).max(0.0);
    if ui.input(|i| i.pointer.hover_pos().is_some_and(|pos| list.contains(pos))) {
        let d = ui.input(|i| i.smooth_scroll_delta.y);
        if d != 0.0 {
            st.scroll -= d;
        }
    }
    st.scroll = st.scroll.clamp(0.0, max_scroll);
    let scrollable = max_scroll > 0.0;
    // The standard bar at the right edge of the cell, at the block's zoom.
    let track = scrollbar::track_in(
        Rect::from_x_y_ranges(list.min.x..=cell.max.x, list.y_range()),
        z,
    );
    let body = if scrollable {
        Rect::from_min_max(
            list.min,
            pos2((track.min.x - 4.0).min(list.max.x - 6.0), list.max.y),
        )
    } else {
        list
    };
    // Column widths from all rows, so that the columns line up.
    let f = font(12.0 * z);
    let net_slot = if s.items.iter().any(|d| d.network) {
        14.0
    } else {
        0.0
    };
    let natural = s
        .items
        .iter()
        .map(|d| text_width(p, display_name(&d.mount), &f) + badge_w(p, d, z))
        .fold(0.0f32, f32::max);
    let name_w = (natural + net_slot + 6.0).min(body.width() * 0.4);
    let text_of = |d: &DiskUsage| format::used_of_total(d.used, d.total);
    let text_w = s
        .items
        .iter()
        .map(|d| text_width(p, &text_of(d).resolve(), &font(11.0 * z)))
        .fold(0.0f32, f32::max);
    let parts = row_parts(body.width(), name_w, text_w);
    let name_w = if parts.bar {
        name_w
    } else {
        name_w.min((body.width() - PCT_W - GAP).max(20.0))
    };
    let lp = p.with_clip_rect(list);
    let first = (st.scroll / row_h).floor() as usize;
    for (i, d) in s.items.iter().enumerate().skip(first) {
        let y = list.min.y + i as f32 * row_h - st.scroll;
        if y >= list.max.y {
            break;
        }
        let row = Rect::from_min_size(pos2(body.min.x, y), vec2(body.width(), row_h));
        let resp = ui.interact(row.intersect(list), s.id.with(("row", i)), Sense::hover());
        if resp.hovered() {
            lp.rect_filled(row, style::round(style::RADIUS_SM), ui::HOVER.c());
        }
        paint_row(
            &lp,
            row,
            d,
            s,
            &RowLayout {
                name_w,
                net_slot,
                parts,
                text_w,
            },
            &text_of(d),
        );
        resp.on_hover_t(tooltip_text(d));
    }
    if scrollable {
        ScrollBar::new(track, list.height(), total_h, st.scroll, max_scroll)
            .look(BarLook::zoomed(z))
            .paint(&p.with_clip_rect(cell));
    }
    out
}

/// The small "Windows" note after the name of a WSL drive of the Windows host.
fn badge_w(p: &egui::Painter, d: &DiskUsage, z: f32) -> f32 {
    if d.windows_drive {
        text_width(p, &t::sys::badge_windows().resolve(), &font(10.0 * z)) + 6.0
    } else {
        0.0
    }
}

struct RowLayout {
    name_w: f32,
    net_slot: f32,
    parts: Parts,
    text_w: f32,
}

fn paint_row(
    p: &egui::Painter,
    row: Rect,
    d: &DiskUsage,
    s: &ListSpec,
    l: &RowLayout,
    text: &Text,
) {
    let (z, row_h) = (s.z, ROW_H * s.z);
    let cy = row.center().y;
    let name_rect = Rect::from_min_size(row.min, vec2(l.name_w, row_h));
    let np = p.with_clip_rect(name_rect);
    let mut x = row.min.x + 2.0;
    if d.network {
        crate::icons::paint(&np, "network-wired", pos2(x + 5.0, cy), 10.0, ui::DIM.c());
    }
    x += l.net_slot;
    let f = font(12.0 * z);
    let badge = badge_w(p, d, z);
    let room = name_rect.max.x - x;
    // The note only when the name leaves room for it.
    let show_badge = badge > 0.0 && room - badge >= 40.0;
    let name_room = if show_badge { room - badge } else { room };
    let full = display_name(&d.mount);
    let name = fit(p, full, &f, name_room);
    let nw = text_width(p, &name, &f);
    np.text_t(
        pos2(x, cy),
        Align2::LEFT_CENTER,
        Text::data(name),
        f,
        ui::TEXT.c(),
    );
    if show_badge {
        np.text_t(
            pos2(x + nw + 6.0, cy),
            Align2::LEFT_CENTER,
            t::sys::badge_windows(),
            font(10.0 * z),
            ui::MUTED.c(),
        );
    }
    let right = row.max.x;
    let slot_l = row.min.x + l.name_w + GAP;
    let slot_r = if l.parts.text {
        right - l.text_w - GAP
    } else {
        right
    };
    let pct = fill_percent(d);
    match (pct, d.state) {
        (Some(pct), _) => {
            let col = fill_color(fill_level(pct, s.warn, s.crit));
            let label = format::percent(pct);
            if l.parts.bar {
                let bar = Rect::from_min_max(
                    pos2(slot_l, cy - 6.0),
                    pos2((slot_r).max(slot_l + BAR_MIN), cy + 6.0),
                );
                let r = style::round(3.0);
                p.rect_filled(bar, r, ui::LINE.c().gamma_multiply(0.5));
                let w = (bar.width() * (pct / 100.0).clamp(0.0, 1.0)).max(1.0);
                let fill = Rect::from_min_size(bar.min, vec2(w, bar.height()));
                p.with_clip_rect(fill)
                    .rect_filled(bar, r, col.gamma_multiply(0.55));
                p.text_t(
                    bar.center(),
                    Align2::CENTER_CENTER,
                    &label,
                    font(10.5 * z),
                    ui::TEXT.c(),
                );
            } else {
                p.text_t(
                    pos2(right - 2.0, cy),
                    Align2::RIGHT_CENTER,
                    &label,
                    font(11.5 * z),
                    col,
                );
            }
            if l.parts.text {
                p.text_t(
                    pos2(right - 2.0, cy),
                    Align2::RIGHT_CENTER,
                    text,
                    font(11.0 * z),
                    ui::DIM.c(),
                );
            }
        }
        (None, state) => {
            let msg = match state {
                DiskState::Unreachable => t::sys::not_reachable(),
                _ => t::sys::not_readable(),
            };
            let col = Tok(AppColor::WarnText).c();
            p.with_clip_rect(Rect::from_min_max(pos2(slot_l, row.min.y), row.max))
                .text_t(
                    pos2(right - 2.0, cy),
                    Align2::RIGHT_CENTER,
                    msg,
                    font(11.0 * z),
                    col,
                );
        }
    }
}

/// The path, shortened in the middle until it is at most `width` wide.
fn fit(p: &egui::Painter, path: &str, f: &egui::FontId, width: f32) -> String {
    if text_width(p, path, f) <= width {
        return path.to_owned();
    }
    let mut max = path.chars().count().saturating_sub(1);
    while max > 1 {
        let s = shorten_middle(path, max);
        if text_width(p, &s, f) <= width {
            return s;
        }
        max -= 1;
    }
    "…".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(mount: &str, used: u64, free: u64) -> DiskUsage {
        DiskUsage {
            mount: mount.to_owned(),
            total: used + free,
            used,
            free,
            ..DiskUsage::default()
        }
    }

    #[test]
    fn fill_is_like_df_and_needs_an_answer() {
        assert_eq!(fill_percent(&disk("/", 50, 50)), Some(50.0));
        assert_eq!(fill_percent(&disk("/", 0, 0)), None, "no size");
        let mut d = disk("/n", 50, 50);
        d.state = DiskState::Unreachable;
        assert_eq!(fill_percent(&d), None);
    }

    #[test]
    fn thresholds_split_at_the_limits() {
        assert_eq!(fill_level(79.9, 80, 90), Fill::Ok);
        assert_eq!(fill_level(80.0, 80, 90), Fill::Warn);
        assert_eq!(fill_level(89.9, 80, 90), Fill::Warn);
        assert_eq!(fill_level(90.0, 80, 90), Fill::Crit);
        assert_eq!(fill_level(100.0, 80, 90), Fill::Crit);
        // Own limits; crit wins if it was set below warn.
        assert_eq!(fill_level(60.0, 50, 70), Fill::Warn);
        assert_eq!(fill_level(60.0, 80, 50), Fill::Crit);
    }

    #[test]
    fn globs() {
        assert!(glob_match(
            "/var/lib/docker/*",
            "/var/lib/docker/overlay2/x"
        ));
        assert!(!glob_match("/var/lib/docker/*", "/var/lib/docker"));
        assert!(glob_match("*", ""));
        assert!(glob_match("/snap/*/?", "/snap/core/1"));
        assert!(!glob_match("/snap/*/?", "/snap/core/12"));
        assert!(glob_match("/mnt/*c", "/mnt/wsl/abc"));
        assert!(glob_match("D:", "d:"), "case is ignored");
        assert!(!glob_match("/a", "/b"));
        assert!(glob_match("a*b*c", "aXXbYYc"));
        assert!(!glob_match("a*b*c", "aXXbYY"));
    }

    #[test]
    fn hide_patterns() {
        let pats = " /var/lib/docker/* ;/snap/*;; D:";
        assert!(is_hidden(pats, "/var/lib/docker/overlay"));
        assert!(is_hidden(pats, "/snap/core"));
        assert!(is_hidden(pats, "D:\\"), "drive with trailing backslash");
        assert!(!is_hidden(pats, "/"));
        assert!(!is_hidden(pats, "C:\\"));
        assert!(!is_hidden("", "/"), "nothing hidden without patterns");
        assert!(!is_hidden(";;", "/"));
    }

    #[test]
    fn selection_follows_the_settings() {
        let mut net = disk("/srv/nfs", 1, 1);
        net.network = true;
        let list = [disk("/", 1, 1), net, disk("/var/lib/docker/x", 1, 1)];
        let mut s = SystemSettings {
            disk_hide: "/var/lib/docker/*".to_owned(),
            ..SystemSettings::default()
        };
        let m: Vec<_> = select(&list, &s).iter().map(|d| d.mount.as_str()).collect();
        assert_eq!(m, ["/", "/srv/nfs"]);
        s.show_network_fs = false;
        let m: Vec<_> = select(&list, &s).iter().map(|d| d.mount.as_str()).collect();
        assert_eq!(m, ["/"]);
    }

    #[test]
    fn sorting_by_mount_puts_the_system_disk_first() {
        let list = [
            disk("/mnt/b", 1, 1),
            disk("/home", 1, 1),
            disk("/", 1, 1),
            disk("/Data", 1, 1),
        ];
        let mut v: Vec<&DiskUsage> = list.iter().collect();
        sort(&mut v, DiskSort::Mount);
        let m: Vec<_> = v.iter().map(|d| d.mount.as_str()).collect();
        assert_eq!(m, ["/", "/Data", "/home", "/mnt/b"]);
        let list = [disk("D:\\", 1, 1), disk("C:\\", 1, 1), disk("A:\\", 1, 1)];
        let mut v: Vec<&DiskUsage> = list.iter().collect();
        sort(&mut v, DiskSort::Mount);
        let m: Vec<_> = v.iter().map(|d| d.mount.as_str()).collect();
        assert_eq!(m, ["C:\\", "A:\\", "D:\\"]);
    }

    #[test]
    fn sorting_by_fill_puts_the_fullest_first() {
        let mut gone = disk("/gone", 0, 0);
        gone.state = DiskState::Unreachable;
        let list = [
            disk("/a", 10, 90),
            gone,
            disk("/b", 95, 5),
            disk("/c", 50, 50),
            disk("/", 50, 50),
        ];
        let mut v: Vec<&DiskUsage> = list.iter().collect();
        sort(&mut v, DiskSort::Fill);
        let m: Vec<_> = v.iter().map(|d| d.mount.as_str()).collect();
        assert_eq!(m, ["/b", "/", "/c", "/a", "/gone"]);
        assert_eq!(DiskSort::Mount.toggled(), DiskSort::Fill);
        assert_eq!(DiskSort::Fill.toggled(), DiskSort::Mount);
    }

    #[test]
    fn long_paths_are_shortened_in_the_middle() {
        assert_eq!(
            shorten_middle("/var/lib/docker/x/data", 100),
            "/var/lib/docker/x/data"
        );
        assert_eq!(shorten_middle("/var/lib/docker/x/data", 11), "/var/…/data");
        // More of the tail is kept when there is room.
        assert_eq!(
            shorten_middle("/var/lib/docker/x/data", 15),
            "/var/…/x/data"
        );
        assert_eq!(shorten_middle("C:\\Users\\me\\mnt\\data", 9), "C:\\…\\data");
        // Not even that fits: the start of the last segment goes.
        let s = shorten_middle("/var/lib/verylongname", 8);
        assert_eq!(s.chars().count(), 8);
        assert!(s.starts_with('…') && s.ends_with("name"));
        assert_eq!(shorten_middle("/mnt", 2), "…t");
        assert_eq!(shorten_middle("/x", 0), "");
    }

    #[test]
    fn rows_drop_the_text_then_the_bar() {
        assert_eq!(
            row_parts(400.0, 100.0, 80.0),
            Parts {
                text: true,
                bar: true
            }
        );
        assert_eq!(
            row_parts(200.0, 100.0, 80.0),
            Parts {
                text: false,
                bar: true
            }
        );
        assert_eq!(
            row_parts(120.0, 100.0, 80.0),
            Parts {
                text: false,
                bar: false
            }
        );
    }

    #[test]
    fn names_and_tooltips() {
        assert_eq!(display_name("C:\\"), "C:");
        assert_eq!(display_name("/"), "/");
        assert_eq!(display_name("/mnt/c"), "/mnt/c");
        let mut d = disk("/", 1024 * 1024 * 1024, 3 * 1024 * 1024 * 1024);
        d.device = "/dev/sdd".to_owned();
        d.fs_type = "ext4".to_owned();
        d.inodes_total = Some(1000);
        d.inodes_used = Some(250);
        let t = tooltip_text(&d).resolve_in(tangram_i18n::Lang::De);
        assert!(t.contains("Gerät: /dev/sdd"), "{t}");
        assert!(t.contains("Dateisystem: ext4"), "{t}");
        assert!(t.contains("frei 3,0 GB"), "{t}");
        assert!(t.contains("Inodes: 250 von 1000 (25\u{a0}%)"), "{t}");
        d.inodes_total = None;
        assert!(
            !tooltip_text(&d)
                .resolve_in(tangram_i18n::Lang::De)
                .contains("Inodes")
        );
        let en = tooltip_text(&d).resolve_in(tangram_i18n::Lang::En);
        assert!(
            en.contains("Device: /dev/sdd") && en.contains("free 3.0 GB"),
            "{en}"
        );
    }
}
