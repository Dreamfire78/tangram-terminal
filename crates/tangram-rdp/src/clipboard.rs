//! Text clipboard (MS-RDPECLIP) as a static virtual channel (`cliprdr`), text only.
//!
//! IronRDP calls the [`CliprdrBackend`] from inside `ActiveStage::process`, where the channel cannot be
//! used again. The backend therefore only records what happened in [`ClipboardState`]; the session task
//! calls [`ClipboardState::pump`] after every processed PDU and after every command, which performs the
//! channel calls (announce, paste request, data response) and hands out the resulting frames and events.
//!
//! * Server to client: when the server announces text, the text is requested at once (`CF_UNICODETEXT`;
//!   `CF_TEXT` only if the server offers no Unicode text) and reported as [`RdpEvent::ClipboardText`]. Other
//!   formats (files, images, HTML) are never requested. Text above [`MAX_TEXT_BYTES`] is dropped
//!   ([`RdpEvent::ClipboardTooLarge`]). All of this only while the session has the clipboard focus
//!   ([`RdpSession::set_clipboard_focus`](crate::RdpSession::set_clipboard_focus)): without it an announcement is
//!   ignored (nothing is requested, and it is not fetched later when the focus comes back), a request not yet
//!   sent is dropped and data that still arrives is discarded.
//! * Client to server: [`RdpSession::offer_clipboard_text`](crate::RdpSession::offer_clipboard_text) keeps the
//!   text, announces `CF_UNICODETEXT` and answers the server's data requests from it.
//!   [`RdpSession::withdraw_clipboard_offer`](crate::RdpSession::withdraw_clipboard_offer) takes the offer back
//!   (an empty format list) while the server still holds it; data requests are refused from then on. Once the
//!   server announces a clipboard of its own, our offer is void: it is dropped (never answered again) and a
//!   later withdrawal sends nothing, so it cannot clear what the user copied in the session.
//!
//! Clipboard contents never appear in logs, `Debug` output or error texts (only lengths).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use ironrdp_cliprdr::backend::CliprdrBackend;
use ironrdp_cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest,
    FileContentsResponse, FormatDataRequest, FormatDataResponse, LockDataId,
};
use ironrdp_cliprdr::{Client, CliprdrClient, CliprdrSvcMessages};
use ironrdp_session::ActiveStage;

use crate::{RdpEvent, RdpWarning};

/// Largest text that is taken over from the server or offered to it (UTF-8 bytes).
pub(crate) const MAX_TEXT_BYTES: usize = 16 * 1024 * 1024;

/// Text of the clipboard. `Debug` shows only the length (clipboard contents are never logged).
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ClipboardText(String);

impl ClipboardText {
    /// The text `text`.
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// The text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The text, consumed.
    pub fn into_string(self) -> String {
        self.0
    }

    /// Whether the text is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for ClipboardText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ClipboardText(<{} bytes>)", self.0.len())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    /// Channel initialisation: send capabilities and the first format list.
    InitialCopy,
    /// The server wants our data in this format.
    FormatData(ClipboardFormatId),
    /// The server asks for file contents we never offered.
    FileError(u32),
}

struct Inner {
    max_bytes: usize,
    /// Shared so that the per-PDU `pump` never copies a large text.
    offered: Option<Arc<str>>,
    /// The offer changed and the server does not know yet.
    offer_dirty: bool,
    actions: VecDeque<Action>,
    /// Formats we asked the server for, oldest first (a response names no format).
    requested: VecDeque<ClipboardFormatId>,
    /// Format to ask for as soon as the channel is ready.
    want_paste: Option<ClipboardFormatId>,
    events: Vec<RdpEvent>,
}

/// Shared between the channel's backend (inside IronRDP) and the session task.
pub(crate) struct ClipboardState {
    inner: Mutex<Inner>,
    /// Set by the handle: only with it is the server's clipboard taken over (see the module documentation).
    focus: Arc<AtomicBool>,
}

/// What [`ClipboardState::pump`] produced.
#[derive(Debug, Default)]
pub(crate) struct Pumped {
    pub frames: Vec<Vec<u8>>,
    pub events: Vec<RdpEvent>,
}

impl ClipboardState {
    pub(crate) fn new(focus: Arc<AtomicBool>) -> Self {
        Self::with_limit(MAX_TEXT_BYTES, focus)
    }

