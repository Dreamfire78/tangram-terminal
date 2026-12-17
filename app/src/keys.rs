//! Keyboard translation: egui keys to the key types of `tangram-config` (shortcuts) and
//! `tangram-term` (terminal input), plus the Windows AltGr lookup.

use eframe::egui;
use tangram_config as cfg;
use tangram_term as term;

/// The character of a key that produces one (letters lower case), as far as egui tells us.
fn key_char(key: egui::Key) -> Option<char> {
    use egui::Key::*;
    Some(match key {
        A => 'a',
        B => 'b',
        C => 'c',
        D => 'd',
        E => 'e',
        F => 'f',
        G => 'g',
        H => 'h',
        I => 'i',
        J => 'j',
        K => 'k',
        L => 'l',
        M => 'm',
        N => 'n',
        O => 'o',
        P => 'p',
        Q => 'q',
        R => 'r',
        S => 's',
        T => 't',
        U => 'u',
        V => 'v',
        W => 'w',
        X => 'x',
        Y => 'y',
        Z => 'z',
        Num0 => '0',
        Num1 => '1',
        Num2 => '2',
        Num3 => '3',
        Num4 => '4',
        Num5 => '5',
        Num6 => '6',
        Num7 => '7',
        Num8 => '8',
        Num9 => '9',
        Colon => ':',
        Comma => ',',
        Backslash => '\\',
        Slash => '/',
        Pipe => '|',
        Questionmark => '?',
        Exclamationmark => '!',
        OpenBracket => '[',
        CloseBracket => ']',
        OpenCurlyBracket => '{',
        CloseCurlyBracket => '}',
        Backtick => '`',
        Minus => '-',
        Period => '.',
        Plus => '+',
        Equals => '=',
        Semicolon => ';',
        Quote => '\'',
        _ => return None,
    })
}

fn is_digit_key(key: egui::Key) -> bool {
    key_char(key).is_some_and(|c| c.is_ascii_digit())
}

/// The key used for shortcut matching. Letters follow the keyboard layout (egui's logical
/// key); for the digit row the physical key counts, so `Ctrl+Shift+1` works although the
/// layout turns Shift+1 into `!` (German, US) or needs Shift for digits (French).
fn shortcut_key(key: egui::Key, physical: Option<egui::Key>) -> egui::Key {
    // Only symbol keys: named keys (arrows, Home, ...) keep their meaning even when they come
    // from the keypad, whose physical keys egui reports as digits.
    let is_symbol = key_char(key).is_some_and(|c| !c.is_ascii_alphabetic());
    match physical {
        Some(p) if is_symbol && is_digit_key(p) => p,
        _ => key,
    }
}

/// Removes the text of Alt key presses from the events egui widgets see (editor, text fields).
/// `Alt+M` is a shortcut (or has no meaning): the `m` that comes with it must not be typed. The
/// app's own handling works on a copy taken before (the shell needs that text, Alt+x is ESC x
/// there). Ctrl+Alt (AltGr) keeps its text: those characters come from [`ctrl_alt_char`], and
/// text without a key press in front (programs, on-screen keyboards) is never touched.
pub fn drop_alt_text(events: &mut Vec<egui::Event>) {
    let mut alt_only = false;
    events.retain(|ev| match ev {
        egui::Event::Key {
            key:
                egui::Key::ShiftLeft
                | egui::Key::ShiftRight
                | egui::Key::ControlLeft
                | egui::Key::ControlRight
                | egui::Key::AltLeft
                | egui::Key::AltRight
                | egui::Key::SuperLeft
                | egui::Key::SuperRight,
            ..
        } => true,
        egui::Event::Key {
            pressed, modifiers, ..
        } => {
            alt_only = *pressed && modifiers.alt && !modifiers.ctrl && !modifiers.mac_cmd;
            true
        }
        egui::Event::Text(_) => !std::mem::take(&mut alt_only),
        _ => true,
    });
}

