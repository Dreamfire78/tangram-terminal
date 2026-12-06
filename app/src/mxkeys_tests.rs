use super::*;

fn k(scancode: u8, extended: bool, pressed: bool) -> InputEvent {
    key_ev(scancode, extended, pressed)
}

fn tap(sc: u8, ext: bool) -> Vec<InputEvent> {
    vec![k(sc, ext, true), k(sc, ext, false)]
}

fn mods(ctrl: bool, alt: bool, shift: bool) -> egui::Modifiers {
    egui::Modifiers {
        alt,
        ctrl,
        shift,
        mac_cmd: false,
        command: ctrl,
    }
}

fn none() -> cfg::Modifiers {
    cfg::Modifiers::default()
}

fn held(ctrl: bool, alt: bool, shift: bool) -> cfg::Modifiers {
    cfg::Modifiers {
        ctrl,
        alt,
        shift,
        meta: false,
    }
}

fn raw(vk_code: u16, scan: u8, pressed: bool) -> RawKey {
    RawKey {
        vk: vk_code,
        scan,
        ext: false,
        pressed,
        time: 0,
    }
}

// ----- terminal → RDP ----------------------------------------------------------------------------

#[test]
fn keys_without_text_go_as_scancodes() {
    let plain = mods(false, false, false);
    assert_eq!(
        rdp_key_events(egui::Key::Enter, None, plain),
        Some(tap(0x1C, false))
    );
    assert_eq!(
        rdp_key_events(egui::Key::Tab, None, plain),
        Some(tap(0x0F, false))
    );
    assert_eq!(
        rdp_key_events(egui::Key::Backspace, None, plain),
        Some(tap(0x0E, false))
    );
    assert_eq!(
        rdp_key_events(egui::Key::ArrowLeft, None, plain),
        Some(tap(0x4B, true))
    );
    // Shift+Tab: Shift around the key.
    assert_eq!(
        rdp_key_events(egui::Key::Tab, None, mods(false, false, true)),
        Some(vec![
            k(0x2A, false, true),
            k(0x0F, false, true),
            k(0x0F, false, false),
            k(0x2A, false, false),
        ])
    );
}

#[test]
fn ctrl_with_a_letter_goes_as_scancodes_of_the_position() {
    // Ctrl+C: Ctrl down, C, Ctrl up.
    assert_eq!(
        rdp_key_events(egui::Key::C, Some(egui::Key::C), mods(true, false, false)),
        Some(vec![
            k(0x1D, false, true),
            k(0x2E, false, true),
            k(0x2E, false, false),
            k(0x1D, false, false),
        ])
    );
    // German layout: the key labelled Z sits where the US Y is; the server's layout makes it Z again.
    let ev = rdp_key_events(egui::Key::Z, Some(egui::Key::Y), mods(true, false, false)).unwrap();
    assert_eq!(ev[1], k(0x15, false, true));
    // Without a position: the logical key.
    let ev = rdp_key_events(egui::Key::D, None, mods(true, false, false)).unwrap();
    assert_eq!(ev[1], k(0x20, false, true));
    // Alt+F: Alt around it.
    let ev = rdp_key_events(egui::Key::F, Some(egui::Key::F), mods(false, true, false)).unwrap();
    assert_eq!(ev.first(), Some(&k(0x38, false, true)));
    assert_eq!(ev.last(), Some(&k(0x38, false, false)));
}

#[test]
fn typed_characters_go_as_text() {
    let plain = mods(false, false, false);
    assert_eq!(
        rdp_key_events(egui::Key::A, Some(egui::Key::A), plain),
        None
    );
    assert_eq!(
        rdp_key_events(egui::Key::A, Some(egui::Key::A), mods(false, false, true)),
        None
    );
    assert_eq!(rdp_key_events(egui::Key::Space, None, plain), None);
    assert_eq!(
        text_events("é"),
        vec![
            InputEvent::Unicode {
                code_unit: 0xE9,
                pressed: true
            },
            InputEvent::Unicode {
                code_unit: 0xE9,
                pressed: false
            },
        ]
    );
}

