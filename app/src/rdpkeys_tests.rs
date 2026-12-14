use std::collections::BTreeMap;

use tangram_config::{Keymap, RdpRoute};
use tangram_rdp::InputEvent;

use super::*;

/// A German keyboard: `+` on VK_OEM_PLUS, `,` on VK_OEM_COMMA, `ß` on VK_OEM_4; scancodes for a few keys.
struct De;

impl KeyEnv for De {
    fn char_of(&self, vk: u16) -> Option<char> {
        match vk {
            0xBB => Some('+'),
            0xBC => Some(','),
            0xDB => Some('ß'),
            0xDC => Some('^'),
            _ => None,
        }
    }

    fn scan_of(&self, vk: u16) -> Option<(u8, bool)> {
        match vk {
            0x41 => Some((0x1E, false)),
            vk::LEFT => Some((0x4B, true)),
            _ => None,
        }
    }
}

fn key(scancode: u8, extended: bool, pressed: bool) -> InputEvent {
    InputEvent::Key {
        scancode,
        extended,
        pressed,
    }
}

fn press(vk: u16, scan: u8, ext: bool) -> RawKey {
    RawKey {
        vk,
        scan,
        ext,
        pressed: true,
        time: 0,
    }
}

fn release(vk: u16, scan: u8, ext: bool) -> RawKey {
    RawKey {
        pressed: false,
        ..press(vk, scan, ext)
    }
}

fn defaults() -> LocalKeys {
    LocalKeys::new(&Keymap::defaults(), &BTreeMap::new(), false)
}

/// Runs messages through a router (none of them fake Ctrl) and returns all session events and the pass flags.
fn run(r: &mut Router, local: &LocalKeys, keys: &[RawKey]) -> (Vec<InputEvent>, Vec<bool>) {
    let mut ev = Vec::new();
    let mut pass = Vec::new();
    for k in keys {
        let o = r.key(*k, false, &De, local);
        ev.extend(o.events);
        pass.push(o.pass);
    }
    (ev, pass)
}

const LCTRL: (u16, u8, bool) = (vk::CONTROL, 0x1D, false);
const LSHIFT: (u16, u8, bool) = (vk::SHIFT, 0x2A, false);
const LALT: (u16, u8, bool) = (vk::MENU, 0x38, false);
const RALT: (u16, u8, bool) = (vk::MENU, 0x38, true);

fn p(k: (u16, u8, bool)) -> RawKey {
    press(k.0, k.1, k.2)
}

fn r(k: (u16, u8, bool)) -> RawKey {
    release(k.0, k.1, k.2)
}

#[test]
fn lparam_gives_scancode_and_extended_flag() {
    // Right arrow: scancode 0x4D, extended, repeat count 1.
    let k = RawKey::from_msg(0x27, 0x014D_0001, true, 0);
    assert_eq!(k, press(vk::RIGHT, 0x4D, true));
    let k = RawKey::from_msg(0x41, 0xC01E_0001_u32 as i32 as isize, false, 0);
    assert_eq!(k, release(0x41, 0x1E, false));
}

#[test]
fn letters_go_as_single_presses_and_releases_with_repeat() {
    let mut rt = Router::default();
    let (ev, pass) = run(
        &mut rt,
        &defaults(),
        &[
            press(0x41, 0x1E, false),
            press(0x41, 0x1E, false), // auto-repeat
            release(0x41, 0x1E, false),
        ],
    );
    assert_eq!(
        ev,
        vec![
            key(0x1E, false, true),
            key(0x1E, false, true),
            key(0x1E, false, false)
        ]
    );
    assert_eq!(pass, vec![false, false, false]);
    assert!(rt.release_all().is_empty());
}

#[test]
fn shift_goes_to_the_session_and_to_winit() {
    let mut rt = Router::default();
    let (ev, pass) = run(
        &mut rt,
        &defaults(),
        &[
            p(LSHIFT),
            press(0x41, 0x1E, false),
            release(0x41, 0x1E, false),
            r(LSHIFT),
        ],
    );
    assert_eq!(
        ev,
        vec![
            key(0x2A, false, true),
            key(0x1E, false, true),
            key(0x1E, false, false),
            key(0x2A, false, false)
        ]
    );
    assert_eq!(pass, vec![true, false, false, true]);
}