/// Pairs every event with "this is text that does not directly follow a key press".
///
/// Programs that type text (password managers, on-screen keyboards, `SendInput` with
/// `KEYEVENTF_UNICODE`) send `VK_PACKET` events: winit reports plain text without a key press.
/// A handled key (Enter, a shortcut) tells the text that normally follows it to stay out
/// (`suppress_text`); Enter and many shortcuts produce no text, so the flag lingered and
/// swallowed the first character of the next, unrelated text. The caller resets the flag for
/// text marked `true`.
///
/// Modifier keys (egui reports them as keys too, with auto-repeat while held) produce no text: they
/// leave the mark as it is, so text that follows a held Shift is still bare.
pub fn mark_bare_text(events: Vec<egui::Event>) -> Vec<(egui::Event, bool)> {
    use egui::Key as K;
    let mut after_key_press = false;
    events
        .into_iter()
        .map(|ev| match &ev {
            egui::Event::Key {
                key:
                    K::ShiftLeft
                    | K::ShiftRight
                    | K::ControlLeft
                    | K::ControlRight
                    | K::AltLeft
                    | K::AltRight
                    | K::SuperLeft
                    | K::SuperRight,
                ..
            } => (ev, false),
            egui::Event::Key { pressed, .. } => {
                after_key_press = *pressed;
                (ev, false)
            }
            egui::Event::Text(_) => {
                let bare = !after_key_press;
                after_key_press = false;
                (ev, bare)
            }
            _ => (ev, false),
        })
        .collect()
}

/// Whether egui text goes to the focused view block. A captured RDP block (`rdpkeys`) gets every
/// typed key from the window messages; text that follows a key press came from a key that was
/// passed on as a local shortcut and must not reach the session. Bare text (programs,
/// `VK_PACKET`) still does.
pub fn text_reaches_view(bare: bool, rdp_capturing: bool) -> bool {
    bare || !rdp_capturing
}

/// Whether text gets the ESC prefix of an Alt chord: only text that belongs to a key press made
/// with Alt. Bare text (`VK_PACKET`) is plain text, even when an earlier shortcut (Alt+K) set
/// `last_key_alt`.
pub fn text_alt(bare: bool, last_key_alt: bool) -> bool {
    last_key_alt && !bare
}

/// Converts a key press into a shortcut combo (`None` for keys shortcuts cannot use).
pub fn combo(
    key: egui::Key,
    physical: Option<egui::Key>,
    m: egui::Modifiers,
) -> Option<cfg::KeyCombo> {
    use egui::Key as E;
    let key = shortcut_key(key, physical);
    let k = match key {
        E::Enter => cfg::Key::Enter,
        E::Escape => cfg::Key::Escape,
        E::Tab => cfg::Key::Tab,
        E::Space => cfg::Key::Space,
        E::Backspace => cfg::Key::Backspace,
        E::Delete => cfg::Key::Delete,
        E::Insert => cfg::Key::Insert,
        E::Home => cfg::Key::Home,
        E::End => cfg::Key::End,
        E::PageUp => cfg::Key::PageUp,
        E::PageDown => cfg::Key::PageDown,
        E::ArrowUp => cfg::Key::ArrowUp,
        E::ArrowDown => cfg::Key::ArrowDown,
        E::ArrowLeft => cfg::Key::ArrowLeft,
        E::ArrowRight => cfg::Key::ArrowRight,
        E::Pause => cfg::Key::Pause,
        _ => match function_key(key) {
            Some(n) => cfg::Key::F(n),
            None => cfg::Key::Char(key_char(key)?),
        },
    };
    Some(cfg::KeyCombo {
        mods: cfg::Modifiers {
            ctrl: m.ctrl,
            alt: m.alt,
            shift: m.shift,
            meta: false,
        },
        key: k,
    })
}

/// Alternative combo for shortcut lookup: a punctuation key that needs Shift on the active
/// layout (e.g. `+` on a US keyboard is Shift+=) also matches the binding without Shift.
pub fn combo_without_shift(c: cfg::KeyCombo) -> Option<cfg::KeyCombo> {
    match c.key {
        cfg::Key::Char(ch) if c.mods.shift && ch.is_ascii_punctuation() => Some(cfg::KeyCombo {
            mods: cfg::Modifiers {
                shift: false,
                ..c.mods
            },
            key: c.key,
        }),
        _ => None,
    }
}

/// Whether a key that a view block did not use may still run a shortcut: combos with Ctrl or
/// Alt, and function keys (with or without modifiers). Other keys without Ctrl/Alt stay with the
/// view, because they also arrive as typed text (F7 bound to `block:system` did nothing
/// while a view block had the keyboard).
pub fn view_passes_to_shortcuts(key: egui::Key, mods: egui::Modifiers) -> bool {
    mods.ctrl || mods.alt || is_function_key(key)
}

