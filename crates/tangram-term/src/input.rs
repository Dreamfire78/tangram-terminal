//! Input encoding: keys, typed text, pasted text and mouse reports to the bytes
//! a terminal application expects (xterm conventions).
//!
//! These are pure functions; [`Terminal`](crate::Terminal) calls them with the
//! current terminal modes. They are public so a frontend can test its own
//! translation layer against them.
//!
//! # Keys versus text
//!
//! A frontend usually gets two kinds of keyboard events: key presses and the
//! text the keyboard layout produces (layout-aware, incl. AltGr and dead
//! keys). [`encode_key`] handles keys that have a terminal encoding (cursor
//! and function keys, Enter, Ctrl combinations, ...). For a printable key it
//! returns `None`; the character then comes from the text event and is sent
//! with [`encode_text`]. Rule for frontends: **if `encode_key` returns bytes,
//! do not also forward the text event of that key press.**

use std::borrow::Cow;

/// A key, independent of any UI toolkit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    /// A key that produces a character. The value is the character of the key
    /// without Shift (e.g. `'c'` for the C key, `'2'` for the 2 key); it only
    /// matters for Ctrl combinations. Without Ctrl, the text comes from the
    /// text event ([`encode_key`] returns `None`).
    Char(char),
    /// Return / Enter on the main block.
    Enter,
    /// Tab.
    Tab,
    /// Backspace.
    Backspace,
    /// Escape.
    Escape,
    /// Cursor up.
    Up,
    /// Cursor down.
    Down,
    /// Cursor left.
    Left,
    /// Cursor right.
    Right,
    /// Home.
    Home,
    /// End.
    End,
    /// Insert.
    Insert,
    /// Delete (forward).
    Delete,
    /// Page up.
    PageUp,
    /// Page down.
    PageDown,
    /// Function key `F1`..=`F12` (others are not encoded).
    F(u8),
    /// A key on the numeric keypad.
    Keypad(KeypadKey),
}

/// Keys of the numeric keypad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeypadKey {
    /// Digit `0..=9`.
    Digit(u8),
    /// Decimal separator.
    Decimal,
    /// `+`.
    Add,
    /// `-`.
    Subtract,
    /// `*`.
    Multiply,
    /// `/`.
    Divide,
    /// Keypad Enter.
    Enter,
    /// Keypad `=` (where present).
    Equals,
}

/// Modifier keys held during a key press or mouse event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Modifiers {
    /// Shift.
    pub shift: bool,
    /// Alt (sent as ESC prefix, "meta").
    pub alt: bool,
    /// Control.
    pub ctrl: bool,
}

impl Modifiers {
    /// No modifier.
    pub const NONE: Self = Self {
        shift: false,
        alt: false,
        ctrl: false,
    };
    /// Shift only.
    pub const SHIFT: Self = Self {
        shift: true,
        alt: false,
        ctrl: false,
    };
    /// Alt only.
    pub const ALT: Self = Self {
        shift: false,
        alt: true,
        ctrl: false,
    };
    /// Ctrl only.
    pub const CTRL: Self = Self {
        shift: false,
        alt: false,
        ctrl: true,
    };

    /// xterm modifier parameter: `1 + shift + 2*alt + 4*ctrl`.
    fn param(self) -> u8 {
        1 + u8::from(self.shift) + 2 * u8::from(self.alt) + 4 * u8::from(self.ctrl)
    }
}

/// Terminal modes that change how keys are encoded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyMode {
    /// DECCKM: cursor keys (and Home/End) send `ESC O x` instead of `ESC [ x`.
    pub app_cursor: bool,
    /// DECKPAM: keypad Enter and operators send `ESC O x`.
    pub app_keypad: bool,
}

const ESC: u8 = 0x1b;

fn with_alt(alt: bool, bytes: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(bytes.len() + 1);
    if alt {
        v.push(ESC);
    }
    v.extend_from_slice(bytes);
    v
}

