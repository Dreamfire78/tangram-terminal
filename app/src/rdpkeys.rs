//! The keyboard of a focused RDP block: keys go to the remote session as scancodes,
//! like mstsc does it.
//!
//! # Where the keys come from
//!
//! egui's key events carry no scancodes, and its text events are already translated by the local layout. On
//! Windows the key messages (`WM_KEYDOWN`, `WM_KEYUP`, `WM_SYSKEYDOWN`, `WM_SYSKEYUP`) are taken in winit's
//! message hook (`EventLoopBuilderExtWindows::with_msg_hook`, set up in `main.rs`), before
//! `TranslateMessage` and before the window procedure: scancode (lParam bits 16–23) and extended flag
//! (bit 24) of every press, release and auto-repeat as Windows delivers them. A key that goes to the session
//! is swallowed there: no `WM_CHAR`, no local dead-key state (the server combines dead keys with its own
//! layout), no window menu for Alt, no egui event. Subclassing the window (`winguard.rs`) would see the
//! messages only after `TranslateMessage`: the local layout would still eat dead keys and post characters.
//!
//! The capture is armed by the window frame (`window.rs`) for the focused, connected RDP block of the window
//! with the keyboard focus while no dialog, menu or picker lies over it ([`update`]); it ends when that is no
//! longer true and at once when the window loses the keyboard focus (`WM_KILLFOCUS` in `winguard.rs`). Arming
//! sends the lock key state (Caps/Num/Scroll Lock) as a synchronize event; ending releases every key that is
//! down in the session.
//!
//! # Rules ([`Router`])
//!
//! - Every key press, release and repeat goes to the session as scancode + extended flag (Shift, Ctrl and Alt
//!   also to winit, so that egui's modifier state stays right).
//! - AltGr: Windows sends a fake left Ctrl right before the right Alt (same message time). It is not sent:
//!   the right Alt is AltGr for the server's layout, and an extra Ctrl would turn AltGr+Q into Ctrl+@. The right Alt
//!   is often not in the queue yet when the Ctrl is handled: a left Ctrl press is then held back until the next
//!   key (or 40 ms, `WM_TIMER`) shows whether it was the fake one. The fake
//!   Shift events around keypad keys with Num Lock and Shift (`E0 2A`, `E0 36`) are dropped likewise (the
//!   server makes its own).
//! - Num Lock arrives as `0x45` extended and Pause as `0x45` without: Num Lock goes as `0x45`, Pause as the
//!   E1 sequence ([`InputEvent::Pause`]). Print Screen has no press message (Windows keeps it): its release is
//!   sent as press and release.
//! - Shortcuts: a key that completes a shortcut whose action stays with Tangram (`[rdp_shortcuts]`, default
//!   block and tab navigation unless the connection has `send_navigation_keys`, [`tangram_config::rdp_route_for`]) goes to winit instead (and so to the app's shortcuts), with
//!   its release and its repeats while they still make a local shortcut (a repeat after Alt went up is dropped:
//!   egui would take it for a plain key and its text would reach the session). If Alt is down in the
//!   session then, a Ctrl tap is sent first so that the later Alt release does not open the menu bar of the
//!   remote program. A chord prefix lets the next key through too. egui text that belongs to a key passed to
//!   winit never goes to the session (`input.rs`): only text without a key does (programs, IME).
//! - Ctrl+Alt+End goes as Ctrl+Alt+Del (like mstsc; the real one is the local secure attention sequence).
//! - The Windows key, Alt+Tab, Alt+Esc and Ctrl+Esc never become window messages while the window is in the
//!   foreground: the keyboard hook (`rdphook.rs`) takes them and hands them to [`Router::hook_key`],
//!   in order with the messages. A Windows key message (hook not on yet) stays local, as do `VK_PACKET` (text
//!   typed by programs) and `VK_PROCESSKEY` (IME): their text reaches the block as egui text and goes as
//!   Unicode events (`view/rdp.rs`).
//!
//! On Linux the key events come from egui-winit's window event hook instead, with the same router
//! (`rdpkeys_unix.rs`; system keys: `syskeys.rs`). On other systems nothing is captured; the block keeps the egui
//! path (`view/rdp.rs`).

// The router and its tables serve the Windows and Linux captures; elsewhere only the tests use them.
#![cfg_attr(not(any(windows, unix)), allow(dead_code))]

use std::collections::BTreeMap;

use tangram_config::{self as cfg, RdpRoute};
use tangram_rdp::InputEvent;

/// Virtual-key codes (copies, so that the rules can be tested anywhere).
pub(crate) mod vk {
    /// Ctrl+Pause (Break).
    pub const CANCEL: u16 = 0x03;
    pub const BACK: u16 = 0x08;
    pub const TAB: u16 = 0x09;
    pub const RETURN: u16 = 0x0D;
    pub const SHIFT: u16 = 0x10;
    pub const CONTROL: u16 = 0x11;
    pub const MENU: u16 = 0x12;
    pub const PAUSE: u16 = 0x13;
    pub const CAPITAL: u16 = 0x14;
    pub const ESCAPE: u16 = 0x1B;
    pub const SPACE: u16 = 0x20;
    pub const PRIOR: u16 = 0x21;
    pub const NEXT: u16 = 0x22;
    pub const END: u16 = 0x23;
    pub const HOME: u16 = 0x24;
    pub const LEFT: u16 = 0x25;
    pub const UP: u16 = 0x26;
    pub const RIGHT: u16 = 0x27;
    pub const DOWN: u16 = 0x28;
    pub const SNAPSHOT: u16 = 0x2C;
    pub const INSERT: u16 = 0x2D;
    pub const DELETE: u16 = 0x2E;
    pub const LWIN: u16 = 0x5B;
    pub const RWIN: u16 = 0x5C;
    pub const NUMPAD0: u16 = 0x60;
    pub const NUMPAD9: u16 = 0x69;
    pub const MULTIPLY: u16 = 0x6A;
    pub const ADD: u16 = 0x6B;
    pub const SUBTRACT: u16 = 0x6D;
    pub const DIVIDE: u16 = 0x6F;
    pub const F1: u16 = 0x70;
    pub const F24: u16 = 0x87;
    pub const NUMLOCK: u16 = 0x90;
    pub const SCROLL: u16 = 0x91;
    pub const PROCESSKEY: u16 = 0xE5;
    pub const PACKET: u16 = 0xE7;
}