    fn with_limit(max_bytes: usize, focus: Arc<AtomicBool>) -> Self {
        Self {
            focus,
            inner: Mutex::new(Inner {
                max_bytes,
                offered: None,
                offer_dirty: false,
                actions: VecDeque::new(),
                requested: VecDeque::new(),
                want_paste: None,
                events: Vec::new(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        tangram_base::lock(&self.inner)
    }

    /// Whether the server's clipboard may be taken over now.
    fn focused(&self) -> bool {
        self.focus.load(Ordering::SeqCst)
    }

    /// Sets (or, with `None`/empty, clears) the text offered to the server. Returns `false` if it is too
    /// large (the offer is cleared then).
    pub(crate) fn set_offer(&self, text: Option<String>) -> bool {
        let mut g = self.lock();
        let text = text.filter(|t| !t.is_empty());
        let too_large = text.as_ref().is_some_and(|t| t.len() > g.max_bytes);
        g.offered = if too_large { None } else { text.map(Arc::from) };
        g.offer_dirty = true;
        !too_large
    }

    /// Takes the offer back: clears it and announces an empty format list, but only if the server still holds
    /// our offer (nothing was offered, or the server copied something itself since: nothing is sent).
    pub(crate) fn withdraw(&self) {
        let mut g = self.lock();
        if g.offered.is_some() {
            g.offered = None;
            g.offer_dirty = true;
        }
    }

    /// Performs the channel calls the backend asked for and returns frames for the server and events.
    pub(crate) fn pump(&self, stage: &mut ActiveStage) -> Pumped {
        let mut out = Pumped::default();
        let Some(ready) = stage
            .get_svc_processor::<CliprdrClient>()
            .map(CliprdrClient::is_ready)
        else {
            return out;
        };
        let (actions, offer_dirty, want_paste, offered) = {
            let mut g = self.lock();
            let actions: Vec<Action> = g.actions.drain(..).collect();
            let initial = actions.contains(&Action::InitialCopy);
            // The initial format list carries the current offer; later changes wait for `ready`.
            let dirty = g.offer_dirty && (ready || initial);
            if dirty {
                g.offer_dirty = false;
            }
            if !self.focused() {
                // Announced while focused, but the focus moved before the request went out: never fetched.
                g.want_paste = None;
            }
            let want = if ready { g.want_paste.take() } else { None };
            (actions, dirty, want, g.offered.clone())
        };
        let formats = formats_for(offered.is_some());
        let mut announced = false;
        for action in actions {
            match action {
                Action::InitialCopy => {
                    announced = true;
                    send(stage, &mut out, |c| c.initiate_copy(&formats));
                }
                Action::FormatData(id) => {
                    let response = match offered.as_deref() {
                        Some(text) if id == ClipboardFormatId::CF_UNICODETEXT => {
                            FormatDataResponse::new_unicode_string(text)
                        }
                        _ => FormatDataResponse::new_error(),
                    };
                    send(stage, &mut out, |c| c.submit_format_data(response));
                }
                Action::FileError(stream_id) => {
                    send(stage, &mut out, |c| {
                        c.submit_file_contents(FileContentsResponse::new_error(stream_id))
                    });
                }
            }
        }
        if offer_dirty && !announced {
            send(stage, &mut out, |c| c.initiate_copy(&formats));
        }
        if let Some(id) = want_paste {
            // Registered before the call: IronRDP may fail the paste locally, which pops it again.
            self.lock().requested.push_back(id);
            if !send(stage, &mut out, |c| c.initiate_paste(id)) {
                let mut g = self.lock();
                if let Some(pos) = g.requested.iter().rposition(|f| *f == id) {
                    g.requested.remove(pos);
                }
            }
        }
        out.events.append(&mut self.lock().events);
        out
    }
}

fn formats_for(has_text: bool) -> Vec<ClipboardFormat> {
    if has_text {
        vec![ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)]
    } else {
        Vec::new()
    }
}

/// Runs one channel call and encodes its messages; `false` if it failed (a warning event is queued).
fn send(
    stage: &mut ActiveStage,
    out: &mut Pumped,
    call: impl FnOnce(&mut CliprdrClient) -> ironrdp_pdu::PduResult<CliprdrSvcMessages<Client>>,
) -> bool {
    let Some(channel) = stage.get_svc_processor_mut::<CliprdrClient>() else {
        return false;
    };
    let result = call(channel)
        .map_err(|e| crate::error::error_chain(&e))
        .and_then(|msgs| {
            stage
                .process_svc_processor_messages(msgs)
                .map_err(|e| crate::error::error_chain(&e))
        });
    match result {
        Ok(frame) => {
            out.frames.push(frame);
            true
        }
        Err(e) => {
            out.events
                .push(RdpEvent::Warning(RdpWarning::ClipboardExchangeFailed(e)));
            false
        }
    }
}

/// Picks the format to fetch: Unicode text, else ANSI text; everything else is ignored.
fn choose_format(formats: &[ClipboardFormat]) -> Option<ClipboardFormatId> {
    let has = |id: ClipboardFormatId| formats.iter().any(|f| f.id() == id);
    if has(ClipboardFormatId::CF_UNICODETEXT) {
        Some(ClipboardFormatId::CF_UNICODETEXT)
    } else if has(ClipboardFormatId::CF_TEXT) {
        Some(ClipboardFormatId::CF_TEXT)
    } else {
        None
    }
}

/// The channel's backend; all state lives in the shared [`ClipboardState`].
pub(crate) struct Backend {
    state: Arc<ClipboardState>,
}

impl Backend {
    pub(crate) fn new(state: Arc<ClipboardState>) -> Self {
        Self { state }
    }
}

ironrdp_core::impl_as_any!(Backend);

impl std::fmt::Debug for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipboardBackend").finish_non_exhaustive()
    }
}

impl CliprdrBackend for Backend {
    fn temporary_directory(&self) -> &str {
        "" // files are not supported
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::empty()
    }

