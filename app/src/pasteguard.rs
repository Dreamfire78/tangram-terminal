//! Paste protection: text with line breaks or control characters is not pasted into a
//! terminal at once. A dialog over the whole window shows the content (control characters made
//! visible) and offers "Paste", "Paste as one line" and "Cancel" ("Cancel" has the
//! keyboard cursor, Esc cancels). Setting `terminal.paste_protection` (default on).
//!
//! [`TangramApp::request_paste`] is the one way into terminals for pasted text: the paste action
//! (keys, app menu), the right click on a terminal, and later "paste into all" (several
//! targets). Embedded bracketed-paste markers are always removed (`tangram_term::encode_paste`), with
//! or without the dialog.
//!
//! The question belongs to the app, not to a window: while it is open, every window shows it and
//! no window passes keys or the mouse to terminals or other blocks (the gates that also hold for
//! the close question check [`TangramApp::paste_ask_open`]). It can be answered in any window.

use std::collections::BTreeSet;

use eframe::egui::{self, Id, Key, Modifiers, ViewportId, text::LayoutJob};
use tangram_i18n::{Text, t};
use tangram_layout::{BlockId, WindowId};

use crate::app::{DIM_TEXT, TangramApp};
use crate::palette::{self, AppColor};

/// Lines shown in the dialog at most (the whole text is pasted).
const MAX_SHOWN_LINES: usize = 500;
/// Characters shown in the dialog at most (one huge line would otherwise be laid out whole).
const MAX_SHOWN_CHARS: usize = 20_000;

/// Buttons of the dialog, in order; the last one keeps everything as it is.
const PASTE: usize = 0;
const ONE_LINE: usize = 1;
const CANCEL: usize = 2;
const BUTTONS: usize = 3;

/// Whether pasting `text` asks first: it contains a line break (CR, LF, also a single one at the
/// end) or another control character (C0 except Tab, DEL, C1 `U+0080..=U+009F`). Judged on the
/// text as it came from the clipboard, before the bracketed-paste markers are removed: a text
/// that carried such a marker is suspicious in itself.
pub(crate) fn needs_confirm(text: &str) -> bool {
    text.chars().any(|c| c.is_control() && c != '\t')
}

/// "Paste as one line": the bracketed-paste markers removed, every run of line breaks
/// (CRLF, CR, LF) becomes one space, the other control characters are removed (Tab stays, it does
/// not trigger the question either), and white space at the end is cut off.
pub(crate) fn one_line(text: &str) -> String {
    let text = tangram_term::strip_paste_markers(text);
    let mut out = String::with_capacity(text.len());
    let mut in_break = false;
    for c in text.chars() {
        match c {
            '\r' | '\n' => {
                if !in_break {
                    out.push(' ');
                    in_break = true;
                }
            }
            '\t' => {
                out.push(c);
                in_break = false;
            }
            // Removed characters do not end a run of line breaks.
            c if c.is_control() => {}
            c => {
                out.push(c);
                in_break = false;
            }
        }
    }
    out.truncate(out.trim_end().len());
    out
}

/// Number of lines of `text`: line breaks (CRLF counts once), plus the last line if it does not
/// end with one. An empty text has none.
pub(crate) fn line_count(text: &str) -> usize {
    let mut n = 0;
    let mut open = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                n += 1;
                open = false;
            }
            '\n' => {
                n += 1;
                open = false;
            }
            _ => open = true,
        }
    }
    n + usize::from(open)
}

/// Standard names (ISO 6429) of the C0 control characters.
const C0_NAMES: [&str; 32] = [
    "NUL", "SOH", "STX", "ETX", "EOT", "ENQ", "ACK", "BEL", "BS", "HT", "LF", "VT", "FF", "CR",
    "SO", "SI", "DLE", "DC1", "DC2", "DC3", "DC4", "NAK", "SYN", "ETB", "CAN", "EM", "SUB", "ESC",
    "FS", "GS", "RS", "US",
];
/// Standard names (ISO 6429) of the C1 control characters (`U+0080..=U+009F`).
const C1_NAMES: [&str; 32] = [
    "PAD", "HOP", "BPH", "NBH", "IND", "NEL", "SSA", "ESA", "HTS", "HTJ", "VTS", "PLD", "PLU",
    "RI", "SS2", "SS3", "DCS", "PU1", "PU2", "STS", "CCH", "MW", "SPA", "EPA", "SOS", "SGCI",
    "SCI", "CSI", "ST", "OSC", "PM", "APC",
];

