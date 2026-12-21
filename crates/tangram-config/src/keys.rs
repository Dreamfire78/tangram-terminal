//! UI-independent key types and the parser for shortcut texts.
//!
//! Notation: modifiers and key joined by `+` (`Ctrl+Shift+D`, `Alt+[`, `F2`, `Ctrl+Plus`);
//! a chord is two such steps separated by a space (`Ctrl+Shift+S ArrowUp`). Names are not case
//! sensitive. `Cmd` is intentionally not accepted (it means different keys on different systems);
//! use `Alt`.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use tangram_i18n::{Lang, Text, t::config_keys as k};

/// Time allowed between the two steps of a chord.
pub const CHORD_TIMEOUT: Duration = Duration::from_secs(2);

/// Modifier keys of a shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub struct Modifiers {
    /// Ctrl is held.
    pub ctrl: bool,
    /// Alt is held.
    pub alt: bool,
    /// Shift is held.
    pub shift: bool,
    /// Windows key / Super.
    pub meta: bool,
}

impl Modifiers {
    /// No modifier.
    pub const NONE: Self = Self {
        ctrl: false,
        alt: false,
        shift: false,
        meta: false,
    };
}

/// A key without modifiers. Letters are stored in lower case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Key {
    /// A character key (letters lower case, digits, punctuation).
    Char(char),
    /// Function key `F1`..`F24`.
    F(u8),
    /// The Enter key.
    Enter,
    /// The Escape key.
    Escape,
    /// The Tab key.
    Tab,
    /// The space bar.
    Space,
    /// The Backspace key.
    Backspace,
    /// The Delete key.
    Delete,
    /// The Insert key.
    Insert,
    /// The Home key.
    Home,
    /// The End key.
    End,
    /// The Page Up key.
    PageUp,
    /// The Page Down key.
    PageDown,
    /// The arrow up key.
    ArrowUp,
    /// The arrow down key.
    ArrowDown,
    /// The arrow left key.
    ArrowLeft,
    /// The arrow right key.
    ArrowRight,
    /// Pause/Break (with Ctrl Windows reports it as Break, VK_CANCEL: the same key here).
    Pause,
}

/// One keystroke: modifiers plus key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeyCombo {
    /// The modifier keys that are held.
    pub mods: Modifiers,
    /// The key pressed.
    pub key: Key,
}

/// One or two keystrokes (a chord). Never empty, at most [`Chord::MAX_STEPS`] steps.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Chord(Vec<KeyCombo>);

impl Chord {
    /// Maximum number of steps in a chord.
    pub const MAX_STEPS: usize = 2;

    /// A chord of a single keystroke.
    pub fn single(combo: KeyCombo) -> Self {
        Self(vec![combo])
    }

    /// Builds a chord from 1 or 2 steps.
    pub fn new(steps: Vec<KeyCombo>) -> Option<Self> {
        (!steps.is_empty() && steps.len() <= Self::MAX_STEPS).then_some(Self(steps))
    }

    /// The keystrokes, in order.
    pub fn steps(&self) -> &[KeyCombo] {
        &self.0
    }

    /// True if `prefix` is a proper prefix of this chord.
    pub fn starts_with_proper(&self, prefix: &[KeyCombo]) -> bool {
        self.0.len() > prefix.len() && self.0[..prefix.len()] == *prefix
    }
}

/// What is wrong with a shortcut text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyParseErrorKind {
    /// The text is empty.
    Empty,
    /// A control character as a key.
    BadKey,
    /// `F99`: a function key out of range.
    UnknownFunctionKey(String),
    /// A key name that does not exist.
    UnknownKey(String),
    /// `Cmd` (not supported, use `Alt`).
    Cmd,
    /// A modifier name that does not exist (lower case).
    UnknownModifier(String),
    /// A modifier twice in one shortcut.
    DuplicateModifier(String),
    /// `Ctrl+`: the key is missing.
    MissingKey,
    /// More than [`Chord::MAX_STEPS`] steps.
    ChordTooLong,
}

/// Error when parsing a shortcut text. The UI shows [`KeyParseError::text`]; `Display` is English (log files).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyParseError(pub KeyParseErrorKind);