#[test]
fn altgr_drops_the_fake_left_ctrl_and_is_no_shortcut() {
    // Even with Ctrl+Alt+Q bound to a local action, AltGr+Q (@ on a German layout) goes to the session.
    let mut o = BTreeMap::new();
    o.insert("tab:new".to_string(), vec!["Ctrl+Alt+Q".to_string()]);
    let (map, _) = Keymap::with_overrides(&o).unwrap();
    let mut routes = BTreeMap::new();
    routes.insert("tab:new".to_string(), RdpRoute::Local);
    let local = LocalKeys::new(&map, &routes, false);
    let mut rt = Router::default();
    let mut ev = Vec::new();
    let mut pass = Vec::new();
    for (k, fake) in [
        (p(LCTRL), true),
        (p(RALT), false),
        (press(0x51, 0x10, false), false),
        (release(0x51, 0x10, false), false),
        (r(LCTRL), true),
        (r(RALT), false),
    ] {
        let out = rt.key(k, fake, &De, &local);
        ev.extend(out.events);
        pass.push(out.pass);
    }
    assert_eq!(
        ev,
        vec![
            key(0x38, true, true),
            key(0x10, false, true),
            key(0x10, false, false),
            key(0x38, true, false)
        ]
    );
    // The fake Ctrl still goes to winit (it filters it itself); Q does not.
    assert_eq!(pass, vec![true, true, false, false, true, true]);
    // A real Ctrl+Alt+Q (left Alt, real Ctrl) is the local shortcut.
    let mut rt = Router::default();
    let (ev, pass) = run(
        &mut rt,
        &local,
        &[p(LCTRL), p(LALT), press(0x51, 0x10, false)],
    );
    assert_eq!(ev, vec![key(0x1D, false, true), key(0x38, false, true)]);
    assert_eq!(pass, vec![true, true, true]);
}

#[test]
fn dead_keys_go_raw() {
    // ^ then e: two plain scancodes, the server combines them.
    let mut rt = Router::default();
    let (ev, pass) = run(
        &mut rt,
        &defaults(),
        &[
            press(0xDC, 0x29, false),
            release(0xDC, 0x29, false),
            press(0x45, 0x12, false),
            release(0x45, 0x12, false),
        ],
    );
    assert_eq!(
        ev,
        vec![
            key(0x29, false, true),
            key(0x29, false, false),
            key(0x12, false, true),
            key(0x12, false, false)
        ]
    );
    assert_eq!(pass, vec![false; 4]);
}

#[test]
fn keypad_num_lock_pause_and_print_screen() {
    let mut rt = Router::default();
    let (ev, pass) = run(
        &mut rt,
        &defaults(),
        &[
            // Num Lock comes as 0x45 extended, goes as 0x45.
            press(vk::NUMLOCK, 0x45, true),
            release(vk::NUMLOCK, 0x45, true),
            // Keypad 7 (Home without Num Lock): 0x47, not extended.
            press(vk::NUMPAD0 + 7, 0x47, false),
            release(vk::NUMPAD0 + 7, 0x47, false),
            // Keypad Enter and the arrow block are extended.
            press(vk::RETURN, 0x1C, true),
            release(vk::RETURN, 0x1C, true),
            // Fake Shift around keypad keys (Num Lock + Shift): dropped.
            release(vk::SHIFT, 0x2A, true),
            // Pause: the E1 sequence.
            press(vk::PAUSE, 0x45, false),
            release(vk::PAUSE, 0x45, false),
            // Print Screen: only the release arrives.
            release(vk::SNAPSHOT, 0x37, true),
        ],
    );
    assert_eq!(
        ev,
        vec![
            key(0x45, false, true),
            key(0x45, false, false),
            key(0x47, false, true),
            key(0x47, false, false),
            key(0x1C, true, true),
            key(0x1C, true, false),
            InputEvent::Pause { pressed: true },
            InputEvent::Pause { pressed: false },
            key(0x37, true, true),
            key(0x37, true, false),
        ]
    );
    assert!(pass[6]);
    assert_eq!(pass.iter().filter(|p| **p).count(), 1);
}

#[test]
fn lock_keys_are_never_shortcuts() {
    let mut rt = Router::default();
    let (ev, pass) = run(
        &mut rt,
        &defaults(),
        &[
            press(vk::CAPITAL, 0x3A, false),
            release(vk::CAPITAL, 0x3A, false),
        ],
    );
    assert_eq!(ev, vec![key(0x3A, false, true), key(0x3A, false, false)]);
    assert_eq!(pass, vec![false, false]);
}

#[test]
fn local_shortcut_goes_to_winit_with_its_repeat_and_release() {
    // Ctrl+Shift+ArrowLeft = block:focus-left (local by default).
    let mut rt = Router::default();
    let left = (vk::LEFT, 0x4B, true);
    let (ev, pass) = run(
        &mut rt,
        &defaults(),
        &[p(LCTRL), p(LSHIFT), p(left), p(left), r(left)],
    );
    assert_eq!(ev, vec![key(0x1D, false, true), key(0x2A, false, true)]);
    assert_eq!(pass, vec![true, true, true, true, true]);
    // The focus moves away: the modifiers are released in the session, last pressed first.
    assert_eq!(
        rt.release_all(),
        vec![key(0x2A, false, false), key(0x1D, false, false)]
    );
}

