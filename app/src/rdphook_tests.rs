use std::collections::VecDeque;

use super::*;

const LWIN: u32 = 0x5B;
const RWIN: u32 = 0x5C;
const TAB: u32 = 0x09;
const ESC: u32 = 0x1B;
const KEY_E: u32 = 0x45;
const KEY_L: u32 = 0x4C;
const LSHIFT: u32 = 0xA0;
const LCTRL: u32 = 0xA2;
const LALT: u32 = 0xA4;
const APPS: u32 = 0x5D;

fn ev(vk: u32, up: bool) -> LlKey {
    LlKey {
        vk,
        scan: 0,
        ext: false,
        up,
        lower_il: false,
        time: 0,
    }
}

fn down(vk: u32) -> LlKey {
    ev(vk, false)
}

fn up(vk: u32) -> LlKey {
    ev(vk, true)
}

const NONE: LlMods = LlMods {
    alt: false,
    ctrl: false,
    shift: false,
};
const ALT: LlMods = LlMods { alt: true, ..NONE };
const CTRL: LlMods = LlMods { ctrl: true, ..NONE };

/// Runs events (none down before the hook) and returns the verdicts.
fn run(i: &mut Interceptor, events: &[(LlKey, LlMods)]) -> Vec<Verdict> {
    events.iter().map(|(k, m)| i.event(k, *m, false)).collect()
}

use Verdict::{Drop, Pass, Take};

#[test]
fn windows_keys_and_their_combinations_go_to_the_session() {
    let mut i = Interceptor::default();
    let v = run(
        &mut i,
        &[
            (down(LWIN), NONE),
            (down(KEY_E), NONE),
            (down(KEY_E), NONE), // repeat
            (up(KEY_E), NONE),
            (up(LWIN), NONE),
            (down(RWIN), NONE),
            (up(RWIN), NONE),
        ],
    );
    assert_eq!(v, vec![Take, Take, Take, Take, Take, Take, Take]);
    // Without a Windows key, E stays a normal key (window message).
    assert_eq!(run(&mut i, &[(down(KEY_E), NONE)]), vec![Pass]);
}

#[test]
fn modifiers_are_never_taken() {
    let mut i = Interceptor::default();
    let v = run(
        &mut i,
        &[
            (down(LWIN), NONE),
            (down(LSHIFT), NONE),
            (
                down(0x53),
                LlMods {
                    shift: true,
                    ..NONE
                },
            ), // Win+Shift+S
            (up(0x53), NONE),
            (up(LSHIFT), NONE),
            (down(LCTRL), NONE),
            (up(LCTRL), NONE),
            (down(LALT), NONE),
            (up(LALT), NONE),
            (up(LWIN), NONE),
        ],
    );
    assert_eq!(
        v,
        vec![Take, Pass, Take, Take, Pass, Pass, Pass, Pass, Pass, Take]
    );
}

#[test]
fn alt_tab_alt_esc_and_ctrl_esc_are_taken() {
    let mut i = Interceptor::default();
    let shift_alt = LlMods { shift: true, ..ALT };
    let v = run(
        &mut i,
        &[
            (down(TAB), ALT),
            (up(TAB), ALT),
            (down(TAB), shift_alt), // Alt+Shift+Tab
            (up(TAB), shift_alt),
            (down(ESC), ALT),
            (up(ESC), ALT),
            (down(ESC), CTRL),
            (up(ESC), CTRL),
        ],
    );
    assert_eq!(v, vec![Take; 8]);
}

#[test]
fn plain_keys_and_local_emergency_keys_pass() {
    let mut i = Interceptor::default();
    let ctrl_shift = LlMods {
        shift: true,
        ..CTRL
    };
    let v = run(
        &mut i,
        &[
            (down(TAB), NONE),
            (up(TAB), NONE),
            (down(TAB), CTRL), // Ctrl+Tab is a normal key message
            (up(TAB), CTRL),
            (down(ESC), NONE),
            (up(ESC), NONE),
            (down(ESC), ctrl_shift), // Ctrl+Shift+Esc: local Task Manager
            (up(ESC), ctrl_shift),
            (down(APPS), NONE), // reaches the window as a key message anyway
            (up(APPS), NONE),
        ],
    );
    assert_eq!(v, vec![Pass; 10]);
}

#[test]
fn a_release_follows_its_press() {
    let mut i = Interceptor::default();
    // Tab pressed alone (passes), Alt pressed meanwhile: its repeat and release still pass.
    let v = run(
        &mut i,
        &[(down(TAB), NONE), (down(TAB), ALT), (up(TAB), ALT)],
    );
    assert_eq!(v, vec![Pass, Pass, Pass]);
    // Alt+Tab taken, Alt released before Tab: the Tab release is taken too.
    let v = run(&mut i, &[(down(TAB), ALT), (up(TAB), NONE)]);
    assert_eq!(v, vec![Take, Take]);
    // Win taken, released after E: E pressed while Win was down is taken until released.
    let v = run(
        &mut i,
        &[
            (down(LWIN), NONE),
            (down(KEY_E), NONE),
            (up(LWIN), NONE),
            (down(KEY_E), NONE),
            (up(KEY_E), NONE),
        ],
    );
    assert_eq!(v, vec![Take, Take, Take, Take, Take]);
}