    fn on_ready(&mut self) {}

    fn on_request_format_list(&mut self) {
        self.state.lock().actions.push_back(Action::InitialCopy);
    }

    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}

    fn on_remote_copy(&mut self, available_formats: &[ClipboardFormat]) {
        // Each format list replaces the previous one; only the newest is fetched. The server owns its clipboard
        // now: our offer is void (no data request is answered from it, a withdrawal sends nothing), and an
        // offer not yet announced would only clear what the user just copied there. Without the focus the
        // announcement is ignored for good (no request now, none when the focus comes back).
        let focused = self.state.focused();
        let mut g = self.state.lock();
        g.want_paste = if focused {
            choose_format(available_formats)
        } else {
            None
        };
        g.offered = None;
        g.offer_dirty = false;
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        self.state
            .lock()
            .actions
            .push_back(Action::FormatData(request.format));
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        let mut g = self.state.lock();
        let Some(format) = g.requested.pop_front() else {
            return;
        };
        // The focus moved while the request was under way: the data is discarded.
        if response.is_error() || !self.state.focused() {
            return;
        }
        let data = response.data();
        // UTF-16 needs at most as many code units as the UTF-8 text has bytes (2 bytes each); refuse clearly
        // oversized payloads before decoding.
        if data.len() > g.max_bytes.saturating_mul(2).saturating_add(4) {
            let bytes = data.len();
            g.events.push(RdpEvent::ClipboardTooLarge { bytes });
            return;
        }
        let decoded = if format == ClipboardFormatId::CF_UNICODETEXT {
            response.to_unicode_string()
        } else {
            response.to_string()
        };
        match decoded {
            Ok(text) if text.len() > g.max_bytes => {
                let bytes = data.len();
                g.events.push(RdpEvent::ClipboardTooLarge { bytes });
            }
            Ok(text) => g.events.push(RdpEvent::ClipboardText(ClipboardText(text))),
            Err(_) => g
                .events
                .push(RdpEvent::Warning(RdpWarning::ClipboardUnreadable)),
        }
    }

    fn on_file_contents_request(&mut self, request: FileContentsRequest) {
        self.state
            .lock()
            .actions
            .push_back(Action::FileError(request.stream_id));
    }