#[test]
fn shortcuts_routed_to_the_session_are_typed_there() {
    // Ctrl+Shift+C (term:copy) and Alt+T (tab:new) go to the session by default.
    let mut rt = Router::default();
    let (ev, pass) = run(
        &mut rt,
        &defaults(),
        &[
            p(LCTRL),
            p(LSHIFT),
            press(0x43, 0x2E, false),
            release(0x43, 0x2E, false),
            r(LSHIFT),
            r(LCTRL),
            p(LALT),
            press(0x54, 0x14, false),
        ],
    );
    assert_eq!(ev.len(), 8);
    assert_eq!(ev[2], key(0x2E, false, true));
    assert_eq!(ev[7], key(0x14, false, true));
    assert!(!pass[2] && !pass[7]);
}

#[test]
fn a_local_alt_shortcut_masks_the_menu_of_the_remote_program() {
    // Alt+M = block:magnify (local): a Ctrl tap goes to the session first.
    let mut rt = Router::default();
    let (ev, pass) = run(
        &mut rt,
        &defaults(),
        &[
            p(LALT),
            press(0x4D, 0x32, false),
            release(0x4D, 0x32, false),
        ],
    );
    assert_eq!(
        ev,
        vec![
            key(0x38, false, true),
            key(0x1D, false, true),
            key(0x1D, false, false)
        ]
    );
    assert_eq!(pass, vec![true, true, true]);
    // Releasing everything with Alt held masks too.
    assert_eq!(
        rt.release_all(),
        vec![
            key(0x1D, false, true),
            key(0x1D, false, false),
            key(0x38, false, false)
        ]
    );
}

#[test]
fn a_local_shortcut_key_repeating_after_alt_went_up_reaches_nothing() {
    // Alt+M, Alt released first, M held until it repeats. The repeat went to winit, egui saw a
    // plain M and its text "m" went to the session as Unicode.
    let mut rt = Router::default();
    let m = (0x4D, 0x32, false);
    let (ev, pass) = run(
        &mut rt,
        &defaults(),
        &[p(LALT), p(m), r(LALT), p(m), p(m), r(m)],
    );
    assert_eq!(
        ev,
        vec![
            key(0x38, false, true),
            key(0x1D, false, true),
            key(0x1D, false, false),
            key(0x38, false, false)
        ],
        "no M in the session"
    );
    // Neither the repeats (swallowed: no character, no egui key) nor anything else goes elsewhere; the
    // release goes to winit, which saw the press.
    assert_eq!(pass, vec![true, true, true, false, false, true]);
    // With Alt held, the repeat still is the shortcut (like in other blocks).
    let mut rt = Router::default();
    let (ev, pass) = run(&mut rt, &defaults(), &[p(LALT), p(m), p(m), r(m), r(LALT)]);
    assert_eq!(ev.len(), 4);
    assert_eq!(pass, vec![true, true, true, true, true]);
}

#[test]
fn a_local_ctrl_alt_arrow_never_sends_the_arrow() {
    // tab:next (Ctrl+Alt+Right, local by default), in every press and release order.
    let right = (vk::RIGHT, 0x4D, true);
    for (keys, want) in [
        (
            vec![p(LCTRL), p(LALT), p(right), r(right), r(LALT), r(LCTRL)],
            vec![
                key(0x1D, false, true),
                key(0x38, false, true),
                key(0x38, false, false),
                key(0x1D, false, false),
            ],
        ),
        (
            vec![p(LALT), p(LCTRL), p(right), r(right), r(LALT), r(LCTRL)],
            vec![
                key(0x38, false, true),
                key(0x1D, false, true),
                key(0x38, false, false),
                key(0x1D, false, false),
            ],
        ),
        (
            vec![p(LCTRL), p(LALT), p(right), r(LCTRL), r(LALT), r(right)],
            vec![
                key(0x1D, false, true),
                key(0x38, false, true),
                key(0x1D, false, false),
                key(0x38, false, false),
            ],
        ),
    ] {
        let mut rt = Router::default();
        let (ev, _) = run(&mut rt, &defaults(), &keys);
        assert_eq!(ev, want);
        assert!(rt.release_all().is_empty());
    }
}

