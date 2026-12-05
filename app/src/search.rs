//! Search bar of a terminal block (`term:find`, Alt+F): text, case and regex switches, all
//! matches on screen highlighted, the current one stronger, Enter/F3 and Shift+Enter/Shift+F3
//! jump (the scrollback follows), Esc closes, counter "3/17". The search itself runs in
//! `tangram-term` ([`tangram_term::Terminal::search`]); it is redone when the query changes and, at
//! most every [`RESEARCH_INTERVAL`], when the terminal content changed.

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, FontFamily, FontId, Id, Pos2, Rect, Sense, Stroke, StrokeKind, pos2, vec2,
};
use tangram_layout::BlockId;
use tangram_term::{SearchMatch, SearchQuery, Terminal, Viewport};

use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText};

use crate::palette::{AppColor, Tok};
use crate::render::Metrics;
use crate::style;

/// Most matches collected (the counter then shows "10000+").
const MAX_MATCHES: usize = 10_000;
/// Minimum time between two searches caused by new output.
const RESEARCH_INTERVAL: Duration = Duration::from_millis(300);

const BAR_BG: Tok = Tok(AppColor::MenuBg);
const BORDER: Tok = Tok(AppColor::InputBorder);
const TEXT: Tok = Tok(AppColor::Text);
const DIM: Tok = Tok(AppColor::TextSecondary);
const ERROR: Tok = Tok(AppColor::ErrorText);
const HOVER: Tok = Tok(AppColor::ButtonHover);
/// Translucent yellow (premultiplied) for all matches, orange for the current one.
const MATCH_BG: Tok = Tok(AppColor::SearchMatch);
const CURRENT_BG: Tok = Tok(AppColor::SearchCurrent);
const CURRENT_BORDER: Tok = Tok(AppColor::SearchCurrentBorder);

/// Result of a key press for the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarKey {
    /// The bar used the key.
    Handled,
    /// Close the bar.
    Close,
    /// Not a key of the bar (shortcuts may still use it; never the terminal).
    Ignored,
}

/// The open search bar of one block.
#[derive(Debug, Clone)]
pub struct SearchBar {
    /// Block searched in.
    pub block: BlockId,
    /// Keyboard input goes to the bar (otherwise to the terminal; Alt+F focuses again).
    pub focused: bool,
    query: SearchQuery,
    matches: Vec<SearchMatch>,
    truncated: bool,
    /// Invalid regular expression.
    error: bool,
    current: Option<usize>,
    /// The query changed: search now and jump to the nearest match.
    dirty: bool,
    /// Jump to the current match after the next search.
    jump: bool,
    searched_version: u64,
    searched_at: Option<Instant>,
}

impl SearchBar {
    /// Opens an empty, focused bar.
    pub fn new(block: BlockId) -> Self {
        Self {
            block,
            focused: true,
            query: SearchQuery::default(),
            matches: Vec::new(),
            truncated: false,
            error: false,
            current: None,
            dirty: false,
            jump: false,
            searched_version: 0,
            searched_at: None,
        }
    }

    /// The query.
    #[cfg(test)]
    pub fn query(&self) -> &SearchQuery {
        &self.query
    }

    /// Typed or pasted text (control characters are dropped; line breaks end the text).
    pub fn text(&mut self, text: &str) {
        let line = text.lines().next().unwrap_or_default();
        let before = self.query.text.len();
        self.query
            .text
            .extend(line.chars().filter(|c| !c.is_control()));
        if self.query.text.len() != before {
            self.dirty = true;
        }
    }

    pub fn toggle_case(&mut self) {
        self.query.case_sensitive = !self.query.case_sensitive;
        self.dirty = true;
    }

    pub fn toggle_regex(&mut self) {
        self.query.regex = !self.query.regex;
        self.dirty = true;
    }

    /// A key press while the bar has the keyboard.
    pub fn key(&mut self, key: egui::Key, mods: egui::Modifiers) -> BarKey {
        let plain = !mods.ctrl && !mods.alt;
        match key {
            egui::Key::Escape if plain => BarKey::Close,
            egui::Key::Enter | egui::Key::F3 if plain => {
                self.step(!mods.shift);
                BarKey::Handled
            }
            // Like VS Code: Alt+C case, Alt+R regular expression.
            egui::Key::C if mods.alt && !mods.ctrl => {
                self.toggle_case();
                BarKey::Handled
            }
            egui::Key::R if mods.alt && !mods.ctrl => {
                self.toggle_regex();
                BarKey::Handled
            }
            _ => BarKey::Ignored,
        }
    }