/// Cursor-style keys (arrows, Home, End, F1-F4): `CSI x` / `SS3 x`, or
/// `CSI 1;m x` with modifiers.
fn cursor_key(final_byte: u8, m: Modifiers, ss3: bool) -> Vec<u8> {
    let p = m.param();
    if p > 1 {
        format!("\x1b[1;{p}{}", final_byte as char).into_bytes()
    } else if ss3 {
        vec![ESC, b'O', final_byte]
    } else {
        vec![ESC, b'[', final_byte]
    }
}

/// `CSI n ~`, or `CSI n;m ~` with modifiers.
fn tilde_key(n: u8, m: Modifiers) -> Vec<u8> {
    let p = m.param();
    if p > 1 {
        format!("\x1b[{n};{p}~").into_bytes()
    } else {
        format!("\x1b[{n}~").into_bytes()
    }
}

/// Control character for `Ctrl+key` (xterm conventions), if any.
fn ctrl_code(c: char) -> Option<u8> {
    if !c.is_ascii() {
        return None;
    }
    let b = c as u8;
    Some(match b {
        b'a'..=b'z' | b'A'..=b'Z' => b & 0x1f,
        b' ' | b'@' | b'2' => 0x00,
        b'[' | b'3' => 0x1b,
        b'\\' | b'4' => 0x1c,
        b']' | b'5' => 0x1d,
        b'^' | b'6' => 0x1e,
        b'_' | b'-' | b'/' | b'7' => 0x1f,
        b'?' | b'8' => 0x7f,
        _ => return None,
    })
}

fn function_key(n: u8, m: Modifiers) -> Option<Vec<u8>> {
    Some(match n {
        1 => cursor_key(b'P', m, true),
        2 => cursor_key(b'Q', m, true),
        3 => cursor_key(b'R', m, true),
        4 => cursor_key(b'S', m, true),
        5 => tilde_key(15, m),
        6 => tilde_key(17, m),
        7 => tilde_key(18, m),
        8 => tilde_key(19, m),
        9 => tilde_key(20, m),
        10 => tilde_key(21, m),
        11 => tilde_key(23, m),
        12 => tilde_key(24, m),
        _ => return None,
    })
}

fn keypad_key(k: KeypadKey, mode: KeyMode) -> Option<Vec<u8>> {
    // Digits and the decimal separator always come as text: NumLock is assumed
    // on (we cannot see it) and the layout decides the separator (`,` on German
    // layouts). Enter and the operators use SS3 in application keypad mode.
    let ss3 = |c: u8| Some(vec![ESC, b'O', c]);
    match (k, mode.app_keypad) {
        (KeypadKey::Enter, false) => Some(b"\r".to_vec()),
        (KeypadKey::Enter, true) => ss3(b'M'),
        (KeypadKey::Add, true) => ss3(b'k'),
        (KeypadKey::Subtract, true) => ss3(b'm'),
        (KeypadKey::Multiply, true) => ss3(b'j'),
        (KeypadKey::Divide, true) => ss3(b'o'),
        (KeypadKey::Equals, true) => ss3(b'X'),
        _ => None,
    }
}

/// Encodes a key press. Returns `None` if the key has no encoding of its own
/// and its text event should be sent instead (printable keys without Ctrl).
///
/// AltGr is not handled here: on Windows it arrives as Ctrl+Alt; the frontend
/// resolves the character the layout produces and sends it as text.
pub fn encode_key(key: Key, m: Modifiers, mode: KeyMode) -> Option<Vec<u8>> {
    let ss3 = mode.app_cursor;
    Some(match key {
        Key::Enter => with_alt(m.alt, b"\r"),
        Key::Tab if m.shift => with_alt(m.alt, b"\x1b[Z"),
        Key::Tab => with_alt(m.alt, b"\t"),
        Key::Backspace if m.ctrl => with_alt(m.alt, &[0x08]),
        Key::Backspace => with_alt(m.alt, &[0x7f]),
        Key::Escape => with_alt(m.alt, &[ESC]),
        Key::Up => cursor_key(b'A', m, ss3),
        Key::Down => cursor_key(b'B', m, ss3),
        Key::Right => cursor_key(b'C', m, ss3),
        Key::Left => cursor_key(b'D', m, ss3),
        Key::Home => cursor_key(b'H', m, ss3),
        Key::End => cursor_key(b'F', m, ss3),
        Key::Insert => tilde_key(2, m),
        Key::Delete => tilde_key(3, m),
        Key::PageUp => tilde_key(5, m),
        Key::PageDown => tilde_key(6, m),
        Key::F(n) => return function_key(n, m),
        Key::Keypad(k) => return keypad_key(k, mode),
        Key::Char(c) if m.ctrl => with_alt(m.alt, &[ctrl_code(c)?]),
        Key::Char(_) => return None,
    })
}