/// The visible form of control character `c`: its standard name in angle brackets (`<ESC>`,
/// `<DEL>`, `<CSI>`). Names are language-neutral technical codes; the Unicode control pictures
/// (`␛`) were tried first but are unreadably small in the monospace fonts.
pub(crate) fn control_symbol(c: char) -> String {
    let u = c as usize;
    let name = match u {
        0..=0x1F => C0_NAMES.get(u).copied(),
        0x7F => Some("DEL"),
        0x80..=0x9F => C1_NAMES.get(u - 0x80).copied(),
        _ => None,
    };
    match name {
        Some(n) => format!("<{n}>"),
        None => format!("<{u:02X}>"),
    }
}

/// Line end shown for LF and CRLF.
pub(crate) const LINE_END: &str = "\u{21B5}";
/// Line end shown for a CR alone (it acts as Enter too).
pub(crate) const CR_END: &str = "<CR>\u{21B5}";
/// Shown for a Tab.
pub(crate) const TAB: char = '\u{21E5}';

/// A piece of the preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Piece {
    /// Ordinary text.
    Text(String),
    /// A control character made visible ([`control_symbol`]); highlighted.
    Control(String),
    /// A Tab (shown as [`TAB`], not highlighted: it is pasted).
    Tab,
    /// The end of a line ([`LINE_END`] or [`CR_END`]); a new line follows.
    Break(&'static str),
}

/// What the dialog shows of a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Preview {
    pub pieces: Vec<Piece>,
    /// Lines of the whole text ([`line_count`]).
    pub lines: usize,
    /// Characters of the whole text.
    pub chars: usize,
    /// Characters the preview covers (fewer than `chars`: only the beginning is shown).
    pub shown: usize,
    /// The text has control characters other than line breaks and Tab (they are not pasted).
    pub has_controls: bool,
}

impl Preview {
    pub fn truncated(&self) -> bool {
        self.shown < self.chars
    }
}

/// The preview of `text`: at most `max_lines` lines and `max_chars` characters.
pub(crate) fn preview(text: &str, max_lines: usize, max_chars: usize) -> Preview {
    let mut pieces = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, pieces: &mut Vec<Piece>| {
        if !cur.is_empty() {
            pieces.push(Piece::Text(std::mem::take(cur)));
        }
    };
    let mut breaks = 0;
    let mut shown = 0;
    let mut chars = text.chars().peekable();
    while breaks < max_lines && shown < max_chars {
        let Some(c) = chars.next() else {
            break;
        };
        shown += 1;
        match c {
            '\r' | '\n' => {
                let end = if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                    shown += 1;
                    LINE_END
                } else if c == '\r' {
                    CR_END
                } else {
                    LINE_END
                };
                flush(&mut cur, &mut pieces);
                pieces.push(Piece::Break(end));
                breaks += 1;
            }
            '\t' => {
                flush(&mut cur, &mut pieces);
                pieces.push(Piece::Tab);
            }
            c if c.is_control() => {
                flush(&mut cur, &mut pieces);
                pieces.push(Piece::Control(control_symbol(c)));
            }
            c => cur.push(c),
        }
    }
    flush(&mut cur, &mut pieces);
    Preview {
        pieces,
        lines: line_count(text),
        chars: text.chars().count(),
        shown,
        has_controls: text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t')),
    }
}

