//! The key capture on Linux (X11 and Wayland): winit's key events, taken in egui-winit's window event hook
//! (`vendor/egui-winit`, set up in `main.rs`) before egui translates them. The physical key (evdev code) becomes
//! the session's scancode (`xtscan.rs`) and goes through the same [`Router`] as on Windows. A key that goes to
//! the session is swallowed there: no egui key, no text. The system keys (Super, Alt+Tab …) reach the window only
//! while `syskeys.rs` holds them (X11 grab, Wayland inhibitor); a Super key that reaches the window without that
//! stays local, like a Windows key message without the hook.
//!
//! Differences to Windows: no fake left Ctrl in front of AltGr (the layout says whether the right Alt is AltGr:
//! its logical key is `AltGraph`), so a left Ctrl press is never held back; the held modifiers and the window
//! with the keyboard focus come from the events the hook sees.

use std::cell::{Cell, RefCell};
use std::sync::Weak;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Instant;

use tangram_layout::{BlockId, WindowId};
use tangram_rdp::{InputEvent, RdpSession};
use winit::event::{KeyEvent, WindowEvent};
use winit::keyboard::{Key, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::platform::scancode::PhysicalKeyExtScancode;
use winit::raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use winit::window::{Window, WindowId as WinitId};

use super::{KeyEnv, LocalKeys, Mods, RawKey, Router, Target, vk};
use crate::mxkeys::{self, Mirror};
use crate::rdptrace::rdp_trace;
use crate::syskeys::{self, Backend, Handles, SysKeys};
use crate::xtscan;

struct Capture {
    window: WindowId,
    block: BlockId,
    session: Weak<RdpSession>,
    local: LocalKeys,
    router: Router,
    /// The captured winit window.
    win: WinitId,
    sys: SysKeys<Box<dyn Backend>>,
    /// Multiexec: the other RDP sessions and the terminals of the tab.
    mirror: Mirror,
    waker: tangram_term::Waker,
}

impl Capture {
    fn send(&self, events: &[InputEvent]) {
        if !events.is_empty()
            && let Some(s) = self.session.upgrade()
        {
            s.send_input(events);
        }
    }

    /// Multiexec: key `raw` went to the session as `events`; the other sessions get them too (no system
    /// key), the terminals of the tab the key as they encode it (`text`: what the layout made of it).
    fn spread(
        &mut self,
        raw: &RawKey,
        events: &[InputEvent],
        hooked: bool,
        text: Option<&str>,
        env: &dyn KeyEnv,
    ) {
        let spread = self.mirror.key(raw, self.router.held(), events, hooked);
        if !spread || !raw.pressed || events.is_empty() || !self.mirror.terminals() {
            return;
        }
        let mods = self.router.shortcut_mods();
        if self.mirror.is_shortcut(raw.vk, mods, env) {
            return;
        }
        if let Some(k) = mxkeys::term_key(raw.vk, mods, self.router.held().shift, text) {
            mxkeys::queue_term_key(self.block, k);
            (self.waker)();
        }
    }
}

/// The winit window with the keyboard focus.
#[derive(Clone, Copy)]
struct Focus {
    id: WinitId,
    handles: Handles,
}

thread_local! {
    static STATE: RefCell<Option<Capture>> = const { RefCell::new(None) };
    static FOCUS: Cell<Option<Focus>> = const { Cell::new(None) };
    /// Modifiers held now (from the key events of the focused window).
    static HELD: Cell<Mods> = const { Cell::new(Mods { lctrl: false, rctrl: false, lalt: false, ralt: false, lshift: false, rshift: false }) };
}

/// The window system of the last focused window: 0 unknown, 1 X11, 2 Wayland.
static WINDOW_SYSTEM: AtomicU8 = AtomicU8::new(0);

/// Whether the program's windows are X11 windows (else Wayland; unknown before the first focus: from the
/// environment, like winit decides).
pub(crate) fn uses_x11() -> bool {
    match WINDOW_SYSTEM.load(Ordering::Relaxed) {
        1 => true,
        2 => false,
        _ => std::env::var_os("WAYLAND_DISPLAY").is_none_or(|v| v.is_empty()),
    }
}

fn handles_of(window: &Window) -> Handles {
    let (Ok(w), Ok(d)) = (window.window_handle(), window.display_handle()) else {
        return Handles::Other;
    };
    match (w.as_raw(), d.as_raw()) {
        (RawWindowHandle::Xlib(w), RawDisplayHandle::Xlib(d)) => Handles::X11 {
            display: d.display.map_or(std::ptr::null_mut(), |p| p.as_ptr()),
            window: w.window,
        },
        (RawWindowHandle::Wayland(w), RawDisplayHandle::Wayland(d)) => Handles::Wayland {
            display: d.display.as_ptr(),
            surface: w.surface.as_ptr(),
        },
        _ => Handles::Other,
    }
}

/// The local layout's view of the key being handled (the router asks only about that key).
struct Env {
    /// The key's character without modifiers.
    ch: Option<char>,
}

impl KeyEnv for Env {
    fn char_of(&self, _vk: u16) -> Option<char> {
        self.ch
    }

    fn scan_of(&self, _vk: u16) -> Option<(u8, bool)> {
        None
    }
}

/// A winit key event as the router sees it (`None`: no scancode for the session; the event goes on to egui).
pub(crate) fn raw_key(ev: u32, unshifted: Option<char>, pressed: bool) -> Option<RawKey> {
    let (scan, ext) = xtscan::xt_scancode(ev)?;
    let mut vk = xtscan::us_vk(ev);
    // Letters follow the layout, like their virtual key does on Windows.
    if (0x41..=0x5A).contains(&vk)
        && let Some(c) = unshifted.filter(char::is_ascii_alphabetic)
    {
        vk = u16::from(c.to_ascii_uppercase() as u8);
    }
    Some(RawKey {
        vk,
        scan,
        ext,
        pressed,
        time: 0,
    })
}

/// The kind of a logical key for the trace, never its text.
fn key_kind(k: &Key) -> String {
    match k {
        Key::Named(n) => format!("{n:?}"),
        Key::Character(_) => "character".into(),
        Key::Unidentified(native) => format!("unidentified {native:?}"),
        Key::Dead(_) => "dead".into(),
    }
}

fn single_char(k: &Key) -> Option<char> {
    match k {
        Key::Character(s) => {
            let mut it = s.chars();
            let c = it.next()?;
            it.next().is_none().then_some(c)
        }
        _ => None,
    }
}

/// Handles one key of a captured window: `true` swallows it.
fn key(c: &mut Capture, event: &KeyEvent) -> bool {
    let unshifted = single_char(&event.key_without_modifiers());
    let pressed = event.state.is_pressed();
    let found = event
        .physical_key
        .to_scancode()
        .and_then(|ev| Some((ev, raw_key(ev, unshifted, pressed)?)));
    let Some((ev, raw)) = found else {
        // No session scancode: egui gets the key, and its text (if any) goes as Unicode.
        rdp_trace!(
            "key without a scancode ({}, {:?}): egui path",
            key_kind(&event.logical_key),
            event.physical_key
        );
        return false;
    };
    let env = Env { ch: unshifted };
    if ev == xtscan::EV_RIGHTALT && pressed {
        c.router
            .set_ralt_altgr(matches!(event.logical_key, Key::Named(NamedKey::AltGraph)));
    }
    if matches!(raw.vk, vk::LWIN | vk::RWIN) {
        // Super reaches the window while the system keys are taken (otherwise the desktop may still pass it
        // now and then; it stays local then, like a Windows key message without the hook).
        if c.sys.active() {
            let events = c.router.hook_key(raw, &env, &c.local);
            c.send(&events);
            c.spread(&raw, &events, true, None, &env);
            rdp_trace!(
                "super {} to the session",
                if pressed { "press" } else { "release" }
            );
            return true;
        }
        return false;
    }
    let mut out = c.router.key(raw, false, &env, &c.local);
    if out.wait {
        // No fake Ctrl on Linux: a held-back left Ctrl goes at once.
        out.events.extend(c.router.flush_pending(&env, &c.local));
    }
    c.send(&out.events);
    c.spread(&raw, &out.events, false, event.text.as_deref(), &env);
    rdp_trace!(
        "key {} captured: events={} pass={}",
        if pressed { "press" } else { "release" },
        out.events.len(),
        out.pass
    );
    !out.pass
}

fn track_held(event: &KeyEvent) {
    let Some(ev) = event.physical_key.to_scancode() else {
        return;
    };
    if let Some(raw) = raw_key(ev, None, event.state.is_pressed())
        && matches!(raw.vk, vk::SHIFT | vk::CONTROL | vk::MENU)
    {
        let mut m = HELD.get();
        m.set(raw.vk, raw.scan, raw.ext, raw.pressed);
        HELD.set(m);
    }
}

/// egui-winit's window event hook: `true` swallows the event.
pub(crate) fn window_event_hook(window: &Window, event: &WindowEvent) -> bool {
    match event {
        WindowEvent::Focused(true) => {
            let handles = handles_of(window);
            WINDOW_SYSTEM.store(
                match handles {
                    Handles::X11 { .. } => 1,
                    Handles::Wayland { .. } => 2,
                    Handles::Other => 0,
                },
                Ordering::Relaxed,
            );
            FOCUS.set(Some(Focus {
                id: window.id(),
                handles,
            }));
            false
        }
        WindowEvent::Focused(false) | WindowEvent::Destroyed => {
            if FOCUS.get().is_some_and(|f| f.id == window.id()) {
                FOCUS.set(None);
            }
            HELD.set(Mods::default());
            focus_lost(window.id());
            false
        }
        WindowEvent::KeyboardInput {
            event,
            is_synthetic,
            ..
        } => {
            track_held(event);
            if *is_synthetic {
                // Keys held while the focus came or went: no real presses (the capture releases on focus loss).
                return false;
            }
            STATE.with(|s| {
                let Ok(mut s) = s.try_borrow_mut() else {
                    rdp_trace!("key passed: capture state busy");
                    return false;
                };
                match s.as_mut() {
                    Some(c) if c.win == window.id() => key(c, event),
                    _ => false,
                }
            })
        }
        _ => false,
    }
}

fn end(c: Option<Capture>) {
    if let Some(mut c) = c {
        c.sys.release();
        let events = c.router.release_all();
        c.send(&events);
        c.mirror.end();
    }
}

fn focus_lost(win: WinitId) {
    STATE.with(|s| {
        if let Ok(mut s) = s.try_borrow_mut()
            && s.as_ref().is_some_and(|c| c.win == win)
        {
            rdp_trace!("capture ended: window lost the keyboard focus");
            end(s.take());
        }
    });
}

/// What a frame's capture wish does to the capture (`update`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// The same capture goes on.
    Keep,
    /// End the current capture (keys and system keys released) before anything else is taken.
    End,
    /// End the current capture, if any, then arm a new one on the focused window.
    Replace,
    /// Leave everything as it is.
    Nothing,
}

