//! Keyboard hook of a focused RDP block: the keys that Windows keeps for itself (Windows
//! key, Alt+Tab, Alt+Esc, Ctrl+Esc, Windows key combinations) go to the remote session, like mstsc in full screen.
//!
//! # When the hook is installed
//!
//! A `WH_KEYBOARD_LL` hook sees every key of the desktop before Windows acts on it. It is installed only while
//! the key capture of `rdpkeys.rs` is armed (a connected RDP block has the focus of a focused Tangram window,
//! nothing lies over it) **and** that window is the foreground window; otherwise there is no hook at all (no
//! global hook while idle). Ending the capture (focus to another block or program, `WM_KILLFOCUS`, a dialog)
//! switches it off at once: an atomic is cleared on the UI thread before anything else, so the hook passes
//! every key from then on, and the hook thread unhooks right after. The hook callback also compares the
//! foreground window with the armed window itself, so a late `WM_KILLFOCUS` (slow frame) cannot make it take
//! keys from another program. Locking the workstation (Win+L never reaches a hook) ends the capture as well
//! (`WM_WTSSESSION_CHANGE`), so a Windows key that went to the session is released there.
//!
//! # Threads and order
//!
//! The hook lives on its own thread with its own message loop (the UI thread can need 25–150 ms for a frame
//! under WARP; Windows removes slow hooks silently, `LowLevelHooksTimeout`). The callback only decides
//! ([`Interceptor`]) and queues: a key it takes is swallowed and handed to the UI thread, which sends it through
//! the same [`crate::rdpkeys::Router`] as all other keys. So there is one record of what is down in the session
//! and one place that releases it. Keys the hook passes reach the window as messages; to keep the order (Alt
//! before Tab), each taken key carries the number of keys passed before it, and the UI thread sends it only
//! after it has handled that many key messages ([`take_ready`]; if no key message is waiting it goes at once,
//! so a passed key that never becomes a message, e.g. another program's hot key, cannot hold it back).
//!
//! # Which keys ([`Interceptor`])
//!
//! - Left and right Windows key, and every other key while a Windows key that went to the session is down
//!   (Win+E, Win+R, Win+Tab, Win+arrows …). Shift, Ctrl and Alt are never taken: they reach the window and go
//!   to the session as before (`rdpkeys.rs`), in order with the taken keys.
//! - Tab with Alt (Alt+Tab, Alt+Shift+Tab, Ctrl+Alt+Tab), Esc with Alt (Alt+Esc), Esc with Ctrl but without
//!   Shift (Ctrl+Esc; Ctrl+Shift+Esc stays local: it opens the local Task Manager).
//! - A release (and auto-repeat) follows its press: a key whose press was taken is taken until released, a key
//!   whose press passed (or that was down before the hook) passes until released. So nothing sticks locally
//!   and no Start menu opens: the system never sees the press of a Windows key that went to the session.
//! - L while such a Windows key is down is dropped (Win+L locks the local workstation; it never goes to the
//!   session).
//! - The context menu key needs no hook: it reaches the window and goes to the session like any key.
//! - Ctrl+Alt+End → Ctrl+Alt+Del is a key message too (`Router`, `rdpkeys.rs`); Ctrl+Alt+Del itself is the
//!   secure attention sequence and never reaches a hook.
//!
//! # Injected keys (`LLKHF_INJECTED`)
//!
//! Keys injected by programs (`SendInput`: on-screen keyboards, remote control and macro tools) are treated
//! like typed keys: they would reach the focused window anyway, and there the capture sends them to the
//! session already, so taking them adds no capability; passing them while taking typed keys would
//! split a press and its release between the two paths (stuck keys). Keys injected by a process of **lower
//! integrity** (`LLKHF_LOWER_IL_INJECTED`) are never taken: Windows keeps them from Tangram's window
//! (UIPI), and the hook does not hand them to the session either. Tangram injects nothing itself. No key is
//! logged or stored beyond the keys that are down.

// The rules are only used by the Windows hook (other systems have no such keys to take).
#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::{HashMap, VecDeque};

use crate::rdpkeys::RawKey;