#[test]
fn keys_down_before_the_hook_stay_local() {
    let mut i = Interceptor::default();
    // A Windows key held before the hook was installed: its repeat and release pass (no stuck key locally).
    assert_eq!(i.event(&down(LWIN), NONE, true), Pass);
    assert_eq!(i.event(&down(LWIN), NONE, true), Pass);
    assert_eq!(i.event(&down(KEY_E), NONE, false), Pass); // Win+E stays local
    assert_eq!(i.event(&up(KEY_E), NONE, false), Pass);
    assert_eq!(i.event(&up(LWIN), NONE, false), Pass);
    // A release the hook never saw the press of passes.
    assert_eq!(i.event(&up(RWIN), NONE, false), Pass);
}

#[test]
fn win_l_is_dropped_never_sent() {
    let mut i = Interceptor::default();
    let v = run(
        &mut i,
        &[
            (down(LWIN), NONE),
            (down(KEY_L), NONE),
            (up(KEY_L), NONE),
            (up(LWIN), NONE),
        ],
    );
    assert_eq!(v, vec![Take, Drop, Drop, Take]);
}

#[test]
fn keys_injected_by_lower_integrity_pass() {
    let mut i = Interceptor::default();
    let low = LlKey {
        lower_il: true,
        ..down(LWIN)
    };
    assert_eq!(i.event(&low, NONE, false), Pass);
    assert_eq!(i.event(&LlKey { up: true, ..low }, NONE, false), Pass);
    // Their keys do not count as down: a Windows key of the user's own still goes to the session.
    assert_eq!(i.event(&down(LWIN), NONE, false), Take);
}

#[test]
fn a_new_installation_forgets_the_keys() {
    let mut i = Interceptor::default();
    assert_eq!(i.event(&down(LWIN), NONE, false), Take);
    // Reinstalled while the key is held: Windows never saw its press, so its repeat is a new press.
    let mut i = Interceptor::default();
    assert_eq!(i.event(&down(LWIN), NONE, false), Take);
    assert_eq!(i.event(&up(LWIN), NONE, false), Take);
}

#[test]
fn raw_key_carries_scancode_and_direction() {
    let k = LlKey {
        vk: LWIN,
        scan: 0x5B,
        ext: true,
        up: true,
        lower_il: false,
        time: 7,
    };
    assert_eq!(
        k.raw(),
        RawKey {
            vk: 0x5B,
            scan: 0x5B,
            ext: true,
            pressed: false,
            time: 7
        }
    );
}

fn entry(generation: u32, after: u64, vk: u16) -> Entry {
    Entry {
        generation,
        after,
        key: RawKey {
            vk,
            scan: 0,
            ext: false,
            pressed: true,
            time: 0,
        },
    }
}

fn vks(keys: &[RawKey]) -> Vec<u16> {
    keys.iter().map(|k| k.vk).collect()
}

#[test]
fn hook_keys_wait_for_the_key_messages_before_them() {
    // Alt passed (1 key before Tab): Tab waits until the window handled the Alt message.
    let mut q: VecDeque<Entry> = [entry(1, 1, 0x09)].into();
    let mut seen = 0;
    assert!(take_ready(&mut q, 1, &mut seen, true).is_empty());
    seen = 1;
    assert_eq!(vks(&take_ready(&mut q, 1, &mut seen, true)), vec![0x09]);
    assert!(q.is_empty());
}

#[test]
fn hook_keys_go_in_order_and_stop_at_the_first_that_waits() {
    let mut q: VecDeque<Entry> = [entry(1, 0, 0x5B), entry(1, 0, 0x45), entry(1, 2, 0x5B)].into();
    let mut seen = 0;
    assert_eq!(
        vks(&take_ready(&mut q, 1, &mut seen, true)),
        vec![0x5B, 0x45]
    );
    assert_eq!(q.len(), 1);
    seen += 2;
    assert_eq!(vks(&take_ready(&mut q, 1, &mut seen, true)), vec![0x5B]);
}

#[test]
fn hook_keys_go_when_no_key_message_is_waiting() {
    // A passed key that never became a message (another program's hot key) must not hold them back.
    let mut q: VecDeque<Entry> = [entry(1, 5, 0x5B)].into();
    let mut seen = 2;
    assert_eq!(vks(&take_ready(&mut q, 1, &mut seen, false)), vec![0x5B]);
    assert_eq!(seen, 5, "count corrected");
    // Messages from before the hook counted too many: corrected as well.
    let mut q: VecDeque<Entry> = [entry(1, 1, 0x09)].into();
    let mut seen = 4;
    assert_eq!(vks(&take_ready(&mut q, 1, &mut seen, true)), vec![0x09]);
    assert_eq!(seen, 1);
}

#[test]
fn hook_keys_of_an_earlier_installation_are_dropped() {
    let mut q: VecDeque<Entry> = [entry(1, 0, 0x5B), entry(2, 0, 0x09)].into();
    let mut seen = 0;
    assert_eq!(vks(&take_ready(&mut q, 2, &mut seen, false)), vec![0x09]);
    assert!(q.is_empty());
}

#[test]
fn hook_only_while_armed_and_in_the_foreground() {
    assert_eq!(hook_step(false, true, true), Some(HookCmd::Install));
    assert_eq!(hook_step(true, true, true), None);
    // Another program in the foreground (focus lost, Alt+Tab locally, click elsewhere): off at once.
    assert_eq!(hook_step(true, true, false), Some(HookCmd::Uninstall));
    // Capture ended (other block, dialog, window lost the keyboard focus): off.
    assert_eq!(hook_step(true, false, true), Some(HookCmd::Uninstall));
    assert_eq!(hook_step(false, false, true), None);
    assert_eq!(hook_step(false, true, false), None);
}