/// Scancodes the rules look at.
const SC_LCTRL: u8 = 0x1D;
const SC_ALT: u8 = 0x38;
const SC_RSHIFT: u8 = 0x36;
const SC_NUMLOCK_PAUSE: u8 = 0x45;
const SC_LWIN: u8 = 0x5B;
const SC_RWIN: u8 = 0x5C;
/// Delete (E0 53): Ctrl+Alt+End goes to the session as Ctrl+Alt+Del (like mstsc).
const SC_DELETE: u8 = 0x53;

/// A key message as the window got it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RawKey {
    pub vk: u16,
    /// Scancode (lParam bits 16–23; 0 for keys injected by virtual-key code only).
    pub scan: u8,
    /// Extended key (E0 prefix, lParam bit 24).
    pub ext: bool,
    pub pressed: bool,
    /// Message time (ms): the fake left Ctrl of AltGr has the time of its right Alt.
    pub time: u32,
}

impl RawKey {
    /// From the `wParam`/`lParam`/time of a key message.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn from_msg(wparam: usize, lparam: isize, pressed: bool, time: u32) -> Self {
        let l = lparam as usize;
        Self {
            vk: (wparam & 0xFFFF) as u16,
            scan: ((l >> 16) & 0xFF) as u8,
            ext: (l >> 24) & 1 == 1,
            pressed,
            time,
        }
    }

    fn is_left_ctrl(&self) -> bool {
        self.vk == vk::CONTROL && !self.ext
    }

    fn is_right_alt(&self) -> bool {
        self.vk == vk::MENU && self.ext
    }
}

/// What the system's keyboard layout says about a virtual key (Win32 on Windows, fixed values in tests).
pub(crate) trait KeyEnv {
    /// The unshifted character of a key (`MapVirtualKeyW(MAPVK_VK_TO_CHAR)`), for punctuation shortcuts.
    fn char_of(&self, vk: u16) -> Option<char>;
    /// Scancode and extended flag of a key (`MAPVK_VK_TO_VSC_EX`), for messages without a scancode.
    fn scan_of(&self, vk: u16) -> Option<(u8, bool)>;
}

/// A key in the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionKey {
    Code(u8, bool),
    Pause,
}

impl SessionKey {
    fn event(self, pressed: bool) -> InputEvent {
        match self {
            Self::Code(scancode, extended) => InputEvent::Key {
                scancode,
                extended,
                pressed,
            },
            Self::Pause => InputEvent::Pause { pressed },
        }
    }

    fn is_alt(self) -> bool {
        matches!(self, Self::Code(SC_ALT, _))
    }

    fn is_ctrl(self) -> bool {
        matches!(self, Self::Code(SC_LCTRL, _))
    }

    fn is_win(self) -> bool {
        matches!(self, Self::Code(SC_LWIN | SC_RWIN, true))
    }

    /// The session key of a key message (`None`: no scancode known).
    fn of(k: &RawKey, env: &dyn KeyEnv) -> Option<Self> {
        let (scan, ext) = if k.scan != 0 {
            (k.scan, k.ext)
        } else {
            match env.scan_of(k.vk) {
                Some(s) if s.0 != 0 => s,
                _ => return None,
            }
        };
        Some(if scan == SC_NUMLOCK_PAUSE {
            if k.vk == vk::PAUSE && !ext {
                Self::Pause
            } else {
                Self::Code(SC_NUMLOCK_PAUSE, false) // Num Lock
            }
        } else {
            Self::Code(scan, ext)
        })
    }
}

/// Where a pressed key went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dest {
    /// Only to the session.
    Session,
    /// Only to winit (a shortcut that stays with Tangram).
    App,
    /// Both (Shift, Ctrl, Alt).
    Both,
}

/// Left and right modifiers as pressed locally (for shortcut matching).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Mods {
    pub lctrl: bool,
    pub rctrl: bool,
    pub lalt: bool,
    pub ralt: bool,
    pub lshift: bool,
    pub rshift: bool,
}

impl Mods {
    fn set(&mut self, vk: u16, scan: u8, ext: bool, down: bool) {
        match vk {
            vk::CONTROL if ext => self.rctrl = down,
            vk::CONTROL => self.lctrl = down,
            vk::MENU if ext => self.ralt = down,
            vk::MENU => self.lalt = down,
            vk::SHIFT if scan == SC_RSHIFT => self.rshift = down,
            vk::SHIFT => self.lshift = down,
            _ => {}
        }
    }
}

/// The shortcuts that stay with Tangram while an RDP block has the keyboard: the first keystroke of every
/// binding of an action routed [`RdpRoute::Local`] (`true` = start of a two-step chord).
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct LocalKeys {
    combos: Vec<(cfg::KeyCombo, bool)>,
}

impl LocalKeys {
    pub fn new(
        keymap: &cfg::Keymap,
        routes: &BTreeMap<String, RdpRoute>,
        send_navigation: bool,
    ) -> Self {
        let mut combos = Vec::new();
        for (action, chords) in keymap.iter() {
            if cfg::rdp_route_for(routes, action, send_navigation) != RdpRoute::Local {
                continue;
            }
            for chord in chords {
                if let Some(first) = chord.steps().first() {
                    let entry = (*first, chord.steps().len() > 1);
                    if !combos.contains(&entry) {
                        combos.push(entry);
                    }
                }
            }
        }
        Self { combos }
    }

    /// The first strokes of every binding of the key map, whatever its route (Multiexec: such a key typed in
    /// an RDP block is a shortcut, never input for the terminals of the tab; a terminal itself never gets it).
    pub fn bound(keymap: &cfg::Keymap) -> Self {
        let mut combos = Vec::new();
        for (_, chords) in keymap.iter() {
            for chord in chords {
                if let Some(first) = chord.steps().first() {
                    let entry = (*first, chord.steps().len() > 1);
                    if !combos.contains(&entry) {
                        combos.push(entry);
                    }
                }
            }
        }
        Self { combos }
    }

    /// Whether key `vk` with the shortcut modifiers `mods` (`None`: AltGr) starts one of these shortcuts.
    pub fn hit(&self, vk_code: u16, mods: Option<cfg::Modifiers>, env: &dyn KeyEnv) -> bool {
        mods.and_then(|m| combo_of(vk_code, m, env))
            .and_then(|c| self.find(c))
            .is_some()
    }