/// Virtual keys as the hook gets them (left/right modifiers are distinct here, unlike in window messages).
mod llvk {
    pub const TAB: u32 = 0x09;
    pub const SHIFT: u32 = 0x10;
    pub const CONTROL: u32 = 0x11;
    pub const MENU: u32 = 0x12;
    pub const ESCAPE: u32 = 0x1B;
    pub const L: u32 = 0x4C;
    pub const LWIN: u32 = 0x5B;
    pub const RWIN: u32 = 0x5C;
    pub const LSHIFT: u32 = 0xA0;
    pub const RMENU: u32 = 0xA5;
}

/// One key event as the hook gets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LlKey {
    pub vk: u32,
    pub scan: u32,
    /// Extended key (E0 prefix).
    pub ext: bool,
    /// Release (otherwise press or auto-repeat).
    pub up: bool,
    /// Injected by a process of lower integrity than Tangram.
    pub lower_il: bool,
    pub time: u32,
}

impl LlKey {
    /// As a key message would carry it (only non-modifier keys are taken, so the virtual key is the same).
    pub fn raw(&self) -> RawKey {
        RawKey {
            vk: (self.vk & 0xFFFF) as u16,
            scan: (self.scan & 0xFF) as u8,
            ext: self.ext,
            pressed: !self.up,
            time: self.time,
        }
    }
}

/// Modifiers held when the hook gets a key (Alt from the event's flags, Ctrl/Shift from the key state).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct LlMods {
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
}

/// What the hook does with a key event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// On to Windows (and so to the window, as a key message).
    Pass,
    /// Swallowed and sent to the session.
    Take,
    /// Swallowed, sent nowhere.
    Drop,
}

fn is_modifier(vk: u32) -> bool {
    matches!(vk, llvk::SHIFT | llvk::CONTROL | llvk::MENU)
        || (llvk::LSHIFT..=llvk::RMENU).contains(&vk)
}

fn is_win(vk: u32) -> bool {
    matches!(vk, llvk::LWIN | llvk::RWIN)
}

/// The hook's decisions for one installation: which keys are down and what happened to their press.
#[derive(Debug, Default)]
pub(crate) struct Interceptor {
    down: HashMap<u32, Verdict>,
}

impl Interceptor {
    /// Decides one key event. `was_down`: the system already has the key down (pressed before the hook, its
    /// press passed): an auto-repeat of a press the hook did not see.
    pub fn event(&mut self, k: &LlKey, mods: LlMods, was_down: bool) -> Verdict {
        if k.lower_il || is_modifier(k.vk) {
            return Verdict::Pass;
        }
        if k.up {
            return self.down.remove(&k.vk).unwrap_or(Verdict::Pass);
        }
        if let Some(v) = self.down.get(&k.vk) {
            return *v; // auto-repeat goes where the press went
        }
        let v = if was_down {
            Verdict::Pass
        } else {
            self.decide(k.vk, mods)
        };
        self.down.insert(k.vk, v);
        v
    }

    /// A Windows key went to the session and is still down.
    fn win_taken(&self) -> bool {
        self.down
            .iter()
            .any(|(vk, v)| is_win(*vk) && *v == Verdict::Take)
    }

    fn decide(&self, vk: u32, mods: LlMods) -> Verdict {
        if self.win_taken() {
            // Win+L locks this workstation whatever a hook does: never also to the session.
            return if vk == llvk::L {
                Verdict::Drop
            } else {
                Verdict::Take
            };
        }
        match vk {
            llvk::LWIN | llvk::RWIN => Verdict::Take,
            llvk::TAB if mods.alt => Verdict::Take,
            llvk::ESCAPE if mods.alt || (mods.ctrl && !mods.shift) => Verdict::Take,
            _ => Verdict::Pass,
        }
    }
}

/// A taken key on its way to the UI thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Entry {
    /// Installation the key belongs to (keys of an earlier one are dropped).
    pub generation: u32,
    /// Keys the hook passed before this one (in this installation).
    pub after: u64,
    pub key: RawKey,
}

