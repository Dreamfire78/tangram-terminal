//! Text clipboard of RDP blocks, local side.
//!
//! `tangram-rdp` brings the channel ([`tangram_rdp::RdpSession::offer_clipboard_text`], `RdpEvent::ClipboardText`);
//! this module decides **what** goes where, like mstsc, as long as a session is connected:
//!
//! - **Windows -> session**: a change of the local clipboard is noticed by its **sequence number**
//!   (`GetClipboardSequenceNumber`, a counter the system bumps on every change; reading it costs nothing and
//!   never touches the contents). Only when it changed the text is read (once) and offered to all sessions.
//!   What wakes the program up is a clipboard format listener (a hidden message-only window on its own thread
//!   that only calls the waker), so nothing polls: without it a copy in another program would be seen only at
//!   the next frame, i.e. after the paste in the session.
//! - **Session -> Windows**: the text is put on the local clipboard; the sequence number right after writing
//!   is remembered together with the block it came from. When the change is noticed, it is offered to all
//!   *other* sessions (never back to its origin) without being read again.
//! - Echo protection also by content: text equal to what was last offered or written is dropped (a server that
//!   echoes our offer back cannot make two sessions ping-pong).
//!
//! Contents are never logged or shown; the types here do not derive `Debug`. Under Unix there is no cheap
//! sequence number: only session -> local works there (and the text at connect time is offered once).

use tangram_layout::BlockId;

/// Result of reading the local clipboard as text.
#[derive(PartialEq, Eq)]
pub(crate) enum Read {
    Text(String),
    /// No text on the clipboard (empty, image, files, ...).
    NoText,
    /// Held by another program right now; try again.
    Busy,
}

/// The local clipboard (the real one or a fake in tests).
pub(crate) trait LocalClip {
    /// Counter that changes with every change of the clipboard; `None` if the system has none.
    fn sequence(&self) -> Option<u32>;
    fn read(&mut self) -> Read;
    fn write(&mut self, text: &str) -> bool;
}

/// The system clipboard through `tangram-clipboard` (the one the app already holds).
pub(crate) struct SystemClip<'a>(pub &'a mut Option<tangram_clipboard::Clipboard>);

impl LocalClip for SystemClip<'_> {
    fn sequence(&self) -> Option<u32> {
        sys_sequence()
    }

    fn read(&mut self) -> Read {
        let Some(cb) = self.0.as_mut() else {
            return Read::NoText;
        };
        match cb.get_text() {
            Ok(t) if t.is_empty() => Read::NoText,
            Ok(t) => Read::Text(t),
            Err(e) if e.is_busy() => Read::Busy,
            Err(_) => Read::NoText,
        }
    }

    fn write(&mut self, text: &str) -> bool {
        self.0.as_mut().is_some_and(|cb| cb.set_text(text).is_ok())
    }
}

/// Text for the local clipboard: line ends as the platform expects them.
pub(crate) fn for_local(text: &str) -> String {
    if cfg!(windows) {
        to_crlf(text)
    } else {
        text.replace("\r\n", "\n")
    }
}

/// Text for the server: CRLF line ends (MS-RDPECLIP).
pub(crate) fn for_server(text: &str) -> String {
    to_crlf(text)
}

fn to_crlf(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 16);
    let mut prev = '\0';
    for c in text.chars() {
        if c == '\n' && prev != '\r' {
            out.push('\r');
        }
        out.push(c);
        prev = c;
    }
    out
}

/// What to offer to the sessions.
pub(crate) struct Offer {
    /// Empty: withdraw the offer (the clipboard holds no text any more).
    pub text: String,
    /// The session the text came from (does not get it back).
    pub except: Option<BlockId>,
}

/// A text written by a session, waiting to be noticed as a local change.
struct Written {
    seq: Option<u32>,
    origin: BlockId,
    text: String,
}

/// Retries when another program holds the clipboard.
const BUSY_RETRIES: u8 = 5;

/// Synchronisation state, shared by all RDP blocks.
#[derive(Default)]
pub(crate) struct ClipSync {
    /// Sequence number last dealt with.
    seen: Option<u32>,
    written: Option<Written>,
    /// Text last offered to the sessions or written locally (echo protection).
    current: Option<String>,
    busy: u8,
    retry: bool,
}

