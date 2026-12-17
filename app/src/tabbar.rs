//! The tab bar at the top of a window: tabs with name and close button, "+" for a new tab,
//! renaming in place, scrolling when the tabs do not fit, start of tab drags.
//!
//! The windows have no system title bar (frame.rs): the tab bar is the title bar. Its
//! free part moves the window (double click maximizes or restores it), and the window buttons
//! minimize, maximize/restore and close sit at its right end.

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontFamily, FontId, Id, PointerButton, Pos2, Rect, Sense,
    Stroke, StrokeKind, ViewportCommand, pos2, vec2,
};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText};
use tangram_layout::TabId;

use crate::app::{ACCENT, BUTTON_HOVER, DIM_TEXT, HEADER_TEXT, STRONG_TEXT, TangramApp};
use crate::palette::{AppColor, Tok};
use crate::tiles::{Icon, paint_icon};

pub(crate) const TABBAR_H: f32 = 30.0;
const TAB_MAX_W: f32 = 200.0;
const TAB_MIN_W: f32 = 90.0;
const PLUS_W: f32 = 28.0;
/// Width of the menu button at the left end of the bar.
const MENU_W: f32 = 34.0;
const BAR_PAD: f32 = 4.0;
/// Space between two tabs.
const TAB_SPACING: f32 = 4.0;
/// Space above and below a tab: tabs float in the bar, apart from the block area below.
const TAB_INSET_Y: f32 = 4.0;
const CLOSE_SIZE: f32 = 16.0;
/// Width of the zone with the chevron where tabs are scrolled out of view.
const MORE_W: f32 = 12.0;
/// Width of one window button (minimize, maximize/restore, close) at the right end.
const CAPTION_BTN_W: f32 = 46.0;
/// Width of the window buttons together.
const CAPTION_W: f32 = 3.0 * CAPTION_BTN_W;
/// Free part of the bar that is always left for moving the window, even with many tabs.
const DRAG_MIN_W: f32 = 40.0;

const BAR_BG: Tok = Tok(AppColor::TitlebarBg);
const TAB_BG: Tok = Tok(AppColor::TabBg);
const TAB_HOVER: Tok = Tok(AppColor::TabHover);
/// Active tab: a tint of the accent by default.
const TAB_ACTIVE: Tok = Tok(AppColor::TabActiveBg);
/// Tabs picked with Ctrl+click (besides the active tab): the selection colour, with an accent line on top
/// of every selected tab.
const TAB_SELECTED: Tok = Tok(AppColor::SelectionBg);
/// Window buttons: hover and press backgrounds; the close button turns red like the system's.
const CAPTION_HOVER: Tok = Tok(AppColor::CaptionHover);
const CAPTION_PRESS: Tok = Tok(AppColor::CaptionPress);
const CLOSE_HOVER: Tok = Tok(AppColor::CloseHover);
const CLOSE_PRESS: Tok = Tok(AppColor::ClosePress);

/// Something the user did in the tab bar (applied after drawing).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TabCmd {
    Activate(TabId),
    Close(TabId),
    New,
    StartRename(TabId),
    Rename(TabId, String),
    StartDrag(TabId, Pos2),
    /// Colour of a tab from its context menu (`None` = no colour).
    SetColor(TabId, Option<[u8; 3]>),
    /// Open the symbol picker of a tab.
    PickIcon(TabId),
    /// "Multiexec ein/aus" from the context menu of a tab.
    Multiexec(TabId),
    /// "Blöcke automatisch anordnen" from the context menu of a tab.
    Arrange(TabId),
    /// "Tab speichern unter …" from the context menu of this tab (not necessarily the active one).
    SaveAs(TabId),
    /// Ctrl+click on a tab: picks it for the selection or takes it out (`tabsel.rs`).
    ToggleSelect(TabId),
    /// "Blöcke auf Tabs verteilen" from the context menu: these tabs (the selection or the tab).
    Distribute(Vec<TabId>),
    /// "Tabs zusammenfassen" from the context menu: the selected tabs.
    Merge(Vec<TabId>),
    /// The menu button was clicked (opens or closes the app menu).
    ToggleMenu,
    /// The close button of the window was clicked.
    CloseWindow,
}

/// The window buttons at the right end of the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CaptionButton {
    Minimize,
    /// Maximize, or restore when the window is maximized (or full screen).
    Maximize,
    Close,
}