/// The current capture as `step` sees it: its frame window, its block and whether its session is the wanted one.
#[derive(Clone, Copy)]
struct Current {
    window: WindowId,
    block: BlockId,
    same_session: bool,
}

/// Decides `update`: `want` is the block the frame of `window` wants captured, `focused` whether a program
/// window has the keyboard focus.
fn step(current: Option<Current>, window: WindowId, want: Option<BlockId>, focused: bool) -> Step {
    match want {
        Some(block) => match current {
            Some(c) if c.window == window && c.block == block && c.same_session => Step::Keep,
            _ if focused => Step::Replace,
            Some(_) => Step::End,
            None => Step::Nothing,
        },
        None => match current {
            Some(c) if c.window == window => Step::End,
            _ => Step::Nothing,
        },
    }
}

pub fn update(window: WindowId, want: Option<Target>) {
    STATE.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else {
            return;
        };
        let current = s.as_ref().map(|c| Current {
            window: c.window,
            block: c.block,
            same_session: want
                .as_ref()
                .is_some_and(|t| Weak::ptr_eq(&c.session, &t.session)),
        });
        let focus = FOCUS.get();
        match (
            step(
                current,
                window,
                want.as_ref().map(|t| t.block),
                focus.is_some(),
            ),
            want,
            focus,
        ) {
            (Step::Keep, Some(t), focus) => {
                if let Some(c) = s.as_mut() {
                    c.local = t.local;
                    c.mirror.update(t.spread, || {
                        focus
                            .and_then(|f| syskeys::lock_keys(f.handles))
                            .map(InputEvent::Sync)
                    });
                    c.waker = t.waker;
                    c.sys.want(Instant::now());
                }
            }
            (Step::End, _, _) => {
                rdp_trace!("capture ended by the window frame");
                end(s.take());
            }
            (Step::Replace, Some(t), Some(focus)) => {
                end(s.take());
                rdp_trace!("capture armed");
                let mut c = Capture {
                    window,
                    block: t.block,
                    session: t.session,
                    local: t.local,
                    router: Router::new(HELD.get()),
                    win: focus.id,
                    sys: SysKeys::new(syskeys::new_backend(focus.handles)),
                    mirror: Mirror::default(),
                    waker: t.waker,
                };
                let locks = syskeys::lock_keys(focus.handles);
                if let Some(locks) = locks {
                    c.send(&[InputEvent::Sync(locks)]);
                }
                c.mirror.update(t.spread, || locks.map(InputEvent::Sync));
                c.sys.want(Instant::now());
                *s = Some(c);
            }
            _ => {}
        }
    });
}