/// Encodes typed text; `alt` prefixes ESC (Alt+letter = meta).
pub fn encode_text(text: &str, alt: bool) -> Vec<u8> {
    with_alt(alt, text.as_bytes())
}

/// The bracketed-paste markers (`CSI 200~` start, `CSI 201~` end), with the 7-bit (`ESC [`) and
/// the 8-bit (`U+009B`) CSI.
const PASTE_MARKERS: [&str; 4] = ["\x1b[200~", "\x1b[201~", "\u{9b}200~", "\u{9b}201~"];

/// Removes embedded bracketed-paste markers (`ESC[200~`, `ESC[201~`, also with the 8-bit CSI
/// `U+009B`) from `text`, so that no marker can be put together from the pieces left around a
/// removed one (`ESC[20` + `ESC[201~` + `1~`). A text that ended the bracket early could run the
/// rest as typed commands (clipboard smuggling).
///
/// One pass with a stack (the output): after each character the end of the output is checked
/// for a marker, which is then dropped. No marker starts with the end of another, so the result
/// is the same as removing markers until none is left, but the time is linear in the length.
pub fn strip_paste_markers(text: &str) -> Cow<'_, str> {
    if !PASTE_MARKERS.iter().any(|m| text.contains(m)) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        out.push(c);
        if c == '~'
            && let Some(m) = PASTE_MARKERS.iter().find(|m| out.ends_with(*m))
        {
            out.truncate(out.len() - m.len());
        }
    }
    Cow::Owned(out)
}

/// Encodes pasted text.
///
/// * Embedded bracketed-paste markers are removed as a whole ([`strip_paste_markers`]).
/// * Line breaks (`\r\n`, `\n`) become CR, which is what Enter sends.
/// * Control characters are removed except Tab and CR: C0 (incl. ESC, so the
///   text cannot contain escape sequences such as the bracketed-paste end
///   marker), DEL and C1 (`U+0080..=U+009F`). Pasted text can therefore not
///   act as Ctrl+C or inject terminal commands.
/// * With `bracketed` (the application enabled mode 2004) the text is wrapped
///   in `CSI 200~` / `CSI 201~`.
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let text = strip_paste_markers(text);
    let mut inner = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                inner.push('\r');
            }
            '\n' => inner.push('\r'),
            '\t' => inner.push('\t'),
            c if c.is_control() => {}
            c => inner.push(c),
        }
    }
    if bracketed {
        let mut v = Vec::with_capacity(inner.len() + 12);
        v.extend_from_slice(b"\x1b[200~");
        v.extend_from_slice(inner.as_bytes());
        v.extend_from_slice(b"\x1b[201~");
        v
    } else {
        inner.into_bytes()
    }
}

/// A mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseButton {
    /// Primary (usually left) button.
    Left,
    /// Middle button / wheel click.
    Middle,
    /// Secondary (usually right) button.
    Right,
}

impl MouseButton {
    fn code(self) -> u8 {
        match self {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
        }
    }
}

/// What happened with the mouse, for a report to the application.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    /// A button was pressed.
    Press(MouseButton),
    /// A button was released.
    Release(MouseButton),
    /// The mouse moved to another cell, with this button held (or none).
    Motion(Option<MouseButton>),
    /// One wheel step up (away from the user).
    WheelUp,
    /// One wheel step down.
    WheelDown,
}