#[test]
fn routes_switch_shortcuts_between_session_and_tangram() {
    let mut routes = BTreeMap::new();
    routes.insert("tab:next".to_string(), RdpRoute::Session);
    routes.insert("block:magnify".to_string(), RdpRoute::Session);
    routes.insert("tab:new".to_string(), RdpRoute::Local);
    let local = LocalKeys::new(&Keymap::defaults(), &routes, false);
    let mut rt = Router::default();
    let right = (vk::RIGHT, 0x4D, true);
    // Ctrl+Alt+ArrowRight (tab:next) now goes to the session ...
    let (_, pass) = run(&mut rt, &local, &[p(LCTRL), p(LALT), p(right)]);
    assert_eq!(pass, vec![true, true, false]);
    rt.release_all();
    // ... and Alt+M goes to the session.
    let (ev, pass) = run(&mut rt, &local, &[p(LALT), press(0x4D, 0x32, false)]);
    assert_eq!(ev, vec![key(0x38, false, true), key(0x32, false, true)]);
    assert_eq!(pass, vec![true, false]);
}

#[test]
fn a_local_chord_prefix_lets_the_next_key_through() {
    let mut routes = BTreeMap::new();
    routes.insert("block:split-left".to_string(), RdpRoute::Local);
    let local = LocalKeys::new(&Keymap::defaults(), &routes, false);
    let mut rt = Router::default();
    let left = (vk::LEFT, 0x4B, true);
    let (ev, pass) = run(
        &mut rt,
        &local,
        &[
            p(LCTRL),
            p(LSHIFT),
            press(0x53, 0x1F, false),
            release(0x53, 0x1F, false),
            r(LSHIFT),
            r(LCTRL),
            p(left),
            r(left),
            p(left),
        ],
    );
    assert_eq!(
        pass,
        vec![true, true, true, true, true, true, true, true, false]
    );
    assert_eq!(ev.last(), Some(&key(0x4B, true, true)));
}

#[test]
fn keys_without_session_meaning_stay_local() {
    let mut rt = Router::default();
    let (ev, pass) = run(
        &mut rt,
        &defaults(),
        &[
            press(vk::LWIN, 0x5B, true),
            release(vk::LWIN, 0x5B, true),
            press(vk::PACKET, 0, false),
            press(vk::PROCESSKEY, 0x1E, false),
        ],
    );
    assert!(ev.is_empty());
    assert_eq!(pass, vec![true; 4]);
}

#[test]
fn a_missing_scancode_comes_from_the_layout() {
    let mut rt = Router::default();
    let (ev, _) = run(
        &mut rt,
        &defaults(),
        &[
            press(0x41, 0, false),
            press(vk::LEFT, 0, false),
            press(0x99, 0, false),
        ],
    );
    assert_eq!(ev, vec![key(0x1E, false, true), key(0x4B, true, true)]);
}

#[test]
fn a_release_without_press_goes_to_both() {
    // The key was pressed before the capture started (winit saw the press).
    let mut rt = Router::default();
    let (ev, pass) = run(&mut rt, &defaults(), &[release(0x41, 0x1E, false)]);
    assert_eq!(ev, vec![key(0x1E, false, false)]);
    assert_eq!(pass, vec![true]);
}

#[test]
fn held_modifiers_count_for_shortcuts_from_the_start() {
    // Ctrl+Shift held while the focus came into the block (Ctrl+Shift+ArrowRight): ArrowLeft goes back.
    let mut rt = Router::new(Mods {
        lctrl: true,
        lshift: true,
        ..Mods::default()
    });
    let (ev, pass) = run(&mut rt, &defaults(), &[press(vk::LEFT, 0x4B, true)]);
    assert!(ev.is_empty());
    assert_eq!(pass, vec![true]);
}

#[test]
fn release_all_releases_session_keys_only() {
    let mut rt = Router::default();
    run(
        &mut rt,
        &defaults(),
        &[
            p(LCTRL),
            p(LSHIFT),
            press(vk::LEFT, 0x4B, true), // local: not in the session
            press(vk::PAUSE, 0x45, false),
            press(0x41, 0x1E, false),
        ],
    );
    assert_eq!(
        rt.release_all(),
        vec![
            key(0x1E, false, false),
            InputEvent::Pause { pressed: false },
            key(0x2A, false, false),
            key(0x1D, false, false)
        ]
    );
    assert!(rt.release_all().is_empty());
}