impl KeyParseError {
    /// The problem as a text of the UI (resolved when drawn).
    pub fn text(&self) -> Text {
        use KeyParseErrorKind as K;
        match &self.0 {
            K::Empty => k::err_empty(),
            K::BadKey => k::err_bad_key(),
            K::UnknownFunctionKey(t) => k::err_unknown_function_key(t),
            K::UnknownKey(t) => k::err_unknown_key(t),
            K::Cmd => k::err_cmd(),
            K::UnknownModifier(t) => k::err_unknown_modifier(t),
            K::DuplicateModifier(t) => k::err_duplicate_modifier(t),
            K::MissingKey => k::err_missing_key(),
            K::ChordTooLong => k::err_chord_too_long(),
        }
    }
}

impl fmt::Display for KeyParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text().resolve_in(Lang::En))
    }
}

impl std::error::Error for KeyParseError {}

fn err<T>(kind: KeyParseErrorKind) -> Result<T, KeyParseError> {
    Err(KeyParseError(kind))
}

fn parse_key(token: &str) -> Result<Key, KeyParseError> {
    use KeyParseErrorKind as K;
    let mut chars = token.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return match c {
            ' ' => Ok(Key::Space),
            c if c.is_control() => err(K::BadKey),
            c => Ok(Key::Char(c.to_lowercase().next().unwrap_or(c))),
        };
    }
    let lower = token.to_lowercase();
    if let Some(n) = lower.strip_prefix('f')
        && let Ok(n) = n.parse::<u8>()
    {
        return if (1..=24).contains(&n) {
            Ok(Key::F(n))
        } else {
            err(K::UnknownFunctionKey(token.to_string()))
        };
    }
    Ok(match lower.as_str() {
        "enter" | "return" => Key::Enter,
        "escape" | "esc" => Key::Escape,
        "tab" => Key::Tab,
        "space" => Key::Space,
        "backspace" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "insert" | "ins" => Key::Insert,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "arrowup" | "up" => Key::ArrowUp,
        "arrowdown" | "down" => Key::ArrowDown,
        "arrowleft" | "left" => Key::ArrowLeft,
        "arrowright" | "right" => Key::ArrowRight,
        "pause" | "break" => Key::Pause,
        "plus" => Key::Char('+'),
        "minus" => Key::Char('-'),
        "equal" | "equals" => Key::Char('='),
        "comma" => Key::Char(','),
        "period" => Key::Char('.'),
        _ => return err(K::UnknownKey(token.to_string())),
    })
}

impl FromStr for KeyCombo {
    type Err = KeyParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if s.is_empty() {
            return err(KeyParseErrorKind::Empty);
        }
        // "+" itself is the key in "+" and "Ctrl++".
        let (mod_part, key_part) = if s == "+" {
            ("", "+")
        } else if let Some(prefix) = s.strip_suffix("++") {
            (prefix, "+")
        } else if let Some((m, k)) = s.rsplit_once('+') {
            (m, k)
        } else {
            ("", s)
        };
        let mut mods = Modifiers::NONE;
        for m in mod_part.split('+').filter(|m| !m.trim().is_empty()) {
            let slot = match m.trim().to_lowercase().as_str() {
                "ctrl" | "control" | "strg" => &mut mods.ctrl,
                "alt" => &mut mods.alt,
                "shift" => &mut mods.shift,
                "meta" | "super" | "win" => &mut mods.meta,
                "cmd" | "command" => return err(KeyParseErrorKind::Cmd),
                other => return err(KeyParseErrorKind::UnknownModifier(other.to_string())),
            };
            if *slot {
                return err(KeyParseErrorKind::DuplicateModifier(m.trim().to_string()));
            }
            *slot = true;
        }
        if key_part.trim().is_empty() {
            return err(KeyParseErrorKind::MissingKey);
        }
        Ok(Self {
            mods,
            key: parse_key(key_part.trim())?,
        })
    }
}

impl FromStr for Chord {
    type Err = KeyParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let steps = s
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<Vec<KeyCombo>, _>>()?;
        match steps.len() {
            0 => err(KeyParseErrorKind::Empty),
            n if n > Self::MAX_STEPS => err(KeyParseErrorKind::ChordTooLong),
            _ => Ok(Self(steps)),
        }
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Char('+') => f.write_str("Plus"),
            Self::Char('-') => f.write_str("Minus"),
            Self::Char('=') => f.write_str("Equal"),
            Self::Char(c) => write!(f, "{}", c.to_uppercase()),
            Self::F(n) => write!(f, "F{n}"),
            Self::Enter => f.write_str("Enter"),
            Self::Escape => f.write_str("Escape"),
            Self::Tab => f.write_str("Tab"),
            Self::Space => f.write_str("Space"),
            Self::Backspace => f.write_str("Backspace"),
            Self::Delete => f.write_str("Delete"),
            Self::Insert => f.write_str("Insert"),
            Self::Home => f.write_str("Home"),
            Self::End => f.write_str("End"),
            Self::PageUp => f.write_str("PageUp"),
            Self::PageDown => f.write_str("PageDown"),
            Self::ArrowUp => f.write_str("ArrowUp"),
            Self::ArrowDown => f.write_str("ArrowDown"),
            Self::ArrowLeft => f.write_str("ArrowLeft"),
            Self::ArrowRight => f.write_str("ArrowRight"),
            Self::Pause => f.write_str("Pause"),
        }
    }
}