/// How mouse reports are encoded (chosen by the application).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MouseEncoding {
    /// Classic X10/xterm encoding `CSI M b x y` (one byte each, coordinates up
    /// to 223).
    #[default]
    Default,
    /// Mode 1005: like the default, but values encoded as UTF-8 (coordinates
    /// up to 2015).
    Utf8,
    /// Mode 1006: `CSI < b ; x ; y M/m` (no limit, release names the button).
    Sgr,
}

/// A mouse event at a cell of the visible area (0-based).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseReport {
    /// What happened.
    pub action: MouseAction,
    /// Visible line, 0 = top.
    pub line: usize,
    /// Column, 0 = left.
    pub col: usize,
    /// Modifiers held.
    pub mods: Modifiers,
}

/// Encodes a mouse report. Returns `None` if the position cannot be expressed
/// in the encoding.
pub fn encode_mouse(report: MouseReport, encoding: MouseEncoding) -> Option<Vec<u8>> {
    let sgr = encoding == MouseEncoding::Sgr;
    let mut code: u32 = match report.action {
        MouseAction::Press(b) => u32::from(b.code()),
        // Legacy encodings cannot say which button was released.
        MouseAction::Release(b) if sgr => u32::from(b.code()),
        MouseAction::Release(_) => 3,
        MouseAction::Motion(b) => 32 + b.map_or(3, |b| u32::from(b.code())),
        MouseAction::WheelUp => 64,
        MouseAction::WheelDown => 65,
    };
    let m = report.mods;
    code += 4 * u32::from(m.shift) + 8 * u32::from(m.alt) + 16 * u32::from(m.ctrl);
    let x = u32::try_from(report.col).ok()?.checked_add(1)?;
    let y = u32::try_from(report.line).ok()?.checked_add(1)?;

    match encoding {
        MouseEncoding::Sgr => {
            let end = if matches!(report.action, MouseAction::Release(_)) {
                'm'
            } else {
                'M'
            };
            Some(format!("\x1b[<{code};{x};{y}{end}").into_bytes())
        }
        MouseEncoding::Default => {
            let byte = |v: u32| u8::try_from(32 + v).ok();
            Some(vec![ESC, b'[', b'M', byte(code)?, byte(x)?, byte(y)?])
        }
        MouseEncoding::Utf8 => {
            let mut v = b"\x1b[M".to_vec();
            for value in [code, x, y] {
                let c = char::from_u32(32 + value).filter(|_| 32 + value < 0x800)?;
                let mut buf = [0u8; 4];
                v.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
            Some(v)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NORMAL: KeyMode = KeyMode {
        app_cursor: false,
        app_keypad: false,
    };
    const APP: KeyMode = KeyMode {
        app_cursor: true,
        app_keypad: true,
    };

    fn m(ctrl: bool, alt: bool, shift: bool) -> Modifiers {
        Modifiers { shift, alt, ctrl }
    }

    fn enc(key: Key, mods: Modifiers) -> Vec<u8> {
        encode_key(key, mods, NORMAL).unwrap_or_else(|| panic!("no bytes for {key:?}"))
    }

    #[test]
    fn basic_keys() {
        let none = Modifiers::NONE;
        assert_eq!(enc(Key::Enter, none), b"\r");
        assert_eq!(enc(Key::Backspace, none), b"\x7f");
        assert_eq!(enc(Key::Tab, none), b"\t");
        assert_eq!(enc(Key::Escape, none), b"\x1b");
        assert_eq!(enc(Key::Tab, Modifiers::SHIFT), b"\x1b[Z");
        assert_eq!(enc(Key::Backspace, Modifiers::CTRL), b"\x08");
        assert_eq!(enc(Key::Backspace, Modifiers::ALT), b"\x1b\x7f");
        assert_eq!(enc(Key::Enter, Modifiers::ALT), b"\x1b\r");
    }

    #[test]
    fn cursor_keys_normal_and_application_mode() {
        let none = Modifiers::NONE;
        assert_eq!(enc(Key::Up, none), b"\x1b[A");
        assert_eq!(enc(Key::Down, none), b"\x1b[B");
        assert_eq!(enc(Key::Right, none), b"\x1b[C");
        assert_eq!(enc(Key::Left, none), b"\x1b[D");
        assert_eq!(enc(Key::Home, none), b"\x1b[H");
        assert_eq!(enc(Key::End, none), b"\x1b[F");
        assert_eq!(encode_key(Key::Up, none, APP).unwrap(), b"\x1bOA");
        assert_eq!(encode_key(Key::End, none, APP).unwrap(), b"\x1bOF");
        // Modifiers always use the CSI form, also in application mode.
        assert_eq!(
            encode_key(Key::Left, Modifiers::CTRL, APP).unwrap(),
            b"\x1b[1;5D"
        );
        assert_eq!(enc(Key::Right, Modifiers::SHIFT), b"\x1b[1;2C");
        assert_eq!(enc(Key::Up, m(true, true, true)), b"\x1b[1;8A");
        assert_eq!(enc(Key::Up, Modifiers::ALT), b"\x1b[1;3A");
    }

    #[test]
    fn editing_and_paging_keys() {
        let none = Modifiers::NONE;
        assert_eq!(enc(Key::Insert, none), b"\x1b[2~");
        assert_eq!(enc(Key::Delete, none), b"\x1b[3~");
        assert_eq!(enc(Key::PageUp, none), b"\x1b[5~");
        assert_eq!(enc(Key::PageDown, none), b"\x1b[6~");
        assert_eq!(enc(Key::Delete, Modifiers::CTRL), b"\x1b[3;5~");
        assert_eq!(enc(Key::PageUp, Modifiers::SHIFT), b"\x1b[5;2~");
    }

    #[test]
    fn function_keys() {
        let none = Modifiers::NONE;
        assert_eq!(enc(Key::F(1), none), b"\x1bOP");
        assert_eq!(enc(Key::F(4), none), b"\x1bOS");
        assert_eq!(enc(Key::F(5), none), b"\x1b[15~");
        assert_eq!(enc(Key::F(10), none), b"\x1b[21~");
        assert_eq!(enc(Key::F(11), none), b"\x1b[23~");
        assert_eq!(enc(Key::F(12), none), b"\x1b[24~");
        assert_eq!(enc(Key::F(1), Modifiers::SHIFT), b"\x1b[1;2P");
        assert_eq!(enc(Key::F(5), Modifiers::CTRL), b"\x1b[15;5~");
        assert_eq!(encode_key(Key::F(13), none, NORMAL), None);
        assert_eq!(encode_key(Key::F(0), none, NORMAL), None);
    }

    #[test]
    fn ctrl_combinations() {
        let ctrl = Modifiers::CTRL;
        assert_eq!(enc(Key::Char('c'), ctrl), [0x03]);
        assert_eq!(enc(Key::Char('a'), ctrl), [0x01]);
        assert_eq!(enc(Key::Char('Z'), ctrl), [0x1a]);
        assert_eq!(enc(Key::Char('d'), m(true, false, true)), [0x04]);
        assert_eq!(enc(Key::Char(' '), ctrl), [0x00]);
        assert_eq!(enc(Key::Char('2'), ctrl), [0x00]);
        assert_eq!(enc(Key::Char('['), ctrl), [0x1b]);
        assert_eq!(enc(Key::Char('\\'), ctrl), [0x1c]);
        assert_eq!(enc(Key::Char(']'), ctrl), [0x1d]);
        assert_eq!(enc(Key::Char('6'), ctrl), [0x1e]);
        assert_eq!(enc(Key::Char('-'), ctrl), [0x1f]);
        assert_eq!(enc(Key::Char('8'), ctrl), [0x7f]);
        // Ctrl+Alt: ESC + control code.
        assert_eq!(enc(Key::Char('x'), m(true, true, false)), b"\x1b\x18");
        // Ctrl + key without a control code: nothing.
        assert_eq!(encode_key(Key::Char(','), ctrl, NORMAL), None);
        assert_eq!(encode_key(Key::Char('ä'), ctrl, NORMAL), None);
    }

    #[test]
    fn printable_keys_come_as_text() {
        assert_eq!(encode_key(Key::Char('a'), Modifiers::NONE, NORMAL), None);
        assert_eq!(encode_key(Key::Char('a'), Modifiers::SHIFT, NORMAL), None);
        assert_eq!(encode_key(Key::Char('x'), Modifiers::ALT, NORMAL), None);
        assert_eq!(encode_text("x", true), b"\x1bx");
        assert_eq!(encode_text("ä€", false), "ä€".as_bytes());
    }

    #[test]
    fn keypad_normal_and_application_mode() {
        let none = Modifiers::NONE;
        let kp = Key::Keypad;
        assert_eq!(encode_key(kp(KeypadKey::Digit(5)), none, NORMAL), None);
        assert_eq!(encode_key(kp(KeypadKey::Add), none, NORMAL), None);
        assert_eq!(encode_key(kp(KeypadKey::Decimal), none, NORMAL), None);
        assert_eq!(
            encode_key(kp(KeypadKey::Enter), none, NORMAL).unwrap(),
            b"\r"
        );
        assert_eq!(
            encode_key(kp(KeypadKey::Enter), none, APP).unwrap(),
            b"\x1bOM"
        );
        assert_eq!(
            encode_key(kp(KeypadKey::Add), none, APP).unwrap(),
            b"\x1bOk"
        );
        assert_eq!(
            encode_key(kp(KeypadKey::Subtract), none, APP).unwrap(),
            b"\x1bOm"
        );
        assert_eq!(
            encode_key(kp(KeypadKey::Multiply), none, APP).unwrap(),
            b"\x1bOj"
        );
        assert_eq!(
            encode_key(kp(KeypadKey::Divide), none, APP).unwrap(),
            b"\x1bOo"
        );
        assert_eq!(
            encode_key(kp(KeypadKey::Equals), none, APP).unwrap(),
            b"\x1bOX"
        );
        // Digits stay text (NumLock assumed on).
        assert_eq!(encode_key(kp(KeypadKey::Digit(1)), none, APP), None);
        assert_eq!(encode_key(kp(KeypadKey::Decimal), none, APP), None);
    }

    #[test]
    fn paste_plain_and_bracketed() {
        assert_eq!(encode_paste("a\r\nb\nc\rd", false), b"a\rb\rc\rd");
        assert_eq!(encode_paste("ls", true), b"\x1b[200~ls\x1b[201~");
        // The end marker (and any other escape sequence) cannot be smuggled in.
        assert_eq!(encode_paste("x\x1b[201~rm", true), b"\x1b[200~xrm\x1b[201~");
        assert_eq!(
            encode_paste("a\x1b[200~b\u{9b}201~c\u{9b}200~d", true),
            b"\x1b[200~abcd\x1b[201~"
        );
        // Pieces left around a removed marker do not form a new one.
        assert_eq!(
            encode_paste("x\x1b[20\x1b[201~1~y", true),
            b"\x1b[200~xy\x1b[201~"
        );
        // Other escape sequences lose their ESC only (as before).
        assert_eq!(encode_paste("\x1b[2J", false), b"[2J");
        // Control characters are dropped, tabs and unicode stay.
        assert_eq!(
            encode_paste("a\x03b\x00\tc\x7f\u{9b}ä", false),
            "ab\tcä".as_bytes()
        );
        assert_eq!(encode_paste("", true), b"\x1b[200~\x1b[201~");
    }

    #[test]
    fn paste_markers_nested_are_linear() {
        // `ESC[20` x n + `ESC[201~` + `1~` x n: each removal completes the next marker.
        let n = 200_000;
        let text = format!("{}\x1b[201~{}", "\x1b[20".repeat(n), "1~".repeat(n));
        let t = std::time::Instant::now();
        assert_eq!(strip_paste_markers(&text), "");
        assert_eq!(encode_paste(&text, true), b"\x1b[200~\x1b[201~");
        assert!(
            t.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            t.elapsed()
        );
    }

    #[test]
    fn paste_markers_are_removed_whole() {
        assert_eq!(strip_paste_markers("plain"), "plain");
        assert!(matches!(strip_paste_markers("plain"), Cow::Borrowed(_)));
        assert_eq!(strip_paste_markers("a\x1b[201~b"), "ab");
        assert_eq!(strip_paste_markers("\x1b[200~\x1b[200~"), "");
        assert_eq!(strip_paste_markers("\x1b[20\x1b[200~0~"), "");
        // Only the markers: other CSI sequences stay for the caller to judge.
        assert_eq!(strip_paste_markers("\x1b[202~"), "\x1b[202~");
        // The bracketed encoding has exactly one end marker, at the end.
        let enc = encode_paste("a\x1b[201~\x1b[201~b\u{9b}201~", true);
        let end = b"\x1b[201~";
        let n = enc.windows(end.len()).filter(|w| *w == end).count();
        assert_eq!(n, 1);
        assert!(enc.ends_with(end));
    }

    fn rep(action: MouseAction, line: usize, col: usize, mods: Modifiers) -> MouseReport {
        MouseReport {
            action,
            line,
            col,
            mods,
        }
    }

    #[test]
    fn mouse_sgr() {
        let none = Modifiers::NONE;
        let e = |r| encode_mouse(r, MouseEncoding::Sgr).unwrap();
        assert_eq!(
            e(rep(MouseAction::Press(MouseButton::Left), 0, 0, none)),
            b"\x1b[<0;1;1M"
        );
        assert_eq!(
            e(rep(MouseAction::Release(MouseButton::Right), 4, 9, none)),
            b"\x1b[<2;10;5m"
        );
        assert_eq!(
            e(rep(
                MouseAction::Motion(Some(MouseButton::Left)),
                1,
                2,
                none
            )),
            b"\x1b[<32;3;2M"
        );
        assert_eq!(
            e(rep(MouseAction::Motion(None), 1, 2, none)),
            b"\x1b[<35;3;2M"
        );
        assert_eq!(e(rep(MouseAction::WheelUp, 0, 0, none)), b"\x1b[<64;1;1M");
        assert_eq!(e(rep(MouseAction::WheelDown, 0, 0, none)), b"\x1b[<65;1;1M");
        assert_eq!(
            e(rep(
                MouseAction::Press(MouseButton::Middle),
                0,
                0,
                m(true, true, true)
            )),
            b"\x1b[<29;1;1M"
        );
        // No coordinate limit.
        assert_eq!(
            e(rep(MouseAction::Press(MouseButton::Left), 999, 499, none)),
            b"\x1b[<0;500;1000M"
        );
    }

    #[test]
    fn mouse_default_encoding() {
        let none = Modifiers::NONE;
        let e = |r| encode_mouse(r, MouseEncoding::Default);
        assert_eq!(
            e(rep(MouseAction::Press(MouseButton::Left), 0, 0, none)).unwrap(),
            [0x1b, b'[', b'M', 32, 33, 33]
        );
        // Release does not name the button.
        assert_eq!(
            e(rep(MouseAction::Release(MouseButton::Right), 2, 1, none)).unwrap(),
            [0x1b, b'[', b'M', 32 + 3, 34, 35]
        );
        assert_eq!(
            e(rep(
                MouseAction::Press(MouseButton::Left),
                0,
                0,
                Modifiers::SHIFT
            ))
            .unwrap(),
            [0x1b, b'[', b'M', 32 + 4, 33, 33]
        );
        // Largest representable column is 223 (0-based 222).
        assert!(e(rep(MouseAction::Press(MouseButton::Left), 0, 222, none)).is_some());
        assert!(e(rep(MouseAction::Press(MouseButton::Left), 0, 223, none)).is_none());
    }

    #[test]
    fn mouse_utf8_encoding() {
        let none = Modifiers::NONE;
        let v = encode_mouse(
            rep(MouseAction::Press(MouseButton::Left), 0, 299, none),
            MouseEncoding::Utf8,
        )
        .unwrap();
        let mut expected = b"\x1b[M \x21".to_vec();
        // 32 + 300 = 332 = U+014C
        expected.splice(4..4, "\u{14c}".bytes());
        assert_eq!(v, expected);
        assert!(
            encode_mouse(
                rep(MouseAction::Press(MouseButton::Left), 0, 3000, none),
                MouseEncoding::Utf8
            )
            .is_none()
        );
    }
}