    /// `Some(prefix)` if the combo starts a local shortcut (also without Shift for punctuation, like the
    /// app's lookup).
    fn find(&self, c: cfg::KeyCombo) -> Option<bool> {
        let alt = crate::keys::combo_without_shift(c);
        self.combos
            .iter()
            .find(|(k, _)| *k == c || Some(*k) == alt)
            .map(|(_, prefix)| *prefix)
    }
}

/// The shortcut combo of a virtual key with the given modifiers (`None` for keys shortcuts cannot use). Letters
/// follow the layout (their virtual-key code does), digits the physical row, like `keys::combo`.
pub(crate) fn combo_of(vk: u16, mods: cfg::Modifiers, env: &dyn KeyEnv) -> Option<cfg::KeyCombo> {
    use cfg::Key as K;
    let key = match vk {
        vk::RETURN => K::Enter,
        vk::ESCAPE => K::Escape,
        vk::TAB => K::Tab,
        vk::SPACE => K::Space,
        vk::BACK => K::Backspace,
        vk::DELETE => K::Delete,
        vk::INSERT => K::Insert,
        vk::HOME => K::Home,
        vk::END => K::End,
        vk::PRIOR => K::PageUp,
        vk::NEXT => K::PageDown,
        vk::UP => K::ArrowUp,
        vk::DOWN => K::ArrowDown,
        vk::LEFT => K::ArrowLeft,
        vk::RIGHT => K::ArrowRight,
        // With Ctrl, Pause comes as Break (VK_CANCEL).
        vk::PAUSE | vk::CANCEL => K::Pause,
        vk::F1..=vk::F24 => K::F((vk - vk::F1 + 1) as u8),
        0x41..=0x5A => K::Char(char::from(vk as u8).to_ascii_lowercase()),
        0x30..=0x39 => K::Char(char::from(vk as u8)),
        vk::NUMPAD0..=vk::NUMPAD9 => K::Char(char::from(b'0' + (vk - vk::NUMPAD0) as u8)),
        vk::ADD => K::Char('+'),
        vk::SUBTRACT => K::Char('-'),
        vk::MULTIPLY => K::Char('*'),
        vk::DIVIDE => K::Char('/'),
        _ => {
            let c = env.char_of(vk)?;
            if c.is_control() || c.is_whitespace() {
                return None;
            }
            K::Char(c.to_lowercase().next().unwrap_or(c))
        }
    };
    Some(cfg::KeyCombo { mods, key })
}

/// What to do with one key message.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Outcome {
    /// Sent to the session, in this order.
    pub events: Vec<InputEvent>,
    /// The message goes on to winit (otherwise it is swallowed).
    pub pass: bool,
    /// A left Ctrl press is held back (it may be the fake one of AltGr): call [`Router::flush_pending`]
    /// shortly if no other key comes.
    pub wait: bool,
}

impl Outcome {
    fn pass() -> Self {
        Self {
            pass: true,
            ..Self::default()
        }
    }
}

/// Key state of one capture: which keys are down and where they went.
#[derive(Debug, Default)]
pub(crate) struct Router {
    /// Keys pressed while capturing, in order.
    down: Vec<(SessionKey, Dest)>,
    mods: Mods,
    /// The fake left Ctrl of AltGr is down.
    fake_ctrl: bool,
    /// A left Ctrl press (with its message time) not sent yet: the right Alt of AltGr may follow.
    pending_ctrl: Option<u32>,
    /// The previous key started a local chord: the next key goes to winit too.
    pass_next: bool,
    /// A key pressed as another one (End with Ctrl+Alt went as Delete) until it is released.
    remap: Option<(SessionKey, SessionKey)>,
    /// The right Alt is AltGr in the local layout (Linux: no fake Ctrl marks it, the layout says so).
    ralt_altgr: bool,
}

impl Router {
    /// A new capture; `mods` are the modifiers already held (they were pressed before the capture).
    pub fn new(mods: Mods) -> Self {
        Self {
            mods,
            ..Self::default()
        }
    }

    fn dest_of(&self, k: SessionKey) -> Option<Dest> {
        self.down
            .iter()
            .find(|(d, _)| *d == k)
            .map(|(_, dest)| *dest)
    }

    fn record(&mut self, k: SessionKey, dest: Dest) {
        if self.dest_of(k).is_none() {
            self.down.push((k, dest));
        }
    }

    fn forget(&mut self, k: SessionKey) -> Option<Dest> {
        let i = self.down.iter().position(|(d, _)| *d == k)?;
        Some(self.down.remove(i).1)
    }

    /// A Ctrl tap if an Alt (or with `win`, a Windows key) is down in the session and no Ctrl: keeps the later
    /// Alt release from opening the menu bar of the remote program (Windows only opens it for Alt pressed and
    /// released alone), and the Windows key release from opening the remote Start menu.
    fn menu_mask(&self, win: bool, out: &mut Vec<InputEvent>) {
        let in_session =
            |f: fn(SessionKey) -> bool| self.down.iter().any(|(k, d)| *d != Dest::App && f(*k));
        let masked = in_session(SessionKey::is_alt) || (win && in_session(SessionKey::is_win));
        if masked && !in_session(SessionKey::is_ctrl) {
            let ctrl = SessionKey::Code(SC_LCTRL, false);
            out.push(ctrl.event(true));
            out.push(ctrl.event(false));
        }
    }

    /// Whether the right Alt is AltGr in the local layout (set on its press where no fake Ctrl tells it).
    #[cfg_attr(not(unix), allow(dead_code))]
    pub fn set_ralt_altgr(&mut self, altgr: bool) {
        self.ralt_altgr = altgr;
    }

    /// The modifiers held now (AltGr counts as Ctrl and Alt here).
    pub(crate) fn held(&self) -> cfg::Modifiers {
        cfg::Modifiers {
            ctrl: self.mods.lctrl || self.mods.rctrl,
            alt: self.mods.lalt || self.mods.ralt,
            shift: self.mods.lshift || self.mods.rshift,
            meta: false,
        }
    }

    /// The modifiers held now as a shortcut sees them (`None`: AltGr is held, it types characters).
    pub(crate) fn shortcut_mods(&self) -> Option<cfg::Modifiers> {
        // AltGr (fake Ctrl + right Alt, or a right Alt the layout makes AltGr) types characters; it is never a
        // Ctrl+Alt or Alt shortcut.
        if (self.fake_ctrl || self.ralt_altgr) && self.mods.ralt {
            return None;
        }
        Some(cfg::Modifiers {
            ctrl: self.mods.lctrl || self.mods.rctrl,
            alt: self.mods.lalt || self.mods.ralt,
            shift: self.mods.lshift || self.mods.rshift,
            meta: false,
        })
    }

