//! Text clipboard of RDP blocks, local side.
//!
//! `tangram-rdp` brings the channel ([`tangram_rdp::RdpSession::offer_clipboard_text`],
//! [`tangram_rdp::RdpSession::withdraw_clipboard_offer`], `RdpEvent::ClipboardText`); this module decides **what**
//! goes where, as long as a session is connected:
//!
//! - **Only the block with the keyboard focus** gets the local clipboard (security review SC-05): the RDP block
//!   that is focused in its tab, in the window that has the system's keyboard focus (also a detached block or a
//!   block shown full screen; the app decides which one that is). When a block gets the focus, the current text
//!   is offered to it; when it loses the focus, the offer is withdrawn (the server is told the clipboard is
//!   empty and its data requests are refused). A session without the focus gets neither an offer nor data. A
//!   session that just connected is no exception: it gets the text when (and only if) its block has the focus.
//! - **Windows -> session**: a change of the local clipboard is noticed by its **sequence number**
//!   (`GetClipboardSequenceNumber`, a counter the system bumps on every change; reading it costs nothing and
//!   never touches the contents). Only when it changed the text is read (once) and offered to the focused
//!   session. What wakes the program up is a clipboard format listener (a hidden message-only window on its own
//!   thread that only calls the waker), so nothing polls: without it a copy in another program would be seen
//!   only at the next frame, i.e. after the paste in the session.
//! - **Session -> Windows**: only the session whose block has the keyboard focus may set the local clipboard
//!   (a server in a background tab must not replace what the user just copied locally). A block that gets the
//!   focus is told so ([`ToSession::Focus`]): only from then on does `tangram-rdp` fetch what the server
//!   announces; a block that loses it stops fetching
//!   ([`ToSession::Withdraw`]). What a session without the focus copies is lost: it is neither fetched nor caught
//!   up on when its block gets the focus again, and text that still arrives from it (a request already under
//!   way) is dropped here. The text is put on the local clipboard; the sequence number right after writing is
//!   remembered together with the block it came from. When the change is noticed, it is offered to the focused
//!   session unless that is its origin (never back to its origin).
//! - Echo protection also by content: text equal to what was last offered or written is dropped (a server that
//!   echoes our offer back cannot make two sessions ping-pong).
//!
//! Contents are never logged or shown; the types here do not derive `Debug`. Under Unix there is no cheap
//! sequence number: only session -> local works continuously there; the text is read once when a block gets
//! the focus.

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

/// A local change to pass on.
struct Change {
    /// Empty: the clipboard holds no text any more.
    text: String,
    /// The session the text came from (does not get it back).
    except: Option<BlockId>,
}

/// What a session is sent.
#[derive(PartialEq, Eq)]
pub(crate) enum ToSession {
    /// The block got the focus: the session may take over what its server announces from now on (nothing it
    /// announced before). Always sent before an [`ToSession::Offer`] to the same block.
    Focus,
    /// Offer this text (CRLF not yet applied); empty: announce an empty clipboard (the local one holds no text).
    Offer(String),
    /// The block lost the focus: take the offer back (`tangram-rdp` sends nothing if the server copied
    /// something itself since) and stop taking over what the server announces.
    Withdraw,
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
    /// The session whose own copy the local text is (it holds it already; nothing to offer it).
    origin: Option<BlockId>,
    /// The session that had the focus at the last [`ClipSync::sync`] (and holds our offer, if any).
    focus: Option<BlockId>,
    busy: u8,
    retry: bool,
}

impl ClipSync {
    /// A session sent `text`: put it on the local clipboard. `false`: dropped (from a block without the focus,
    /// empty, same as before, failed).
    pub fn session_text(&mut self, cb: &mut impl LocalClip, from: BlockId, text: &str) -> bool {
        // Only the focused session may set the local clipboard; `tangram-rdp` fetches nothing for the
        // others, this catches what was under way when the focus moved.
        if self.focus != Some(from) || text.is_empty() {
            return false;
        }
        if self.current.as_deref() == Some(text) {
            // An echo: the session holds this text as its own copy now.
            self.origin = Some(from);
            return false;
        }
        if !cb.write(&for_local(text)) {
            return false;
        }
        self.current = Some(text.to_owned());
        self.origin = Some(from);
        self.written = Some(Written {
            seq: cb.sequence(),
            origin: from,
            text: text.to_owned(),
        });
        true
    }