#[test]
fn pasted_line_breaks_and_tabs_become_keys() {
    let u = |c: char| {
        vec![
            InputEvent::Unicode {
                code_unit: c as u16,
                pressed: true,
            },
            InputEvent::Unicode {
                code_unit: c as u16,
                pressed: false,
            },
        ]
    };
    let enter = tap(0x1C, false);
    let tab = tap(0x0F, false);
    let want: Vec<InputEvent> =
        [u('a'), enter.clone(), u('b'), tab, u('c'), enter.clone()].concat();
    assert_eq!(paste_events("a\r\nb\tc\n"), want);
    // CR alone and LF alone are one Enter each; CR LF is one too; other control characters go nowhere.
    assert_eq!(
        paste_events("\r\r\n\n"),
        [enter.clone(), enter.clone(), enter].concat()
    );
    assert_eq!(paste_events("x\u{7}"), u('x'));
}

// ----- RDP → terminal ----------------------------------------------------------------------------

#[test]
fn named_keys_reach_the_terminal_as_keys() {
    let t = term_key(vk::RETURN, Some(none()), false, Some("\r")).unwrap();
    assert_eq!(t.key, Some(term::Key::Enter));
    assert_eq!(t.text, None);
    assert!(t.enter);
    let t = term_key(vk::UP, Some(none()), false, None).unwrap();
    assert_eq!(t.key, Some(term::Key::Up));
    let t = term_key(vk::F1 + 4, Some(none()), false, None).unwrap();
    assert_eq!(t.key, Some(term::Key::F(5)));
    let t = term_key(vk::TAB, Some(none()), true, Some("\t")).unwrap();
    assert_eq!((t.key, t.mods.shift), (Some(term::Key::Tab), true));
}

#[test]
fn ctrl_letters_use_the_terminal_encoding() {
    // Ctrl+C: the terminal encodes Char('c') with Ctrl (ETX); the control character text is dropped.
    let t = term_key(0x43, Some(held(true, false, false)), false, Some("\u{3}")).unwrap();
    assert_eq!(t.key, Some(term::Key::Char('c')));
    assert!(t.mods.ctrl);
    assert_eq!(t.text, None);
}

#[test]
fn typed_text_follows_the_layout() {
    // Shift+A: the key has no encoding of its own without Ctrl; the text is "A".
    let t = term_key(0x41, Some(held(false, false, true)), true, Some("A")).unwrap();
    assert_eq!(t.text.as_deref(), Some("A"));
    assert!(!t.alt);
    // AltGr+Q on a German layout: '@', neither Ctrl nor Alt.
    let t = term_key(0x51, None, false, Some("@")).unwrap();
    assert_eq!(t.text.as_deref(), Some("@"));
    assert!(!t.mods.ctrl && !t.mods.alt && !t.alt);
    // Alt+x: the text as an Alt chord.
    let t = term_key(0x58, Some(held(false, true, false)), false, Some("x")).unwrap();
    assert!(t.alt);
    // A punctuation key: text only.
    let t = term_key(0xBD, Some(none()), false, Some("ß")).unwrap();
    assert_eq!((t.key, t.text.as_deref()), (None, Some("ß")));
}

#[test]
fn modifiers_and_dead_keys_give_nothing() {
    assert_eq!(term_key(vk::SHIFT, Some(none()), true, None), None);
    assert_eq!(term_key(vk::CONTROL, Some(none()), false, None), None);
    // A dead key: no text yet (the next key brings the combined character).
    assert_eq!(term_key(0xDC, Some(none()), false, None), None);
}

#[test]
fn queued_keys_are_taken_once_in_order() {
    let a = term_key(0x41, Some(none()), false, Some("a")).unwrap();
    let b = term_key(vk::RETURN, Some(none()), false, None).unwrap();
    let id = tangram_layout::BlockId(7);
    queue_term_key(id, a.clone());
    queue_term_key(id, b.clone());
    assert_eq!(take_term_keys(), vec![(id, a), (id, b)]);
    assert!(take_term_keys().is_empty());
}

// ----- RDP → RDP ---------------------------------------------------------------------------------

#[test]
fn normal_keys_are_spread_one_to_one() {
    let mut m = MirrorState::default();
    let ctrl = k(0x1D, false, true);
    assert_eq!(
        m.key(
            &raw(vk::CONTROL, 0x1D, true),
            held(true, false, false),
            &[ctrl],
            false
        ),
        (true, vec![ctrl])
    );
    let c = [k(0x2E, false, true)];
    assert_eq!(
        m.key(&raw(0x43, 0x2E, true), held(true, false, false), &c, false),
        (true, c.to_vec())
    );
    let up = [k(0x2E, false, false), k(0x1D, false, false)];
    assert_eq!(
        m.key(&raw(0x43, 0x2E, false), none(), &up[..1], false),
        (true, up[..1].to_vec())
    );
    assert_eq!(
        m.key(&raw(vk::CONTROL, 0x1D, false), none(), &up[1..], false),
        (true, up[1..].to_vec())
    );
    assert!(m.releases().is_empty());
}