#[test]
fn virtual_keys_make_the_same_combos_as_the_app() {
    use tangram_config::KeyCombo;
    let parse = |s: &str| s.parse::<KeyCombo>().unwrap();
    let m = |ctrl, alt, shift| tangram_config::Modifiers {
        ctrl,
        alt,
        shift,
        meta: false,
    };
    for (vk_code, mods, want) in [
        (vk::LEFT, m(true, false, true), "Ctrl+Shift+ArrowLeft"),
        (0x48, m(true, false, true), "Ctrl+Shift+H"),
        (0x31, m(true, false, true), "Ctrl+Shift+1"),
        (vk::NUMPAD0 + 1, m(true, false, true), "Ctrl+Shift+1"),
        (0x4D, m(false, true, false), "Alt+M"),
        (0x57, m(false, true, false), "Alt+W"),
        (vk::F1 + 10, m(false, false, false), "F11"),
        (0xBB, m(true, false, false), "Ctrl+Plus"),
        (vk::ADD, m(true, false, false), "Ctrl+Plus"),
        (0xBC, m(true, false, false), "Ctrl+Comma"),
        (vk::HOME, m(false, false, true), "Shift+Home"),
    ] {
        assert_eq!(combo_of(vk_code, mods, &De), Some(parse(want)), "{want}");
    }
    assert_eq!(combo_of(vk::SHIFT, m(false, false, true), &De), None);
    // Every default local binding has a key that reaches it.
    let local = defaults();
    assert!(!local.combos.is_empty());
    for (c, prefix) in &local.combos {
        assert!(!prefix);
        let found = (0u16..=0xFE).any(|v| combo_of(v, c.mods, &De) == Some(*c));
        assert!(found, "{c:?}");
    }
}

#[test]
fn punctuation_with_shift_matches_the_binding_without_shift() {
    let mut routes = BTreeMap::new();
    routes.insert("app:zoom-in".to_string(), RdpRoute::Local);
    let local = LocalKeys::new(&Keymap::defaults(), &routes, false);
    let mut rt = Router::default();
    let (_, pass) = run(
        &mut rt,
        &local,
        &[p(LCTRL), p(LSHIFT), press(0xBB, 0x1B, false)],
    );
    assert_eq!(pass, vec![true, true, true]);
}

fn at(k: RawKey, time: u32) -> RawKey {
    RawKey { time, ..k }
}

#[test]
fn altgr_without_the_right_alt_in_the_queue_holds_the_ctrl_back() {
    // The GUI test: the fake Ctrl came before its right Alt was posted (same time 100).
    let mut rt = Router::default();
    let local = defaults();
    let first = rt.key(at(p(LCTRL), 100), false, &De, &local);
    assert!(first.events.is_empty() && first.pass && first.wait);
    let (ev, pass) = run(
        &mut rt,
        &local,
        &[
            at(p(RALT), 100),
            at(press(0x51, 0x10, false), 115),
            at(release(0x51, 0x10, false), 140),
            at(r(LCTRL), 170),
            at(r(RALT), 170),
        ],
    );
    assert_eq!(
        ev,
        vec![
            key(0x38, true, true),
            key(0x10, false, true),
            key(0x10, false, false),
            key(0x38, true, false)
        ]
    );
    assert_eq!(pass, vec![true, false, false, true, true]);
    assert!(rt.flush_pending(&De, &local).is_empty());
}

#[test]
fn a_real_left_ctrl_is_sent_with_the_next_key_or_after_the_wait() {
    let local = defaults();
    // Ctrl+C: the held-back Ctrl goes right before C.
    let mut rt = Router::default();
    let (ev, _) = run(
        &mut rt,
        &local,
        &[at(p(LCTRL), 100), at(press(0x43, 0x2E, false), 300)],
    );
    assert_eq!(ev, vec![key(0x1D, false, true), key(0x2E, false, true)]);
    // A right Alt with another time is a real Ctrl+AltGr.
    let mut rt = Router::default();
    let (ev, _) = run(&mut rt, &local, &[at(p(LCTRL), 100), at(p(RALT), 250)]);
    assert_eq!(ev, vec![key(0x1D, false, true), key(0x38, true, true)]);
    // Ctrl held alone: the timer sends it; its repeat and release go normally.
    let mut rt = Router::default();
    let o = rt.key(at(p(LCTRL), 100), false, &De, &local);
    assert!(o.wait);
    assert_eq!(rt.flush_pending(&De, &local), vec![key(0x1D, false, true)]);
    let (ev, _) = run(&mut rt, &local, &[at(p(LCTRL), 600), at(r(LCTRL), 700)]);
    assert_eq!(ev, vec![key(0x1D, false, true), key(0x1D, false, false)]);
    // A quick tap before the timer: press and release.
    let mut rt = Router::default();
    let (ev, _) = run(&mut rt, &local, &[at(p(LCTRL), 100), at(r(LCTRL), 120)]);
    assert_eq!(ev, vec![key(0x1D, false, true), key(0x1D, false, false)]);
    // Ending the capture forgets a held-back Ctrl (the session never saw it).
    let mut rt = Router::default();
    rt.key(at(p(LCTRL), 100), false, &De, &local);
    assert!(rt.release_all().is_empty());
    assert!(rt.flush_pending(&De, &local).is_empty());
}

