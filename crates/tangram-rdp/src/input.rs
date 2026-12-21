//! Keyboard and mouse input towards the server (fast-path input, MS-RDPBCGR 2.2.8.1.2).
//!
//! Keys are sent as scancodes (like mstsc): the server applies its keyboard layout. The app
//! tracks which keys are down and releases them on focus loss (task C).

use ironrdp_pdu::input::fast_path::{
    FastPathInput, FastPathInputEvent, KeyboardFlags, SynchronizeFlags,
};
use ironrdp_pdu::input::mouse::{MousePdu, PointerFlags};
use ironrdp_pdu::input::mouse_x::{MouseXPdu, PointerXFlags};

/// Mouse buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseButton {
    /// The left button.
    Left,
    /// The right button.
    Right,
    /// The middle button (wheel).
    Middle,
    /// First extra button ("back").
    X1,
    /// Second extra button ("forward").
    X2,
}

/// Lock key state for [`InputEvent::Sync`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LockKeys {
    /// Caps Lock is on.
    pub caps_lock: bool,
    /// Num Lock is on.
    pub num_lock: bool,
    /// Scroll Lock is on.
    pub scroll_lock: bool,
    /// Kana Lock is on.
    pub kana_lock: bool,
}

/// One input event. Positions are desktop pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum InputEvent {
    /// A key by scancode (set 1, e.g. 0x1E = A); `extended` for the E0 prefix (right Ctrl/Alt, arrows, ...).
    Key {
        /// Scancode (set 1) of the key.
        scancode: u8,
        /// The E0 prefix applies.
        extended: bool,
        /// `true`: pressed, `false`: released.
        pressed: bool,
    },
    /// A UTF-16 code unit as a key (text without a key, e.g. IME or pasted characters).
    Unicode {
        /// The UTF-16 code unit.
        code_unit: u16,
        /// `true`: pressed, `false`: released.
        pressed: bool,
    },
    /// Pointer moved.
    MouseMove {
        /// Horizontal position in desktop pixels.
        x: u16,
        /// Vertical position in desktop pixels.
        y: u16,
    },
    /// Button pressed or released at a position.
    MouseButton {
        /// The button.
        button: MouseButton,
        /// `true`: pressed, `false`: released.
        pressed: bool,
        /// Horizontal position in desktop pixels.
        x: u16,
        /// Vertical position in desktop pixels.
        y: u16,
    },
    /// Wheel at a position; 120 per notch (WHEEL_DELTA), positive = up/right. Large values are split.
    Wheel {
        /// Wheel movement, 120 per notch.
        delta: i32,
        /// A horizontal wheel (positive = right) instead of a vertical one (positive = up).
        horizontal: bool,
        /// Horizontal position in desktop pixels.
        x: u16,
        /// Vertical position in desktop pixels.
        y: u16,
    },
    /// Lock key state (send on focus gain).
    Sync(LockKeys),
    /// The Pause key (scancode E1 1D 45 on the wire: `EXTENDED1` + 0x1D, then 0x45, as mstsc sends it).
    Pause {
        /// `true`: pressed, `false`: released.
        pressed: bool,
    },
}

/// Scancodes for Ctrl+Alt+Del (press in order, release in reverse).
const CTRL_ALT_DEL: [(u8, bool); 3] = [(0x1D, false), (0x38, false), (0x53, true)];

/// The key events for Ctrl+Alt+Del (left Ctrl, left Alt, Del), all pressed then released.
pub fn ctrl_alt_del() -> Vec<InputEvent> {
    let press = CTRL_ALT_DEL
        .iter()
        .map(|&(scancode, extended)| InputEvent::Key {
            scancode,
            extended,
            pressed: true,
        });
    let release = CTRL_ALT_DEL
        .iter()
        .rev()
        .map(|&(scancode, extended)| InputEvent::Key {
            scancode,
            extended,
            pressed: false,
        });
    press.chain(release).collect()
}

fn to_fast_path(ev: &InputEvent, out: &mut Vec<FastPathInputEvent>) {
    match *ev {
        InputEvent::Key {
            scancode,
            extended,
            pressed,
        } => {
            let mut flags = KeyboardFlags::empty();
            if !pressed {
                flags |= KeyboardFlags::RELEASE;
            }
            if extended {
                flags |= KeyboardFlags::EXTENDED;
            }
            out.push(FastPathInputEvent::KeyboardEvent(flags, scancode));
        }
        InputEvent::Unicode { code_unit, pressed } => {
            let flags = if pressed {
                KeyboardFlags::empty()
            } else {
                KeyboardFlags::RELEASE
            };
            out.push(FastPathInputEvent::UnicodeKeyboardEvent(flags, code_unit));
        }
        InputEvent::MouseMove { x, y } => out.push(mouse(PointerFlags::MOVE, 0, x, y)),
        InputEvent::MouseButton {
            button,
            pressed,
            x,
            y,
        } => match button {
            MouseButton::Left | MouseButton::Right | MouseButton::Middle => {
                let mut flags = match button {
                    MouseButton::Left => PointerFlags::LEFT_BUTTON,
                    MouseButton::Right => PointerFlags::RIGHT_BUTTON,
                    _ => PointerFlags::MIDDLE_BUTTON_OR_WHEEL,
                };
                if pressed {
                    flags |= PointerFlags::DOWN;
                }
                out.push(mouse(flags, 0, x, y));
            }
            MouseButton::X1 | MouseButton::X2 => {
                let mut flags = if button == MouseButton::X1 {
                    PointerXFlags::BUTTON1
                } else {
                    PointerXFlags::BUTTON2
                };
                if pressed {
                    flags |= PointerXFlags::DOWN;
                }
                out.push(FastPathInputEvent::MouseEventEx(MouseXPdu {
                    flags,
                    x_position: x,
                    y_position: y,
                }));
            }
        },
        InputEvent::Wheel {
            delta,
            horizontal,
            x,
            y,
        } => {
            let flag = if horizontal {
                PointerFlags::HORIZONTAL_WHEEL
            } else {
                PointerFlags::VERTICAL_WHEEL
            };
            // The wire field is 9-bit two's complement (-256..=255): split large deltas.
            let mut rest = delta;
            while rest != 0 {
                let step = rest.clamp(-256, 255);
                rest -= step;
                let units = i16::try_from(step).unwrap_or(0);
                out.push(mouse(flag, units, x, y));
            }
        }
        InputEvent::Sync(l) => {
            let mut flags = SynchronizeFlags::empty();
            flags.set(SynchronizeFlags::CAPS_LOCK, l.caps_lock);
            flags.set(SynchronizeFlags::NUM_LOCK, l.num_lock);
            flags.set(SynchronizeFlags::SCROLL_LOCK, l.scroll_lock);
            flags.set(SynchronizeFlags::KANA_LOCK, l.kana_lock);
            out.push(FastPathInputEvent::SyncEvent(flags));
        }
        InputEvent::Pause { pressed } => {
            let release = if pressed {
                KeyboardFlags::empty()
            } else {
                KeyboardFlags::RELEASE
            };
            out.push(FastPathInputEvent::KeyboardEvent(
                KeyboardFlags::EXTENDED1 | release,
                0x1D,
            ));
            out.push(FastPathInputEvent::KeyboardEvent(release, 0x45));
        }
    }
}