    /// Next (`forward`, downwards) or previous match, wrapping around; the view follows.
    pub fn step(&mut self, forward: bool) {
        let n = self.matches.len();
        if n == 0 {
            return;
        }
        self.current = Some(match self.current {
            None if forward => 0,
            None => n - 1,
            Some(i) if forward => (i + 1) % n,
            Some(i) => (i + n - 1) % n,
        });
        self.jump = true;
    }

    /// Runs the search if needed and scrolls to the current match after a jump. Returns when
    /// to look again (output arrived, but the last search was too recent).
    pub fn update(&mut self, term: &Terminal, now: Instant) -> Option<Duration> {
        let version = term.content_version();
        let stale = version != self.searched_version;
        let since = self
            .searched_at
            .map_or(Duration::MAX, |t| now.saturating_duration_since(t));
        let mut wait = None;
        if self.dirty || (stale && since >= RESEARCH_INTERVAL) {
            self.run(term, version, now);
        } else if stale {
            wait = Some(RESEARCH_INTERVAL - since);
        }
        if std::mem::take(&mut self.jump)
            && let Some(m) = self.current.and_then(|i| self.matches.get(i))
        {
            term.scroll_to_match(m);
        }
        wait
    }

    fn run(&mut self, term: &Terminal, version: u64, now: Instant) {
        let fresh = std::mem::take(&mut self.dirty);
        let previous = self.current.and_then(|i| self.matches.get(i)).copied();
        self.searched_version = version;
        self.searched_at = Some(now);
        match term.search(&self.query, MAX_MATCHES) {
            Ok(r) => {
                self.matches = r.matches;
                self.truncated = r.truncated;
                self.error = false;
            }
            Err(_) => {
                self.matches.clear();
                self.truncated = false;
                self.error = true;
            }
        }
        self.current = if fresh {
            // New query: the last match above the bottom of the view (the newest one visible).
            self.jump = true;
            initial_match(&self.matches, &term.viewport())
        } else {
            // New output: stay on the same match (or the next one after it).
            previous.and_then(|p| {
                self.matches
                    .iter()
                    .position(|m| m.start >= p.start)
                    .or(self.matches.len().checked_sub(1))
            })
        };
    }

    /// Counter text such as `3/17`, `0/0`, `5/10000+`.
    pub fn counter(&self) -> Text {
        if self.error {
            return t::search::bad_regex();
        }
        let plus = if self.truncated { "+" } else { "" };
        let cur = self.current.map_or(0, |i| i + 1);
        // Numbers only: data.
        Text::data(format!("{cur}/{}{plus}", self.matches.len()))
    }

    /// Highlights the matches on screen (call after the terminal content is drawn).
    pub fn paint_highlights(
        &self,
        painter: &egui::Painter,
        origin: Pos2,
        m: &Metrics,
        view: &Viewport,
    ) {
        let top = view.history_size.saturating_sub(view.display_offset);
        let bottom = top + view.screen_lines;
        // Matches are sorted; skip those above the view quickly.
        let first = self.matches.partition_point(|x| x.end.line < top);
        for (i, mat) in self.matches.iter().enumerate().skip(first) {
            if mat.start.line >= bottom {
                break;
            }
            let current = self.current == Some(i);
            for (line, c0, c1) in mat.visible_spans(view) {
                let r = Rect::from_min_size(
                    origin + vec2(c0 as f32 * m.cell_w, line as f32 * m.cell_h),
                    vec2((c1 + 1 - c0) as f32 * m.cell_w, m.cell_h),
                );
                if current {
                    painter.rect_filled(r, 0.0, CURRENT_BG);
                    painter.rect_stroke(
                        r,
                        0.0,
                        Stroke::new(1.0, CURRENT_BORDER),
                        StrokeKind::Inside,
                    );
                } else {
                    painter.rect_filled(r, 0.0, MATCH_BG);
                }
            }
        }
    }

