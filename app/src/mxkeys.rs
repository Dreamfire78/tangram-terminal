//! Multiexec across terminals and RDP blocks: how a key typed in one kind of block reaches the other kind
//! (`multiexec.rs` decides who takes part).
//!
//! - **Terminal → RDP** ([`rdp_key_events`], [`text_events`]): typed characters go as Unicode key events (the
//!   remote layout plays no part, like typed text in a terminal). Keys without text (Enter, Tab, Backspace,
//!   Esc, arrows, Home/End, Page up/down, Insert/Delete, F1–F12) and Ctrl or Alt with a letter, a digit or Space
//!   go as scancodes, wrapped in the presses and releases of the modifiers held: the session sees a complete
//!   key stroke, nothing stays down. The letter of Ctrl+letter is the key's position (scancodes are positions;
//!   the server applies its own layout, as for typed keys in the RDP block itself).
//! - **RDP → RDP** ([`Mirror`]): the scancode events the focused session gets, 1:1 (Ctrl+C is Ctrl+C everywhere).
//!   System keys ([`SysFilter`]: Windows/Super key and every key while it is down, Alt+Tab, Alt+Esc, Ctrl+Esc)
//!   only go to the focused session. When such a key is withheld while Alt is down at the other sessions, they
//!   get a Ctrl tap, so that the later lone Alt release does not open a remote menu bar. Keys still down at a
//!   session that stops taking part (and at all of them when the capture ends) are released there.
//! - **RDP → Terminal** ([`TermKey`]): the key as the terminal would encode it itself: named keys and
//!   Ctrl/Alt combinations through the terminal's own key encoding (its key modes), everything else as the text
//!   the local layout makes of the key (dead keys and AltGr included).
//!
//! Only the keyboard is spread, never the mouse. Pasting into an RDP block ("Paste to all") goes as Unicode text
//! with Enter and Tab as keys ([`paste_events`]).

// The capture parts are used where a key capture exists (Windows, Linux); elsewhere only the tests use them.
#![cfg_attr(not(any(windows, unix)), allow(dead_code))]

use eframe::egui;
use tangram_config as cfg;
use tangram_rdp::InputEvent;
use tangram_term as term;

use crate::rdpkeys::{RawKey, vk};

const SC_LCTRL: u8 = 0x1D;
const SC_LSHIFT: u8 = 0x2A;
const SC_ALT: u8 = 0x38;
const SC_ENTER: u8 = 0x1C;
const SC_TAB: u8 = 0x0F;

fn key_ev(scancode: u8, extended: bool, pressed: bool) -> InputEvent {
    InputEvent::Key {
        scancode,
        extended,
        pressed,
    }
}

/// Scancode (set 1, US positions) of a letter, digit or Space key.
fn char_scancode(key: egui::Key) -> Option<u8> {
    use egui::Key as K;
    Some(match key {
        K::Num1 => 0x02,
        K::Num2 => 0x03,
        K::Num3 => 0x04,
        K::Num4 => 0x05,
        K::Num5 => 0x06,
        K::Num6 => 0x07,
        K::Num7 => 0x08,
        K::Num8 => 0x09,
        K::Num9 => 0x0A,
        K::Num0 => 0x0B,
        K::Q => 0x10,
        K::W => 0x11,
        K::E => 0x12,
        K::R => 0x13,
        K::T => 0x14,
        K::Y => 0x15,
        K::U => 0x16,
        K::I => 0x17,
        K::O => 0x18,
        K::P => 0x19,
        K::A => 0x1E,
        K::S => 0x1F,
        K::D => 0x20,
        K::F => 0x21,
        K::G => 0x22,
        K::H => 0x23,
        K::J => 0x24,
        K::K => 0x25,
        K::L => 0x26,
        K::Z => 0x2C,
        K::X => 0x2D,
        K::C => 0x2E,
        K::V => 0x2F,
        K::B => 0x30,
        K::N => 0x31,
        K::M => 0x32,
        K::Space => 0x39,
        _ => return None,
    })
}

/// One complete key stroke: the modifiers down, the key down and up, the modifiers up (last first).
fn stroke(scancode: u8, extended: bool, ctrl: bool, alt: bool, shift: bool) -> Vec<InputEvent> {
    let mods: Vec<u8> = [(ctrl, SC_LCTRL), (alt, SC_ALT), (shift, SC_LSHIFT)]
        .into_iter()
        .filter_map(|(on, sc)| on.then_some(sc))
        .collect();
    let mut out: Vec<InputEvent> = mods.iter().map(|sc| key_ev(*sc, false, true)).collect();
    out.push(key_ev(scancode, extended, true));
    out.push(key_ev(scancode, extended, false));
    out.extend(mods.iter().rev().map(|sc| key_ev(*sc, false, false)));
    out
}