// ---- Keys of the keyboard hook, Ctrl+Alt+End ----------------------------------------------------

const LWIN_KEY: (u16, u8, bool) = (vk::LWIN, 0x5B, true);
const END_KEY: (u16, u8, bool) = (vk::END, 0x4F, true);

#[test]
fn hook_keys_go_to_the_session_after_the_held_back_ctrl() {
    let mut rt = Router::default();
    let local = defaults();
    // Ctrl (held back: it may be the fake one of AltGr), then Esc from the hook (Ctrl+Esc).
    let (ev, _) = run(&mut rt, &local, &[p(LCTRL)]);
    assert!(ev.is_empty());
    let ev = rt.hook_key(press(vk::ESCAPE, 0x01, false), &De, &local);
    assert_eq!(ev, vec![key(0x1D, false, true), key(0x01, false, true)]);
    let ev = rt.hook_key(release(vk::ESCAPE, 0x01, false), &De, &local);
    assert_eq!(ev, vec![key(0x01, false, false)]);
}

#[test]
fn hook_keys_are_never_local_shortcuts() {
    let mut rt = Router::default();
    let local = defaults();
    // Alt is down; a key from the hook goes to the session even if Alt+<key> were a local shortcut.
    run(&mut rt, &local, &[p(LALT)]);
    let ev = rt.hook_key(press(0x57, 0x11, false), &De, &local); // W (Alt+W = block:close)
    assert_eq!(ev, vec![key(0x11, false, true)]);
}

#[test]
fn a_windows_key_in_the_session_is_released_with_a_ctrl_tap() {
    let mut rt = Router::default();
    let local = defaults();
    assert_eq!(
        rt.hook_key(p(LWIN_KEY), &De, &local),
        vec![key(0x5B, true, true)]
    );
    // Focus lost while the Windows key is down: a Ctrl tap first, so the remote Start menu stays closed.
    assert_eq!(
        rt.release_all(),
        vec![
            key(0x1D, false, true),
            key(0x1D, false, false),
            key(0x5B, true, false)
        ]
    );
    // A normal tap opens the remote Start menu (no Ctrl in between).
    let ev: Vec<_> = [p(LWIN_KEY), r(LWIN_KEY)]
        .into_iter()
        .flat_map(|k| rt.hook_key(k, &De, &local))
        .collect();
    assert_eq!(ev, vec![key(0x5B, true, true), key(0x5B, true, false)]);
    assert!(rt.release_all().is_empty());
}

#[test]
fn ctrl_alt_end_goes_as_ctrl_alt_del() {
    let mut rt = Router::default();
    let (ev, pass) = run(
        &mut rt,
        &defaults(),
        &[
            p(LCTRL),
            p(LALT),
            p(END_KEY),
            p(END_KEY), // repeat
            r(END_KEY),
            r(LALT),
            r(LCTRL),
        ],
    );
    assert_eq!(
        ev,
        vec![
            key(0x1D, false, true),
            key(0x38, false, true),
            key(0x53, true, true),
            key(0x53, true, true),
            key(0x53, true, false),
            key(0x38, false, false),
            key(0x1D, false, false),
        ]
    );
    assert_eq!(pass, vec![true, true, false, false, false, true, true]);
    // End alone stays End.
    let (ev, _) = run(&mut rt, &defaults(), &[p(END_KEY), r(END_KEY)]);
    assert_eq!(ev, vec![key(0x4F, true, true), key(0x4F, true, false)]);
}

#[test]
fn ctrl_alt_end_released_by_focus_loss_releases_delete() {
    let mut rt = Router::default();
    run(&mut rt, &defaults(), &[p(LCTRL), p(LALT), p(END_KEY)]);
    assert_eq!(
        rt.release_all(),
        vec![
            key(0x53, true, false),
            key(0x38, false, false),
            key(0x1D, false, false)
        ]
    );
    assert!(rt.release_all().is_empty());
}

#[test]
fn altgr_end_is_no_ctrl_alt_del() {
    let mut rt = Router::default();
    let local = defaults();
    let mut ev = Vec::new();
    // Fake left Ctrl of AltGr, then the right Alt with the same time.
    ev.extend(rt.key(at(p(LCTRL), 5), false, &De, &local).events);
    ev.extend(rt.key(at(p(RALT), 5), false, &De, &local).events);
    ev.extend(rt.key(p(END_KEY), false, &De, &local).events);
    assert_eq!(ev, vec![key(0x38, true, true), key(0x4F, true, true)]);
}