    /// Draws the bar in the top right corner of `body` and handles its buttons. Returns
    /// what the buttons asked for and the area the bar covers (clicks there do not reach the
    /// terminal). A press in the block outside the bar gives the keyboard back to the
    /// terminal; a press on the bar takes it.
    pub fn paint(
        &mut self,
        ui: &egui::Ui,
        body: Rect,
        area: Rect,
        active: bool,
    ) -> (BarClick, Rect) {
        let width = (body.width() - 12.0).clamp(160.0, 420.0);
        let h = 28.0;
        // In a narrow block the bar reaches over its neighbours, but stays in the window.
        let rect =
            crate::fit::place(body, area, vec2(width, h), crate::fit::HAlign::Right, 6.0).rect;
        let p = ui.painter();
        p.rect_filled(rect, style::round(style::RADIUS), BAR_BG);
        p.rect_stroke(
            rect,
            style::round(style::RADIUS),
            Stroke::new(
                1.0,
                if self.focused {
                    crate::style::accent()
                } else {
                    BORDER.c()
                },
            ),
            StrokeKind::Inside,
        );

        // Buttons from the right: close, next, previous, regex, case.
        let bsize = 22.0;
        let mut x = rect.max.x - 3.0;
        let mut button = |label: &str, tip: Text, on: Option<bool>, key: &str| -> bool {
            let r = Rect::from_min_size(pos2(x - bsize, rect.min.y + 3.0), vec2(bsize, bsize));
            x -= bsize + 2.0;
            let resp = ui
                .interact(r, Id::unique(("search-btn", self.block, key)), Sense::CLICK)
                .on_hover_t(tip);
            if on == Some(true) {
                p.rect_filled(
                    r,
                    style::round(style::RADIUS_SM),
                    Tok(AppColor::SelectionBg),
                );
            } else if resp.hovered() {
                p.rect_filled(r, style::round(style::RADIUS_SM), HOVER);
            }
            // "@name" is a Font Awesome icon, anything else is drawn as text.
            if let Some(icon) = label.strip_prefix('@') {
                crate::icons::paint(p, icon, r.center(), 12.0, TEXT.c());
            } else {
                // A symbol (".*", "Aa"), not a word.
                p.text_t(
                    r.center(),
                    Align2::CENTER_CENTER,
                    Text::data(label),
                    FontId::new(12.5, FontFamily::Monospace),
                    TEXT.c(),
                );
            }
            resp.clicked()
        };
        let close = button("@xmark", t::search::close(), None, "close");
        let next = button("@arrow-down", t::search::next(), None, "next");
        let prev = button("@arrow-up", t::search::previous(), None, "prev");
        let regex = button(".*", t::search::regex(), Some(self.query.regex), "regex");
        let case = button(
            "Aa",
            t::search::case(),
            Some(self.query.case_sensitive),
            "case",
        );
        let changed = next || prev || regex || case;
        if next {
            self.step(true);
        }
        if prev {
            self.step(false);
        }
        if regex {
            self.toggle_regex();
        }
        if case {
            self.toggle_case();
        }

        // Counter, then the text field filling the rest.
        let font = FontId::new(13.0, FontFamily::Proportional);
        let counter = self.counter();
        let counter_color =
            if self.error || (self.matches.is_empty() && !self.query.text.is_empty()) {
                ERROR
            } else {
                DIM
            };
        let cg = p.layout_no_wrap_t(
            counter,
            FontId::new(12.0, FontFamily::Proportional),
            counter_color.c(),
        );
        let cx = x - 4.0 - cg.size().x;
        p.galley(
            pos2(cx, rect.center().y - cg.size().y / 2.0),
            cg,
            counter_color.c(),
        );

        let field = Rect::from_min_max(
            pos2(rect.min.x + 6.0, rect.min.y + 4.0),
            pos2(cx - 6.0, rect.max.y - 4.0),
        );
        // The text is egui's text field (like the other input fields: Windows menu,
        // Ctrl+A/C/X/V/Z, word steps); it has the keyboard while the bar is focused.
        let fid = Id::unique(("search-field", self.block));
        let owner = Id::unique(("search-bar", self.block));
        let mut wui = crate::inputs::child_ui(ui, owner, field, field);
        let resp = wui.put(
            field,
            crate::inputs::Field::new(
                fid,
                tangram_i18n_egui::hint_text(
                    egui::TextEdit::singleline(&mut self.query.text),
                    t::search::hint(),
                )
                .font(font)
                .min_size(field.size()),
            ),
        );
        if resp.changed() {
            self.dirty = true;
        }
        // Only while its block has the keyboard: another block's keys must not go to this field.
        let want = if self.focused && active {
            crate::inputs::Want::Field(fid)
        } else {
            crate::inputs::Want::Nothing
        };
        crate::inputs::sync_focus(ui.ctx(), owner, &[fid], want);

        // Keyboard focus follows presses in the block.
        let press = ui.input(|i| {
            i.pointer
                .any_pressed()
                .then(|| i.pointer.interact_pos())
                .flatten()
        });
        if let Some(pos) = press {
            if rect.contains(pos) {
                self.focused = true;
            } else if body.contains(pos) {
                self.focused = false;
            }
        }
        let click = if close {
            BarClick::Close
        } else if changed {
            BarClick::Changed
        } else {
            BarClick::None
        };
        (click, rect)
    }
}