/// Terminal → RDP: the scancode events of a key typed in a terminal (`physical`: its position), or `None` if
/// the session gets the key's text instead (Unicode, [`text_events`]).
pub(crate) fn rdp_key_events(
    key: egui::Key,
    physical: Option<egui::Key>,
    mods: egui::Modifiers,
) -> Option<Vec<InputEvent>> {
    if let Some((sc, ext)) = crate::view::rdp::scancode(key) {
        return Some(stroke(sc, ext, mods.ctrl, mods.alt, mods.shift));
    }
    if !(mods.ctrl || mods.alt) {
        return None;
    }
    let sc = char_scancode(physical.unwrap_or(key)).or_else(|| char_scancode(key))?;
    Some(stroke(sc, false, mods.ctrl, mods.alt, mods.shift))
}

/// Typed text as Unicode key events (control characters are left out).
pub(crate) fn text_events(text: &str) -> Vec<InputEvent> {
    crate::view::rdp::text_events(text)
}

/// Pasted text for an RDP session: Unicode key events, line breaks as Enter (CR LF, CR and LF each once) and
/// tabs as Tab; other control characters are left out.
pub(crate) fn paste_events(text: &str) -> Vec<InputEvent> {
    let mut out = Vec::new();
    let mut run = String::new();
    let mut after_cr = false;
    fn flush(run: &mut String, out: &mut Vec<InputEvent>) {
        if !run.is_empty() {
            out.extend(text_events(run));
            run.clear();
        }
    }
    for c in text.chars() {
        let cr = after_cr;
        after_cr = c == '\r';
        match c {
            '\n' if cr => {}
            '\r' | '\n' => {
                flush(&mut run, &mut out);
                out.extend(stroke(SC_ENTER, false, false, false, false));
            }
            '\t' => {
                flush(&mut run, &mut out);
                out.extend(stroke(SC_TAB, false, false, false, false));
            }
            c => run.push(c),
        }
    }
    flush(&mut run, &mut out);
    out
}

// -------------------------------------------------------------------------------------------------
// RDP → terminal
// -------------------------------------------------------------------------------------------------

/// A key typed in a captured RDP block, for the terminals of the tab: first the terminal's own encoding of
/// `key` (if any), else `text` (with ESC in front for Alt).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TermKey {
    pub key: Option<term::Key>,
    pub mods: term::Modifiers,
    /// The text the local layout makes of the key (no control characters).
    pub text: Option<String>,
    /// Alt is held (not as part of AltGr): the text goes as an Alt chord.
    pub alt: bool,
    /// The key is Enter (a program may start: the terminal looks for it, block title).
    pub enter: bool,
}

/// RDP → terminal: key press `vk` (virtual key; letters follow the layout) with the modifiers held for
/// shortcuts (`None`: AltGr is held, its Ctrl and Alt are no modifiers), Shift, and the text the layout makes of
/// the key. `None`: nothing for a terminal (a modifier alone, a dead key, a key without text or encoding).
pub(crate) fn term_key(
    vk_code: u16,
    mods: Option<cfg::Modifiers>,
    shift: bool,
    text: Option<&str>,
) -> Option<TermKey> {
    let (ctrl, alt) = mods.map_or((false, false), |m| (m.ctrl, m.alt));
    let key = match vk_code {
        vk::RETURN => Some(term::Key::Enter),
        vk::ESCAPE => Some(term::Key::Escape),
        vk::TAB => Some(term::Key::Tab),
        vk::BACK => Some(term::Key::Backspace),
        vk::DELETE => Some(term::Key::Delete),
        vk::INSERT => Some(term::Key::Insert),
        vk::HOME => Some(term::Key::Home),
        vk::END => Some(term::Key::End),
        vk::PRIOR => Some(term::Key::PageUp),
        vk::NEXT => Some(term::Key::PageDown),
        vk::LEFT => Some(term::Key::Left),
        vk::UP => Some(term::Key::Up),
        vk::RIGHT => Some(term::Key::Right),
        vk::DOWN => Some(term::Key::Down),
        vk::SPACE => Some(term::Key::Char(' ')),
        f @ vk::F1..=vk::F24 => u8::try_from(f - vk::F1 + 1).ok().map(term::Key::F),
        // Digits and letters (the virtual key of a letter is its character in the layout).
        c @ (0x30..=0x39 | 0x41..=0x5A) => {
            Some(term::Key::Char(char::from(c as u8).to_ascii_lowercase()))
        }
        _ => None,
    };
    let text = text
        .map(|t| t.chars().filter(|c| !c.is_control()).collect::<String>())
        .filter(|t| !t.is_empty());
    if key.is_none() && text.is_none() {
        return None;
    }
    Some(TermKey {
        key,
        mods: term::Modifiers { shift, alt, ctrl },
        text,
        alt,
        enter: vk_code == vk::RETURN,
    })
}