/// F1 … F24.
pub fn is_function_key(key: egui::Key) -> bool {
    function_key(key).is_some()
}

fn function_key(key: egui::Key) -> Option<u8> {
    use egui::Key::*;
    Some(match key {
        F1 => 1,
        F2 => 2,
        F3 => 3,
        F4 => 4,
        F5 => 5,
        F6 => 6,
        F7 => 7,
        F8 => 8,
        F9 => 9,
        F10 => 10,
        F11 => 11,
        F12 => 12,
        F13 => 13,
        F14 => 14,
        F15 => 15,
        F16 => 16,
        F17 => 17,
        F18 => 18,
        F19 => 19,
        F20 => 20,
        F21 => 21,
        F22 => 22,
        F23 => 23,
        F24 => 24,
        _ => return None,
    })
}

/// Converts a key press into a terminal key (`None` for keys the terminal does not know).
pub fn term_key(key: egui::Key, physical: Option<egui::Key>) -> Option<term::Key> {
    use egui::Key as E;
    Some(match key {
        E::Enter => term::Key::Enter,
        E::Escape => term::Key::Escape,
        E::Tab => term::Key::Tab,
        E::Backspace => term::Key::Backspace,
        E::Delete => term::Key::Delete,
        E::Insert => term::Key::Insert,
        E::Home => term::Key::Home,
        E::End => term::Key::End,
        E::PageUp => term::Key::PageUp,
        E::PageDown => term::Key::PageDown,
        E::ArrowUp => term::Key::Up,
        E::ArrowDown => term::Key::Down,
        E::ArrowLeft => term::Key::Left,
        E::ArrowRight => term::Key::Right,
        E::Space => term::Key::Char(' '),
        _ => match function_key(key) {
            Some(n) => term::Key::F(n),
            // Ctrl+digit: the physical digit (Ctrl+2 = NUL etc. regardless of the layout).
            None => term::Key::Char(key_char(shortcut_key(key, physical))?),
        },
    })
}

/// Converts egui modifiers for the terminal.
pub fn term_mods(m: egui::Modifiers) -> term::Modifiers {
    term::Modifiers {
        shift: m.shift,
        alt: m.alt,
        ctrl: m.ctrl,
    }
}

/// AltGr lookup (Ctrl+Alt acts as AltGr on Windows); single implementation shared with the editor.
pub use tangram_editor::altgr::ctrl_alt_char;