impl fmt::Display for KeyCombo {
    /// Canonical text, parseable again: `Ctrl+Alt+Shift+Meta+Key`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.mods.ctrl {
            f.write_str("Ctrl+")?;
        }
        if self.mods.alt {
            f.write_str("Alt+")?;
        }
        if self.mods.shift {
            f.write_str("Shift+")?;
        }
        if self.mods.meta {
            f.write_str("Meta+")?;
        }
        write!(f, "{}", self.key)
    }
}

impl Key {
    /// The key as shown to the user in the current language (`Enter` / `Eingabe`, `PgUp` / `Bild↑`); a
    /// text that follows a language switch. The stored form stays the canonical English [`Display`](fmt::Display).
    pub fn label(&self) -> Text {
        match self {
            Self::Char('+') => k::key_plus(),
            Self::Char('-') => k::key_minus(),
            Self::Char(c) => Text::data(c.to_uppercase().to_string()),
            Self::F(n) => Text::data(format!("F{n}")),
            Self::Enter => k::key_enter(),
            Self::Escape => k::key_escape(),
            Self::Tab => k::key_tab(),
            Self::Space => k::key_space(),
            Self::Backspace => k::key_backspace(),
            Self::Delete => k::key_delete(),
            Self::Insert => k::key_insert(),
            Self::Home => k::key_home(),
            Self::End => k::key_end(),
            Self::PageUp => k::key_page_up(),
            Self::PageDown => k::key_page_down(),
            Self::ArrowUp => k::key_arrow_up(),
            Self::ArrowDown => k::key_arrow_down(),
            Self::ArrowLeft => k::key_arrow_left(),
            Self::ArrowRight => k::key_arrow_right(),
            Self::Pause => k::key_pause(),
        }
    }
}

impl KeyCombo {
    /// The shortcut as shown to the user (`Strg+Umschalt+D` / `Ctrl+Shift+D`), in the language that is current
    /// when the text is drawn. The one formatter for key names in the UI; never store or compare this text
    /// (use the canonical [`Display`](fmt::Display) form for that).
    pub fn label(&self) -> Text {
        let mut text: Option<Text> = None;
        for (on, name) in [
            (self.mods.ctrl, k::mod_ctrl as fn() -> Text),
            (self.mods.alt, k::mod_alt),
            (self.mods.shift, k::mod_shift),
            (self.mods.meta, k::mod_meta),
        ] {
            if on {
                text = Some(match text {
                    Some(t) => k::join_plus(t, name()),
                    None => name(),
                });
            }
        }
        match text {
            Some(t) => k::join_plus(t, self.key.label()),
            None => self.key.label(),
        }
    }
}

impl Chord {
    /// The chord as shown to the user, see [`KeyCombo::label`] (steps separated by a space).
    pub fn label(&self) -> Text {
        let mut steps = self.0.iter().map(KeyCombo::label);
        let first = steps.next().unwrap_or_else(|| Text::data(""));
        steps.fold(first, k::join_chord)
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, s) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{s}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn combo(s: &str) -> KeyCombo {
        s.parse().unwrap()
    }

    #[test]
    fn parses_modifiers_and_keys() {
        let c = combo("Ctrl+Shift+D");
        assert!(c.mods.ctrl && c.mods.shift && !c.mods.alt);
        assert_eq!(c.key, Key::Char('d'));
        assert_eq!(
            combo("alt+["),
            KeyCombo {
                mods: Modifiers {
                    alt: true,
                    ..Modifiers::NONE
                },
                key: Key::Char('[')
            }
        );
        assert_eq!(combo("F2").key, Key::F(2));
        assert_eq!(combo("Shift+PageUp").key, Key::PageUp);
        assert_eq!(combo("Ctrl+Alt+Pause").key, Key::Pause);
        assert_eq!(combo("Ctrl+Break").key, Key::Pause);
        assert_eq!(combo("Ctrl+Alt+Pause").to_string(), "Ctrl+Alt+Pause");
        assert_eq!(combo("Ctrl+Plus").key, Key::Char('+'));
        assert_eq!(combo("Ctrl++"), combo("Ctrl+Plus"));
        assert_eq!(combo("+").key, Key::Char('+'));
        assert_eq!(combo("Ctrl+-"), combo("ctrl+minus"));
        assert_eq!(combo("Alt+0").key, Key::Char('0'));
    }

