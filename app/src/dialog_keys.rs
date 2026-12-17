//! Key hints of the questions and dialogs: one line such as "Enter: Save · Esc: Cancel · Tab: next".
//!
//! A question builds its hints from the same state its key handling uses (which button the keyboard is on,
//! which action Esc runs), so a hint never promises something else than the key does. The key names come
//! from `tangram-config` ([`Key::label`], [`KeyCombo::label`]) and follow the language; the actions are the
//! labels of the buttons the keys press.

use eframe::egui;
use tangram_config::{Key, KeyCombo};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::PainterText;

/// One key of a question and what it does.
#[derive(Debug, Clone)]
pub(crate) struct KeyHint {
    pub key: Text,
    pub does: Text,
}

impl KeyHint {
    /// The key `key` (as egui reports it to the handling) does `does`.
    pub fn new(key: egui::Key, does: Text) -> Self {
        Self {
            key: config_key(key).label(),
            does,
        }
    }

    /// Ctrl+C copies the selected text.
    pub fn copy(does: Text) -> Self {
        let key = match "Ctrl+C".parse::<KeyCombo>() {
            Ok(combo) => combo.label(),
            // Not reachable (fixed name); then the bare letter, which is data like any key name.
            Err(_) => Text::data("C"),
        };
        Self { key, does }
    }

    /// The hint as shown: "Enter: Save".
    pub fn text(&self) -> Text {
        t::dialog::hint_item(self.does.clone(), self.key.clone())
    }
}

/// The hints in one line, in the given order (none: no line).
pub(crate) fn line(hints: &[KeyHint]) -> Option<Text> {
    hints.iter().map(KeyHint::text).reduce(t::dialog::hint_join)
}

/// What a key does in a question with two buttons (the action first, then "keep everything as it is"), where
/// the keyboard (`focus`: 0 or 1) is on one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TwoKey {
    /// Answers: `true` runs the action, `false` keeps everything.
    Answer(bool),
    /// Moves the keyboard to the other button.
    Switch,
}

/// The one key table of the questions with two buttons: Esc keeps, Tab and the arrow keys switch, Enter and
/// Space press the button with the keyboard. The handling and [`two_hints`] both read it.
pub(crate) fn two_key(key: egui::Key, focus: usize) -> Option<TwoKey> {
    match key {
        egui::Key::Escape => Some(TwoKey::Answer(false)),
        egui::Key::Tab
        | egui::Key::ArrowLeft
        | egui::Key::ArrowRight
        | egui::Key::ArrowUp
        | egui::Key::ArrowDown => Some(TwoKey::Switch),
        egui::Key::Enter | egui::Key::Space => Some(TwoKey::Answer(focus == 0)),
        _ => None,
    }
}

/// The hints of a question with two buttons: Enter (the button with the keyboard), Esc, Tab.
pub(crate) fn two_hints(ok: &Text, keep: &Text, focus: usize) -> Vec<KeyHint> {
    [egui::Key::Enter, egui::Key::Escape, egui::Key::Tab]
        .into_iter()
        .filter_map(|key| {
            let does = match two_key(key, focus)? {
                TwoKey::Answer(true) => ok.clone(),
                TwoKey::Answer(false) => keep.clone(),
                TwoKey::Switch => t::dialog::hint_next(),
            };
            Some(KeyHint::new(key, does))
        })
        .collect()
}

/// The keyboard of a question with a row of `n` buttons (the last one keeps everything as it is): Tab and
/// the right arrow move on, Shift+Tab and the left arrow move back (round), Enter presses the button with the
/// keyboard, Esc the last one. Returns the pressed button. The handling and [`index_hints`] both use it.
pub(crate) fn step_index(
    cursor: &mut usize,
    n: usize,
    (next, prev, enter, esc): (bool, bool, bool, bool),
) -> Option<usize> {
    if n == 0 {
        return None;
    }
    *cursor = (*cursor).min(n - 1);
    if next {
        *cursor = (*cursor + 1) % n;
    } else if prev {
        *cursor = (*cursor + n - 1) % n;
    }
    if esc {
        Some(n - 1)
    } else if enter {
        Some(*cursor)
    } else {
        None
    }
}

/// The hints of a question with a row of buttons (`labels`, the keyboard on `cursor`), found by pressing the
/// keys in [`step_index`]: Enter, Esc and, with more than one button, Tab.
pub(crate) fn index_hints(labels: &[Text], cursor: usize) -> Vec<KeyHint> {
    let n = labels.len();
    let press = |keys| step_index(&mut cursor.clone(), n, keys);
    let mut out = Vec::new();
    if let Some(l) = press((false, false, true, false)).and_then(|i| labels.get(i)) {
        out.push(KeyHint::new(egui::Key::Enter, l.clone()));
    }
    if let Some(l) = press((false, false, false, true)).and_then(|i| labels.get(i)) {
        out.push(KeyHint::new(egui::Key::Escape, l.clone()));
    }
    // Tab moves the keyboard (when it can go anywhere else).
    let mut moved = cursor.min(n.saturating_sub(1));
    let before = moved;
    step_index(&mut moved, n, (true, false, false, false));
    if n > 0 && moved != before {
        out.push(KeyHint::new(egui::Key::Tab, t::dialog::hint_next()));
    }
    out
}