    /// Handles one key message. `fake_ctrl`: the message is the left Ctrl that Windows sends in front of AltGr
    /// (the caller saw the right Alt with the same time next in the queue).
    ///
    /// Often the right Alt is not in the queue yet when the left Ctrl is handled (found in the GUI test: the
    /// system posts the two one after the other). So a left Ctrl press that is not known as fake is held back
    /// ([`Outcome::wait`]): a right Alt press with the same message time makes it the fake one (never sent),
    /// any other key sends it first, and [`Router::flush_pending`] sends it after a short wait.
    pub fn key(
        &mut self,
        k: RawKey,
        fake_ctrl: bool,
        env: &dyn KeyEnv,
        local: &LocalKeys,
    ) -> Outcome {
        if let Some(t) = self.pending_ctrl {
            if k.is_right_alt() && k.pressed && k.time == t {
                self.pending_ctrl = None;
                self.fake_ctrl = true;
                return self.key_inner(k, false, env, local);
            }
            let first = self.flush_pending(env, local);
            let mut out = self.key(k, fake_ctrl, env, local);
            out.events.splice(0..0, first);
            return out;
        }
        if k.is_left_ctrl() && !fake_ctrl {
            let held = self.dest_of(SessionKey::Code(SC_LCTRL, false)).is_some();
            if k.pressed && !held && !self.fake_ctrl {
                self.pending_ctrl = Some(k.time);
                return Outcome {
                    pass: true,
                    wait: true,
                    ..Outcome::default()
                };
            }
            if !k.pressed && !held && self.fake_ctrl {
                // The release of the fake Ctrl (its press was never sent).
                self.fake_ctrl = false;
                return Outcome::pass();
            }
        }
        self.key_inner(k, fake_ctrl, env, local)
    }

    /// Sends a held-back left Ctrl press (no right Alt followed it in time).
    pub fn flush_pending(&mut self, env: &dyn KeyEnv, local: &LocalKeys) -> Vec<InputEvent> {
        match self.pending_ctrl.take() {
            Some(time) => {
                let k = RawKey {
                    vk: vk::CONTROL,
                    scan: SC_LCTRL,
                    ext: false,
                    pressed: true,
                    time,
                };
                self.key_inner(k, false, env, local).events
            }
            None => Vec::new(),
        }
    }

    fn key_inner(
        &mut self,
        k: RawKey,
        fake_ctrl: bool,
        env: &dyn KeyEnv,
        local: &LocalKeys,
    ) -> Outcome {
        match k.vk {
            // Text from programs and the IME: winit turns it into text, the block sends it as Unicode.
            vk::PACKET | vk::PROCESSKEY => return Outcome::pass(),
            // A Windows key message means the keyboard hook let it through (not armed yet, or held from
            // before): it stays local. With the hook, it comes through [`Router::hook_key`].
            vk::LWIN | vk::RWIN => return Outcome::pass(),
            vk::CONTROL if fake_ctrl && !k.ext => {
                self.fake_ctrl = k.pressed;
                return Outcome::pass();
            }
            vk::SHIFT if k.ext => return Outcome::pass(), // fake Shift around keypad keys
            _ => {}
        }
        let Some(mut key) = SessionKey::of(&k, env) else {
            return Outcome::pass();
        };
        if let Some((from, to)) = self.remap
            && from == key
        {
            key = to;
            if !k.pressed {
                self.remap = None;
            }
        }
        let mut out = Outcome::default();
        if matches!(k.vk, vk::SHIFT | vk::CONTROL | vk::MENU) {
            let (scan, ext) = match key {
                SessionKey::Code(s, e) => (s, e),
                SessionKey::Pause => (SC_NUMLOCK_PAUSE, false),
            };
            self.mods.set(k.vk, scan, ext, k.pressed);
            if k.pressed {
                self.record(key, Dest::Both);
            } else {
                self.forget(key);
                if k.vk == vk::CONTROL && !ext {
                    self.fake_ctrl = false;
                }
            }
            out.events.push(key.event(k.pressed));
            out.pass = true;
            return out;
        }
        if !k.pressed {
            match self.forget(key) {
                Some(Dest::App) => out.pass = true,
                Some(_) => out.events.push(key.event(false)),
                None if k.vk == vk::SNAPSHOT => {
                    // Windows delivers no press for Print Screen.
                    out.events.push(key.event(true));
                    out.events.push(key.event(false));
                }
                None => {
                    // Pressed before the capture: winit saw the press, so it gets the release; the session
                    // gets it too (harmless if it never saw the press).
                    out.events.push(key.event(false));
                    out.pass = true;
                }
            }
            return out;
        }
        let dest = match self.dest_of(key) {
            // Auto-repeat of a local shortcut's key: on to winit only while it still makes a local shortcut. Once
            // Alt is up and M still held, egui would see a plain M and send its text to the session.
            Some(Dest::App) if !self.completes_local(k.vk, env, local) => {
                return Outcome::default();
            }
            Some(d) => d, // auto-repeat goes where the press went
            None => {
                let local_hit = if std::mem::take(&mut self.pass_next) {
                    Some(false)
                } else if matches!(k.vk, vk::CAPITAL | vk::NUMLOCK | vk::SCROLL) {
                    None
                } else {
                    self.local_hit(k.vk, env, local)
                };
                let d = match local_hit {
                    Some(prefix) => {
                        self.pass_next = prefix;
                        self.menu_mask(false, &mut out.events);
                        Dest::App
                    }
                    None => Dest::Session,
                };
                if d == Dest::Session && k.vk == vk::END && self.ctrl_alt() {
                    // Ctrl+Alt+Del never reaches a program (secure attention sequence): Ctrl+Alt+End stands in.
                    let del = SessionKey::Code(SC_DELETE, true);
                    self.remap = Some((key, del));
                    key = del;
                }
                self.record(key, d);
                d
            }
        };
        match dest {
            Dest::App => out.pass = true,
            _ => out.events.push(key.event(true)),
        }
        out
    }

    /// Releases everything that is down in the session (focus lost, capture ended), last pressed first.
    pub fn release_all(&mut self) -> Vec<InputEvent> {
        let mut out = Vec::new();
        self.menu_mask(true, &mut out);
        for (k, d) in self.down.drain(..).rev() {
            if d != Dest::App {
                out.push(k.event(false));
            }
        }
        self.fake_ctrl = false;
        self.pending_ctrl = None; // never sent
        self.pass_next = false;
        self.remap = None;
        out
    }

