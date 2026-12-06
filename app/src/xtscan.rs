//! Linux key codes (evdev, `linux/input-event-codes.h`; winit's `PhysicalKeyExtScancode::to_scancode` on X11
//! and Wayland) to the keyboard scancodes an RDP session expects (PC/XT set 1: make code plus E0 prefix flag),
//! and to the Windows virtual-key code the key has on a US keyboard (the shortcut rules of `rdpkeys.rs` speak
//! virtual keys).
//!
//! The codes 1–83 and 87–88 are the set 1 make codes themselves (the kernel took them from there); the rest is
//! listed key by key.

// Only the Linux key capture uses this; elsewhere only the tests do.
#![cfg_attr(not(unix), allow(dead_code))]

use crate::rdpkeys::vk;

/// Pause (`KEY_PAUSE`): no make code of its own, the session gets the E1 sequence (`rdpkeys.rs`).
pub(crate) const EV_PAUSE: u32 = 119;
/// Left and right Super (Windows key).
pub(crate) const EV_LEFTMETA: u32 = 125;
pub(crate) const EV_RIGHTMETA: u32 = 126;
/// Right Alt: AltGr on many layouts.
pub(crate) const EV_RIGHTALT: u32 = 100;

/// The set 1 scancode and E0 flag of an evdev key (`None`: the session has no scancode for it).
pub(crate) fn xt_scancode(ev: u32) -> Option<(u8, bool)> {
    let plain = |c: u8| Some((c, false));
    let ext = |c: u8| Some((c, true));
    match ev {
        1..=83 | 87 | 88 => plain(ev as u8),
        85 => plain(0x76),  // Zenkaku/Hankaku
        86 => plain(0x56), // the key between left Shift and Z (102nd key, `<>` on German keyboards)
        89 => plain(0x73), // Ro
        90 => plain(0x78), // Katakana
        91 => plain(0x77), // Hiragana
        92 => plain(0x79), // Henkan (convert)
        93 => plain(0x70), // Katakana/Hiragana
        94 => plain(0x7B), // Muhenkan (non-convert)
        95 => plain(0x5C), // keypad JP comma
        96 => ext(0x1C),   // keypad Enter
        97 => ext(0x1D),   // right Ctrl
        98 => ext(0x35),   // keypad /
        99 => ext(0x37),   // Print Screen (SysRq)
        100 => ext(0x38),  // right Alt
        102 => ext(0x47),  // Home
        103 => ext(0x48),  // Up
        104 => ext(0x49),  // Page Up
        105 => ext(0x4B),  // Left
        106 => ext(0x4D),  // Right
        107 => ext(0x4F),  // End
        108 => ext(0x50),  // Down
        109 => ext(0x51),  // Page Down
        110 => ext(0x52),  // Insert
        111 => ext(0x53),  // Delete
        113 => ext(0x20),  // Mute
        114 => ext(0x2E),  // Volume Down
        115 => ext(0x30),  // Volume Up
        116 => ext(0x5E),  // Power
        117 => plain(0x59), // keypad =
        EV_PAUSE => plain(0x45),
        121 => plain(0x7E), // keypad comma
        122 => plain(0x72), // Hangul
        123 => plain(0x71), // Hanja
        124 => plain(0x7D), // Yen
        EV_LEFTMETA => ext(0x5B),
        EV_RIGHTMETA => ext(0x5C),
        127 => ext(0x5D),                            // Compose / context menu
        128 => ext(0x68),                            // browser Stop
        140 => ext(0x21),                            // Calculator
        142 => ext(0x5F),                            // Sleep
        143 => ext(0x63),                            // Wake
        155 => ext(0x6C),                            // Mail
        156 => ext(0x66),                            // browser Favorites
        157 => ext(0x6B),                            // My Computer
        158 => ext(0x6A),                            // browser Back
        159 => ext(0x69),                            // browser Forward
        163 => ext(0x19),                            // next track
        164 => ext(0x22),                            // play/pause
        165 => ext(0x10),                            // previous track
        166 => ext(0x24),                            // stop media
        172 => ext(0x32),                            // browser Home
        173 => ext(0x67),                            // browser Refresh
        183..=193 => plain(0x64 + (ev - 183) as u8), // F13–F23
        194 => plain(0x76),                          // F24
        217 => ext(0x65),                            // browser Search
        226 => ext(0x6D),                            // media select
        _ => None,
    }
}