    #[test]
    fn parses_chords() {
        let c: Chord = "Ctrl+Shift+S ArrowUp".parse().unwrap();
        assert_eq!(c.steps().len(), 2);
        assert_eq!(c.steps()[1].key, Key::ArrowUp);
        assert!("A B C".parse::<Chord>().is_err());
        assert!("".parse::<Chord>().is_err());
    }

    #[test]
    fn rejects_garbage_with_messages_in_both_languages() {
        for bad in [
            "",
            "Ctrl+",
            "Ctrl+Shift",
            "Foo+A",
            "Ctrl+Ctrl+A",
            "Cmd+T",
            "F99",
            "Ctrl+Alt+Nope",
        ] {
            let e = bad.parse::<KeyCombo>().unwrap_err();
            for lang in [Lang::En, Lang::De] {
                assert!(!e.text().resolve_in(lang).is_empty(), "{bad}");
            }
            assert_eq!(e.to_string(), e.text().resolve_in(Lang::En), "{bad}");
        }
        let cmd = "Cmd+T".parse::<KeyCombo>().unwrap_err();
        assert!(cmd.text().resolve_in(Lang::En).contains("Alt"));
        assert!(
            cmd.text()
                .resolve_in(Lang::De)
                .contains("nicht unterstützt")
        );
        let unknown = "Ctrl+Nope".parse::<KeyCombo>().unwrap_err();
        assert_eq!(unknown.text().resolve_in(Lang::En), "Unknown key \"Nope\"");
        assert_eq!(
            unknown.text().resolve_in(Lang::De),
            "Unbekannte Taste „Nope“"
        );
    }

    #[test]
    fn labels_follow_the_language_and_display_stays_canonical() {
        let c: Chord = "Ctrl+Shift+S ArrowUp".parse().unwrap();
        assert_eq!(c.label().resolve_in(Lang::En), "Ctrl+Shift+S Up");
        assert_eq!(c.label().resolve_in(Lang::De), "Strg+Umschalt+S Hoch");
        assert_eq!(c.to_string(), "Ctrl+Shift+S ArrowUp");
        let k = combo("Alt+Delete");
        assert_eq!(k.label().resolve_in(Lang::En), "Alt+Del");
        assert_eq!(k.label().resolve_in(Lang::De), "Alt+Entf");
        let k = combo("Ctrl+Alt+Shift+Meta+PageUp");
        assert_eq!(k.label().resolve_in(Lang::En), "Ctrl+Alt+Shift+Win+PgUp");
        assert_eq!(
            k.label().resolve_in(Lang::De),
            "Strg+Alt+Umschalt+Win+Bild↑"
        );
        assert_eq!(combo("F5").label().resolve_in(Lang::De), "F5");
        assert_eq!(combo("Ctrl+Plus").label().resolve_in(Lang::De), "Strg+Plus");
        assert_eq!(combo("Alt+[").label().resolve_in(Lang::En), "Alt+[");
        // `Text` resolved later follows the language of that moment.
        let t = combo("Ctrl+Home").label();
        assert_eq!(
            tangram_i18n::with_language(Lang::De, || t.resolve()),
            "Strg+Pos1"
        );
    }

    #[test]
    fn display_round_trips() {
        for s in [
            "Ctrl+Shift+D",
            "Alt+[",
            "Ctrl+Plus",
            "Ctrl+Minus",
            "Ctrl+Equal",
            "F2",
            "Shift+PageDown",
            "Ctrl+Shift+S ArrowLeft",
            "Alt+1",
            "Ctrl+Alt+Shift+Meta+Delete",
        ] {
            let c: Chord = s.parse().unwrap();
            assert_eq!(c.to_string(), s);
            assert_eq!(c.to_string().parse::<Chord>().unwrap(), c);
        }
    }

    #[test]
    fn modifier_order_is_irrelevant() {
        assert_eq!(combo("Shift+Ctrl+A"), combo("Ctrl+Shift+A"));
    }
}
