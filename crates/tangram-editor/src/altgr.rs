//! AltGr characters. On Windows AltGr arrives as Ctrl+Alt, and egui drops the text of key
//! presses with Ctrl held, so the keyboard layout is asked for the character directly (same
//! approach as the terminal input in the app).

use eframe::egui;

/// The character the active keyboard layout produces for `physical` with Ctrl+Alt (+Shift)
/// held, if it is printable.
#[cfg(windows)]
pub fn ctrl_alt_char(physical: Option<egui::Key>, shift: bool) -> Option<char> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyboardLayout, MAPVK_VSC_TO_VK_EX, MapVirtualKeyExW, ToUnicodeEx,
    };
    const VK_SHIFT: usize = 0x10;
    const VK_CONTROL: usize = 0x11;
    const VK_MENU: usize = 0x12;
    const VK_LCONTROL: usize = 0xA2;
    const VK_LMENU: usize = 0xA4;

    let scan = scan_code(physical?)?;
    // SAFETY: plain Win32 calls; all pointers reference live, correctly sized local buffers.
    unsafe {
        let hkl = GetKeyboardLayout(0);
        let vk = MapVirtualKeyExW(scan, MAPVK_VSC_TO_VK_EX, hkl);
        if vk == 0 {
            return None;
        }
        let mut state = [0u8; 256];
        for k in [VK_CONTROL, VK_LCONTROL, VK_MENU, VK_LMENU] {
            state[k] = 0x80;
        }
        if shift {
            state[VK_SHIFT] = 0x80;
        }
        let mut buf = [0u16; 8];
        // Flag 0x4: do not change the keyboard state (no dead-key side effects).
        let n = ToUnicodeEx(vk, scan, state.as_ptr(), buf.as_mut_ptr(), 8, 0x4, hkl);
        if n <= 0 {
            return None;
        }
        let s = String::from_utf16(&buf[..n as usize]).ok()?;
        let mut chars = s.chars();
        let c = chars.next()?;
        (chars.next().is_none() && !c.is_control()).then_some(c)
    }
}

/// Other platforms: AltGr is a separate modifier there and its text arrives normally.
#[cfg(not(windows))]
pub fn ctrl_alt_char(_physical: Option<egui::Key>, _shift: bool) -> Option<char> {
    None
}

/// PC/AT set-1 scan code of the physical key position (US names), for layout queries.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn scan_code(key: egui::Key) -> Option<u32> {
    use egui::Key::*;
    Some(match key {
        Num1 => 0x02,
        Num2 => 0x03,
        Num3 => 0x04,
        Num4 => 0x05,
        Num5 => 0x06,
        Num6 => 0x07,
        Num7 => 0x08,
        Num8 => 0x09,
        Num9 => 0x0A,
        Num0 => 0x0B,
        Minus => 0x0C,
        Equals => 0x0D,
        Q => 0x10,
        W => 0x11,
        E => 0x12,
        R => 0x13,
        T => 0x14,
        Y => 0x15,
        U => 0x16,
        I => 0x17,
        O => 0x18,
        P => 0x19,
        OpenBracket => 0x1A,
        CloseBracket => 0x1B,
        A => 0x1E,
        S => 0x1F,
        D => 0x20,
        F => 0x21,
        G => 0x22,
        H => 0x23,
        J => 0x24,
        K => 0x25,
        L => 0x26,
        Semicolon => 0x27,
        Quote => 0x28,
        Backtick => 0x29,
        Backslash => 0x2B,
        Z => 0x2C,
        X => 0x2D,
        C => 0x2E,
        V => 0x2F,
        B => 0x30,
        N => 0x31,
        M => 0x32,
        Comma => 0x33,
        Period => 0x34,
        Slash => 0x35,
        // The 102nd key of ISO keyboards (German: < > |).
        IntlBackslash => 0x56,
        _ => return None,
    })
}