/// The rectangles of the window buttons in a bar (left to right).
pub(crate) fn caption_buttons(bar: Rect) -> [(CaptionButton, Rect); 3] {
    let at = |i: f32| {
        Rect::from_min_max(
            pos2(bar.max.x - CAPTION_W + i * CAPTION_BTN_W, bar.min.y),
            pos2(bar.max.x - CAPTION_W + (i + 1.0) * CAPTION_BTN_W, bar.max.y),
        )
    };
    [
        (CaptionButton::Minimize, at(0.0)),
        (CaptionButton::Maximize, at(1.0)),
        (CaptionButton::Close, at(2.0)),
    ]
}

/// Right end of the tab strip ("+" included): the window buttons and a free part for moving
/// the window stay to its right.
pub(crate) fn strip_end(bar: Rect) -> f32 {
    (bar.max.x - CAPTION_W - DRAG_MIN_W).max(bar.min.x + MENU_W)
}

/// The symbol of a window button (10 points, thin lines like the system's).
pub(crate) fn paint_caption_icon(
    p: &egui::Painter,
    r: Rect,
    b: CaptionButton,
    restore: bool,
    color: Color32,
) {
    let s = Stroke::new(1.0, color);
    let c = r.center();
    match b {
        CaptionButton::Minimize => {
            p.line_segment([c + vec2(-5.0, 0.5), c + vec2(5.0, 0.5)], s);
        }
        CaptionButton::Maximize if restore => {
            // Two overlapping squares: the front one, and the corner of the one behind.
            let front = Rect::from_min_size(c + vec2(-5.0, -3.0), vec2(8.0, 8.0));
            p.rect_stroke(front, 1.0, s, egui::StrokeKind::Middle);
            p.line_segment([c + vec2(-3.0, -5.0), c + vec2(5.0, -5.0)], s);
            p.line_segment([c + vec2(5.0, -5.0), c + vec2(5.0, 3.0)], s);
        }
        CaptionButton::Maximize => {
            let sq = Rect::from_center_size(c, vec2(10.0, 10.0));
            p.rect_stroke(sq, 1.0, s, egui::StrokeKind::Middle);
        }
        CaptionButton::Close => {
            p.line_segment([c + vec2(-5.0, -5.0), c + vec2(5.0, 5.0)], s);
            p.line_segment([c + vec2(-5.0, 5.0), c + vec2(5.0, -5.0)], s);
        }
    }
}

/// The menu button of a bar.
pub(crate) fn menu_button(bar: Rect) -> Rect {
    Rect::from_min_size(
        pos2(bar.min.x + BAR_PAD, bar.min.y + 5.0),
        vec2(MENU_W - BAR_PAD - 2.0, TABBAR_H - 8.0),
    )
}

/// Horizontal layout of the tabs in a bar from `x0` to `x1`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Strip {
    /// Width of each tab (incl. spacing).
    pub tab_w: f32,
    /// Clamped scroll offset.
    pub scroll: f32,
    /// The tabs do not fit: the bar scrolls, "+" sits at the right end.
    pub overflow: bool,
    /// x range the tabs are drawn in.
    pub left: f32,
    pub right: f32,
    /// Left edge of the "+" button.
    pub plus_x: f32,
    /// Largest scroll offset (0 without overflow).
    pub max_scroll: f32,
}

impl Strip {
    /// Tabs share the space up to a maximum width; below the minimum width the bar scrolls.
    pub fn new(n: usize, x0: f32, x1: f32, scroll: f32) -> Self {
        let left = x0 + BAR_PAD;
        let avail = (x1 - x0 - 2.0 * BAR_PAD - PLUS_W).max(0.0);
        let tab_w = if n == 0 {
            TAB_MAX_W
        } else {
            (avail / n as f32).clamp(TAB_MIN_W, TAB_MAX_W)
        };
        let content = tab_w * n as f32;
        let overflow = content > avail + 0.5;
        let max_scroll = (content - avail).max(0.0);
        let scroll = scroll.clamp(0.0, max_scroll);
        let plus_x = if overflow {
            x1 - BAR_PAD - PLUS_W
        } else {
            left + content
        };
        Self {
            tab_w,
            scroll,
            overflow,
            left,
            right: left + avail,
            plus_x,
            max_scroll,
        }
    }