    /// A key the keyboard hook took (`rdphook.rs`: Windows key, Alt+Tab, …): it goes to the session only (there
    /// is no window message for winit), never as a shortcut, in order after the keys before it.
    pub fn hook_key(&mut self, k: RawKey, env: &dyn KeyEnv, local: &LocalKeys) -> Vec<InputEvent> {
        let mut out = self.flush_pending(env, local);
        let Some(key) = SessionKey::of(&k, env) else {
            return out;
        };
        if k.pressed {
            self.record(key, Dest::Session);
        } else {
            self.forget(key);
        }
        out.push(key.event(k.pressed));
        out
    }

    /// `Some(prefix)` if `vk` with the modifiers held now starts a local shortcut (`true`: a chord prefix).
    fn local_hit(&self, vk: u16, env: &dyn KeyEnv, local: &LocalKeys) -> Option<bool> {
        self.shortcut_mods()
            .and_then(|m| combo_of(vk, m, env))
            .and_then(|c| local.find(c))
    }

    fn completes_local(&self, vk: u16, env: &dyn KeyEnv, local: &LocalKeys) -> bool {
        self.local_hit(vk, env, local).is_some()
    }

    /// Ctrl and Alt are held (not AltGr): End goes as Delete.
    fn ctrl_alt(&self) -> bool {
        self.shortcut_mods().is_some_and(|m| m.ctrl && m.alt)
    }
}

// -------------------------------------------------------------------------------------------------
// Capture state (Windows)
// -------------------------------------------------------------------------------------------------

/// What the window frame wants captured: the focused, connected RDP block of a focused window.
pub(crate) struct Target {
    pub block: tangram_layout::BlockId,
    pub session: std::sync::Weak<tangram_rdp::RdpSession>,
    pub local: LocalKeys,
    /// Multiexec: where the keys go besides the session (`mxkeys.rs`).
    pub spread: crate::mxkeys::Spread,
    /// Wakes the UI thread (keys queued for the terminals of the tab).
    pub waker: tangram_term::Waker,
}

impl crate::app::TangramApp {
    /// What this window wants captured now: its focused block if that is a connected RDP block, the window
    /// has the keyboard focus and nothing else takes the keys (dialog, menu, picker, popup, settings, text
    /// field, drag).
    fn rdp_capture_target(&self) -> Option<Target> {
        let w = &self.win;
        if !w.focused
            || w.minimized
            || w.picker.is_some()
            || w.status_popup
            || w.field_focus
            || self.drag.is_some()
            || self.settings_tab_active()
            || !self.views_have_keyboard()
        {
            return None;
        }
        let id = self.focused()?;
        if self.dialog_of(id).is_some() {
            return None;
        }
        let live = self.rdp.blocks.get(&id)?.live()?;
        let send_navigation = live.send_navigation;
        if !matches!(live.state, tangram_rdp::SessionState::Connected(_)) {
            return None;
        }
        Some(Target {
            block: id,
            session: std::sync::Arc::downgrade(&live.session),
            local: LocalKeys::new(
                &self.config.keymap,
                &self.config.settings.rdp_shortcuts,
                send_navigation,
            ),
            spread: self.multiexec_spread(id),
            waker: std::sync::Arc::clone(&self.waker),
        })
    }

    /// Multiexec: where the keys of the captured RDP block `id` go besides its session.
    fn multiexec_spread(&self, id: tangram_layout::BlockId) -> crate::mxkeys::Spread {
        let mut spread = crate::mxkeys::Spread::default();
        for b in self.multiexec_targets(id).into_iter().filter(|b| *b != id) {
            match self.rdp.blocks.get(&b).and_then(|r| r.live()) {
                Some(l) => spread
                    .peers
                    .push((b, std::sync::Arc::downgrade(&l.session))),
                None => spread.terminals |= self.blocks.term(&b).is_some_and(|x| x.term.is_some()),
            }
        }
        if spread.terminals {
            spread.shortcuts = LocalKeys::bound(&self.config.keymap);
        }
        spread
    }

    /// Arms, updates or ends the key capture for this window (every window frame).
    pub(crate) fn update_rdp_capture(&self) {
        let target = self.rdp_capture_target();
        if crate::rdptrace::on() && target.is_none() {
            self.trace_no_capture();
        }
        update(self.win.id, target);
    }

    /// Trace: why a focused RDP block is not captured (written when the reason changes).
    fn trace_no_capture(&self) {
        let Some(id) = self.focused().filter(|id| self.rdp.blocks.contains_key(id)) else {
            return;
        };
        let w = &self.win;
        let connected = self
            .rdp
            .blocks
            .get(&id)
            .and_then(|b| b.live())
            .is_some_and(|l| matches!(l.state, tangram_rdp::SessionState::Connected(_)));
        crate::rdptrace::changed(format!(
            "frame: focused RDP block not captured: window_focused={} minimized={} picker={} popup={} \
             field={} drag={} settings={} views_keyboard={} dialog={} connected={connected}",
            w.focused,
            w.minimized,
            w.picker.is_some(),
            w.status_popup,
            w.field_focus,
            self.drag.is_some(),
            self.settings_tab_active(),
            self.views_have_keyboard(),
            self.dialog_of(id).is_some(),
        ));
    }