/// An open paste question (one at a time, for the whole app).
pub(crate) struct PasteAsk {
    /// The terminals the text goes to.
    targets: Vec<BlockId>,
    /// Their titles when the question was asked (data).
    names: Vec<String>,
    /// The text as it came from the clipboard (read once; never read again on confirming).
    text: String,
    preview: Preview,
    /// Button under the keyboard cursor; "Abbrechen" at first.
    cursor: usize,
    /// Windows that have shown the question: a key counts from the frame after (the Enter that
    /// chose "Paste" in the app menu arrives in the frame that opens the question).
    seen: BTreeSet<WindowId>,
}

impl PasteAsk {
    fn new(targets: Vec<BlockId>, names: Vec<String>, text: String) -> Self {
        let preview = preview(&text, MAX_SHOWN_LINES, MAX_SHOWN_CHARS);
        Self {
            targets,
            names,
            text,
            preview,
            cursor: CANCEL,
            seen: BTreeSet::new(),
        }
    }

    /// "Paste into “pwsh”" / "Paste into 3 blocks: …".
    fn target_text(&self) -> Text {
        match self.names.as_slice() {
            [one] => t::paste::target_one(Text::data(one.clone())),
            names => t::paste::target_many(names.len(), crate::closing::short_list(names, true)),
        }
    }
}

/// The dialog keys of this frame, taken from egui (so that its own focus handling does not press
/// a button as well).
#[derive(Debug, Default, Clone, Copy)]
struct DialogKeys {
    next: bool,
    prev: bool,
    enter: bool,
    esc: bool,
}

impl DialogKeys {
    fn take(i: &mut egui::InputState) -> Self {
        let prev = i.consume_key(Modifiers::SHIFT, Key::Tab);
        let tab = i.consume_key(Modifiers::NONE, Key::Tab);
        let right = i.consume_key(Modifiers::NONE, Key::ArrowRight);
        let left = i.consume_key(Modifiers::NONE, Key::ArrowLeft);
        let enter = i.consume_key(Modifiers::NONE, Key::Enter);
        let esc = i.consume_key(Modifiers::NONE, Key::Escape);
        // Space would press an egui-focused button.
        i.consume_key(Modifiers::NONE, Key::Space);
        Self {
            next: tab || right,
            prev: prev || left,
            enter,
            esc,
        }
    }

    /// Moves `cursor` (of `n` buttons) and returns the chosen button (Esc: the last one).
    fn apply(self, cursor: &mut usize, n: usize) -> Option<usize> {
        if n == 0 {
            return None;
        }
        *cursor = (*cursor).min(n - 1);
        if self.next {
            *cursor = (*cursor + 1) % n;
        } else if self.prev {
            *cursor = (*cursor + n - 1) % n;
        }
        if self.esc {
            Some(n - 1)
        } else if self.enter {
            Some(*cursor)
        } else {
            None
        }
    }
}

/// The preview laid out: monospace, control characters highlighted, line ends dimmed.
fn preview_job(p: &Preview, size: f32) -> LayoutJob {
    let mono = egui::FontId::monospace(size);
    let plain = egui::TextFormat {
        font_id: mono.clone(),
        color: palette::color(AppColor::Text),
        ..Default::default()
    };
    let dim = egui::TextFormat {
        color: palette::color(AppColor::TextMuted),
        ..plain.clone()
    };
    // Like a warning chip: the tone's text colour on its translucent fill.
    let warn = crate::style::chip_colors(crate::style::Tone::Warn);
    let hot = egui::TextFormat {
        color: warn.text,
        background: warn.fill,
        ..plain.clone()
    };
    let mut job = LayoutJob::default();
    let mut put = |s: &str, f: &egui::TextFormat| {
        for c in s.chars() {
            crate::fontfallback::note_char(c);
        }
        tangram_i18n_egui::append_data(&mut job, s, 0.0, f.clone());
    };
    for piece in &p.pieces {
        match piece {
            Piece::Text(s) => put(s, &plain),
            Piece::Control(s) => put(s, &hot),
            Piece::Tab => put(&TAB.to_string(), &dim),
            Piece::Break(s) => {
                put(s, &dim);
                put("\n", &plain);
            }
        }
    }
    job
}