pub fn capturing(block: BlockId) -> bool {
    STATE.with(|s| {
        s.try_borrow()
            .is_ok_and(|s| s.as_ref().is_some_and(|c| c.block == block))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_follow_the_layout_and_the_rest_the_position() {
        // German layout: the key right of T is Z.
        let k = raw_key(21, Some('z'), true).unwrap();
        assert_eq!(
            (k.vk, k.scan, k.ext, k.pressed),
            (u16::from(b'Z'), 0x15, false, true)
        );
        // Russian layout: no Latin letter, the US position stands in (like the Windows virtual key).
        assert_eq!(raw_key(21, Some('н'), true).unwrap().vk, u16::from(b'Y'));
        // Digits stay on the row, punctuation keeps its VK_OEM code.
        assert_eq!(raw_key(2, Some('&'), true).unwrap().vk, 0x31);
        assert_eq!(raw_key(12, Some('ß'), false).unwrap().vk, 0xBD);
        assert!(!raw_key(12, Some('ß'), false).unwrap().pressed);
    }

    #[test]
    fn keys_without_a_session_scancode_go_on_to_egui() {
        assert_eq!(raw_key(240, None, true), None);
        assert_eq!(raw_key(0, None, true), None);
    }

    #[test]
    fn modifier_and_system_keys_keep_their_rules() {
        let ralt = raw_key(xtscan::EV_RIGHTALT, None, true).unwrap();
        assert!(ralt.is_right_alt());
        let lctrl = raw_key(29, None, true).unwrap();
        assert!(lctrl.is_left_ctrl());
        let rshift = raw_key(54, None, true).unwrap();
        assert_eq!(
            (rshift.vk, rshift.scan, rshift.ext),
            (vk::SHIFT, 0x36, false)
        );
        let sup = raw_key(xtscan::EV_LEFTMETA, None, true).unwrap();
        assert_eq!((sup.vk, sup.scan, sup.ext), (vk::LWIN, 0x5B, true));
        let pause = raw_key(xtscan::EV_PAUSE, None, true).unwrap();
        assert_eq!((pause.vk, pause.scan, pause.ext), (vk::PAUSE, 0x45, false));
    }

    const W1: WindowId = WindowId(1);
    const W2: WindowId = WindowId(2);
    const B1: BlockId = BlockId(1);
    const B2: BlockId = BlockId(2);

    fn cur(window: WindowId, block: BlockId, same_session: bool) -> Option<Current> {
        Some(Current {
            window,
            block,
            same_session,
        })
    }

    #[test]
    fn the_same_block_keeps_its_capture() {
        assert_eq!(step(cur(W1, B1, true), W1, Some(B1), true), Step::Keep);
        // Keeping needs no focus: a lost focus ends the capture in the hook, not here.
        assert_eq!(step(cur(W1, B1, true), W1, Some(B1), false), Step::Keep);
    }

    #[test]
    fn another_block_or_session_ends_the_capture_before_a_new_one() {
        assert_eq!(step(cur(W1, B1, true), W1, Some(B2), true), Step::Replace);
        // Reconnected: same block, new session.
        assert_eq!(step(cur(W1, B1, false), W1, Some(B1), true), Step::Replace);
        // Another window's frame wants a block: only one capture at a time.
        assert_eq!(step(cur(W1, B1, true), W2, Some(B2), true), Step::Replace);
        assert_eq!(step(None, W1, Some(B1), true), Step::Replace);
    }

    #[test]
    fn without_a_focused_window_nothing_is_armed() {
        assert_eq!(step(cur(W1, B1, true), W1, Some(B2), false), Step::End);
        assert_eq!(step(None, W1, Some(B1), false), Step::Nothing);
    }

    #[test]
    fn a_frame_without_a_captured_block_ends_only_its_own_capture() {
        // Focus moved to another block, a dialog or a menu, or the session was disconnected.
        assert_eq!(step(cur(W1, B1, true), W1, None, true), Step::End);
        assert_eq!(step(cur(W1, B1, true), W1, None, false), Step::End);
        assert_eq!(step(cur(W1, B1, true), W2, None, true), Step::Nothing);
        assert_eq!(step(None, W1, None, true), Step::Nothing);
    }

    #[test]
    fn the_trace_names_the_kind_of_a_key_never_its_text() {
        assert_eq!(key_kind(&Key::Character("x".into())), "character");
        assert_eq!(key_kind(&Key::Dead(Some('^'))), "dead");
        assert_eq!(key_kind(&Key::Named(NamedKey::Backspace)), "Backspace");
    }

    #[test]
    fn single_characters_only() {
        assert_eq!(single_char(&Key::Character("a".into())), Some('a'));
        assert_eq!(single_char(&Key::Character("ab".into())), None);
        assert_eq!(single_char(&Key::Named(NamedKey::Enter)), None);
    }
}