    /// A key of a captured RDP block that the message hook let through (a shortcut that stays with Tangram):
    /// runs it, but only an action routed [`RdpRoute::Local`] – what goes to the session never runs here,
    /// even if the egui key should map differently than the virtual key did.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn rdp_shortcut(
        &mut self,
        block: tangram_layout::BlockId,
        key: eframe::egui::Key,
        physical: Option<eframe::egui::Key>,
        mods: eframe::egui::Modifiers,
        area: eframe::egui::Rect,
        m: &crate::render::Metrics,
        ppp: f32,
        now: std::time::Instant,
    ) {
        use crate::actions::{Action, KeyOutcome};
        let Some(combo) = crate::keys::combo(key, physical, mods) else {
            return;
        };
        match self.win.chord.press(&self.config.keymap, combo, now) {
            KeyOutcome::Action(id) => {
                self.win.suppress_text = true;
                let send_navigation = self
                    .rdp
                    .blocks
                    .get(&block)
                    .and_then(|b| b.live())
                    .is_some_and(|l| l.send_navigation);
                if cfg::rdp_route_for(&self.config.settings.rdp_shortcuts, &id, send_navigation)
                    == RdpRoute::Local
                    && let Some(a) = Action::from_id(&id)
                {
                    self.run_action(a, area, m, ppp);
                }
            }
            KeyOutcome::Pending | KeyOutcome::Cancelled => self.win.suppress_text = true,
            KeyOutcome::PassThrough => {}
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::sync::Weak;
    use std::sync::atomic::{AtomicIsize, Ordering};

    use tangram_layout::{BlockId, WindowId};
    use tangram_rdp::{InputEvent, LockKeys, RdpSession};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetFocus, GetKeyState, GetKeyboardLayout, GetKeyboardState, MAPVK_VK_TO_CHAR,
        MAPVK_VK_TO_VSC_EX, MapVirtualKeyW, ToUnicodeEx, VK_CAPITAL, VK_LCONTROL, VK_LMENU,
        VK_LSHIFT, VK_MENU, VK_NUMLOCK, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_SCROLL, VK_SPACE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GA_ROOT, GetAncestor, GetForegroundWindow, KillTimer, MSG, PM_NOREMOVE, PeekMessageW,
        SetTimer, WM_KEYDOWN, WM_KEYFIRST, WM_KEYLAST, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
        WM_TIMER,
    };

    use super::{KeyEnv, LocalKeys, Mods, RawKey, Router, Target, vk};
    use crate::mxkeys::{self, Mirror};
    use crate::rdphook::{self, HookCmd};
    use crate::rdptrace::rdp_trace;

    struct Capture {
        window: WindowId,
        block: BlockId,
        session: Weak<RdpSession>,
        local: LocalKeys,
        router: Router,
        /// The captured window and its top-level window.
        hwnd: isize,
        root: isize,
        /// Generation of the keyboard hook while it is on (`rdphook.rs`).
        hook: Option<u32>,
        /// Key messages handled since the hook was switched on (orders the hook's keys after them).
        seen: u64,
        /// Multiexec: the other RDP sessions and the terminals of the tab.
        mirror: Mirror,
        waker: tangram_term::Waker,
        /// A dead key of the local layout waits for its next key ([`to_unicode`]).
        dead: bool,
    }

    impl Capture {
        fn send(&self, events: &[InputEvent]) {
            if let Some(s) = self.session.upgrade() {
                s.send_input(events);
            }
        }

        /// Multiexec: key `raw` went to the session as `events`; the other sessions get them too (no system
        /// key), the terminals of the tab the key as they encode it.
        fn spread(&mut self, raw: &RawKey, events: &[InputEvent], hooked: bool) {
            let spread = self.mirror.key(raw, self.router.held(), events, hooked);
            if !spread || !raw.pressed || events.is_empty() || !self.mirror.terminals() {
                return;
            }
            let held = self.router.held();
            let mut mods = self.router.shortcut_mods();
            // Ctrl+Alt is AltGr on Windows: a key that makes a character with it is text, as in a
            // terminal itself (`keys::ctrl_alt_char`).
            let altgr = mods.is_none() || (held.ctrl && held.alt);
            let (text, dead) = to_unicode(raw, altgr);
            self.dead = dead;
            if altgr
                && text
                    .as_deref()
                    .is_some_and(|t| t.chars().any(|c| !c.is_control()))
            {
                mods = None;
            }
            if self.mirror.is_shortcut(raw.vk, mods, &Win32) {
                return;
            }
            if let Some(k) = mxkeys::term_key(raw.vk, mods, held.shift, text.as_deref()) {
                mxkeys::queue_term_key(self.block, k);
                (self.waker)();
            }
        }

        /// Switches the keyboard hook on or off: on while this capture's window is the foreground window.
        fn switch_hook(&mut self) {
            // SAFETY: no preconditions.
            let fg = unsafe { GetForegroundWindow() } as isize;
            match rdphook::hook_step(self.hook.is_some(), true, fg == self.root) {
                Some(HookCmd::Install) => {
                    self.hook = rdphook::activate(self.hwnd, self.root);
                    self.seen = 0;
                }
                Some(HookCmd::Uninstall) => {
                    rdphook::deactivate();
                    self.hook = None;
                }
                None => {}
            }
        }

        /// Sends the keys the hook took that may go now (after the key messages before them).
        fn drain_hook(&mut self, keys_waiting: bool) {
            let Some(generation) = self.hook else {
                return;
            };
            for k in rdphook::take_keys(generation, &mut self.seen, keys_waiting) {
                let events = self.router.hook_key(k, &Win32, &self.local);
                self.send(&events);
                self.spread(&k, &events, true);
            }
        }
    }

    thread_local! {
        static STATE: RefCell<Option<Capture>> = const { RefCell::new(None) };
    }
    /// The window whose key messages are captured (0 = none). Read first in the message hook.
    static HWND: AtomicIsize = AtomicIsize::new(0);

    struct Win32;

    impl KeyEnv for Win32 {
        fn char_of(&self, vk: u16) -> Option<char> {
            // SAFETY: no preconditions. Bit 31 marks dead keys; the character is in the low word.
            let v = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_CHAR) };
            char::from_u32(v & 0xFFFF).filter(|c| *c != '\0')
        }

        fn scan_of(&self, vk: u16) -> Option<(u8, bool)> {
            // SAFETY: no preconditions. 0xE0xx = extended.
            let v = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC_EX) };
            (v != 0).then_some(((v & 0xFF) as u8, v & 0xFF00 == 0xE000))
        }
    }

    fn down(vk: u16) -> bool {
        // SAFETY: no preconditions.
        (unsafe { GetKeyState(i32::from(vk)) } as u16) & 0x8000 != 0
    }

    fn toggled(vk: u16) -> bool {
        // SAFETY: no preconditions.
        let state = unsafe { GetKeyState(i32::from(vk)) };
        state & 1 != 0
    }

    fn held_mods() -> Mods {
        Mods {
            lctrl: down(VK_LCONTROL),
            rctrl: down(VK_RCONTROL),
            lalt: down(VK_LMENU),
            ralt: down(VK_RMENU),
            lshift: down(VK_LSHIFT),
            rshift: down(VK_RSHIFT),
        }
    }

    fn lock_keys() -> LockKeys {
        LockKeys {
            caps_lock: toggled(VK_CAPITAL),
            num_lock: toggled(VK_NUMLOCK),
            scroll_lock: toggled(VK_SCROLL),
            kana_lock: false,
        }
    }

    /// The text the local layout makes of key press `raw` with the keys held now (Multiexec: for the
    /// terminals), and whether it was a dead key (its character comes with the next key). Like
    /// `TranslateMessage` (which never sees a captured key), this keeps the layout's dead key state. Alt
    /// without AltGr does not change the text (it goes as an Alt chord).
    fn to_unicode(raw: &RawKey, altgr: bool) -> (Option<String>, bool) {
        let mut state = [0u8; 256];
        // SAFETY: `state` has the 256 bytes the call writes.
        if unsafe { GetKeyboardState(state.as_mut_ptr()) } == 0 {
            return (None, false);
        }
        if !altgr {
            for v in [VK_MENU, VK_LMENU, VK_RMENU] {
                state[usize::from(v)] = 0;
            }
        }
        let mut buf = [0u16; 8];
        // SAFETY: valid buffers of the given sizes; the layout of this (the UI) thread.
        let n = unsafe {
            ToUnicodeEx(
                u32::from(raw.vk),
                u32::from(raw.scan),
                state.as_ptr(),
                buf.as_mut_ptr(),
                buf.len() as i32,
                0,
                GetKeyboardLayout(0),
            )
        };
        match usize::try_from(n) {
            Ok(n) if n > 0 => (
                Some(String::from_utf16_lossy(&buf[..n.min(buf.len())])),
                false,
            ),
            Ok(_) => (None, false),
            Err(_) => (None, true),
        }
    }

    /// Forgets a dead key that waits in the layout's state (the capture ends before its next key).
    fn clear_dead_key() {
        let state = [0u8; 256];
        let mut buf = [0u16; 8];
        for _ in 0..2 {
            // SAFETY: valid buffers of the given sizes; the layout of this (the UI) thread.
            let n = unsafe {
                ToUnicodeEx(
                    u32::from(VK_SPACE),
                    0x39,
                    state.as_ptr(),
                    buf.as_mut_ptr(),
                    buf.len() as i32,
                    0,
                    GetKeyboardLayout(0),
                )
            };
            if n >= 0 {
                break;
            }
        }
    }

    fn is_key_msg(m: u32) -> bool {
        matches!(m, WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP)
    }

    fn is_press(m: u32) -> bool {
        matches!(m, WM_KEYDOWN | WM_SYSKEYDOWN)
    }

    /// A key press or release is still in the queue of `hwnd` (characters do not count).
    fn keys_waiting(hwnd: *mut c_void) -> bool {
        let mut next: MSG = MSG::default();
        // SAFETY: `next` is a valid MSG to write; PM_NOREMOVE leaves the queue as it is.
        [(WM_KEYDOWN, WM_KEYUP), (WM_SYSKEYDOWN, WM_SYSKEYUP)]
            .iter()
            .any(|(lo, hi)| unsafe { PeekMessageW(&mut next, hwnd, *lo, *hi, PM_NOREMOVE) } != 0)
    }

    /// The keys the hook took that may go now; `keys_waiting` is looked up first (it may run sent messages,
    /// which may end the capture).
    fn drain_hook(hwnd: *mut c_void) {
        if !rdphook::has_keys() {
            return;
        }
        let waiting = keys_waiting(hwnd);
        STATE.with(|s| {
            if let Ok(mut s) = s.try_borrow_mut()
                && let Some(c) = s.as_mut()
            {
                c.drain_hook(waiting);
            }
        });
    }

    /// Whether the left Ctrl in `msg` is the fake one of AltGr: the next key message is the right Alt in the
    /// same direction with the same time stamp (Windows makes both from one key event).
    fn is_fake_ctrl(msg: &MSG) -> bool {
        let mut next: MSG = MSG::default();
        // SAFETY: `next` is a valid MSG to write; PM_NOREMOVE leaves the queue as it is.
        let found =
            unsafe { PeekMessageW(&mut next, msg.hwnd, WM_KEYFIRST, WM_KEYLAST, PM_NOREMOVE) } != 0;
        if !found || !is_key_msg(next.message) {
            return false;
        }
        let n = RawKey::from_msg(next.wParam, next.lParam, is_press(next.message), next.time);
        n.is_right_alt()
            && n.scan == super::SC_ALT
            && is_press(next.message) == is_press(msg.message)
            && next.time == msg.time
    }

    /// Timer that sends a held-back left Ctrl ([`Router::flush_pending`]) when no right Alt followed.
    const CTRL_TIMER: usize = 0x7132;
    /// Wait for the right Alt of AltGr (the two come from one key event, normally within a millisecond).
    const CTRL_WAIT_MS: u32 = 40;

    /// winit's message hook: `true` swallows the message (no `TranslateMessage`, no window procedure).
    pub fn msg_hook(msg: *const c_void) -> bool {
        if msg.is_null() {
            return false;
        }
        // SAFETY: winit passes a pointer to the MSG it just took from the queue, valid for this call.
        let msg = unsafe { &*(msg as *const MSG) };
        if msg.message == WM_TIMER && msg.wParam == CTRL_TIMER {
            // SAFETY: the timer was set on this window by this thread.
            unsafe { KillTimer(msg.hwnd, CTRL_TIMER) };
            STATE.with(|s| {
                if let Ok(mut s) = s.try_borrow_mut()
                    && let Some(c) = s.as_mut()
                {
                    let events = c.router.flush_pending(&Win32, &c.local);
                    c.send(&events);
                    c.mirror.plain(&events);
                }
            });
            return true;
        }
        if msg.message == rdphook::wake_message() {
            let armed = HWND.load(Ordering::Relaxed);
            if armed != 0 && msg.hwnd as isize == armed {
                if msg.wParam == rdphook::WAKE_RELEASE {
                    focus_lost(armed); // the workstation was locked
                } else {
                    drain_hook(msg.hwnd);
                }
            }
            return true;
        }
        if !is_key_msg(msg.message) {
            return false;
        }
        let armed = HWND.load(Ordering::Relaxed);
        if armed == 0 || msg.hwnd as isize != armed {
            rdp_trace!(
                "key {} hwnd={:#x} not captured (armed={armed:#x})",
                if is_press(msg.message) {
                    "press"
                } else {
                    "release"
                },
                msg.hwnd as isize
            );
            return false;
        }
        let raw = RawKey::from_msg(msg.wParam, msg.lParam, is_press(msg.message), msg.time);
        // Peek before borrowing the state: PeekMessage may run sent messages (WM_KILLFOCUS).
        let fake = raw.vk == vk::CONTROL && !raw.ext && is_fake_ctrl(msg);
        let (swallow, hooked) = STATE.with(|s| {
            let Ok(mut s) = s.try_borrow_mut() else {
                rdp_trace!("key message passed: capture state busy");
                return (false, false);
            };
            let Some(c) = s.as_mut() else {
                return (false, false);
            };
            // Keys the hook took before this message go first.
            c.drain_hook(true);
            let out = c.router.key(raw, fake, &Win32, &c.local);
            c.send(&out.events);
            c.spread(&raw, &out.events, false);
            if out.wait {
                // SAFETY: a timer on our own window; WM_TIMER comes back through this hook.
                unsafe { SetTimer(msg.hwnd, CTRL_TIMER, CTRL_WAIT_MS, None) };
            }
            if c.hook.is_some() {
                c.seen += 1;
            }
            rdp_trace!(
                "key {} captured: events={} pass={} wait={}",
                if raw.pressed { "press" } else { "release" },
                out.events.len(),
                out.pass,
                out.wait
            );
            (!out.pass, c.hook.is_some())
        });
        if hooked {
            // Keys the hook took after this message (the hook passed it before them).
            drain_hook(msg.hwnd);
        }
        swallow
    }

    fn end(c: Option<Capture>) {
        if let Some(mut c) = c {
            if c.hook.take().is_some() {
                // First: from now on the hook passes every key (and is unhooked right after).
                rdphook::deactivate();
            }
            let events = c.router.release_all();
            c.send(&events);
            c.mirror.end();
            if c.dead {
                clear_dead_key();
            }
        }
    }

    pub fn update(window: WindowId, want: Option<Target>) {
        STATE.with(|s| {
            let Ok(mut s) = s.try_borrow_mut() else {
                return;
            };
            match want {
                Some(t) => {
                    if let Some(c) = s.as_mut()
                        && c.window == window
                        && c.block == t.block
                        && Weak::ptr_eq(&c.session, &t.session)
                        && HWND.load(Ordering::Relaxed) != 0
                    {
                        if c.local != t.local {
                            c.local = t.local;
                        }
                        c.mirror
                            .update(t.spread, || Some(InputEvent::Sync(lock_keys())));
                        c.waker = t.waker;
                        c.switch_hook();
                        return;
                    }
                    HWND.store(0, Ordering::Relaxed);
                    end(s.take());
                    // SAFETY: no preconditions; the focus window of this (the UI) thread.
                    let hwnd = unsafe { GetFocus() } as isize;
                    if hwnd == 0 {
                        rdp_trace!("capture not armed: no focus window");
                        return;
                    }
                    rdp_trace!("capture armed hwnd={hwnd:#x}");
                    let mut c = Capture {
                        window,
                        block: t.block,
                        session: t.session,
                        local: t.local,
                        router: Router::new(held_mods()),
                        hwnd,
                        // SAFETY: no preconditions; `hwnd` is this thread's focus window.
                        root: unsafe { GetAncestor(hwnd as _, GA_ROOT) } as isize,
                        hook: None,
                        seen: 0,
                        mirror: Mirror::default(),
                        waker: t.waker,
                        dead: false,
                    };
                    c.send(&[InputEvent::Sync(lock_keys())]);
                    c.mirror
                        .update(t.spread, || Some(InputEvent::Sync(lock_keys())));
                    HWND.store(hwnd, Ordering::Relaxed);
                    c.switch_hook();
                    *s = Some(c);
                }
                None => {
                    if s.as_ref().is_some_and(|c| c.window == window) {
                        rdp_trace!("capture ended by the window frame");
                        HWND.store(0, Ordering::Relaxed);
                        end(s.take());
                    }
                }
            }
        });
    }

    pub fn focus_lost(hwnd: isize) {
        if hwnd == 0 || HWND.load(Ordering::Relaxed) != hwnd {
            return;
        }
        rdp_trace!("capture ended: window lost the keyboard focus");
        HWND.store(0, Ordering::Relaxed);
        STATE.with(|s| {
            if let Ok(mut s) = s.try_borrow_mut() {
                end(s.take());
            }
        });
    }

    pub fn capturing(block: BlockId) -> bool {
        HWND.load(Ordering::Relaxed) != 0
            && STATE.with(|s| {
                s.try_borrow()
                    .is_ok_and(|s| s.as_ref().is_some_and(|c| c.block == block))
            })
    }
}