thread_local! {
    /// Keys of a captured RDP block for the terminals of its tab, taken by the next frame
    /// ([`take_term_keys`]); the capture runs before the frame and cannot reach the terminals itself.
    static TERM_KEYS: std::cell::RefCell<Vec<(tangram_layout::BlockId, TermKey)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Queues `key`, typed in the captured RDP block `from`, for the terminals of its tab.
pub(crate) fn queue_term_key(from: tangram_layout::BlockId, key: TermKey) {
    TERM_KEYS.with(|q| {
        if let Ok(mut q) = q.try_borrow_mut() {
            q.push((from, key));
        }
    });
}

/// The keys queued by [`queue_term_key`] since the last call, in order.
pub(crate) fn take_term_keys() -> Vec<(tangram_layout::BlockId, TermKey)> {
    TERM_KEYS.with(|q| {
        q.try_borrow_mut()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    })
}

// -------------------------------------------------------------------------------------------------
// RDP → RDP
// -------------------------------------------------------------------------------------------------

/// Which keys of a captured RDP block stay with its own session: the system keys the capture takes from the
/// desktop (Windows/Super key and every key while it is down, Alt+Tab, Alt+Esc, Ctrl+Esc). A withheld key is
/// withheld until it is released (repeats and release too); modifiers are never withheld.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct SysFilter {
    lwin: bool,
    rwin: bool,
    withheld: Vec<u16>,
}

impl SysFilter {
    /// Whether key `k` (with the modifiers `held` down now) may go to the other sessions.
    pub fn pass(&mut self, k: &RawKey, held: cfg::Modifiers) -> bool {
        match k.vk {
            vk::LWIN => {
                self.lwin = k.pressed;
                return false;
            }
            vk::RWIN => {
                self.rwin = k.pressed;
                return false;
            }
            vk::SHIFT | vk::CONTROL | vk::MENU => return true,
            _ => {}
        }
        if let Some(i) = self.withheld.iter().position(|v| *v == k.vk) {
            if !k.pressed {
                self.withheld.remove(i);
            }
            return false;
        }
        if !k.pressed {
            return true;
        }
        let system = self.lwin
            || self.rwin
            || (k.vk == vk::TAB && held.alt)
            || (k.vk == vk::ESCAPE && (held.alt || (held.ctrl && !held.shift)));
        if system {
            self.withheld.push(k.vk);
        }
        !system
    }
}

/// What a capture sends to the other RDP sessions of a Multiexec tab: the filtered event stream and the keys it
/// left down there.
#[derive(Debug, Default)]
pub(crate) struct MirrorState {
    filter: SysFilter,
    /// Keys down at the other sessions (scancode, extended), in press order.
    down: Vec<(u8, bool)>,
}

impl MirrorState {
    fn is_down(&self, sc: u8) -> bool {
        self.down.iter().any(|(s, _)| *s == sc)
    }

    /// The events for the other sessions when the focused session got `events` for key `k` (`held`: the
    /// modifiers down now), and whether the key is spread (no system key). `hooked`: the key came from the
    /// system key hook (never spread).
    pub fn key(
        &mut self,
        k: &RawKey,
        held: cfg::Modifiers,
        events: &[InputEvent],
        hooked: bool,
    ) -> (bool, Vec<InputEvent>) {
        let pass = self.filter.pass(k, held) && !hooked;
        if !pass {
            // A withheld press while Alt is down there: a Ctrl tap keeps the later lone Alt release from
            // opening the menu bar of the remote program.
            if k.pressed && self.is_down(SC_ALT) && !self.is_down(SC_LCTRL) {
                return (
                    false,
                    vec![
                        key_ev(SC_LCTRL, false, true),
                        key_ev(SC_LCTRL, false, false),
                    ],
                );
            }
            return (false, Vec::new());
        }
        self.track(events);
        (true, events.to_vec())
    }

    /// Events the focused session got without a key (a held-back Ctrl sent later): spread as they are.
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    pub fn plain(&mut self, events: &[InputEvent]) -> Vec<InputEvent> {
        self.track(events);
        events.to_vec()
    }

    fn track(&mut self, events: &[InputEvent]) {
        for e in events {
            if let InputEvent::Key {
                scancode,
                extended,
                pressed,
            } = *e
            {
                let k = (scancode, extended);
                if pressed {
                    if !self.down.contains(&k) {
                        self.down.push(k);
                    }
                } else {
                    self.down.retain(|d| *d != k);
                }
            }
        }
    }