impl ClipSync {
    /// A session sent `text`: put it on the local clipboard. `false`: dropped (empty, same as before, failed).
    pub fn session_text(&mut self, cb: &mut impl LocalClip, from: BlockId, text: &str) -> bool {
        if text.is_empty() || self.current.as_deref() == Some(text) {
            return false;
        }
        if !cb.write(&for_local(text)) {
            return false;
        }
        self.current = Some(text.to_owned());
        self.written = Some(Written {
            seq: cb.sequence(),
            origin: from,
            text: text.to_owned(),
        });
        true
    }

    /// Looks at the local clipboard (cheap: only the sequence number unless it changed). Returns what to offer.
    pub fn poll(&mut self, cb: &mut impl LocalClip) -> Option<Offer> {
        self.retry = false;
        let seq = cb.sequence()?;
        if self.seen == Some(seq) {
            return None;
        }
        if let Some(w) = self.written.take()
            && w.seq == Some(seq)
        {
            self.seen = Some(seq);
            return Some(Offer {
                text: w.text,
                except: Some(w.origin),
            });
        }
        match cb.read() {
            Read::Busy if self.busy < BUSY_RETRIES => {
                self.busy += 1;
                self.retry = true;
                None
            }
            Read::Busy => {
                self.busy = 0;
                self.seen = Some(seq);
                None
            }
            Read::Text(t) => {
                self.busy = 0;
                self.seen = Some(seq);
                if self.current.as_deref() == Some(t.as_str()) {
                    return None;
                }
                self.current = Some(t.clone());
                Some(Offer {
                    text: t,
                    except: None,
                })
            }
            Read::NoText => {
                self.busy = 0;
                self.seen = Some(seq);
                self.current.take()?;
                Some(Offer {
                    text: String::new(),
                    except: None,
                })
            }
        }
    }

    /// The text to offer to a session that just connected (read once).
    pub fn at_connect(&mut self, cb: &mut impl LocalClip) -> Option<String> {
        match cb.read() {
            Read::Text(t) => {
                self.current = Some(t.clone());
                Some(t)
            }
            _ => None,
        }
    }

    /// The clipboard was busy: look again at the next frame.
    pub fn wants_retry(&self) -> bool {
        self.retry
    }
}

#[cfg(windows)]
fn sys_sequence() -> Option<u32> {
    // SAFETY: no arguments; 0 means the window station is not accessible.
    let s = unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() };
    (s != 0).then_some(s)
}

#[cfg(not(windows))]
fn sys_sequence() -> Option<u32> {
    None
}

/// Starts (once) the thread that calls `waker` whenever the clipboard changes. Without it the change would be
/// seen at the next frame only.
#[cfg(windows)]
pub(crate) fn watch(waker: tangram_rdp::Waker) {
    listener::start(waker);
}

#[cfg(not(windows))]
pub(crate) fn watch(_waker: tangram_rdp::Waker) {}