#[test]
fn navigation_keys_follow_the_connection_switch() {
    let right = (vk::RIGHT, 0x4D, true);
    let keys = [p(LCTRL), p(LALT), p(right), r(right), r(LALT), r(LCTRL)];
    let km = Keymap::defaults();
    // Switch off (default): Ctrl+Alt+Right (tab:next) and Ctrl+Shift+Right (block:focus-right) stay with Tangram.
    let off = LocalKeys::new(&km, &BTreeMap::new(), false);
    let mut rt = Router::default();
    let (_, pass) = run(&mut rt, &off, &keys);
    assert!(pass[2] && pass[3], "{pass:?}");
    let mut rt = Router::default();
    let (_, pass) = run(&mut rt, &off, &[p(LCTRL), p(LSHIFT), p(right)]);
    assert!(pass[2]);
    // Switch on: both go to the session (typed there, not offered to the app).
    let on = LocalKeys::new(&km, &BTreeMap::new(), true);
    let mut rt = Router::default();
    let (ev, pass) = run(&mut rt, &on, &keys);
    assert!(!pass[2] && !pass[3], "{pass:?}");
    assert!(ev.contains(&key(0x4D, true, true)), "{ev:?}");
    let mut rt = Router::default();
    let (ev, pass) = run(&mut rt, &on, &[p(LCTRL), p(LSHIFT), p(right)]);
    assert!(!pass[2]);
    assert!(ev.contains(&key(0x4D, true, true)), "{ev:?}");
    // Alt+M (block:magnify) stays local with the switch on.
    let mut rt = Router::default();
    let (_, pass) = run(&mut rt, &on, &[p(LALT), press(0x4D, 0x32, false)]);
    assert!(pass[1]);
    // An explicit [rdp_shortcuts] entry beats the switch.
    let mut routes = BTreeMap::new();
    routes.insert("tab:next".to_string(), RdpRoute::Local);
    let on = LocalKeys::new(&km, &routes, true);
    let mut rt = Router::default();
    let (_, pass) = run(&mut rt, &on, &keys);
    assert!(pass[2]);
}

#[test]
fn local_ctrl_alt_arrow_keeps_the_arrow_from_the_session() {
    // Ctrl+Alt+Right = tab:next (local): the arrow never reaches the session. Ctrl is down there already, so
    // `menu_mask` adds no tap; with only Alt down it would (see the Alt+M test).
    let right = (vk::RIGHT, 0x4D, true);
    let mut rt = Router::default();
    let (ev, pass) = run(
        &mut rt,
        &defaults(),
        &[p(LALT), p(LCTRL), p(right), r(right), r(LCTRL), r(LALT)],
    );
    assert!(pass[2] && pass[3], "{pass:?}");
    assert!(!ev.contains(&key(0x4D, true, true)), "{ev:?}");
}

#[test]
fn local_ctrl_alt_arrow_with_ctrl_pressed_first_sends_no_extra_tap() {
    // Pins the session events of Ctrl down, Alt down, local arrow, Alt up, Ctrl up: the session
    // sees no key between Alt down and Alt up, and no Ctrl tap is added because Ctrl is down there already.
    let right = (vk::RIGHT, 0x4D, true);
    let mut rt = Router::default();
    let (ev, _) = run(
        &mut rt,
        &defaults(),
        &[p(LCTRL), p(LALT), p(right), r(right), r(LALT), r(LCTRL)],
    );
    assert_eq!(
        ev,
        vec![
            key(0x1D, false, true),
            key(0x38, false, true),
            key(0x38, false, false),
            key(0x1D, false, false)
        ]
    );
}

// Linux: no fake Ctrl in front of AltGr; the layout tells whether the right Alt is AltGr.

/// Like [`run`], but a held-back left Ctrl goes at once (as on Linux).
fn run_linux(r: &mut Router, local: &LocalKeys, keys: &[RawKey]) -> Vec<InputEvent> {
    let mut ev = Vec::new();
    for k in keys {
        let o = r.key(*k, false, &De, local);
        ev.extend(o.events);
        if o.wait {
            ev.extend(r.flush_pending(&De, local));
        }
    }
    ev
}