    /// Left edge of tab `i` (may be outside `left..right` when scrolled).
    pub fn tab_x(&self, i: usize) -> f32 {
        self.left + i as f32 * self.tab_w - self.scroll
    }

    /// The scroll offset that makes tab `i` fully visible (changing as little as possible).
    pub fn scroll_to_show(&self, i: usize) -> f32 {
        let start = i as f32 * self.tab_w;
        let end = start + self.tab_w;
        let avail = self.right - self.left;
        if start < self.scroll {
            start
        } else if end > self.scroll + avail {
            end - avail
        } else {
            self.scroll
        }
    }
}

/// Name for a new tab: "Tab N" with N one above the highest number in use (at least the count
/// of tabs + 1), so names do not repeat after closing tabs.
///
/// "Tab" is the same word in both languages (docs/glossar.md); the name is kept in the session as data.
pub(crate) fn next_tab_name(names: &[&str]) -> String {
    let highest = names
        .iter()
        .filter_map(|n| n.strip_prefix("Tab ")?.trim().parse::<usize>().ok())
        .max()
        .unwrap_or(0);
    format!("Tab {}", highest.max(names.len()) + 1)
}

/// A chevron on the bar background: more tabs to the left/right.
fn paint_more(p: &egui::Painter, r: Rect, left: bool) {
    p.rect_filled(r, 0.0, crate::glass::bg(BAR_BG.c()));
    let c = r.center();
    let (dx, s) = (if left { 3.0 } else { -3.0 }, Stroke::new(1.5, HEADER_TEXT));
    p.line_segment([c + vec2(dx, -5.0), c + vec2(-dx, 0.0)], s);
    p.line_segment([c + vec2(-dx, 0.0), c + vec2(dx, 5.0)], s);
}