    /// Releases of the keys down at the other sessions (last pressed first), with a Ctrl tap in front if Alt
    /// is among them. Does not forget them (a session leaving the tab gets them, the others keep them).
    pub fn releases(&self) -> Vec<InputEvent> {
        let mut out = Vec::new();
        if self.is_down(SC_ALT) && !self.is_down(SC_LCTRL) {
            out.push(key_ev(SC_LCTRL, false, true));
            out.push(key_ev(SC_LCTRL, false, false));
        }
        out.extend(
            self.down
                .iter()
                .rev()
                .map(|(sc, ext)| key_ev(*sc, *ext, false)),
        );
        out
    }

    /// Releases everything down at the other sessions and forgets it (capture ends).
    pub fn release_all(&mut self) -> Vec<InputEvent> {
        let out = self.releases();
        self.down.clear();
        self.filter = SysFilter::default();
        out
    }
}

/// Where the keys of a captured RDP block go besides its own session (Multiexec): the other RDP sessions and
/// whether terminals take part. Empty without Multiexec.
#[derive(Clone, Default)]
pub(crate) struct Spread {
    pub peers: Vec<(
        tangram_layout::BlockId,
        std::sync::Weak<tangram_rdp::RdpSession>,
    )>,
    pub terminals: bool,
    /// The keys bound in the key map (only filled with `terminals`): such a key goes to the sessions, but
    /// never to the terminals (typed in a terminal, it would be a shortcut).
    pub shortcuts: crate::rdpkeys::LocalKeys,
}

impl Spread {
    fn same_peers(&self, other: &Self) -> bool {
        self.peers.len() == other.peers.len()
            && self
                .peers
                .iter()
                .zip(&other.peers)
                .all(|(a, b)| a.0 == b.0 && std::sync::Weak::ptr_eq(&a.1, &b.1))
    }
}

/// The spreading part of a capture: targets and state.
#[derive(Default)]
pub(crate) struct Mirror {
    spread: Spread,
    state: MirrorState,
}

impl Mirror {
    /// Whether the terminals of the tab want the keys.
    pub fn terminals(&self) -> bool {
        self.spread.terminals
    }

    /// Whether key `vk` with the shortcut modifiers `mods` (`None`: AltGr) is bound in the key map.
    pub fn is_shortcut(
        &self,
        vk_code: u16,
        mods: Option<cfg::Modifiers>,
        env: &dyn crate::rdpkeys::KeyEnv,
    ) -> bool {
        self.spread.shortcuts.hit(vk_code, mods, env)
    }

    fn send(&self, events: &[InputEvent]) {
        if events.is_empty() {
            return;
        }
        for (_, p) in &self.spread.peers {
            if let Some(s) = p.upgrade() {
                s.send_input(events);
            }
        }
    }

    /// New targets (every frame): a session that leaves gets the releases of the keys down there, a new one
    /// the lock key state `sync()` (if known).
    pub fn update(&mut self, spread: Spread, sync: impl FnOnce() -> Option<InputEvent>) {
        if self.spread.same_peers(&spread) {
            self.spread.terminals = spread.terminals;
            self.spread.shortcuts = spread.shortcuts;
            return;
        }
        let sync = sync();
        let releases = self.state.releases();
        for (id, p) in &self.spread.peers {
            if !spread.peers.iter().any(|(i, q)| i == id && q.ptr_eq(p))
                && let Some(s) = p.upgrade()
                && !releases.is_empty()
            {
                s.send_input(&releases);
            }
        }
        for (id, p) in &spread.peers {
            if !self
                .spread
                .peers
                .iter()
                .any(|(i, q)| i == id && q.ptr_eq(p))
                && let (Some(s), Some(e)) = (p.upgrade(), &sync)
            {
                s.send_input(std::slice::from_ref(e));
            }
        }
        self.spread = spread;
    }

    /// The focused session got `events` for key `k`: the other sessions get theirs. Returns whether the key
    /// is spread (no system key): only then it goes to the terminals too.
    pub fn key(
        &mut self,
        k: &RawKey,
        held: cfg::Modifiers,
        events: &[InputEvent],
        hooked: bool,
    ) -> bool {
        // Also without peers: the filter and the keys down stay right for a peer that joins later.
        let (pass, out) = self.state.key(k, held, events, hooked);
        self.send(&out);
        pass
    }

    /// Events the focused session got without a key message (a held-back Ctrl sent by the timer;
    /// Windows only, on Linux a left Ctrl is never held back).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn plain(&mut self, events: &[InputEvent]) {
        let out = self.state.plain(events);
        self.send(&out);
    }

    /// The capture ends: release what is down at the other sessions.
    pub fn end(&mut self) {
        let out = self.state.release_all();
        self.send(&out);
    }
}

#[cfg(test)]
#[path = "mxkeys_tests.rs"]
mod tests;