    fn on_file_contents_response(&mut self, _: FileContentsResponse<'_>) {}

    fn on_lock(&mut self, _: LockDataId) {}

    fn on_unlock(&mut self, _: LockDataId) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(id: ClipboardFormatId) -> ClipboardFormat {
        ClipboardFormat::new(id)
    }

    /// A backend whose session has the clipboard focus.
    fn backend(limit: usize) -> (Backend, Arc<ClipboardState>) {
        let state = Arc::new(ClipboardState::with_limit(
            limit,
            Arc::new(AtomicBool::new(true)),
        ));
        (Backend::new(state.clone()), state)
    }

    #[test]
    fn without_the_focus_the_server_clipboard_is_neither_fetched_nor_caught_up_on() {
        let (mut b, state) = backend(1024);
        state.focus.store(false, Ordering::SeqCst);
        b.on_remote_copy(&[fmt(ClipboardFormatId::CF_UNICODETEXT)]);
        assert_eq!(state.lock().want_paste, None, "nothing is requested");
        // The focus comes back: the earlier announcement is not fetched.
        state.focus.store(true, Ordering::SeqCst);
        assert_eq!(state.lock().want_paste, None);
        // Only what the server announces from now on.
        b.on_remote_copy(&[fmt(ClipboardFormatId::CF_UNICODETEXT)]);
        assert_eq!(
            state.lock().want_paste,
            Some(ClipboardFormatId::CF_UNICODETEXT)
        );
    }

    #[test]
    fn data_arriving_after_the_focus_moved_is_discarded() {
        let (mut b, state) = backend(1024);
        state.focus.store(false, Ordering::SeqCst);
        respond(
            &mut b,
            &state,
            ClipboardFormatId::CF_UNICODETEXT,
            utf16z("secret"),
        );
        let g = state.lock();
        assert!(g.events.is_empty(), "no event, no text");
        assert!(g.requested.is_empty(), "the request is settled");
    }

    #[test]
    fn format_negotiation_prefers_unicode_and_ignores_the_rest() {
        let uni = fmt(ClipboardFormatId::CF_UNICODETEXT);
        let ansi = fmt(ClipboardFormatId::CF_TEXT);
        let oem = fmt(ClipboardFormatId::CF_OEMTEXT);
        let files = fmt(ClipboardFormatId::CF_HDROP);
        let bmp = fmt(ClipboardFormatId::CF_DIB);
        assert_eq!(
            choose_format(&[ansi.clone(), uni]),
            Some(ClipboardFormatId::CF_UNICODETEXT)
        );
        assert_eq!(
            choose_format(&[oem.clone(), ansi]),
            Some(ClipboardFormatId::CF_TEXT)
        );
        assert_eq!(choose_format(&[oem, files, bmp]), None);
        assert_eq!(choose_format(&[]), None);
        assert_eq!(
            formats_for(true)
                .iter()
                .map(ClipboardFormat::id)
                .collect::<Vec<_>>(),
            [ClipboardFormatId::CF_UNICODETEXT]
        );
        assert!(formats_for(false).is_empty());
    }

    #[test]
    fn remote_copy_requests_only_text_and_the_newest_list_wins() {
        let (mut b, state) = backend(1024);
        b.on_remote_copy(&[fmt(ClipboardFormatId::CF_TEXT)]);
        b.on_remote_copy(&[fmt(ClipboardFormatId::CF_HDROP)]);
        assert_eq!(state.lock().want_paste, None);
        b.on_remote_copy(&[fmt(ClipboardFormatId::CF_UNICODETEXT)]);
        assert_eq!(
            state.lock().want_paste,
            Some(ClipboardFormatId::CF_UNICODETEXT)
        );
    }

    fn respond(b: &mut Backend, state: &ClipboardState, id: ClipboardFormatId, data: Vec<u8>) {
        state.lock().requested.push_back(id);
        b.on_format_data_response(FormatDataResponse::new_data(data));
    }

    fn utf16z(s: &str) -> Vec<u8> {
        let mut v: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
        v.extend([0, 0]);
        v
    }

    #[test]
    fn received_text_becomes_an_event_with_line_endings_unchanged() {
        let (mut b, state) = backend(1024);
        respond(
            &mut b,
            &state,
            ClipboardFormatId::CF_UNICODETEXT,
            utf16z("Grüße\r\nzwei 😀"),
        );
        respond(
            &mut b,
            &state,
            ClipboardFormatId::CF_TEXT,
            b"plain\r\n\0".to_vec(),
        );
        let events = std::mem::take(&mut state.lock().events);
        assert_eq!(
            events,
            [
                RdpEvent::ClipboardText(ClipboardText::new("Grüße\r\nzwei 😀")),
                RdpEvent::ClipboardText(ClipboardText::new("plain\r\n")),
            ]
        );
    }

    #[test]
    fn oversized_text_is_dropped_without_content() {
        let (mut b, state) = backend(10);
        respond(
            &mut b,
            &state,
            ClipboardFormatId::CF_UNICODETEXT,
            utf16z("0123456789A"),
        );
        respond(
            &mut b,
            &state,
            ClipboardFormatId::CF_UNICODETEXT,
            utf16z("0123456789"),
        );
        let events = std::mem::take(&mut state.lock().events);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0], RdpEvent::ClipboardTooLarge { bytes: 24 });
        assert!(matches!(&events[1], RdpEvent::ClipboardText(t) if t.as_str() == "0123456789"));
        // A payload far beyond the limit is refused before decoding.
        respond(
            &mut b,
            &state,
            ClipboardFormatId::CF_UNICODETEXT,
            vec![b'a'; 100],
        );
        let events = std::mem::take(&mut state.lock().events);
        assert_eq!(events, [RdpEvent::ClipboardTooLarge { bytes: 100 }]);
    }

    #[test]
    fn error_and_unsolicited_responses_are_ignored() {
        let (mut b, state) = backend(1024);
        b.on_format_data_response(FormatDataResponse::new_data(utf16z("x"))); // nothing requested
        state
            .lock()
            .requested
            .push_back(ClipboardFormatId::CF_UNICODETEXT);
        b.on_format_data_response(FormatDataResponse::new_error());
        assert!(state.lock().events.is_empty());
        assert!(state.lock().requested.is_empty());
    }

    #[test]
    fn offer_set_clear_and_limit() {
        let (_b, state) = backend(4);
        assert!(state.set_offer(Some("abcd".into())));
        assert_eq!(state.lock().offered.as_deref(), Some("abcd"));
        assert!(state.lock().offer_dirty);
        assert!(!state.set_offer(Some("abcde".into())));
        assert_eq!(state.lock().offered, None);
        assert!(state.set_offer(Some("ab".into())));
        assert!(state.set_offer(Some(String::new())));
        assert_eq!(state.lock().offered, None);
        assert!(state.set_offer(None));
    }

    #[test]
    fn withdraw_only_while_the_server_holds_our_offer() {
        let (mut b, state) = backend(16);
        // Nothing offered: nothing to withdraw, nothing is sent.
        state.withdraw();
        assert!(!state.lock().offer_dirty);
        // Offered: the withdrawal clears it and announces an empty list.
        state.set_offer(Some("secret".into()));
        state.lock().offer_dirty = false;
        state.withdraw();
        assert_eq!(state.lock().offered, None);
        assert!(state.lock().offer_dirty);
        // The server copied something itself: our offer is void, a withdrawal leaves its clipboard alone.
        state.set_offer(Some("secret".into()));
        b.on_remote_copy(&[fmt(ClipboardFormatId::CF_DIB)]);
        assert_eq!(state.lock().offered, None);
        assert!(!state.lock().offer_dirty, "a pending offer is dropped");
        state.withdraw();
        assert!(!state.lock().offer_dirty);
    }

    #[test]
    fn server_requests_and_initialisation_are_queued() {
        let (mut b, state) = backend(16);
        b.on_request_format_list();
        b.on_format_data_request(FormatDataRequest {
            format: ClipboardFormatId::CF_UNICODETEXT,
        });
        let actions: Vec<_> = state.lock().actions.drain(..).collect();
        assert_eq!(
            actions,
            [
                Action::InitialCopy,
                Action::FormatData(ClipboardFormatId::CF_UNICODETEXT)
            ]
        );
    }

    #[test]
    fn debug_output_has_no_content() {
        let text = ClipboardText::new("geheimes Passwort");
        assert!(!format!("{text:?}").contains("geheim"));
        let event = RdpEvent::ClipboardText(text);
        assert!(!format!("{event:?}").contains("geheim"));
        let (b, state) = backend(100);
        state.set_offer(Some("geheimer Text".into()));
        assert!(!format!("{b:?}").contains("geheim"));
    }
}