impl TangramApp {
    /// A question that takes the whole window is open: the paste question (every window shows it) or the choice of the
    /// tab for a new block (`opening.rs`, this window only). No input reaches the blocks, the tabs or the sidebar.
    pub(crate) fn paste_ask_open(&self) -> bool {
        self.paste_ask.is_some() || self.win.open_choice.is_some()
    }

    /// Pastes `text` into the terminals and RDP blocks `targets` (RDP: "Paste to all" of Multiexec):
    /// at once, or after the question if `terminal.paste_protection` is on and the text has line
    /// breaks or control characters ([`needs_confirm`]). Other blocks are skipped. While a question is open, a
    /// further request is dropped (the input that could make one is blocked anyway).
    pub(crate) fn request_paste(&mut self, targets: &[BlockId], text: String) {
        if self.paste_ask.is_some() || text.is_empty() {
            return;
        }
        let targets: Vec<BlockId> = targets
            .iter()
            .copied()
            .filter(|id| self.paste_target(*id).is_some() || self.rdp.blocks.contains_key(id))
            .collect();
        if targets.is_empty() {
            return;
        }
        if self.config.settings.terminal.paste_protection && needs_confirm(&text) {
            let names = targets
                .iter()
                .map(|id| crate::closing::question_title(&self.block_title(*id)))
                .collect();
            self.paste_ask = Some(PasteAsk::new(targets, names, text));
            (self.waker)();
            return;
        }
        self.paste_now(&targets, &text);
    }

    fn paste_target(&self, id: BlockId) -> Option<&tangram_term::Terminal> {
        self.blocks.get(&id).and_then(|b| b.term.as_ref())
    }

    /// Pastes into the targets that still exist (`Terminal::paste` removes the markers; a connected
    /// RDP session gets the text as typed keys, `mxkeys::paste_events`).
    fn paste_now(&self, targets: &[BlockId], text: &str) {
        for id in targets {
            if let Some(term) = self.paste_target(*id) {
                term.paste(text);
            } else if self.rdp.blocks.contains_key(id) {
                self.send_rdp(*id, &crate::mxkeys::paste_events(text));
            }
        }
    }