/// Takes the queued keys that may go to the session now, in order. `seen`: key messages the window handled
/// since the installation (set to the count of the last key taken: corrects messages that never came or came
/// from before the hook); `keys_waiting`: a key message is still in the window's queue.
pub(crate) fn take_ready(
    queue: &mut VecDeque<Entry>,
    generation: u32,
    seen: &mut u64,
    keys_waiting: bool,
) -> Vec<RawKey> {
    let mut out = Vec::new();
    while let Some(e) = queue.front().copied() {
        if e.generation != generation {
            queue.pop_front();
            continue;
        }
        if *seen < e.after && keys_waiting {
            break;
        }
        *seen = e.after;
        out.push(e.key);
        queue.pop_front();
    }
    out
}

/// What the capture asks of the hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HookCmd {
    Install,
    Uninstall,
}

/// The hook wanted for a capture: installed while it is armed and its window is the foreground window.
pub(crate) fn hook_step(installed: bool, armed: bool, foreground: bool) -> Option<HookCmd> {
    match (installed, armed && foreground) {
        (false, true) => Some(HookCmd::Install),
        (true, false) => Some(HookCmd::Uninstall),
        _ => None,
    }
}

#[cfg(windows)]
mod imp {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
    use std::sync::{Mutex, MutexGuard, OnceLock, mpsc};
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::RemoteDesktop::{
        NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
    };
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_MENU, VK_SHIFT,
    };
    use windows_sys::Win32::UI::Input::{RAWINPUTDEVICE, RIDEV_REMOVE, RegisterRawInputDevices};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HC_ACTION,
        HHOOK, KBDLLHOOKSTRUCT, LLKHF_ALTDOWN, LLKHF_EXTENDED, LLKHF_LOWER_IL_INJECTED, LLKHF_UP,
        MSG, PM_NOREMOVE, PeekMessageW, PostMessageW, PostThreadMessageW, RegisterClassW,
        RegisterWindowMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_APP,
        WM_USER, WM_WTSSESSION_CHANGE, WNDCLASSW, WS_EX_TOOLWINDOW, WTS_CONSOLE_DISCONNECT,
        WTS_REMOTE_DISCONNECT, WTS_SESSION_LOCK, WTS_SESSION_LOGOFF,
    };

    use super::{Entry, Interceptor, LlKey, LlMods, Verdict, take_ready};
    use crate::rdpkeys::RawKey;

    /// The window whose capture the hook serves (0 = off: the hook passes everything).
    static TARGET: AtomicIsize = AtomicIsize::new(0);
    /// Its top-level window: must be the foreground window for the hook to take keys.
    static ROOT: AtomicIsize = AtomicIsize::new(0);
    static GENERATION: AtomicU32 = AtomicU32::new(0);
    /// Taken keys for the UI thread.
    static QUEUE: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());
    /// The hook thread (`None`: it could not be started; no hook then).
    static THREAD: OnceLock<Option<u32>> = OnceLock::new();
    static WAKE: OnceLock<u32> = OnceLock::new();

    const CMD_INSTALL: u32 = WM_APP + 0x135;
    const CMD_UNINSTALL: u32 = WM_APP + 0x136;
    /// `wParam` of the wake message: taken keys are queued.
    pub const WAKE_KEYS: usize = 0;
    /// `wParam` of the wake message: the workstation was locked, release everything.
    pub const WAKE_RELEASE: usize = 1;

    /// State on the hook thread (the callback runs there).
    struct Hooked {
        handle: HHOOK,
        generation: u32,
        passed: u64,
        rules: Interceptor,
    }

    thread_local! {
        static HOOKED: RefCell<Hooked> = RefCell::new(Hooked {
            handle: std::ptr::null_mut(),
            generation: 0,
            passed: 0,
            rules: Interceptor::default(),
        });
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn queue() -> MutexGuard<'static, VecDeque<Entry>> {
        QUEUE.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The message posted to the armed window when keys are queued or the workstation was locked.
    pub fn wake_message() -> u32 {
        *WAKE.get_or_init(|| {
            let name = wide("tangram.rdp-keyboard-hook");
            // SAFETY: a valid NUL-terminated string.
            unsafe { RegisterWindowMessageW(name.as_ptr()) }
        })
    }

    fn async_down(vk: u16) -> bool {
        // SAFETY: no preconditions.
        (unsafe { GetAsyncKeyState(i32::from(vk)) } as u16) & 0x8000 != 0
    }

    /// Decides in the hook callback: `true` swallows the event.
    fn take(lparam: LPARAM) -> bool {
        let target = TARGET.load(Ordering::Acquire);
        if target == 0 {
            return false;
        }
        // SAFETY: no preconditions.
        let fg = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        if fg as isize != ROOT.load(Ordering::Acquire) {
            return false;
        }
        // SAFETY: for HC_ACTION, lParam points to the event's KBDLLHOOKSTRUCT, valid for this call.
        let kb = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        let k = LlKey {
            vk: kb.vkCode,
            scan: kb.scanCode,
            ext: kb.flags & LLKHF_EXTENDED != 0,
            up: kb.flags & LLKHF_UP != 0,
            lower_il: kb.flags & LLKHF_LOWER_IL_INJECTED != 0,
            time: kb.time,
        };
        let mods = LlMods {
            alt: kb.flags & LLKHF_ALTDOWN != 0 || async_down(VK_MENU),
            ctrl: async_down(VK_CONTROL),
            shift: async_down(VK_SHIFT),
        };
        let was_down = !k.up && async_down((k.vk & 0xFF) as u16);
        HOOKED.with(|h| {
            let Ok(mut h) = h.try_borrow_mut() else {
                return false;
            };
            match h.rules.event(&k, mods, was_down) {
                Verdict::Pass => {
                    h.passed += 1;
                    false
                }
                Verdict::Drop => true,
                Verdict::Take => {
                    queue().push_back(Entry {
                        generation: h.generation,
                        after: h.passed,
                        key: k.raw(),
                    });
                    // SAFETY: posting to a window handle is safe even if it is gone (the call fails).
                    unsafe { PostMessageW(target as HWND, wake_message(), WAKE_KEYS, 0) };
                    true
                }
            }
        })
    }

    unsafe extern "system" fn ll_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 && lparam != 0 && take(lparam) {
            return 1;
        }
        // SAFETY: passing the event on, as Windows asks of every hook.
        unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
    }

    fn install(generation: u32) {
        if TARGET.load(Ordering::Acquire) == 0 {
            return; // switched off again before the command came
        }
        HOOKED.with(|h| {
            let mut h = h.borrow_mut();
            h.generation = generation;
            h.passed = 0;
            h.rules = Interceptor::default();
            if h.handle.is_null() {
                // SAFETY: a global low-level hook whose procedure lives in this executable for the life of the
                // process; it is called on this thread, which runs a message loop.
                h.handle = unsafe {
                    SetWindowsHookExW(
                        WH_KEYBOARD_LL,
                        Some(ll_proc),
                        GetModuleHandleW(std::ptr::null()),
                        0,
                    )
                };
            }
        });
    }

    fn uninstall(force: bool) {
        if !force && TARGET.load(Ordering::Acquire) != 0 {
            return; // switched on again: the install command follows
        }
        HOOKED.with(|h| {
            let mut h = h.borrow_mut();
            if !h.handle.is_null() {
                // SAFETY: the hook was set by this thread.
                unsafe { UnhookWindowsHookEx(h.handle) };
                h.handle = std::ptr::null_mut();
            }
            h.rules = Interceptor::default();
        });
    }

    /// The hidden window of the hook thread: it gets the session notifications (lock, disconnect).
    unsafe extern "system" fn session_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_WTSSESSION_CHANGE
            && matches!(
                wparam as u32,
                WTS_SESSION_LOCK
                    | WTS_CONSOLE_DISCONNECT
                    | WTS_REMOTE_DISCONNECT
                    | WTS_SESSION_LOGOFF
            )
        {
            // Keys released on the lock screen never reach us: end the capture, it releases the session keys.
            let target = TARGET.swap(0, Ordering::AcqRel);
            uninstall(true);
            if target != 0 {
                // SAFETY: posting to a window handle is safe even if it is gone.
                unsafe { PostMessageW(target as HWND, wake_message(), WAKE_RELEASE, 0) };
            }
            return 0;
        }
        // SAFETY: default handling of our own window.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    fn session_window() {
        let class = wide("tangram.rdp-keyboard-hook");
        // SAFETY: no preconditions.
        let module = unsafe { GetModuleHandleW(std::ptr::null()) };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(session_proc),
            hInstance: module,
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        // SAFETY: `wc` and the class name are valid for the call; the class lives for the process.
        unsafe { RegisterClassW(&wc) };
        // SAFETY: a hidden top-level window of the class above (session notifications need a window).
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                class.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                module,
                std::ptr::null(),
            )
        };
        if !hwnd.is_null() {
            // SAFETY: our window; it lives as long as the thread (the process).
            unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) };
        }
    }

    fn run(ready: mpsc::Sender<u32>) {
        let mut msg = MSG::default();
        // SAFETY: creates this thread's message queue (posted commands are lost without it).
        unsafe {
            PeekMessageW(
                &mut msg,
                std::ptr::null_mut(),
                WM_USER,
                WM_USER,
                PM_NOREMOVE,
            )
        };
        session_window();
        // SAFETY: no preconditions.
        let _ = ready.send(unsafe { GetCurrentThreadId() });
        loop {
            // SAFETY: `msg` is valid to write.
            let r = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
            if r <= 0 {
                break;
            }
            if msg.hwnd.is_null() {
                match msg.message {
                    CMD_INSTALL => install(msg.wParam as u32),
                    CMD_UNINSTALL => uninstall(false),
                    _ => {}
                }
                continue;
            }
            // SAFETY: a message of this thread's window.
            unsafe { DispatchMessageW(&msg) };
        }
        uninstall(true);
    }

    fn thread() -> Option<u32> {
        *THREAD.get_or_init(|| {
            let (tx, rx) = mpsc::channel();
            std::thread::Builder::new()
                .name("rdp-keyboard-hook".into())
                .spawn(move || run(tx))
                .ok()?;
            rx.recv_timeout(Duration::from_secs(2)).ok()
        })
    }

    /// Switches the hook on for the capture of `target` (top-level window `root`); returns the generation of
    /// the keys it will queue (`None`: no hook thread).
    pub fn activate(target: isize, root: isize) -> Option<u32> {
        let tid = thread()?;
        stop_raw_keyboard();
        let generation = GENERATION.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        queue().clear();
        ROOT.store(root, Ordering::Release);
        TARGET.store(target, Ordering::Release);
        // SAFETY: a thread message to our hook thread.
        let ok = unsafe { PostThreadMessageW(tid, CMD_INSTALL, generation as usize, 0) } != 0;
        if !ok {
            TARGET.store(0, Ordering::Release);
            return None;
        }
        Some(generation)
    }

    /// Ends the raw keyboard input of this process (winit registers it for its device events, which Tangram
    /// does not use). Found in the GUI test: while a process has raw keyboard input registered, Windows does
    /// not call that process's own low-level keyboard hook for new key events (only through another program's
    /// hook chain); after removing the registration it is called for every key. Called on the UI thread
    /// before every installation (cheap; covers a later registration by winit).
    fn stop_raw_keyboard() {
        let device = RAWINPUTDEVICE {
            usUsagePage: 0x01, // generic desktop
            usUsage: 0x06,     // keyboard
            dwFlags: RIDEV_REMOVE,
            hwndTarget: std::ptr::null_mut(),
        };
        // SAFETY: one valid RAWINPUTDEVICE; RIDEV_REMOVE needs no target window.
        unsafe {
            RegisterRawInputDevices(&device, 1, std::mem::size_of::<RAWINPUTDEVICE>() as u32)
        };
    }

    /// Switches the hook off at once (the callback passes everything from now on) and unhooks it.
    pub fn deactivate() {
        TARGET.store(0, Ordering::Release);
        queue().clear();
        if let Some(Some(tid)) = THREAD.get() {
            // SAFETY: a thread message to our hook thread.
            unsafe { PostThreadMessageW(*tid, CMD_UNINSTALL, 0, 0) };
        }
    }

    /// Whether taken keys are waiting.
    pub fn has_keys() -> bool {
        !queue().is_empty()
    }

    /// The taken keys of `generation` that may go now ([`take_ready`]).
    pub fn take_keys(generation: u32, seen: &mut u64, keys_waiting: bool) -> Vec<RawKey> {
        take_ready(&mut queue(), generation, seen, keys_waiting)
    }
}

#[cfg(windows)]
pub(crate) use imp::{WAKE_RELEASE, activate, deactivate, has_keys, take_keys, wake_message};

#[cfg(test)]
#[path = "rdphook_tests.rs"]
mod tests;