fn mouse(flags: PointerFlags, units: i16, x: u16, y: u16) -> FastPathInputEvent {
    FastPathInputEvent::MouseEvent(MousePdu {
        flags,
        number_of_wheel_rotation_units: units,
        x_position: x,
        y_position: y,
    })
}

/// Encodes events as fast-path input PDUs (at most 255 events each). Fast-path input carries no session state
/// (no encryption with TLS/NLA), so this runs on the caller's thread and input never waits for decoding.
pub(crate) fn encode(events: &[InputEvent]) -> Vec<Vec<u8>> {
    let mut fp = Vec::with_capacity(events.len());
    for ev in events {
        to_fast_path(ev, &mut fp);
    }
    fp.chunks(FastPathInput::MAX_EVENTS)
        .filter_map(|chunk| {
            let pdu = FastPathInput::new(chunk.to_vec()).ok()?;
            ironrdp_core::encode_vec(&pdu).ok()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fast(events: &[InputEvent]) -> Vec<FastPathInputEvent> {
        let mut out = Vec::new();
        for e in events {
            to_fast_path(e, &mut out);
        }
        out
    }

    #[test]
    fn keys_and_ctrl_alt_del() {
        let ev = ctrl_alt_del();
        assert_eq!(ev.len(), 6);
        let fp = fast(&ev);
        assert_eq!(
            fp[2],
            FastPathInputEvent::KeyboardEvent(KeyboardFlags::EXTENDED, 0x53)
        );
        assert_eq!(
            fp[3],
            FastPathInputEvent::KeyboardEvent(
                KeyboardFlags::EXTENDED | KeyboardFlags::RELEASE,
                0x53
            )
        );
        assert_eq!(
            fp[5],
            FastPathInputEvent::KeyboardEvent(KeyboardFlags::RELEASE, 0x1D)
        );
    }

    #[test]
    fn pause_is_the_e1_sequence() {
        let fp = fast(&[
            InputEvent::Pause { pressed: true },
            InputEvent::Pause { pressed: false },
        ]);
        assert_eq!(
            fp,
            vec![
                FastPathInputEvent::KeyboardEvent(KeyboardFlags::EXTENDED1, 0x1D),
                FastPathInputEvent::KeyboardEvent(KeyboardFlags::empty(), 0x45),
                FastPathInputEvent::KeyboardEvent(
                    KeyboardFlags::EXTENDED1 | KeyboardFlags::RELEASE,
                    0x1D
                ),
                FastPathInputEvent::KeyboardEvent(KeyboardFlags::RELEASE, 0x45),
            ]
        );
    }

    #[test]
    fn wheel_is_split() {
        let fp = fast(&[InputEvent::Wheel {
            delta: -600,
            horizontal: false,
            x: 1,
            y: 2,
        }]);
        let units: Vec<i16> = fp
            .iter()
            .map(|e| match e {
                FastPathInputEvent::MouseEvent(m) => m.number_of_wheel_rotation_units,
                _ => 0,
            })
            .collect();
        assert_eq!(units, vec![-256, -256, -88]);
    }

    #[test]
    fn buttons() {
        let fp = fast(&[
            InputEvent::MouseButton {
                button: MouseButton::Right,
                pressed: true,
                x: 5,
                y: 6,
            },
            InputEvent::MouseButton {
                button: MouseButton::X2,
                pressed: false,
                x: 5,
                y: 6,
            },
        ]);
        assert_eq!(
            fp[0],
            FastPathInputEvent::MouseEvent(MousePdu {
                flags: PointerFlags::RIGHT_BUTTON | PointerFlags::DOWN,
                number_of_wheel_rotation_units: 0,
                x_position: 5,
                y_position: 6
            })
        );
        assert_eq!(
            fp[1],
            FastPathInputEvent::MouseEventEx(MouseXPdu {
                flags: PointerXFlags::BUTTON2,
                x_position: 5,
                y_position: 6
            })
        );
    }

    #[test]
    fn encode_chunks() {
        let many: Vec<InputEvent> = (0..300)
            .map(|i| InputEvent::MouseMove { x: i, y: i })
            .collect();
        assert_eq!(encode(&many).len(), 2);
        assert!(encode(&[]).is_empty());
    }
}