/// The single keystrokes of the current key map that move between blocks or tabs
/// ([`cfg::is_navigation`]: `block:focus-*`, `tab:next`, `tab:prev`). Text fields and the editor
/// leave exactly these keys to the app; every other key they use stays theirs. Nothing here
/// assumes the factory bindings: a rebound navigation frees the old keys for the editor.
pub fn nav_combos(keymap: &cfg::Keymap) -> Vec<cfg::KeyCombo> {
    let mut v: Vec<cfg::KeyCombo> = keymap
        .iter()
        .filter(|(action, _)| cfg::is_navigation(action))
        .flat_map(|(_, chords)| chords.iter())
        .filter_map(|c| match c.steps() {
            [one] => Some(*one),
            _ => None,
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Whether `key` with `mods` is one of `nav` (see [`nav_combos`]), as the shortcut lookup
/// matches it.
pub fn is_nav_in(
    nav: &[cfg::KeyCombo],
    key: egui::Key,
    physical: Option<egui::Key>,
    mods: egui::Modifiers,
) -> bool {
    let Some(c) = combo(key, physical, mods) else {
        return false;
    };
    nav.contains(&c) || combo_without_shift(c).is_some_and(|c| nav.contains(&c))
}

fn nav_state() -> &'static std::sync::Mutex<Vec<cfg::KeyCombo>> {
    static NAV: std::sync::OnceLock<std::sync::Mutex<Vec<cfg::KeyCombo>>> =
        std::sync::OnceLock::new();
    NAV.get_or_init(|| std::sync::Mutex::new(nav_combos(&cfg::Keymap::defaults())))
}

/// Takes over the navigation keys of the key map in use (every frame; cheap). The pure key
/// decisions of the views ask [`is_nav_key`].
pub fn set_nav_keymap(keymap: &cfg::Keymap) {
    let now = nav_combos(keymap);
    if let Ok(mut cur) = nav_state().lock()
        && *cur != now
    {
        *cur = now;
    }
}

/// Whether the key is bound to moving between blocks or tabs in the key map in use.
pub fn is_nav_key(key: egui::Key, physical: Option<egui::Key>, mods: egui::Modifiers) -> bool {
    nav_state()
        .lock()
        .is_ok_and(|nav| is_nav_in(&nav, key, physical, mods))
}

/// Block numbers (1..=9) to overlay while exactly the modifiers `m` are held: those whose
/// `block:focus-<n>` has a single-step shortcut with exactly these modifiers. At least two
/// modifier keys are required (a lone Alt or Ctrl must not flash numbers), and chords of
/// several steps never count.
pub fn overlay_numbers(keymap: &cfg::Keymap, m: cfg::Modifiers) -> Vec<usize> {
    let held = [m.ctrl, m.alt, m.shift, m.meta]
        .iter()
        .filter(|b| **b)
        .count();
    if held < 2 {
        return Vec::new();
    }
    (1..=9usize)
        .filter(|n| {
            keymap
                .bindings_for(&format!("block:focus-{n}"))
                .iter()
                .any(|c| matches!(c.steps(), [step] if step.mods == m))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Key as E;

    fn m(ctrl: bool, alt: bool, shift: bool) -> egui::Modifiers {
        egui::Modifiers {
            alt,
            ctrl,
            shift,
            mac_cmd: false,
            command: ctrl,
        }
    }

    fn parse(s: &str) -> cfg::KeyCombo {
        s.parse().unwrap()
    }

    #[test]
    fn shortcut_combos() {
        assert_eq!(
            combo(E::D, Some(E::D), m(false, true, false)),
            Some(parse("Alt+D"))
        );
        assert_eq!(
            combo(E::D, Some(E::D), m(false, true, true)),
            Some(parse("Alt+Shift+D"))
        );
        assert_eq!(
            combo(E::ArrowLeft, Some(E::ArrowLeft), m(true, false, true)),
            Some(parse("Ctrl+Shift+ArrowLeft"))
        );
        assert_eq!(
            combo(E::F2, Some(E::F2), m(false, false, false)),
            Some(parse("F2"))
        );
        assert_eq!(
            combo(E::Plus, Some(E::CloseBracket), m(true, false, false)),
            Some(parse("Ctrl+Plus"))
        );
        assert_eq!(
            combo(E::Equals, Some(E::Equals), m(true, false, false)),
            Some(parse("Ctrl+Equal"))
        );
        assert_eq!(
            combo(E::Num0, Some(E::Num0), m(true, false, false)),
            Some(parse("Ctrl+0"))
        );
        assert_eq!(
            combo(E::OpenBracket, Some(E::OpenBracket), m(false, true, false)),
            Some(parse("Alt+["))
        );
        assert_eq!(
            combo(E::Space, None, m(true, false, false)),
            Some(parse("Ctrl+Space"))
        );
    }

    #[test]
    fn ctrl_alt_arrows_are_shortcuts_not_altgr_text() {
        use egui::Key as E;
        // Arrow keys produce no character with Ctrl+Alt (AltGr), so they reach the shortcuts;
        // AltGr characters (at sign, pipe, backslash) still resolve to text first.
        for k in [E::ArrowLeft, E::ArrowRight] {
            assert_eq!(ctrl_alt_char(Some(k), false), None);
            assert!(combo(k, Some(k), m(true, true, false)).is_some());
        }
        #[cfg(windows)]
        assert_eq!(
            combo(E::ArrowLeft, Some(E::ArrowLeft), m(true, true, false)),
            Some(parse("Ctrl+Alt+ArrowLeft"))
        );
    }

    #[test]
    fn view_blocks_pass_function_keys_and_ctrl_alt_combos_to_shortcuts() {
        use egui::Key as E;
        let none = egui::Modifiers::NONE;
        let shift = egui::Modifiers::SHIFT;
        assert!(view_passes_to_shortcuts(E::F7, none));
        assert!(view_passes_to_shortcuts(E::F12, shift));
        assert!(view_passes_to_shortcuts(E::F24, none));
        assert!(view_passes_to_shortcuts(E::Y, m(false, true, true)));
        assert!(view_passes_to_shortcuts(E::N, m(true, false, false)));
        // Plain and shifted keys type text in a view: they never run a shortcut.
        assert!(!view_passes_to_shortcuts(E::A, none));
        assert!(!view_passes_to_shortcuts(E::A, shift));
        assert!(!view_passes_to_shortcuts(E::Enter, none));
        assert!(!view_passes_to_shortcuts(E::Escape, none));
        assert!(!view_passes_to_shortcuts(E::Delete, none));
    }

    fn key_ev(key: egui::Key, pressed: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn alt_shortcuts_write_no_text_into_widgets() {
        use egui::Key as E;
        let text = |s: &str| egui::Event::Text(s.into());
        let key = |k: egui::Key, m: egui::Modifiers| egui::Event::Key {
            key: k,
            physical_key: Some(k),
            pressed: true,
            repeat: false,
            modifiers: m,
        };
        let alt = egui::Modifiers::ALT;
        let altgr = egui::Modifiers {
            ctrl: true,
            alt: true,
            ..Default::default()
        };
        let run = |mut evs: Vec<egui::Event>| {
            drop_alt_text(&mut evs);
            evs.iter()
                .filter_map(|e| match e {
                    egui::Event::Text(t) => Some(t.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        // Alt+M with its text, an Alt key press in between, then plain typing.
        let evs = vec![
            key(E::AltLeft, alt),
            key(E::M, alt),
            text("m"),
            key(E::A, egui::Modifiers::NONE),
            text("a"),
            text("b"),
        ];
        assert_eq!(run(evs), ["a", "b"]);
        // AltGr characters and bare text (no key press in front) stay.
        assert_eq!(run(vec![key(E::Q, altgr), text("@")]), ["@"]);
        assert_eq!(run(vec![text("x")]), ["x"]);
        // Alt codes on the keypad: the text comes after the key releases, it stays.
        let release = |k: egui::Key| egui::Event::Key {
            key: k,
            physical_key: Some(k),
            pressed: false,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let evs = vec![
            key(E::Num6, alt),
            release(E::Num6),
            key(E::Num4, alt),
            release(E::Num4),
            release(E::AltLeft),
            text("@"),
        ];
        assert_eq!(run(evs), ["@"]);
        // Alt+Shift+M too.
        let mut alt_shift = alt;
        alt_shift.shift = true;
        assert!(run(vec![key(E::M, alt_shift), text("M")]).is_empty());
    }

    #[test]
    fn text_without_a_key_press_is_marked() {
        let text = |s: &str| egui::Event::Text(s.into());
        let flags = |evs: Vec<egui::Event>| -> Vec<bool> {
            mark_bare_text(evs).into_iter().map(|(_, f)| f).collect()
        };
        // VK_PACKET: text only.
        assert_eq!(flags(vec![text("d"), text("9")]), [true, true]);
        // Enter (no text) in front of it: the text is still bare.
        assert_eq!(
            flags(vec![
                key_ev(E::Enter, true),
                key_ev(E::Enter, false),
                text("x")
            ]),
            [false, false, true]
        );
        // Typing a key: the text belongs to the press, once.
        assert_eq!(
            flags(vec![key_ev(E::A, true), text("a"), text("b")]),
            [false, false, true]
        );
        // Nothing else changes.
        assert_eq!(flags(vec![key_ev(E::F5, true)]), [false]);
        // A held modifier (auto-repeat) produces no text: program text after it is still bare,
        // a typed key after it still owns its text.
        assert_eq!(
            flags(vec![key_ev(E::ShiftLeft, true), text("x")]),
            [false, true]
        );
        assert_eq!(
            flags(vec![
                key_ev(E::AltLeft, true),
                key_ev(E::M, true),
                key_ev(E::AltRight, true),
                text("m")
            ]),
            [false, false, false, false]
        );
    }

    #[test]
    fn text_of_a_local_key_never_reaches_a_captured_rdp_block() {
        // Alt+M with Alt released first, M repeating: egui saw a plain M and its text.
        assert!(!text_reaches_view(false, true));
        // Text typed by programs (VK_PACKET) still goes to the session.
        assert!(text_reaches_view(true, true));
        // Other view blocks (and an RDP block before the capture) get all text as before.
        assert!(text_reaches_view(false, false));
        assert!(text_reaches_view(true, false));
    }

    #[test]
    fn bare_text_never_inherits_alt() {
        assert!(text_alt(false, true));
        assert!(!text_alt(true, true));
        assert!(!text_alt(false, false));
        assert!(!text_alt(true, false));
    }

    #[test]
    fn digit_row_uses_the_physical_key() {
        // German/US: Ctrl+Shift+1 arrives as logical '!' with physical Num1.
        assert_eq!(
            combo(E::Exclamationmark, Some(E::Num1), m(true, false, true)),
            Some(parse("Ctrl+Shift+1"))
        );
        // Keypad arrows (NumLock off) are reported with digit physical keys.
        assert_eq!(
            combo(E::ArrowUp, Some(E::Num8), m(false, false, false)),
            Some(parse("ArrowUp"))
        );
        assert_eq!(
            combo(E::ArrowLeft, Some(E::Num4), m(true, false, true)),
            Some(parse("Ctrl+Shift+ArrowLeft"))
        );
        // Letters follow the layout: on a German keyboard the Z key is at the physical Y.
        assert_eq!(
            combo(E::Z, Some(E::Y), m(true, false, false)),
            Some(parse("Ctrl+Z"))
        );
    }

    #[test]
    fn shift_fallback_for_punctuation() {
        // US layout: Ctrl+Shift+= produces '+'.
        let c = combo(E::Plus, Some(E::Equals), m(true, false, true)).unwrap();
        assert_eq!(combo_without_shift(c), Some(parse("Ctrl+Plus")));
        // Not for letters or named keys.
        assert_eq!(combo_without_shift(parse("Ctrl+Shift+C")), None);
        assert_eq!(combo_without_shift(parse("Shift+Home")), None);
        assert_eq!(combo_without_shift(parse("Ctrl+Plus")), None);
    }

    #[test]
    fn terminal_keys() {
        assert_eq!(term_key(E::Enter, None), Some(term::Key::Enter));
        assert_eq!(term_key(E::ArrowUp, None), Some(term::Key::Up));
        assert_eq!(term_key(E::F12, None), Some(term::Key::F(12)));
        assert_eq!(term_key(E::C, Some(E::C)), Some(term::Key::Char('c')));
        assert_eq!(term_key(E::Space, None), Some(term::Key::Char(' ')));
        assert_eq!(term_key(E::OpenBracket, None), Some(term::Key::Char('[')));
        assert_eq!(
            term_key(E::Exclamationmark, Some(E::Num2)),
            Some(term::Key::Char('2'))
        );
        assert_eq!(term_key(E::Copy, None), None);
        assert_eq!(
            term_mods(m(true, false, true)),
            term::Modifiers {
                shift: true,
                alt: false,
                ctrl: true
            }
        );
    }

    #[test]
    fn translated_keys_encode_like_xterm() {
        // The translation feeds tangram-term's encoder: check a few end-to-end results.
        let mode = term::KeyMode::default();
        let enc = |k: E, mods: egui::Modifiers| {
            term::encode_key(term_key(k, Some(k)).unwrap(), term_mods(mods), mode)
        };
        assert_eq!(enc(E::C, m(true, false, false)), Some(vec![0x03]));
        assert_eq!(
            enc(E::ArrowUp, m(false, false, false)),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            enc(E::ArrowRight, m(true, false, false)),
            Some(b"\x1b[1;5C".to_vec())
        );
        // Printable keys without Ctrl come as text.
        assert_eq!(enc(E::A, m(false, false, false)), None);
        assert_eq!(enc(E::A, m(false, false, true)), None);
    }

    #[test]
    fn scan_codes_cover_letters_and_digits() {
        use tangram_editor::altgr::scan_code;
        assert_eq!(scan_code(E::Q), Some(0x10));
        assert_eq!(scan_code(E::M), Some(0x32));
        assert_eq!(scan_code(E::Num0), Some(0x0B));
        assert_eq!(scan_code(E::IntlBackslash), Some(0x56));
        assert_eq!(scan_code(E::Enter), None);
    }

    #[test]
    fn navigation_keys_follow_the_key_map() {
        let cs = m(true, false, true);
        let defaults = nav_combos(&cfg::Keymap::defaults());
        for k in [E::ArrowLeft, E::ArrowRight, E::ArrowUp, E::ArrowDown, E::H] {
            assert!(is_nav_in(&defaults, k, Some(k), cs), "{k:?}");
        }
        // Tab switching is navigation too; word keys and plain arrows are not.
        assert!(is_nav_in(
            &defaults,
            E::ArrowLeft,
            None,
            m(true, true, false)
        ));
        assert!(!is_nav_in(
            &defaults,
            E::ArrowLeft,
            None,
            m(true, false, false)
        ));
        assert!(!is_nav_in(&defaults, E::C, None, cs));
        // Navigation moved to Alt+Arrow: Ctrl+Shift+Arrow is free (editor, word selection).
        let mut o = std::collections::BTreeMap::new();
        for (a, k) in [
            ("block:focus-left", "Alt+ArrowLeft"),
            ("block:focus-right", "Alt+ArrowRight"),
            ("block:focus-up", "Alt+ArrowUp"),
            ("block:focus-down", "Alt+ArrowDown"),
        ] {
            o.insert(a.to_string(), vec![k.to_string()]);
        }
        let (km, _) = cfg::Keymap::with_overrides(&o).unwrap();
        let moved = nav_combos(&km);
        assert!(!is_nav_in(&moved, E::ArrowLeft, None, cs));
        assert!(!is_nav_in(&moved, E::ArrowUp, None, cs));
        assert!(is_nav_in(&moved, E::ArrowLeft, None, m(false, true, false)));
        // A disabled navigation frees every key.
        o.insert("block:focus-left".to_string(), vec![]);
        let (km, _) = cfg::Keymap::with_overrides(&o).unwrap();
        assert!(!is_nav_in(
            &nav_combos(&km),
            E::ArrowLeft,
            None,
            m(false, true, false)
        ));
    }

    fn km(over: &[(&str, &[&str])]) -> cfg::Keymap {
        let o = over
            .iter()
            .map(|(a, v)| (a.to_string(), v.iter().map(|x| x.to_string()).collect()))
            .collect();
        cfg::Keymap::with_overrides(&o).unwrap().0
    }

    fn cs() -> cfg::Modifiers {
        cfg::Modifiers {
            ctrl: true,
            shift: true,
            ..cfg::Modifiers::NONE
        }
    }

    #[test]
    fn overlay_default_shows_all() {
        assert_eq!(
            overlay_numbers(&cfg::Keymap::defaults(), cs()),
            (1..=9).collect::<Vec<_>>()
        );
    }

    #[test]
    fn overlay_all_off_shows_nothing() {
        let off: Vec<(String, &[&str])> = (1..=9)
            .map(|n| (format!("block:focus-{n}"), &[][..]))
            .collect();
        let o: Vec<(&str, &[&str])> = off.iter().map(|(a, v)| (a.as_str(), *v)).collect();
        assert!(overlay_numbers(&km(&o), cs()).is_empty());
    }

    #[test]
    fn overlay_some_off() {
        let k = km(&[("block:focus-2", &[]), ("block:focus-5", &[])]);
        assert_eq!(overlay_numbers(&k, cs()), vec![1, 3, 4, 6, 7, 8, 9]);
    }

    #[test]
    fn overlay_remapped() {
        let k = km(&[("block:focus-1", &["Ctrl+Alt+1"])]);
        assert!(!overlay_numbers(&k, cs()).contains(&1));
        let ca = cfg::Modifiers {
            ctrl: true,
            alt: true,
            ..cfg::Modifiers::NONE
        };
        assert_eq!(overlay_numbers(&k, ca), vec![1]);
    }

    #[test]
    fn overlay_direction_only_shows_nothing() {
        let mut o: Vec<(String, &[&str])> = (1..=9)
            .map(|n| (format!("block:focus-{n}"), &[][..]))
            .collect();
        o.push(("block:focus-left".into(), &["Ctrl+Shift+ArrowLeft"][..]));
        let o: Vec<(&str, &[&str])> = o.iter().map(|(a, v)| (a.as_str(), *v)).collect();
        assert!(overlay_numbers(&km(&o), cs()).is_empty());
    }

    #[test]
    fn overlay_single_modifier_or_chord_shows_nothing() {
        let k = km(&[
            ("block:focus-1", &["Alt+1"]),
            ("block:focus-2", &["Ctrl+Shift+S Ctrl+Shift+2"]),
        ]);
        let alt = cfg::Modifiers {
            alt: true,
            ..cfg::Modifiers::NONE
        };
        assert!(overlay_numbers(&k, alt).is_empty());
        assert!(!overlay_numbers(&k, cs()).contains(&2));
    }
}