#[cfg(unix)]
#[path = "rdpkeys_unix.rs"]
mod imp;

#[cfg(not(any(windows, unix)))]
mod imp {
    use tangram_layout::{BlockId, WindowId};

    use super::Target;

    pub fn update(_window: WindowId, _want: Option<Target>) {}
    pub fn capturing(_block: BlockId) -> bool {
        false
    }
}

/// egui-winit's window event hook (Linux): takes the key events of a captured RDP block.
#[cfg(unix)]
pub(crate) fn window_event_hook(
    window: &winit::window::Window,
    event: &winit::event::WindowEvent,
) -> bool {
    imp::window_event_hook(window, event)
}

/// Whether the program's windows are X11 windows (Linux; else Wayland).
#[cfg(unix)]
pub(crate) fn uses_x11() -> bool {
    imp::uses_x11()
}

/// winit's message hook (Windows): takes the key messages of a captured RDP block.
#[cfg(windows)]
pub(crate) fn msg_hook(msg: *const std::ffi::c_void) -> bool {
    imp::msg_hook(msg)
}

/// The window `hwnd` lost the keyboard focus (`WM_KILLFOCUS`): release everything in the session now.
#[cfg(windows)]
pub(crate) fn focus_lost(hwnd: isize) {
    imp::focus_lost(hwnd);
}

/// Called by every window frame: what this window wants captured (`None`: nothing, ends its capture).
pub(crate) fn update(window: tangram_layout::WindowId, want: Option<Target>) {
    imp::update(window, want);
}

/// Whether the keys of `block` are taken from the window messages now (then egui key events of the block are
/// local shortcuts only, and egui text is text without a key: Unicode).
pub(crate) fn capturing(block: tangram_layout::BlockId) -> bool {
    imp::capturing(block)
}

#[cfg(test)]
#[path = "rdpkeys_tests.rs"]
mod tests;