impl TangramApp {
    /// Draws the tab bar of the current window and returns what the user did.
    pub(crate) fn tab_bar(&mut self, ui: &mut egui::Ui, bar: Rect) -> Vec<TabCmd> {
        let mut cmds = Vec::new();
        let wid = self.win.id;
        // Translucent with the window background; the window base leaves the bar out.
        ui.painter()
            .rect_filled(bar, 0.0, crate::glass::bg(BAR_BG.c()));
        let Some(window) = self.session.window(wid) else {
            return cmds;
        };
        let tabs: Vec<(TabId, String)> = window
            .tabs
            .iter()
            .map(|t| (t.id, crate::settings::tab_label(t.kind, &t.name)))
            .collect();
        let styles: Vec<(Option<[u8; 3]>, Option<String>)> = window
            .tabs
            .iter()
            .map(|t| (t.color, t.icon.clone()))
            .collect();
        // Tabs with Multiexec on get a mark in its colour; `None`: the tab cannot use it (context
        // menu without the switch).
        let multi_state: Vec<Option<bool>> = window
            .tabs
            .iter()
            .map(|t| self.multiexec_state_of(t.id))
            .collect();
        let multi: Vec<bool> = window
            .tabs
            .iter()
            .map(|t| self.multiexec.is_on(t.id))
            .collect();
        let active = window.active_tab;
        self.win.tab_selection.sync(window);
        let selection = self.win.tab_selection.clone();
        let multi_sel = selection.is_multi(window);
        let selected: Vec<bool> = window
            .tabs
            .iter()
            .map(|t| multi_sel && selection.contains(window, t.id))
            .collect();
        // What the context menu of each tab offers for the selection.
        let regroup: Vec<(Vec<TabId>, Option<Vec<TabId>>)> = window
            .tabs
            .iter()
            .map(|t| {
                let merge = selection
                    .can_merge(window, t.id)
                    .then(|| selection.tabs(window));
                (selection.distribute_targets(window, t.id), merge)
            })
            .collect();
        let blocked = self.win.confirm.is_some() || self.paste_ask_open() || self.drag.is_some();
        let (maximized, fullscreen) = ui.ctx().input(|i| {
            let v = i.viewport();
            (v.maximized.unwrap_or(false), v.fullscreen.unwrap_or(false))
        });

        // The free part of the bar moves the window; everything drawn later (tabs, buttons)
        // lies on top of it and takes the pointer there.
        let caption = ui.interact(
            bar,
            Id::unique(("caption", wid.0)),
            Sense::CLICK | Sense::DRAG,
        );
        if !blocked && !fullscreen {
            if caption.drag_started_by(PointerButton::Primary) {
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            } else if caption.double_clicked_by(PointerButton::Primary) {
                ui.ctx()
                    .send_viewport_cmd(ViewportCommand::Maximized(!maximized));
            }
        }

        // Scrolling with the wheel over the bar when the tabs do not fit.
        let mut strip = Strip::new(
            tabs.len(),
            bar.min.x + MENU_W,
            strip_end(bar),
            self.win.tab_scroll,
        );
        if strip.overflow {
            let d = crate::inputs::view_wheel(ui, bar);
            let delta = if d.x != 0.0 { d.x } else { d.y };
            if delta != 0.0 {
                strip = Strip::new(
                    tabs.len(),
                    bar.min.x + MENU_W,
                    strip_end(bar),
                    strip.scroll - delta,
                );
            }
        }
        if std::mem::take(&mut self.win.scroll_to_active)
            && let Some(i) = tabs.iter().position(|(t, _)| Some(*t) == active)
        {
            strip = Strip::new(
                tabs.len(),
                bar.min.x + MENU_W,
                strip_end(bar),
                strip.scroll_to_show(i),
            );
        }
        self.win.tab_scroll = strip.scroll;

        // Where tabs are scrolled out of view, the chevrons get their own zone at that end of
        // the strip: the tabs end cleanly (rounded) before it instead of under the chevron.
        let more_left = strip.scroll > 0.5;
        let more_right = strip.scroll < strip.max_scroll - 0.5;
        let clip = Rect::from_min_max(
            pos2(strip.left + if more_left { MORE_W } else { 0.0 }, bar.min.y),
            pos2(
                strip.right - if more_right { MORE_W } else { 0.0 },
                bar.max.y,
            ),
        );
        let painter = ui.painter_at(clip);
        let font = FontId::new(13.0, FontFamily::Proportional);
        let (primary_pressed, ctrl) = ui
            .ctx()
            .input(|i| (i.pointer.primary_pressed(), i.modifiers.ctrl));
        let mut rects = Vec::with_capacity(tabs.len());
        let mut rename_rect = None;
        for (i, (tab, name)) in tabs.iter().enumerate() {
            let x = strip.tab_x(i);
            let rect = Rect::from_min_max(
                pos2(x, bar.min.y + TAB_INSET_Y),
                pos2(x + strip.tab_w - TAB_SPACING, bar.max.y - TAB_INSET_Y),
            );
            rects.push((*tab, rect));
            let visible = rect.intersect(clip);
            if visible.width() <= 1.0 {
                continue;
            }
            let is_active = Some(*tab) == active;
            let renaming = self.win.rename.as_ref().is_some_and(|r| r.tab == *tab);
            let resp = ui.interact(
                visible,
                Id::unique(("tab", wid.0, tab.0)),
                Sense::CLICK | Sense::DRAG,
            );
            let hovered = resp.hovered() && !blocked;
            let (tab_color, tab_icon) = styles.get(i).map_or((None, None), |(c, n)| {
                (c.map(crate::tabstyle::color32), n.as_deref())
            });
            let is_selected = selected.get(i).copied().unwrap_or(false);
            let mut bg = if is_active {
                TAB_ACTIVE
            } else if is_selected {
                TAB_SELECTED
            } else if hovered {
                TAB_HOVER
            } else {
                TAB_BG
            }
            .c();
            if let (Some(c), false) = (tab_color, is_active) {
                bg = crate::style::mix(bg, c, 0.2);
            }
            // Rounded on all corners, like the original; the active tab has an accent outline. A tab cut
            // by the end of the strip is drawn shortened, with rounded corners there too.
            let shown = rect.intersect(clip);
            painter.rect_filled(shown, crate::style::round(crate::style::RADIUS), bg);
            if is_active {
                painter.rect_stroke(
                    shown,
                    crate::style::round(crate::style::RADIUS),
                    Stroke::new(1.0, tab_color.unwrap_or(ACCENT.into())),
                    StrokeKind::Inside,
                );
            }
            if is_selected {
                // The selection: an accent line along the top edge of every selected tab.
                let line = Rect::from_min_max(
                    pos2(shown.min.x + 4.0, shown.min.y + 1.0),
                    pos2(shown.max.x - 4.0, shown.min.y + 3.0),
                );
                painter.rect_filled(line, 1.0, ACCENT);
            }
            if let Some(c) = tab_color {
                // Colour stripe along the bottom edge, visible when active and inactive.
                let stripe = Rect::from_min_max(
                    pos2(shown.min.x + 6.0, shown.max.y - 3.0),
                    pos2(shown.max.x - 6.0, shown.max.y - 1.0),
                );
                painter.rect_filled(stripe, 1.0, c);
            }
            let multi_on = multi.get(i).copied().unwrap_or(false);
            let user_icon_w = if tab_icon.is_some() { 18.0 } else { 0.0 };
            let icon_w = user_icon_w + if multi_on { 17.0 } else { 0.0 };
            if multi_on && !renaming {
                let at = pos2(rect.min.x + 18.0 + user_icon_w, rect.center().y);
                crate::icons::paint(
                    &painter.with_clip_rect(clip),
                    crate::multiexec::ICON,
                    at,
                    12.0,
                    crate::multiexec::COLOR.c(),
                );
            }
            if let Some(name) = tab_icon
                && !renaming
            {
                let c = match (tab_color, is_active) {
                    (Some(c), true) => crate::style::mix(c, STRONG_TEXT.c(), 0.35),
                    (Some(c), false) => c,
                    (None, true) => STRONG_TEXT.c(),
                    (None, false) => HEADER_TEXT.c(),
                };
                let at = pos2(rect.min.x + 18.0, rect.center().y);
                crate::icons::paint(&painter.with_clip_rect(clip), name, at, 13.0, c);
            }
            if !blocked {
                let can_arrange = multi_state.get(i).is_some_and(|s| s.is_some());
                let menu = crate::tabstyle::TabMenu {
                    color: styles.get(i).and_then(|s| s.0),
                    multiexec: multi_state.get(i).copied().flatten(),
                    can_arrange,
                    can_save: window.tabs[i].kind == tangram_layout::TabKind::Blocks,
                    distribute: regroup.get(i).filter(|_| can_arrange).map(|r| r.0.clone()),
                    merge: regroup
                        .get(i)
                        .filter(|_| can_arrange)
                        .and_then(|r| r.1.clone()),
                    keys: crate::tabstyle::TabKeys::from_keymap(&self.config.keymap),
                };
                resp.context_menu(|ui| crate::tabstyle::context_menu(ui, *tab, &menu, &mut cmds));
            }

            // Close button (hover or active tab).
            let close = Rect::from_center_size(
                pos2(rect.max.x - 6.0 - CLOSE_SIZE / 2.0, rect.center().y),
                vec2(CLOSE_SIZE, CLOSE_SIZE),
            );
            let show_close = (hovered || is_active) && !renaming && rect.width() > 60.0;
            let mut close_clicked = false;
            if show_close && clip.contains_rect(close) {
                let c = ui
                    .interact(close, Id::unique(("tab-close", wid.0, tab.0)), Sense::CLICK)
                    .on_hover_t(self.with_shortcut(t::tabs::close_tab(), "tab:close"));
                if c.hovered() && !blocked {
                    painter.rect_filled(close, 3.0, BUTTON_HOVER);
                }
                paint_icon(&painter, close.shrink(4.5), Icon::Close, HEADER_TEXT.c());
                close_clicked = c.clicked() && !blocked;
            }

            if renaming {
                rename_rect = Some(rect);
            } else {
                let text_right = if show_close {
                    close.min.x - 4.0
                } else {
                    rect.max.x - 8.0
                };
                let text_clip = Rect::from_min_max(
                    pos2(rect.min.x + 10.0 + icon_w, rect.min.y),
                    pos2(text_right, rect.max.y),
                )
                .intersect(clip);
                let color = if is_active { STRONG_TEXT } else { HEADER_TEXT };
                // The tab's name is data (given by the user, or "Tab N").
                let name = Text::data(name);
                painter.with_clip_rect(text_clip).text_t(
                    pos2(rect.min.x + 10.0 + icon_w, rect.center().y),
                    Align2::LEFT_CENTER,
                    &name,
                    font.clone(),
                    color.c(),
                );
                if text_right - rect.min.x - 10.0 - icon_w
                    < painter
                        .layout_no_wrap_t(&name, font.clone(), color.c())
                        .size()
                        .x
                {
                    resp.clone().on_hover_t(&name);
                }
            }

            if blocked {
                continue;
            }
            if close_clicked || resp.middle_clicked() {
                cmds.push(TabCmd::Close(*tab));
                continue;
            }
            if resp.double_clicked() && !ctrl {
                cmds.push(TabCmd::StartRename(*tab));
            } else if hovered && primary_pressed && ctrl {
                cmds.push(TabCmd::ToggleSelect(*tab));
            } else if hovered && primary_pressed && (!is_active || multi_sel) {
                // A click without Ctrl ends the selection (also on the active tab).
                cmds.push(TabCmd::Activate(*tab));
            }
            if resp.drag_started()
                && let Some(p) = resp.interact_pointer_pos()
            {
                cmds.push(TabCmd::StartDrag(*tab, p));
            }
        }

        // Menu button (three bars).
        let mb = menu_button(bar);
        let menu_open = self.win.menu.is_some() && self.win.menu_block.is_none();
        let mr = ui
            .interact(mb, Id::unique(("app-menu", wid.0)), Sense::CLICK)
            .on_hover_t(t::tabs::menu());
        if (mr.hovered() || menu_open) && !blocked {
            ui.painter().rect_filled(mb, 4.0, BUTTON_HOVER);
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let mc = if mr.hovered() || menu_open {
            STRONG_TEXT
        } else {
            DIM_TEXT
        };
        for dy in [-4.5, 0.0, 4.5] {
            let c = mb.center() + vec2(0.0, dy);
            ui.painter().line_segment(
                [c - vec2(6.0, 0.0), c + vec2(6.0, 0.0)],
                Stroke::new(1.5, mc),
            );
        }
        if mr.clicked() && !blocked {
            cmds.push(TabCmd::ToggleMenu);
        }

        // "+" for a new tab.
        let plus = Rect::from_min_size(
            pos2(strip.plus_x + 2.0, bar.min.y + 5.0),
            vec2(PLUS_W - 4.0, TABBAR_H - 8.0),
        );
        let p = ui
            .interact(plus, Id::unique(("tab-new", wid.0)), Sense::CLICK)
            .on_hover_t(self.with_shortcut(t::tabs::new_tab(), "tab:new"));
        if p.hovered() && !blocked {
            ui.painter().rect_filled(plus, 4.0, BUTTON_HOVER);
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let c = plus.center();
        let s = Stroke::new(1.5, if p.hovered() { STRONG_TEXT } else { DIM_TEXT });
        ui.painter()
            .line_segment([c - vec2(5.0, 0.0), c + vec2(5.0, 0.0)], s);
        ui.painter()
            .line_segment([c - vec2(0.0, 5.0), c + vec2(0.0, 5.0)], s);
        if p.clicked() && !blocked {
            cmds.push(TabCmd::New);
        }
        // Arrows where tabs are scrolled out of view (wheel over the bar scrolls).
        let y = bar.min.y + 4.0;
        if more_left {
            let r = Rect::from_min_max(
                pos2(bar.min.x + MENU_W, y),
                pos2(strip.left + MORE_W, bar.max.y),
            );
            paint_more(ui.painter(), r, true);
        }
        if more_right {
            let r = Rect::from_min_max(pos2(strip.right - MORE_W, y), pos2(strip.right, bar.max.y));
            paint_more(ui.painter(), r, false);
        }

        // Window buttons.
        for (b, r) in caption_buttons(bar) {
            let (id, tip) = match b {
                CaptionButton::Minimize => ("win-min", t::block::minimize_window()),
                CaptionButton::Maximize if maximized || fullscreen => {
                    ("win-max", t::block::restore_window())
                }
                CaptionButton::Maximize => ("win-max", t::block::maximize_window()),
                CaptionButton::Close => ("win-close", t::menu::close_window()),
            };
            let resp = ui
                .interact(r, Id::unique((id, wid.0)), Sense::CLICK)
                .on_hover_t(tip);
            let pressed = resp.is_pointer_button_down_on();
            let close = b == CaptionButton::Close;
            let bg = match (resp.hovered() && !blocked, pressed, close) {
                (true, true, true) => Some(CLOSE_PRESS),
                (true, false, true) => Some(CLOSE_HOVER),
                (true, true, false) => Some(CAPTION_PRESS),
                (true, false, false) => Some(CAPTION_HOVER),
                _ => None,
            };
            if let Some(bg) = bg {
                ui.painter().rect_filled(r, 0.0, bg);
            }
            let color = match bg {
                Some(bg) if close => crate::style::text_on(bg.c()),
                _ => HEADER_TEXT.c(),
            };
            paint_caption_icon(ui.painter(), r, b, maximized || fullscreen, color);
            if !resp.clicked() || blocked {
                continue;
            }
            match b {
                CaptionButton::Minimize => {
                    ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true));
                }
                CaptionButton::Maximize if fullscreen => {
                    ui.ctx()
                        .send_viewport_cmd(ViewportCommand::Fullscreen(false));
                }
                CaptionButton::Maximize => {
                    ui.ctx()
                        .send_viewport_cmd(ViewportCommand::Maximized(!maximized));
                }
                CaptionButton::Close => cmds.push(TabCmd::CloseWindow),
            }
        }

        if let Some(rect) = rename_rect {
            self.rename_field(ui, rect.intersect(clip), &mut cmds);
        }
        self.win.hit.bar = bar;
        self.win.hit.tabs = rects;
        // The drop target of a dragged block: the whole button cell, up to the right edge of the bar.
        self.win.hit.plus = Rect::from_min_max(
            pos2(strip.plus_x, bar.min.y),
            pos2(strip.plus_x + PLUS_W, bar.max.y),
        );
        cmds
    }