    /// Looks at the local clipboard and at the focus; returns what to send to which session. `focus`: the
    /// connected RDP block (sharing the clipboard) that has the keyboard focus, if any. Cheap: only the sequence
    /// number is looked at unless it changed, the clipboard is read when the focus moves only without one.
    pub fn sync(
        &mut self,
        cb: &mut impl LocalClip,
        focus: Option<BlockId>,
    ) -> Vec<(BlockId, ToSession)> {
        let change = self.poll(cb);
        let mut out = Vec::new();
        if self.focus != focus {
            if let Some(old) = self.focus {
                out.push((old, ToSession::Withdraw));
            }
            self.focus = focus;
            let Some(new) = focus else {
                return out;
            };
            out.push((new, ToSession::Focus));
            if cb.sequence().is_none() {
                // No change counter (Unix): what is on the clipboard now is only known by reading it.
                self.read_now(cb);
            }
            // The current text includes the change, if any. Nothing to offer: the block keeps what it has
            // (its own copy, or nothing since our offer was withdrawn).
            if self.origin != Some(new)
                && let Some(t) = &self.current
            {
                out.push((new, ToSession::Offer(t.clone())));
            }
        } else if let (Some(c), Some(f)) = (change, focus)
            && c.except != Some(f)
        {
            out.push((f, ToSession::Offer(c.text)));
        }
        out
    }

    /// The session of block `id` ended (it may connect again with an empty clipboard).
    pub fn ended(&mut self, id: BlockId) {
        if self.origin == Some(id) {
            self.origin = None;
        }
        if self.focus == Some(id) {
            self.focus = None;
        }
    }

    /// No session shares the clipboard any more.
    pub fn ended_all(&mut self) {
        self.origin = None;
        self.focus = None;
    }

    fn read_now(&mut self, cb: &mut impl LocalClip) {
        match cb.read() {
            Read::Text(t) => {
                if self.current.as_deref() != Some(t.as_str()) {
                    self.origin = None;
                    self.current = Some(t);
                }
            }
            Read::NoText => {
                self.origin = None;
                self.current = None;
            }
            Read::Busy => {}
        }
    }

    /// Looks at the local clipboard (cheap: only the sequence number unless it changed). Returns the change.
    fn poll(&mut self, cb: &mut impl LocalClip) -> Option<Change> {
        self.retry = false;
        let seq = cb.sequence()?;
        if self.seen == Some(seq) {
            return None;
        }
        if let Some(w) = self.written.take()
            && w.seq == Some(seq)
        {
            self.seen = Some(seq);
            return Some(Change {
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
                self.origin = None;
                Some(Change {
                    text: t,
                    except: None,
                })
            }
            Read::NoText => {
                self.busy = 0;
                self.seen = Some(seq);
                self.origin = None;
                self.current.take()?;
                Some(Change {
                    text: String::new(),
                    except: None,
                })
            }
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
        /// Like Unix: no change counter.
        no_seq: bool,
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
            (!self.no_seq).then_some(self.seq)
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
    const B: BlockId = BlockId(2);

    fn change(o: Option<Change>) -> Option<(String, Option<BlockId>)> {
        o.map(|o| (o.text, o.except))
    }

    /// Readable form of what was sent (`ToSession` has no `Debug`: contents are never printed by the app).
    fn sent(v: Vec<(BlockId, ToSession)>) -> Vec<(u64, String)> {
        v.into_iter()
            .map(|(id, s)| match s {
                ToSession::Focus => focus(id),
                ToSession::Offer(t) => offer(id, &t),
                ToSession::Withdraw => withdraw(id),
            })
            .collect()
    }

    fn offer(id: BlockId, t: &str) -> (u64, String) {
        (id.0, format!("offer {t:?}"))
    }

    fn focus(id: BlockId) -> (u64, String) {
        (id.0, "focus".into())
    }

    fn withdraw(id: BlockId) -> (u64, String) {
        (id.0, "withdraw".into())
    }

    // ----- focus (SC-05) -----

    #[test]
    fn a_local_copy_goes_only_to_the_focused_session() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        assert_eq!(
            sent(s.sync(&mut cb, Some(A))),
            vec![focus(A)],
            "nothing to offer yet"
        );
        cb.user_copies("secret");
        assert_eq!(
            sent(s.sync(&mut cb, Some(A))),
            vec![offer(A, "secret")],
            "B (connected, without focus) gets nothing"
        );
        assert!(s.sync(&mut cb, Some(A)).is_empty(), "offered once");
    }

    #[test]
    fn without_a_focused_session_nobody_gets_the_copy() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        cb.user_copies("secret");
        assert!(s.sync(&mut cb, None).is_empty());
        cb.user_copies("other");
        assert!(s.sync(&mut cb, None).is_empty());
    }

    #[test]
    fn a_focus_change_withdraws_and_offers_the_current_text() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        cb.user_copies("one");
        assert_eq!(
            sent(s.sync(&mut cb, Some(A))),
            vec![focus(A), offer(A, "one")]
        );
        // Copied while a local terminal has the focus: nobody gets it.
        assert_eq!(sent(s.sync(&mut cb, None)), vec![withdraw(A)]);
        cb.user_copies("two");
        assert!(s.sync(&mut cb, None).is_empty());
        // B gets the focus: the current text, not the stale one.
        assert_eq!(
            sent(s.sync(&mut cb, Some(B))),
            vec![focus(B), offer(B, "two")]
        );
        // Straight from B to A.
        assert_eq!(
            sent(s.sync(&mut cb, Some(A))),
            vec![withdraw(B), focus(A), offer(A, "two")]
        );
    }