/// What a click on the bar's buttons did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarClick {
    None,
    /// Query or current match changed (redraw to search / jump).
    Changed,
    /// Close the bar.
    Close,
}

/// The match to start with: the last one that begins at or above the bottom line of the view,
/// otherwise the first one.
fn initial_match(matches: &[SearchMatch], view: &Viewport) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    let bottom = (view.history_size + view.screen_lines)
        .saturating_sub(view.display_offset)
        .saturating_sub(1);
    let after = matches.partition_point(|m| m.start.line <= bottom);
    Some(after.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_term::BufferPos;

    fn m(line: usize, col: usize) -> SearchMatch {
        SearchMatch {
            start: BufferPos::new(line, col),
            end: BufferPos::new(line, col + 2),
        }
    }

    fn bar_with(matches: Vec<SearchMatch>) -> SearchBar {
        let mut b = SearchBar::new(BlockId(1));
        b.matches = matches;
        b
    }

    #[test]
    fn typing_editing_and_toggles() {
        let mut b = SearchBar::new(BlockId(1));
        let none = egui::Modifiers::NONE;
        b.text("abc\u{7}");
        assert_eq!(b.query().text, "abc");
        b.text("x\r\ny");
        assert_eq!(b.query().text, "abcx");
        // Editing keys are the text field's (egui), not the bar's.
        assert_eq!(b.key(egui::Key::Backspace, none), BarKey::Ignored);
        assert_eq!(b.key(egui::Key::V, egui::Modifiers::CTRL), BarKey::Ignored);
        assert_eq!(b.query().text, "abcx");
        assert_eq!(b.key(egui::Key::C, egui::Modifiers::ALT), BarKey::Handled);
        assert!(b.query().case_sensitive);
        assert_eq!(b.key(egui::Key::R, egui::Modifiers::ALT), BarKey::Handled);
        assert!(b.query().regex);
        assert_eq!(b.key(egui::Key::Escape, none), BarKey::Close);
        assert_eq!(b.key(egui::Key::D, egui::Modifiers::ALT), BarKey::Ignored);
        assert_eq!(b.key(egui::Key::A, none), BarKey::Ignored);
    }

    #[test]
    fn stepping_wraps_and_counter() {
        let mut b = bar_with(vec![m(0, 0), m(3, 1), m(7, 4)]);
        assert_eq!(b.counter().resolve_in(tangram_i18n::Lang::De), "0/3");
        b.step(true);
        assert_eq!(b.counter().resolve_in(tangram_i18n::Lang::De), "1/3");
        b.step(false);
        assert_eq!(b.counter().resolve_in(tangram_i18n::Lang::De), "3/3");
        b.step(true);
        assert_eq!(b.counter().resolve_in(tangram_i18n::Lang::De), "1/3");
        assert_eq!(
            b.key(egui::Key::Enter, egui::Modifiers::NONE),
            BarKey::Handled
        );
        assert_eq!(b.counter().resolve_in(tangram_i18n::Lang::De), "2/3");
        b.key(egui::Key::F3, egui::Modifiers::SHIFT);
        assert_eq!(b.counter().resolve_in(tangram_i18n::Lang::De), "1/3");
        b.truncated = true;
        assert_eq!(b.counter().resolve_in(tangram_i18n::Lang::De), "1/3+");
        b.error = true;
        assert_eq!(
            b.counter().resolve_in(tangram_i18n::Lang::De),
            "Ungültiger Ausdruck"
        );
        let mut e = bar_with(vec![]);
        e.step(true);
        assert_eq!(e.counter().resolve_in(tangram_i18n::Lang::De), "0/0");
    }

    #[test]
    fn initial_match_is_newest_visible() {
        let ms = vec![m(0, 0), m(10, 0), m(50, 0), m(120, 0)];
        // Live screen: history 100, 30 lines -> bottom line 129: the last match.
        let live = Viewport {
            display_offset: 0,
            history_size: 100,
            screen_lines: 30,
            columns: 80,
        };
        assert_eq!(initial_match(&ms, &live), Some(3));
        // Scrolled up 60 lines: view 40..69 -> match at 50.
        let up = Viewport {
            display_offset: 60,
            ..live
        };
        assert_eq!(initial_match(&ms, &up), Some(2));
        // At the very top: view 0..29 -> match at 10.
        let top = Viewport {
            display_offset: 100,
            ..live
        };
        assert_eq!(initial_match(&ms, &top), Some(1));
        assert_eq!(initial_match(&[], &live), None);
        // Nothing at or above the view: the first match.
        assert_eq!(initial_match(&[m(200, 0)], &top), Some(0));
    }
}