/// The hints laid out in one small text under a question (wrapped at `wrap`); none when there is no hint.
pub(crate) fn layout(
    p: &egui::Painter,
    hints: &[KeyHint],
    color: egui::Color32,
    wrap: f32,
) -> Option<std::sync::Arc<egui::Galley>> {
    let text = line(hints)?;
    Some(p.layout_t(
        &text,
        egui::FontId::new(11.5, egui::FontFamily::Proportional),
        color,
        wrap,
    ))
}

/// The key as `tangram-config` names it. Only keys the questions react to are named; any other key
/// is shown by its letter (never reached: a hint is only made for a key the handling reacts to).
fn config_key(key: egui::Key) -> Key {
    match key {
        egui::Key::Enter => Key::Enter,
        egui::Key::Escape => Key::Escape,
        egui::Key::Tab => Key::Tab,
        egui::Key::Space => Key::Space,
        egui::Key::PageDown => Key::PageDown,
        egui::Key::PageUp => Key::PageUp,
        egui::Key::ArrowLeft => Key::ArrowLeft,
        egui::Key::ArrowRight => Key::ArrowRight,
        other => Key::Char(other.name().chars().next().unwrap_or('?')),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_i18n::Lang;

    #[test]
    fn a_line_joins_the_hints_with_localized_key_names() {
        let hints = [
            KeyHint::new(egui::Key::Enter, Text::data("Save")),
            KeyHint::new(egui::Key::Escape, Text::data("Cancel")),
            KeyHint::new(egui::Key::Tab, t::dialog::hint_next()),
        ];
        let text = line(&hints).expect("three hints");
        assert_eq!(
            text.resolve_in(Lang::En),
            "Enter: Save · Esc: Cancel · Tab: next"
        );
        assert_eq!(
            text.resolve_in(Lang::De),
            "Eingabe: Save · Esc: Cancel · Tab: weiter"
        );
        assert!(line(&[]).is_none());
    }

    #[test]
    fn two_buttons_hints_follow_the_keyboard() {
        let ok = Text::data("Delete");
        let keep = Text::data("Cancel");
        let at = |focus| {
            line(&two_hints(&ok, &keep, focus))
                .expect("hints")
                .resolve_in(Lang::En)
        };
        assert_eq!(at(0), "Enter: Delete · Esc: Cancel · Tab: next");
        assert_eq!(at(1), "Enter: Cancel · Esc: Cancel · Tab: next");
        // Every hinted key does what it says.
        for focus in 0..2 {
            assert_eq!(
                two_key(egui::Key::Enter, focus),
                Some(TwoKey::Answer(focus == 0))
            );
            assert_eq!(
                two_key(egui::Key::Escape, focus),
                Some(TwoKey::Answer(false))
            );
            assert_eq!(two_key(egui::Key::Tab, focus), Some(TwoKey::Switch));
        }
    }

    #[test]
    fn row_hints_press_the_same_buttons_as_the_keys() {
        let labels = [
            Text::data("Save"),
            Text::data("Discard"),
            Text::data("Cancel"),
        ];
        for cursor in 0..3 {
            let hints = index_hints(&labels, cursor);
            let line = line(&hints).expect("hints").resolve_in(Lang::En);
            assert_eq!(
                line,
                format!(
                    "Enter: {} · Esc: Cancel · Tab: next",
                    ["Save", "Discard", "Cancel"][cursor]
                )
            );
            let mut c = cursor;
            assert_eq!(
                step_index(&mut c, 3, (false, false, true, false)),
                Some(cursor)
            );
            assert_eq!(step_index(&mut c, 3, (false, false, false, true)), Some(2));
            assert_eq!(step_index(&mut c, 3, (true, false, false, false)), None);
            assert_eq!(c, (cursor + 1) % 3);
        }
        // One button: nothing to move to.
        let one = index_hints(&labels[..1], 0);
        assert_eq!(one.len(), 2);
        assert!(index_hints(&[], 0).is_empty());
        let mut c = 5;
        assert_eq!(step_index(&mut c, 2, (false, true, false, false)), None);
        assert_eq!(c, 0, "clamped to the last button (1), then back one");
    }

    #[test]
    fn copy_names_the_chord_in_the_language() {
        let h = KeyHint::copy(Text::data("Copy"));
        assert_eq!(h.text().resolve_in(Lang::En), "Ctrl+C: Copy");
        assert_eq!(h.text().resolve_in(Lang::De), "Strg+C: Copy");
    }
}