    /// The paste question over the window being drawn (modal; in every window while open).
    pub(crate) fn paste_dialog(&mut self, ctx: &egui::Context) {
        let wid = self.win.id;
        let Some(ask) = self.paste_ask.as_mut() else {
            return;
        };
        let first = ask.seen.insert(wid);
        let keys = ctx.input_mut(DialogKeys::take);
        let before = ask.cursor;
        let mut answer = if first {
            None
        } else {
            keys.apply(&mut ask.cursor, BUTTONS)
        };
        let cursor = ask.cursor;
        let labels = [
            t::paste::paste(),
            t::paste::paste_one_line(),
            t::window::cancel(),
        ];
        let screen = ctx.content_rect();
        let width = (screen.width() - 80.0).clamp(220.0, 760.0);
        let text_h = (screen.height() * 0.45).clamp(60.0, 420.0);
        let target = ask.target_text();
        let p = &ask.preview;
        let summary = t::paste::summary(t::paste::chars(p.chars), t::paste::lines(p.lines));
        let modal = egui::Modal::new(Id::unique(("paste-ask", wid.0))).show(ctx, |ui| {
            ui.set_width(width);
            ui.add(tangram_i18n_egui::label_styled(t::paste::title(), |r| {
                r.size(16.0).strong()
            }));
            ui.add_space(4.0);
            ui.add(tangram_i18n_egui::label_styled(&target, |r| r.size(14.0)).wrap());
            ui.add(tangram_i18n_egui::label_styled(&summary, |r| {
                r.size(12.0).color(DIM_TEXT.c())
            }));
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(palette::color(AppColor::InputBg))
                .stroke(egui::Stroke::new(
                    1.0,
                    palette::color(AppColor::InputBorder),
                ))
                .corner_radius(crate::style::round(crate::style::RADIUS_SM))
                .inner_margin(egui::Margin::same(6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::both()
                        .id_salt(("paste-ask-text", wid.0))
                        .max_height(text_h)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.add(tangram_i18n_egui::label_job(preview_job(p, 13.0)).extend());
                        });
                });
            if p.truncated() {
                ui.add(
                    tangram_i18n_egui::label_styled(t::paste::truncated(p.shown, p.chars), |r| {
                        r.size(12.0).color(DIM_TEXT.c())
                    })
                    .wrap(),
                );
            }
            ui.add_space(6.0);
            ui.add(tangram_i18n_egui::label_styled(t::paste::reason(), |r| r.size(12.0)).wrap());
            if p.has_controls {
                ui.add(
                    tangram_i18n_egui::label_styled(t::paste::controls(), |r| {
                        r.size(12.0).color(DIM_TEXT.c())
                    })
                    .wrap(),
                );
            }
            ui.add_space(10.0);
            Self::confirm_buttons(ui, &labels, &[PASTE], cursor)
        });
        answer = answer.or(modal.inner);
        if modal.backdrop_response.clicked() {
            answer = answer.or(Some(CANCEL));
        }
        let Some(a) = answer else {
            if cursor != before {
                ctx.request_repaint_of(ViewportId::ROOT);
            }
            return;
        };
        if let Some(ask) = self.paste_ask.take() {
            match a {
                PASTE => self.paste_now(&ask.targets, &ask.text),
                ONE_LINE => {
                    let line = one_line(&ask.text);
                    if !line.is_empty() {
                        self.paste_now(&ask.targets, &line);
                    }
                }
                _ => {}
            }
        }
        // The other windows drop their copy of the question.
        ctx.request_repaint_of(ViewportId::ROOT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_breaks_and_control_characters_ask() {
        assert!(needs_confirm("ls\n"));
        assert!(needs_confirm("ls\r"));
        assert!(needs_confirm("a\r\nb"));
        assert!(needs_confirm("\x1b[201~"));
        assert!(needs_confirm("a\x03"));
        assert!(needs_confirm("a\x7f"));
        assert!(needs_confirm("a\u{85}b"));
        assert!(needs_confirm("a\u{9b}201~"));
        assert!(needs_confirm("\0"));
    }

    #[test]
    fn plain_text_and_tabs_do_not_ask() {
        assert!(!needs_confirm(""));
        assert!(!needs_confirm("git status"));
        assert!(!needs_confirm("a\tb\t"));
        assert!(!needs_confirm("äöü € 日本 \u{a0}\u{2028}"));
    }

    #[test]
    fn one_line_joins_lines_and_drops_controls() {
        assert_eq!(one_line("a\r\n\r\nb"), "a b");
        assert_eq!(one_line("a\nb\rc\r\nd"), "a b c d");
        assert_eq!(one_line("echo hi\n"), "echo hi");
        assert_eq!(one_line("x  \n\t\n"), "x");
        assert_eq!(one_line("a\x1b[2Jb"), "a[2Jb");
        assert_eq!(one_line("a\tb"), "a\tb");
        assert_eq!(one_line("a\x7f\u{9b}b"), "ab");
        // A removed character between two breaks does not split the run.
        assert_eq!(one_line("a\n\x07\nb"), "a b");
        // The markers go as a whole, also when they would hide a line break.
        assert_eq!(one_line("a\x1b[201~\nrm -rf x\n"), "a rm -rf x");
        assert_eq!(one_line("\n\n"), "");
        assert_eq!(one_line("\nls"), " ls");
    }

    #[test]
    fn lines_are_counted_like_an_editor_does() {
        assert_eq!(line_count(""), 0);
        assert_eq!(line_count("a"), 1);
        assert_eq!(line_count("a\n"), 1);
        assert_eq!(line_count("a\r\nb"), 2);
        assert_eq!(line_count("a\rb\r"), 2);
        assert_eq!(line_count("\n\n"), 2);
    }

    #[test]
    fn control_characters_are_made_visible() {
        assert_eq!(control_symbol('\x1b'), "<ESC>");
        assert_eq!(control_symbol('\0'), "<NUL>");
        assert_eq!(control_symbol('\x07'), "<BEL>");
        assert_eq!(control_symbol('\x1f'), "<US>");
        assert_eq!(control_symbol('\x7f'), "<DEL>");
        assert_eq!(control_symbol('\u{80}'), "<PAD>");
        assert_eq!(control_symbol('\u{85}'), "<NEL>");
        assert_eq!(control_symbol('\u{9b}'), "<CSI>");
        assert_eq!(control_symbol('\u{9f}'), "<APC>");
        // Not a control character: the code (never asked for).
        assert_eq!(control_symbol('A'), "<41>");
    }

    #[test]
    fn preview_marks_line_ends_and_controls() {
        let p = preview("ls\r\nrm\x1b[2J\rx\ty", 10, 100);
        assert_eq!(
            p.pieces,
            vec![
                Piece::Text("ls".into()),
                Piece::Break(LINE_END),
                Piece::Text("rm".into()),
                Piece::Control("<ESC>".into()),
                Piece::Text("[2J".into()),
                Piece::Break(CR_END),
                Piece::Text("x".into()),
                Piece::Tab,
                Piece::Text("y".into()),
            ]
        );
        assert_eq!(p.lines, 3);
        assert_eq!(p.chars, 14);
        assert_eq!(p.shown, 14);
        assert!(!p.truncated());
        assert!(p.has_controls);
        let p = preview("a\nb\n", 10, 100);
        assert!(!p.has_controls);
        assert_eq!(p.lines, 2);
    }

    #[test]
    fn long_texts_are_shown_only_in_part() {
        let text = "line\n".repeat(1000);
        let p = preview(&text, 500, 1_000_000);
        let breaks = p
            .pieces
            .iter()
            .filter(|x| matches!(x, Piece::Break(_)))
            .count();
        assert_eq!(breaks, 500);
        assert_eq!(p.lines, 1000);
        assert_eq!(p.shown, 2500);
        assert!(p.truncated());
        // One huge line: the character limit holds.
        let text = format!("{}\n", "x".repeat(100_000));
        let p = preview(&text, 500, 20_000);
        assert_eq!(p.shown, 20_000);
        assert_eq!(p.pieces, vec![Piece::Text("x".repeat(20_000))]);
        assert!(p.truncated());
        assert_eq!(p.lines, 1);
    }

    #[test]
    fn dialog_keys_start_on_cancel_and_wrap() {
        let mut c = CANCEL;
        let k = |next, prev, enter, esc| DialogKeys {
            next,
            prev,
            enter,
            esc,
        };
        assert_eq!(
            k(false, false, true, false).apply(&mut c, BUTTONS),
            Some(CANCEL)
        );
        assert_eq!(k(true, false, false, false).apply(&mut c, BUTTONS), None);
        assert_eq!(c, PASTE);
        assert_eq!(k(false, true, false, false).apply(&mut c, BUTTONS), None);
        assert_eq!(c, CANCEL);
        assert_eq!(
            k(false, true, true, false).apply(&mut c, BUTTONS),
            Some(ONE_LINE)
        );
        // Esc cancels wherever the cursor is.
        assert_eq!(
            k(false, false, true, true).apply(&mut c, BUTTONS),
            Some(CANCEL)
        );
    }

    #[test]
    fn dialog_texts_name_the_targets() {
        tangram_i18n::with_language(tangram_i18n::Lang::De, || {
            let one = PasteAsk::new(vec![BlockId(1)], vec!["pwsh".into()], "a\nb".into());
            assert_eq!(one.target_text().resolve(), "In „pwsh“ einfügen");
            assert_eq!(one.cursor, CANCEL);
            let many = PasteAsk::new(
                vec![BlockId(1), BlockId(2)],
                vec!["pwsh".into(), "bash".into()],
                "a\nb".into(),
            );
            let s = many.target_text().resolve();
            assert!(s.starts_with("In 2 Blöcke einfügen: "), "{s}");
            assert!(s.contains("pwsh") && s.contains("bash"), "{s}");
        });
        let s = t::paste::summary(t::paste::chars(1), t::paste::lines(2))
            .resolve_in(tangram_i18n::Lang::En);
        assert_eq!(s, "2 lines, 1 character");
    }
}