    /// The edit field over a tab being renamed. Enter (or clicking elsewhere) applies, Esc
    /// cancels.
    fn rename_field(&mut self, ui: &mut egui::Ui, rect: Rect, cmds: &mut Vec<TabCmd>) {
        let wid = self.win.id;
        let Some(r) = self.win.rename.as_mut() else {
            return;
        };
        let edit = egui::TextEdit::singleline(&mut r.text)
            .font(FontId::new(13.0, FontFamily::Proportional))
            .margin(vec2(6.0, 3.0));
        let resp = ui.put(
            rect.shrink2(vec2(3.0, 3.0)),
            crate::inputs::Field::new(Id::unique(("tab-rename", wid.0)), edit),
        );
        if !r.focused {
            resp.request_focus();
            r.focused = true;
            return;
        }
        // Tab leaves the field like a click elsewhere: the name is applied.
        let tab = ui.ctx().input(|i| i.key_pressed(egui::Key::Tab));
        if tab || resp.lost_focus() || !resp.has_focus() {
            let cancel = ui.ctx().input(|i| i.key_pressed(egui::Key::Escape));
            if let Some(r) = self.win.rename.take() {
                let name = r.text.trim();
                if !cancel && !name.is_empty() {
                    cmds.push(TabCmd::Rename(r.tab, name.to_owned()));
                }
            }
        }
    }