#[cfg(windows)]
mod listener {
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::DataExchange::AddClipboardFormatListener;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG,
        RegisterClassW, TranslateMessage, WM_CLIPBOARDUPDATE, WNDCLASSW,
    };

    static WAKER: OnceLock<tangram_rdp::Waker> = OnceLock::new();

    pub(super) fn start(waker: tangram_rdp::Waker) {
        if WAKER.set(waker).is_err() {
            return; // already running
        }
        // A failing thread start only costs the early wake-up.
        let _ = std::thread::Builder::new()
            .name("rdp-clipboard-listener".into())
            .spawn(run);
    }

    unsafe extern "system" fn wndproc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == WM_CLIPBOARDUPDATE {
            if let Some(waker) = WAKER.get() {
                waker();
            }
            return 0;
        }
        // SAFETY: forwarding the unchanged arguments of the window procedure.
        unsafe { DefWindowProcW(h, msg, w, l) }
    }

    fn run() {
        let class: Vec<u16> = "TangramRdpClipboard\0".encode_utf16().collect();
        // SAFETY: plain Win32 calls with valid, NUL-terminated strings; the window belongs to this thread,
        // which runs its message loop until the process ends.
        unsafe {
            let hinst = GetModuleHandleW(null());
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: null_mut(),
                hCursor: null_mut(),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: class.as_ptr(),
            };
            if RegisterClassW(&wc) == 0 {
                return;
            }
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                hinst,
                null(),
            );
            if hwnd.is_null() || AddClipboardFormatListener(hwnd) == 0 {
                return;
            }
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// Fake clipboard with a sequence number that counts every write.
    #[derive(Default)]
    struct Fake {
        seq: u32,
        text: Option<String>,
        busy: bool,
        fail_write: bool,
    }

    impl Fake {
        /// A copy by the user in another program.
        fn user_copies(&mut self, t: &str) {
            self.seq += 1;
            self.text = Some(t.into());
        }
    }

    impl LocalClip for Fake {
        fn sequence(&self) -> Option<u32> {
            Some(self.seq)
        }
        fn read(&mut self) -> Read {
            if self.busy {
                return Read::Busy;
            }
            match &self.text {
                Some(t) => Read::Text(t.clone()),
                None => Read::NoText,
            }
        }
        fn write(&mut self, text: &str) -> bool {
            if self.fail_write {
                return false;
            }
            self.seq += 2; // empty + set, like Windows
            self.text = Some(text.into());
            true
        }
    }

    const A: BlockId = BlockId(1);

    fn offer_text(o: Option<Offer>) -> Option<(String, Option<BlockId>)> {
        o.map(|o| (o.text, o.except))
    }

    #[test]
    fn a_local_copy_is_offered_once_to_everybody() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        cb.user_copies("hello");
        assert_eq!(offer_text(s.poll(&mut cb)), Some(("hello".into(), None)));
        assert!(
            s.poll(&mut cb).is_none(),
            "the same sequence number is not read again"
        );
    }

    #[test]
    fn a_text_from_a_session_goes_to_the_others_not_back() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        assert!(s.session_text(&mut cb, A, "from A"));
        assert_eq!(cb.text.as_deref(), Some("from A"));
        assert_eq!(
            offer_text(s.poll(&mut cb)),
            Some(("from A".into(), Some(A)))
        );
        assert!(s.poll(&mut cb).is_none());
    }

    #[test]
    fn a_copy_between_write_and_poll_is_a_local_change_for_all() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        s.session_text(&mut cb, A, "from A");
        cb.user_copies("mine");
        assert_eq!(offer_text(s.poll(&mut cb)), Some(("mine".into(), None)));
    }

    #[test]
    fn an_echo_of_our_offer_is_dropped() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        cb.user_copies("x");
        s.poll(&mut cb);
        assert!(!s.session_text(&mut cb, A, "x"));
        let seq = cb.seq;
        assert!(s.poll(&mut cb).is_none());
        assert_eq!(cb.seq, seq, "nothing was written");
    }

    #[test]
    fn two_sessions_do_not_ping_pong() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        let b = BlockId(2);
        s.session_text(&mut cb, A, "t");
        let o = s.poll(&mut cb).unwrap();
        assert_eq!(o.except, Some(A));
        // B echoes what it got from us.
        assert!(!s.session_text(&mut cb, b, "t"));
        assert!(s.poll(&mut cb).is_none());
    }

    #[test]
    fn empty_text_from_a_session_and_failed_writes_change_nothing() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        assert!(!s.session_text(&mut cb, A, ""));
        cb.fail_write = true;
        assert!(!s.session_text(&mut cb, A, "t"));
        assert!(s.poll(&mut cb).is_none());
    }

    #[test]
    fn a_busy_clipboard_is_retried_then_given_up() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        cb.user_copies("t");
        cb.busy = true;
        for _ in 0..BUSY_RETRIES {
            assert!(s.poll(&mut cb).is_none());
            assert!(s.wants_retry());
        }
        assert!(s.poll(&mut cb).is_none());
        assert!(!s.wants_retry(), "given up");
        cb.busy = false;
        cb.user_copies("u");
        assert_eq!(offer_text(s.poll(&mut cb)), Some(("u".into(), None)));
    }

    #[test]
    fn a_non_text_copy_withdraws_the_offer_once() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        cb.user_copies("t");
        s.poll(&mut cb);
        cb.seq += 1;
        cb.text = None;
        assert_eq!(offer_text(s.poll(&mut cb)), Some((String::new(), None)));
        cb.seq += 1;
        assert!(s.poll(&mut cb).is_none(), "nothing left to withdraw");
    }

    #[test]
    fn a_new_session_gets_the_current_text() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        assert_eq!(s.at_connect(&mut cb), None);
        cb.user_copies("t");
        assert_eq!(s.at_connect(&mut cb).as_deref(), Some("t"));
    }

    #[test]
    fn line_ends() {
        assert_eq!(for_server("a\nb\r\nc"), "a\r\nb\r\nc");
        if cfg!(windows) {
            assert_eq!(for_local("a\nb"), "a\r\nb");
        } else {
            assert_eq!(for_local("a\r\nb"), "a\nb");
        }
    }
}