#[test]
fn a_right_alt_that_the_layout_makes_altgr_is_no_shortcut() {
    // AltGr+M (µ on a German keyboard) goes to the session; Alt+M would be block:magnify.
    let mut rt = Router::default();
    rt.set_ralt_altgr(true);
    let (ev, pass) = run(
        &mut rt,
        &defaults(),
        &[
            p(RALT),
            press(0x4D, 0x32, false),
            release(0x4D, 0x32, false),
        ],
    );
    assert_eq!(
        ev,
        vec![
            key(0x38, true, true),
            key(0x32, false, true),
            key(0x32, false, false)
        ]
    );
    assert_eq!(pass, vec![true, false, false]);
    // AltGr with End is no Ctrl+Alt+Del either.
    let mut rt = Router::default();
    rt.set_ralt_altgr(true);
    let ev = run_linux(&mut rt, &defaults(), &[p(LCTRL), p(RALT), p(END_KEY)]);
    assert_eq!(
        ev,
        vec![
            key(0x1D, false, true),
            key(0x38, true, true),
            key(0x4F, true, true)
        ]
    );
    // Left Ctrl and left Alt with End still make Ctrl+Alt+Del.
    let mut rt = Router::default();
    let ev = run_linux(&mut rt, &defaults(), &[p(LCTRL), p(LALT), p(END_KEY)]);
    assert_eq!(ev.last(), Some(&key(0x53, true, true)));
}

#[test]
fn a_right_alt_that_is_plain_alt_makes_shortcuts() {
    let mut rt = Router::default();
    rt.set_ralt_altgr(false);
    let (ev, pass) = run(&mut rt, &defaults(), &[p(RALT), press(0x4D, 0x32, false)]);
    assert_eq!(
        ev,
        vec![
            key(0x38, true, true),
            key(0x1D, false, true),
            key(0x1D, false, false)
        ]
    );
    assert_eq!(pass, vec![true, true]);
}

#[test]
fn a_held_back_left_ctrl_flushed_at_once_keeps_the_order() {
    // Linux flushes a held-back left Ctrl right away (no fake Ctrl can follow).
    let mut rt = Router::default();
    let local = defaults();
    let o = rt.key(p(LCTRL), false, &De, &local);
    assert!(o.wait && o.pass && o.events.is_empty());
    let mut ev = rt.flush_pending(&De, &local);
    ev.extend(rt.key(press(0x43, 0x2E, false), false, &De, &local).events);
    ev.extend(rt.key(r(LCTRL), false, &De, &local).events);
    assert_eq!(
        ev,
        vec![
            key(0x1D, false, true),
            key(0x2E, false, true),
            key(0x1D, false, false)
        ]
    );
}

#[test]
fn every_bound_key_counts_as_a_shortcut_for_multiexec() {
    // Routed to the session or not: typed in an RDP block, a bound key never goes to the terminals.
    let bound = LocalKeys::bound(&Keymap::defaults());
    let m = |ctrl, alt, shift| {
        Some(cfg::Modifiers {
            ctrl,
            alt,
            shift,
            meta: false,
        })
    };
    assert!(bound.hit(0x43, m(true, false, true), &De)); // Ctrl+Shift+C (copy)
    assert!(bound.hit(0x54, m(false, true, false), &De)); // Alt+T (new tab, goes to the session)
    // Ctrl+C and plain keys are input; AltGr is never a shortcut.
    assert!(!bound.hit(0x43, m(true, false, false), &De));
    assert!(!bound.hit(0x41, m(false, false, false), &De));
    assert!(!bound.hit(0x51, None, &De));
}

#[test]
fn ctrl_alt_pause_leaves_the_full_screen_locally_and_ctrl_pause_is_typed() {
    // With Ctrl held Windows reports Pause as Break: VK_CANCEL, scancode 0x46 extended.
    let brk = (vk::CANCEL, 0x46, true);
    let mut rt = Router::default();
    let (ev, pass) = run(
        &mut rt,
        &defaults(),
        &[p(LCTRL), p(LALT), p(brk), r(brk), r(LALT), r(LCTRL)],
    );
    // block:rdp-fullscreen stays with Tangram: the key and its release go to winit only.
    assert_eq!(&pass[2..4], &[true, true]);
    assert!(
        !ev.iter()
            .any(|e| matches!(e, InputEvent::Key { scancode: 0x46, .. })),
        "{ev:?}"
    );
    assert!(rt.release_all().is_empty());
    // Ctrl+Pause alone is no shortcut: Break goes to the session.
    let mut rt = Router::default();
    let (ev, pass) = run(&mut rt, &defaults(), &[p(LCTRL), p(brk), r(brk), r(LCTRL)]);
    assert_eq!(&pass[1..3], &[false, false]);
    assert!(ev.contains(&key(0x46, true, true)) && ev.contains(&key(0x46, true, false)));
    // The plain key code of Pause makes the same shortcut (Linux sends it so).
    assert_eq!(
        combo_of(vk::PAUSE, tangram_config::Modifiers::NONE, &De).map(|c| c.key),
        Some(tangram_config::Key::Pause)
    );
}