    pub(crate) fn apply_tab_cmds(&mut self, cmds: Vec<TabCmd>, area: Rect) {
        let wid = self.win.id;
        for cmd in cmds {
            match cmd {
                TabCmd::Activate(t) => {
                    if let Some(w) = self.session.window_mut(wid) {
                        let _ = w.activate(t);
                    }
                    self.win.tab_selection.clear();
                    self.win.scroll_to_active = true;
                }
                TabCmd::ToggleSelect(t) => {
                    if let Some(w) = self.session.window(wid) {
                        self.win.tab_selection.toggle(w, t);
                    }
                }
                TabCmd::Distribute(tabs) => self.distribute_tabs(&tabs, area),
                TabCmd::Merge(tabs) => self.merge_tabs(&tabs, area),
                TabCmd::Close(t) => self.request_close(crate::closing::CloseTarget::Tab(t)),
                TabCmd::New => self.new_tab(),
                TabCmd::StartRename(t) => self.start_rename(t),
                TabCmd::Rename(t, name) => {
                    if let Some(w) = self.session.window_mut(wid) {
                        let _ = w.rename_tab(t, name);
                    }
                }
                TabCmd::SetColor(t, color) => {
                    if let Some(w) = self.session.window_mut(wid) {
                        let icon = w.tab(t).and_then(|x| x.icon.clone());
                        let _ = w.set_tab_style(t, color, icon);
                    }
                }
                TabCmd::PickIcon(t) => self.win.icon_pick = Some(crate::tabstyle::IconPick::new(t)),
                TabCmd::Multiexec(t) => self.toggle_multiexec_of(t),
                TabCmd::Arrange(t) => self.arrange_tab(t, area),
                TabCmd::SaveAs(t) => self.save_tab_dialog(t),
                TabCmd::StartDrag(t, pos) => self.start_drag(crate::dnd::DragKind::Tab(t), pos),
                TabCmd::ToggleMenu => {
                    self.win.menu = match (&self.win.menu, self.win.menu_block) {
                        (Some(_), None) => None,
                        _ => Some(crate::menu::Menu::new(&self.app_menu_rows())),
                    };
                    self.win.menu_block = None;
                }
                TabCmd::CloseWindow => {
                    self.request_close(crate::closing::CloseTarget::Window(wid));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_share_space_then_scroll() {
        // 3 tabs in a wide bar: maximum width, "+" right after them.
        let s = Strip::new(3, 0.0, 1000.0, 0.0);
        assert_eq!(s.tab_w, TAB_MAX_W);
        assert!(!s.overflow);
        assert_eq!(s.plus_x, BAR_PAD + 3.0 * TAB_MAX_W);
        assert_eq!(s.tab_x(1), BAR_PAD + TAB_MAX_W);

        // 8 tabs: they shrink to share the space.
        let s = Strip::new(8, 0.0, 1000.0, 0.0);
        let avail = 1000.0 - 2.0 * BAR_PAD - PLUS_W;
        assert!((s.tab_w - avail / 8.0).abs() < 0.01);
        assert!(!s.overflow);

        // 20 tabs: minimum width, overflow, "+" at the right end, scroll clamped.
        let s = Strip::new(20, 0.0, 1000.0, 99_999.0);
        assert_eq!(s.tab_w, TAB_MIN_W);
        assert!(s.overflow);
        assert_eq!(s.plus_x, 1000.0 - BAR_PAD - PLUS_W);
        assert!((s.scroll - (20.0 * TAB_MIN_W - avail)).abs() < 0.01);
        assert!(
            (s.tab_x(19) + s.tab_w - s.right).abs() < 0.01,
            "last tab ends at the edge"
        );
        assert_eq!(Strip::new(20, 0.0, 1000.0, -5.0).scroll, 0.0);
    }

    #[test]
    fn scroll_to_show_moves_minimally() {
        let s = Strip::new(20, 0.0, 1000.0, 0.0);
        assert_eq!(s.scroll_to_show(0), 0.0);
        assert_eq!(s.scroll_to_show(2), 0.0, "already visible");
        let avail = s.right - s.left;
        assert!((s.scroll_to_show(19) - (20.0 * TAB_MIN_W - avail)).abs() < 0.01);
        let s = Strip::new(20, 0.0, 1000.0, 900.0);
        assert_eq!(s.scroll_to_show(1), TAB_MIN_W);
    }

    #[test]
    fn window_buttons_and_free_part() {
        let bar = Rect::from_min_max(pos2(0.0, 0.0), pos2(1000.0, TABBAR_H));
        let b = caption_buttons(bar);
        assert_eq!(b[0].0, CaptionButton::Minimize);
        assert_eq!(b[2].0, CaptionButton::Close);
        assert_eq!(
            b[2].1.max,
            pos2(1000.0, TABBAR_H),
            "close sits in the corner"
        );
        assert_eq!(b[0].1.min, pos2(1000.0 - CAPTION_W, 0.0));
        assert_eq!(b[0].1.max.x, b[1].1.min.x);
        assert_eq!(b[1].1.max.x, b[2].1.min.x);
        // The tabs end before the free part, whatever their number.
        let end = strip_end(bar);
        assert_eq!(end, 1000.0 - CAPTION_W - DRAG_MIN_W);
        let s = Strip::new(30, MENU_W, end, 1e9);
        assert!(s.overflow);
        assert!(s.plus_x + PLUS_W <= end - BAR_PAD + 0.01);
        // A very narrow bar: the strip never ends left of the menu button.
        let narrow = Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, TABBAR_H));
        assert_eq!(strip_end(narrow), MENU_W);
    }

    #[test]
    fn tab_names() {
        assert_eq!(next_tab_name(&[]), "Tab 1");
        assert_eq!(next_tab_name(&["Tab 1"]), "Tab 2");
        assert_eq!(next_tab_name(&["Tab 1", "Tab 3"]), "Tab 4");
        assert_eq!(next_tab_name(&["Build", "Logs"]), "Tab 3");
        assert_eq!(next_tab_name(&["Tab 7", "x"]), "Tab 8");
        assert_eq!(next_tab_name(&["Tab x"]), "Tab 2");
    }
}