/// The virtual-key code of an evdev key on a US keyboard (`0`: none). Letters are refined by the caller from
/// the local layout (their virtual key follows the layout on Windows too); punctuation keys get the US
/// `VK_OEM_*` code, whose character comes from the local layout ([`crate::rdpkeys::KeyEnv::char_of`]).
pub(crate) fn us_vk(ev: u32) -> u16 {
    const LETTERS: [(u32, u8); 26] = [
        (30, b'A'),
        (48, b'B'),
        (46, b'C'),
        (32, b'D'),
        (18, b'E'),
        (33, b'F'),
        (34, b'G'),
        (35, b'H'),
        (23, b'I'),
        (36, b'J'),
        (37, b'K'),
        (38, b'L'),
        (50, b'M'),
        (49, b'N'),
        (24, b'O'),
        (25, b'P'),
        (16, b'Q'),
        (19, b'R'),
        (31, b'S'),
        (20, b'T'),
        (22, b'U'),
        (47, b'V'),
        (17, b'W'),
        (45, b'X'),
        (21, b'Y'),
        (44, b'Z'),
    ];
    if let Some((_, c)) = LETTERS.iter().find(|(e, _)| *e == ev) {
        return u16::from(*c);
    }
    match ev {
        1 => vk::ESCAPE,
        2..=10 => 0x31 + (ev - 2) as u16, // 1–9
        11 => 0x30,                       // 0
        12 => 0xBD,                       // VK_OEM_MINUS
        13 => 0xBB,                       // VK_OEM_PLUS
        14 => vk::BACK,
        15 => vk::TAB,
        26 => 0xDB, // VK_OEM_4  [
        27 => 0xDD, // VK_OEM_6  ]
        28 | 96 => vk::RETURN,
        29 | 97 => vk::CONTROL,
        39 => 0xBA, // VK_OEM_1  ;
        40 => 0xDE, // VK_OEM_7  '
        41 => 0xC0, // VK_OEM_3  `
        42 | 54 => vk::SHIFT,
        43 => 0xDC, // VK_OEM_5  backslash
        51 => 0xBC, // VK_OEM_COMMA
        52 => 0xBE, // VK_OEM_PERIOD
        53 => 0xBF, // VK_OEM_2  /
        55 => vk::MULTIPLY,
        56 | 100 => vk::MENU,
        57 => vk::SPACE,
        58 => vk::CAPITAL,
        59..=68 => vk::F1 + (ev - 59) as u16, // F1–F10
        69 => vk::NUMLOCK,
        70 => vk::SCROLL,
        71..=73 => vk::NUMPAD0 + 7 + (ev - 71) as u16, // keypad 7–9
        74 => vk::SUBTRACT,
        75..=77 => vk::NUMPAD0 + 4 + (ev - 75) as u16, // keypad 4–6
        78 => vk::ADD,
        79..=81 => vk::NUMPAD0 + 1 + (ev - 79) as u16, // keypad 1–3
        82 => vk::NUMPAD0,
        83 => 0x6E, // VK_DECIMAL
        86 => 0xE2, // VK_OEM_102
        87 => vk::F1 + 10,
        88 => vk::F1 + 11,
        98 => vk::DIVIDE,
        99 => vk::SNAPSHOT,
        102 => vk::HOME,
        103 => vk::UP,
        104 => vk::PRIOR,
        105 => vk::LEFT,
        106 => vk::RIGHT,
        107 => vk::END,
        108 => vk::DOWN,
        109 => vk::NEXT,
        110 => vk::INSERT,
        111 => vk::DELETE,
        EV_PAUSE => vk::PAUSE,
        EV_LEFTMETA => vk::LWIN,
        EV_RIGHTMETA => vk::RWIN,
        127 => 0x5D,                                  // VK_APPS
        183..=194 => vk::F1 + 12 + (ev - 183) as u16, // F13–F24
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_main_block_keeps_its_codes() {
        assert_eq!(xt_scancode(1), Some((0x01, false))); // Esc
        assert_eq!(xt_scancode(16), Some((0x10, false))); // Q
        assert_eq!(xt_scancode(28), Some((0x1C, false))); // Enter
        assert_eq!(xt_scancode(29), Some((0x1D, false))); // left Ctrl
        assert_eq!(xt_scancode(42), Some((0x2A, false))); // left Shift
        assert_eq!(xt_scancode(54), Some((0x36, false))); // right Shift, never extended
        assert_eq!(xt_scancode(56), Some((0x38, false))); // left Alt
        assert_eq!(xt_scancode(59), Some((0x3B, false))); // F1
        assert_eq!(xt_scancode(68), Some((0x44, false))); // F10
        assert_eq!(xt_scancode(87), Some((0x57, false))); // F11
        assert_eq!(xt_scancode(88), Some((0x58, false))); // F12
        assert_eq!(xt_scancode(69), Some((0x45, false))); // Num Lock
        assert_eq!(xt_scancode(71), Some((0x47, false))); // keypad 7
        assert_eq!(xt_scancode(83), Some((0x53, false))); // keypad ,/.
    }

    #[test]
    fn extended_keys_carry_the_e0_flag() {
        assert_eq!(xt_scancode(86), Some((0x56, false))); // German < > |
        assert_eq!(xt_scancode(96), Some((0x1C, true))); // keypad Enter
        assert_eq!(xt_scancode(97), Some((0x1D, true))); // right Ctrl
        assert_eq!(xt_scancode(98), Some((0x35, true))); // keypad /
        assert_eq!(xt_scancode(EV_RIGHTALT), Some((0x38, true))); // AltGr
        assert_eq!(xt_scancode(103), Some((0x48, true))); // Up
        assert_eq!(xt_scancode(105), Some((0x4B, true))); // Left
        assert_eq!(xt_scancode(106), Some((0x4D, true))); // Right
        assert_eq!(xt_scancode(108), Some((0x50, true))); // Down
        assert_eq!(xt_scancode(111), Some((0x53, true))); // Delete
        assert_eq!(xt_scancode(99), Some((0x37, true))); // Print Screen
        assert_eq!(xt_scancode(EV_LEFTMETA), Some((0x5B, true)));
        assert_eq!(xt_scancode(EV_RIGHTMETA), Some((0x5C, true)));
        assert_eq!(xt_scancode(127), Some((0x5D, true))); // context menu
    }

    #[test]
    fn pause_is_0x45_without_e0_and_unknown_keys_have_none() {
        assert_eq!(xt_scancode(EV_PAUSE), Some((0x45, false)));
        assert_eq!(us_vk(EV_PAUSE), vk::PAUSE);
        assert_eq!(xt_scancode(0), None);
        assert_eq!(xt_scancode(84), None);
        assert_eq!(xt_scancode(240), None); // KEY_UNKNOWN
        assert_eq!(xt_scancode(0x2FF), None);
    }

    #[test]
    fn function_keys_up_to_f24() {
        assert_eq!(xt_scancode(183), Some((0x64, false))); // F13
        assert_eq!(xt_scancode(193), Some((0x6E, false))); // F23
        assert_eq!(xt_scancode(194), Some((0x76, false))); // F24
        assert_eq!(us_vk(59), vk::F1);
        assert_eq!(us_vk(88), vk::F1 + 11);
        assert_eq!(us_vk(194), vk::F24);
    }

    #[test]
    fn virtual_keys_on_a_us_keyboard() {
        assert_eq!(us_vk(16), u16::from(b'Q'));
        assert_eq!(us_vk(44), u16::from(b'Z'));
        assert_eq!(us_vk(2), 0x31);
        assert_eq!(us_vk(11), 0x30);
        assert_eq!(us_vk(42), vk::SHIFT);
        assert_eq!(us_vk(54), vk::SHIFT);
        assert_eq!(us_vk(29), vk::CONTROL);
        assert_eq!(us_vk(97), vk::CONTROL);
        assert_eq!(us_vk(56), vk::MENU);
        assert_eq!(us_vk(EV_RIGHTALT), vk::MENU);
        assert_eq!(us_vk(107), vk::END);
        assert_eq!(us_vk(EV_LEFTMETA), vk::LWIN);
        assert_eq!(us_vk(71), vk::NUMPAD9 - 2);
        assert_eq!(us_vk(82), vk::NUMPAD0);
        assert_eq!(us_vk(58), vk::CAPITAL);
        assert_eq!(us_vk(240), 0);
    }

    #[test]
    fn every_key_with_a_scancode_but_media_keys_has_a_virtual_key() {
        for ev in 1..=194u32 {
            let media = matches!(ev, 113..=116 | 128..=173 | 85 | 89..=95 | 117 | 121..=124);
            if xt_scancode(ev).is_some() && !media {
                assert_ne!(us_vk(ev), 0, "evdev {ev}");
            }
        }
    }
}