    #[test]
    fn a_change_and_a_focus_change_in_one_frame_offer_once() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        cb.user_copies("x");
        assert_eq!(
            sent(s.sync(&mut cb, Some(A))),
            vec![focus(A), offer(A, "x")]
        );
    }

    #[test]
    fn a_session_text_goes_local_and_to_the_next_focused_session_not_back() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        s.sync(&mut cb, Some(A));
        assert!(s.session_text(&mut cb, A, "from A"));
        assert_eq!(cb.text.as_deref(), Some("from A"));
        assert!(s.sync(&mut cb, Some(A)).is_empty(), "not back to A");
        assert_eq!(
            sent(s.sync(&mut cb, Some(B))),
            vec![withdraw(A), focus(B), offer(B, "from A")]
        );
        // A gets the focus again: it holds this text itself, nothing is offered back.
        assert_eq!(sent(s.sync(&mut cb, Some(A))), vec![withdraw(B), focus(A)]);
    }

    // ----- session -> local only from the focused block -----

    #[test]
    fn a_session_without_focus_cannot_change_the_local_clipboard() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        cb.user_copies("local");
        s.sync(&mut cb, Some(B));
        let seq = cb.seq;
        assert!(!s.session_text(&mut cb, A, "from A"));
        assert_eq!(cb.text.as_deref(), Some("local"));
        assert_eq!(cb.seq, seq, "nothing was written");
        assert!(s.sync(&mut cb, Some(B)).is_empty(), "nothing to pass on");
    }

    #[test]
    fn without_a_focused_block_no_session_changes_the_local_clipboard() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        cb.user_copies("local");
        s.sync(&mut cb, Some(A));
        // Another program (or a local terminal) gets the focus.
        s.sync(&mut cb, None);
        assert!(!s.session_text(&mut cb, A, "late"));
        assert!(!s.session_text(&mut cb, B, "other"));
        assert_eq!(cb.text.as_deref(), Some("local"));
    }

    #[test]
    fn a_copy_without_focus_is_not_caught_up_on_with_the_focus() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        cb.user_copies("local");
        s.sync(&mut cb, Some(B));
        assert!(!s.session_text(&mut cb, A, "lost"));
        // A gets the focus: it is told so (only what its server announces from now on counts) and gets the
        // local text; its earlier copy stays lost.
        assert_eq!(
            sent(s.sync(&mut cb, Some(A))),
            vec![withdraw(B), focus(A), offer(A, "local")]
        );
        assert_eq!(cb.text.as_deref(), Some("local"));
        // What it copies now counts.
        assert!(s.session_text(&mut cb, A, "now"));
        assert_eq!(cb.text.as_deref(), Some("now"));
    }

    #[test]
    fn an_unfocused_echo_does_not_make_the_text_its_own() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        cb.user_copies("x");
        s.sync(&mut cb, Some(B));
        // A (without focus) announces the same text: ignored, so A is still offered it when it gets the focus.
        assert!(!s.session_text(&mut cb, A, "x"));
        assert_eq!(
            sent(s.sync(&mut cb, Some(A))),
            vec![withdraw(B), focus(A), offer(A, "x")]
        );
    }

    #[test]
    fn the_focused_session_copying_gets_nothing_back() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        s.sync(&mut cb, Some(A));
        assert!(s.session_text(&mut cb, A, "mine"));
        assert!(s.sync(&mut cb, Some(A)).is_empty());
        // Back after a local terminal: still its own copy, nothing to offer.
        s.sync(&mut cb, None);
        assert_eq!(sent(s.sync(&mut cb, Some(A))), vec![focus(A)]);
    }

    #[test]
    fn an_echo_makes_the_text_the_sessions_own() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        cb.user_copies("x");
        s.sync(&mut cb, Some(A));
        // A copies the same text again: dropped as an echo, but A holds it itself now.
        assert!(!s.session_text(&mut cb, A, "x"));
        s.sync(&mut cb, None);
        assert_eq!(sent(s.sync(&mut cb, Some(A))), vec![focus(A)]);
    }

    #[test]
    fn a_non_text_copy_is_announced_to_the_focused_session_only() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        cb.user_copies("t");
        s.sync(&mut cb, Some(A));
        cb.seq += 1;
        cb.text = None;
        assert_eq!(sent(s.sync(&mut cb, Some(A))), vec![offer(A, "")]);
        // Another block gets the focus: there is no text to offer.
        assert_eq!(sent(s.sync(&mut cb, Some(B))), vec![withdraw(A), focus(B)]);
    }

    #[test]
    fn a_new_session_gets_the_text_only_with_the_focus() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        cb.user_copies("t");
        s.sync(&mut cb, None);
        // B connected, its block has no focus: nothing (the app passes only focused, connected blocks).
        assert!(s.sync(&mut cb, None).is_empty());
        // Its block gets the focus.
        assert_eq!(
            sent(s.sync(&mut cb, Some(B))),
            vec![focus(B), offer(B, "t")]
        );
    }

    #[test]
    fn a_reconnected_session_gets_its_old_copy_again() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        s.sync(&mut cb, Some(A));
        s.session_text(&mut cb, A, "mine");
        s.sync(&mut cb, Some(A));
        // The session ends and connects again in the same (focused) block.
        s.ended(A);
        assert_eq!(
            sent(s.sync(&mut cb, Some(A))),
            vec![focus(A), offer(A, "mine")]
        );
    }

    #[test]
    fn without_a_sequence_number_the_clipboard_is_read_on_focus() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        cb.no_seq = true;
        cb.user_copies("t");
        assert!(s.sync(&mut cb, None).is_empty());
        assert_eq!(
            sent(s.sync(&mut cb, Some(A))),
            vec![focus(A), offer(A, "t")]
        );
        cb.user_copies("u");
        assert!(
            s.sync(&mut cb, Some(A)).is_empty(),
            "no counter: changes are not noticed"
        );
        s.sync(&mut cb, None);
        assert_eq!(
            sent(s.sync(&mut cb, Some(A))),
            vec![focus(A), offer(A, "u")]
        );
    }

    // ----- change detection -----

    #[test]
    fn a_local_copy_is_noticed_once() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        cb.user_copies("hello");
        assert_eq!(change(s.poll(&mut cb)), Some(("hello".into(), None)));
        assert!(
            s.poll(&mut cb).is_none(),
            "the same sequence number is not read again"
        );
    }

    #[test]
    fn a_text_from_a_session_names_its_origin() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        s.focus = Some(A);
        assert!(s.session_text(&mut cb, A, "from A"));
        assert_eq!(cb.text.as_deref(), Some("from A"));
        assert_eq!(change(s.poll(&mut cb)), Some(("from A".into(), Some(A))));
        assert!(s.poll(&mut cb).is_none());
    }

    #[test]
    fn a_copy_between_write_and_poll_is_a_local_change_for_all() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        s.focus = Some(A);
        s.session_text(&mut cb, A, "from A");
        cb.user_copies("mine");
        assert_eq!(change(s.poll(&mut cb)), Some(("mine".into(), None)));
    }

    #[test]
    fn an_echo_of_our_offer_is_dropped() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        cb.user_copies("x");
        s.poll(&mut cb);
        s.focus = Some(A);
        assert!(!s.session_text(&mut cb, A, "x"));
        let seq = cb.seq;
        assert!(s.poll(&mut cb).is_none());
        assert_eq!(cb.seq, seq, "nothing was written");
    }

    #[test]
    fn two_sessions_do_not_ping_pong() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        s.focus = Some(A);
        s.session_text(&mut cb, A, "t");
        let o = s.poll(&mut cb).unwrap();
        assert_eq!(o.except, Some(A));
        // B (focused now) echoes what it got from us.
        s.focus = Some(B);
        assert!(!s.session_text(&mut cb, B, "t"));
        assert!(s.poll(&mut cb).is_none());
    }

    #[test]
    fn empty_text_from_a_session_and_failed_writes_change_nothing() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        s.focus = Some(A);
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
        assert_eq!(change(s.poll(&mut cb)), Some(("u".into(), None)));
    }

    #[test]
    fn a_non_text_copy_is_a_change_once() {
        let (mut s, mut cb) = (ClipSync::default(), Fake::default());
        cb.user_copies("t");
        s.poll(&mut cb);
        cb.seq += 1;
        cb.text = None;
        assert_eq!(change(s.poll(&mut cb)), Some((String::new(), None)));
        cb.seq += 1;
        assert!(s.poll(&mut cb).is_none(), "nothing left to withdraw");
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