#[test]
fn system_keys_stay_with_the_focused_session() {
    let mut f = SysFilter::default();
    // Super/Windows key and what is typed while it is down (Win+E).
    assert!(!f.pass(&raw(vk::LWIN, 0x5B, true), none()));
    assert!(!f.pass(&raw(0x45, 0x12, true), none()));
    assert!(!f.pass(&raw(0x45, 0x12, false), none()));
    assert!(!f.pass(&raw(vk::LWIN, 0x5B, false), none()));
    assert!(f.pass(&raw(0x45, 0x12, true), none()));
    // Alt+Tab: Tab is withheld (also its repeat and release, even after Alt went up); Alt itself goes.
    assert!(f.pass(&raw(vk::MENU, 0x38, true), held(false, true, false)));
    assert!(!f.pass(&raw(vk::TAB, 0x0F, true), held(false, true, false)));
    assert!(!f.pass(&raw(vk::TAB, 0x0F, true), held(false, true, false)));
    assert!(f.pass(&raw(vk::MENU, 0x38, false), none()));
    assert!(!f.pass(&raw(vk::TAB, 0x0F, false), none()));
    assert!(f.pass(&raw(vk::TAB, 0x0F, true), none()));
    // Alt+Esc and Ctrl+Esc; Ctrl+Shift+Esc is no system key of the session (it stays local anyway).
    assert!(!f.pass(&raw(vk::ESCAPE, 0x01, true), held(false, true, false)));
    let mut f = SysFilter::default();
    assert!(!f.pass(&raw(vk::ESCAPE, 0x01, true), held(true, false, false)));
    let mut f = SysFilter::default();
    assert!(f.pass(&raw(vk::ESCAPE, 0x01, true), held(true, false, true)));
    assert!(f.pass(&raw(vk::ESCAPE, 0x01, true), none()));
}

#[test]
fn a_withheld_key_under_alt_masks_the_alt_release() {
    let mut m = MirrorState::default();
    let alt = [k(0x38, false, true)];
    m.key(
        &raw(vk::MENU, 0x38, true),
        held(false, true, false),
        &alt,
        false,
    );
    // Tab of Alt+Tab: not spread, a Ctrl tap instead.
    let out = m.key(
        &raw(vk::TAB, 0x0F, true),
        held(false, true, false),
        &tap(0x0F, false)[..1],
        false,
    );
    assert_eq!(out, (false, tap(0x1D, false)));
    // Its release: nothing.
    let out = m.key(
        &raw(vk::TAB, 0x0F, false),
        held(false, true, false),
        &[k(0x0F, false, false)],
        false,
    );
    assert_eq!(out, (false, Vec::new()));
}

#[test]
fn keys_from_the_system_key_hook_are_never_spread() {
    let mut m = MirrorState::default();
    let win = [k(0x5B, true, true)];
    assert_eq!(
        m.key(&raw(vk::LWIN, 0x5B, true), none(), &win, true),
        (false, Vec::new())
    );
    // Nor what the hook takes while the Windows key is down (Win+E).
    let (spread, _) = m.key(
        &raw(0x45, 0x12, true),
        none(),
        &[k(0x12, false, true)],
        true,
    );
    assert!(!spread);
    assert!(m.releases().is_empty());
}

#[test]
fn keys_left_down_are_released_at_the_end() {
    let mut m = MirrorState::default();
    m.key(
        &raw(vk::MENU, 0x38, true),
        held(false, true, false),
        &[k(0x38, false, true)],
        false,
    );
    m.key(
        &raw(vk::SHIFT, 0x2A, true),
        held(false, true, true),
        &[k(0x2A, false, true)],
        false,
    );
    let want = vec![
        k(0x1D, false, true),
        k(0x1D, false, false),
        k(0x2A, false, false),
        k(0x38, false, false),
    ];
    assert_eq!(m.releases(), want);
    assert_eq!(m.release_all(), want);
    assert!(m.release_all().is_empty());
}

#[test]
fn a_held_back_ctrl_is_spread_when_it_is_sent() {
    let mut m = MirrorState::default();
    assert_eq!(m.plain(&[k(0x1D, false, true)]), vec![k(0x1D, false, true)]);
    assert_eq!(m.releases(), vec![k(0x1D, false, false)]);
}
