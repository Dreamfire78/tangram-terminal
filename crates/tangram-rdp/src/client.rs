//! The app-facing API: [`RdpClient`] owns the runtime, [`RdpSession`] is the handle of one session.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc;

use crate::cert::Fingerprint;
use crate::clipboard::ClipboardText;
use crate::error::DisconnectReason;
use crate::frame::FrameSink;
use crate::input::{self, InputEvent};
use crate::legacy::LegacyPrompt;
use crate::options::{ConnectOptions, DesktopSize};
use crate::session::{Command, Shared};

/// Wakes the UI (e.g. `ctx.request_repaint()`). Called from runtime threads.
pub use tangram_base::Waker;

/// Shown to the user when the server certificate is not (or no longer) pinned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificatePrompt {
    /// Host name or IP address as the user entered it.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// SHA-256 of the certificate the server shows now.
    pub fingerprint: Fingerprint,
    /// The pinned fingerprint if the certificate **changed** (show both; only an explicit "trust the new
    /// certificate" continues, `docs/requirements.md` §7).
    pub previous: Option<Fingerprint>,
}

/// The user's answer to a [`CertificatePrompt`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustDecision {
    /// Continue, do not store.
    Once,
    /// Continue and pin the certificate (replaces a previous pin).
    Always,
    /// Abort before any credential leaves the client.
    Reject,
}

/// What the connection setup learned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedInfo {
    /// SHA-256 of the certificate the server showed.
    pub fingerprint: Fingerprint,
    /// Selected security protocol as IronRDP names it (e.g. `SSL`, `HYBRID`, `HYBRID_EX`).
    pub protocol: String,
    /// Desktop size the server granted.
    pub width: u16,
    /// Desktop height in pixels.
    pub height: u16,
    /// Setup time without the time the user needed for the certificate decision.
    pub setup_time: Duration,
}

/// State of a session. Transitions: `Connecting` → (`AwaitingTrust` →) `LoggingIn` → `Connected` →
/// `Disconnected`; every state can go to `Disconnected`. There is no automatic reconnect: after
/// `Disconnected` the app opens a new session when the user asks for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionState {
    /// TCP, negotiation, TLS.
    Connecting,
    /// Waiting for [`RdpSession::answer_certificate`] (no time limit).
    AwaitingTrust(CertificatePrompt),
    /// Certificate accepted; CredSSP and the RDP connection sequence run.
    LoggingIn,
    /// The session is active; images arrive at the [`FrameSink`].
    Connected(ConnectedInfo),
    /// Ended or failed; final.
    Disconnected(DisconnectReason),
}

/// English status text for logs; the app shows localized texts derived from the state.
impl std::fmt::Display for SessionState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connecting => f.write_str("Connecting ..."),
            Self::AwaitingTrust(p) if p.previous.is_some() => {
                f.write_str("Server certificate changed - confirmation needed")
            }
            Self::AwaitingTrust(_) => {
                f.write_str("Unknown server certificate - confirmation needed")
            }
            Self::LoggingIn => f.write_str("Signing in ..."),
            Self::Connected(_) => f.write_str("Connected"),
            Self::Disconnected(r) => write!(f, "{r}"),
        }
    }
}

impl SessionState {
    /// Whether the session has ended; it cannot be used again.
    pub fn is_finished(&self) -> bool {
        matches!(self, Self::Disconnected(_))
    }
}

/// Whether the server can change the desktop size during the session (Display Control, MS-RDPEDISP).
///
/// The app should scale the image whenever this is not [`ResizeSupport::Available`]: a server that never
/// opens the Display Control channel stays [`ResizeSupport::Pending`] for the whole session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeSupport {
    /// The channel is not (yet) open; the last request is kept and sent once it is ready. May last forever.
    Pending,
    /// [`RdpSession::resize`] changes the server's desktop.
    Available,
    /// The server has no dynamic virtual channels at all: the app scales the image (or reconnects with a
    /// new size).
    Unsupported,
}

/// A problem that does not end the session ([`RdpEvent::Warning`]). `Display` is English (logs); the app maps
/// the kind to a localized text. The `String`s are system or library messages (English, shown as they are).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RdpWarning {
    /// The clipboard exchange with the server failed.
    ClipboardExchangeFailed(String),
    /// The text the server put on its clipboard could not be decoded.
    ClipboardUnreadable,
    /// The local clipboard text is too large to be offered to the server (over 16 MiB).
    ClipboardOfferTooLarge,
    /// A change of the desktop size failed.
    ResizeFailed(String),
    /// "Always trust" could not be stored: the certificate is trusted for this connection only.
    CertificateNotSaved(String),
    /// "Always trust" could not be stored: the server's RSA key is trusted for this connection only.
    ServerKeyNotSaved(String),
}

impl std::fmt::Display for RdpWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ClipboardExchangeFailed(e) => {
                write!(f, "Clipboard: exchange with the server failed ({e})")
            }
            Self::ClipboardUnreadable => {
                f.write_str("Clipboard: text from the server is not readable")
            }
            Self::ClipboardOfferTooLarge => f.write_str(
                "Clipboard: text is too large (over 16 MiB) and is not offered to the server",
            ),
            Self::ResizeFailed(e) => write!(f, "Cannot change the desktop size ({e})"),
            Self::CertificateNotSaved(e) => write!(
                f,
                "The certificate could not be saved permanently ({e}); it is valid for this connection only"
            ),
            Self::ServerKeyNotSaved(e) => write!(
                f,
                "The server key could not be saved permanently ({e}); it is valid for this connection only"
            ),
        }
    }
}

/// Events of a session, in order. Images and the pointer go to the [`FrameSink`], not here.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RdpEvent {
    /// The state changed (also available as [`RdpSession::state`]).
    State(SessionState),
    /// The desktop got a new size (after a resize or a server-side change).
    Resized {
        /// New desktop width in pixels.
        width: u16,
        /// New desktop height in pixels.
        height: u16,
    },
    /// Whether [`RdpSession::resize`] can change the server's desktop.
    ResizeSupport(ResizeSupport),
    /// Something the user should know that does not end the session.
    Warning(RdpWarning),
    /// The server's clipboard changed and holds text (only with [`ConnectOptions::clipboard`] and while the
    /// session has the clipboard focus, [`RdpSession::set_clipboard_focus`]). The text is taken over at once;
    /// line endings are unchanged (Windows servers send CRLF).
    ClipboardText(ClipboardText),
    /// The server's clipboard text exceeded the limit (16 MiB) and was dropped; `bytes` is the size of the data as the server sent it
    /// (UTF-16 for Unicode text).
    ClipboardTooLarge {
        /// Size of the data as the server sent it, in bytes.
        bytes: usize,
    },
    /// The server only speaks the legacy Standard RDP Security (only with
    /// [`ConnectOptions::legacy_security`]). Nothing derived from the credentials has been sent; the session waits
    /// (state stays [`SessionState::Connecting`], no time limit) for [`RdpSession::answer_legacy_security`].
    LegacySecurity(LegacyPrompt),
}

/// Counters for measurements.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SessionStats {
    /// Number of server PDUs processed.
    pub pdus: u64,
    /// Bytes received from the server.
    pub bytes_in: u64,
    /// Number of graphics updates decoded.
    pub graphics_updates: u64,
    /// Number of pixels in those updates.
    pub updated_pixels: u64,
    /// Time spent in IronRDP's decoding.
    pub decode_time: Duration,
}

/// Owns the Tokio runtime of all RDP sessions (two worker threads named `tangram-rdp`, like `tangram-ssh`'s
/// `SshManager`; separate so that decoding bursts never delay SSH traffic). Create once, lazily, when the
/// first RDP block connects; no network access happens here. Dropping it ends all sessions abruptly – call
/// [`RdpSession::disconnect`] first for a clean logoff.
pub struct RdpClient {
    runtime: Option<tokio::runtime::Runtime>,
}

impl std::fmt::Debug for RdpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RdpClient").finish_non_exhaustive()
    }
}

const WORKER_THREADS: usize = 2;

impl RdpClient {
    /// Starts the runtime.
    pub fn new() -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(WORKER_THREADS)
            .thread_name("tangram-rdp")
            .enable_all()
            .build()?;
        Ok(Self {
            runtime: Some(runtime),
        })
    }

    /// Starts connecting; returns at once. Progress arrives as [`RdpEvent`]s; `waker` is called whenever
    /// there are new events. The image goes to `sink`.
    pub fn connect(
        &self,
        options: ConnectOptions,
        sink: Arc<dyn FrameSink>,
        waker: Waker,
    ) -> RdpSession {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (trust_tx, trust_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared::new(event_tx, waker));
        let finished = Arc::new(AtomicBool::new(false));
        if let Some(rt) = &self.runtime {
            let shared = shared.clone();
            let finished = finished.clone();
            rt.spawn(async move {
                crate::session::run(options, shared, sink, cmd_rx, trust_rx).await;
                finished.store(true, Ordering::SeqCst);
            });
        }
        RdpSession {
            shared,
            cmd: cmd_tx,
            trust: trust_tx,
            events: Mutex::new(event_rx),
            finished,
        }
    }
}

impl Drop for RdpClient {
    fn drop(&mut self) {
        if let Some(rt) = self.runtime.take() {
            // Never block the UI thread on network shutdown.
            rt.shutdown_background();
        }
    }
}

/// Handle of one session. All methods return at once. Dropping the handle disconnects (cleanly, in the
/// background).
pub struct RdpSession {
    shared: Arc<Shared>,
    cmd: mpsc::UnboundedSender<Command>,
    trust: mpsc::UnboundedSender<TrustDecision>,
    events: Mutex<mpsc::UnboundedReceiver<RdpEvent>>,
    finished: Arc<AtomicBool>,
}

impl std::fmt::Debug for RdpSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RdpSession")
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

impl RdpSession {
    /// Current state.
    pub fn state(&self) -> SessionState {
        self.shared.state()
    }

    /// Takes all events that arrived since the last call.
    pub fn poll_events(&self) -> Vec<RdpEvent> {
        let mut rx = tangram_base::lock(&self.events);
        let mut out = Vec::new();
        while let Ok(e) = rx.try_recv() {
            out.push(e);
        }
        out
    }

    /// Sends input; ignored unless [`SessionState::Connected`]. Encoded on the caller's thread and handed to
    /// the writer directly, so input never waits for image decoding.
    pub fn send_input(&self, events: &[InputEvent]) {
        if events.is_empty() {
            return;
        }
        for frame in input::encode(events) {
            self.shared.send_frame(frame);
        }
    }

    /// Sends Ctrl+Alt+Del (the secure attention sequence never reaches a local keyboard hook).
    pub fn send_ctrl_alt_del(&self) {
        self.send_input(&input::ctrl_alt_del());
    }

    /// Asks for a new desktop size (physical pixels of the block, monitor scale). Requests are debounced
    /// (the last one after 300 ms without a newer one is sent) and kept until Display Control is ready;
    /// see [`ResizeSupport`].
    pub fn resize(&self, size: DesktopSize) {
        let _ = self.cmd.send(Command::Resize(size));
    }

    /// Offers `text` as the client's clipboard to the server (text only, replaces an earlier offer); empty text
    /// withdraws the offer. The server fetches it when the user pastes there. Only with
    /// [`ConnectOptions::clipboard`] (otherwise ignored); text above 16 MiB is refused with a
    /// [`RdpEvent::Warning`]. Before the session is connected the last offer is kept and announced at the start.
    pub fn offer_clipboard_text(&self, text: impl Into<String>) {
        let _ = self
            .cmd
            .send(Command::OfferClipboard(ClipboardText::new(text)));
    }

    /// Takes back the text offered with [`Self::offer_clipboard_text`]: the server is told that the client's
    /// clipboard is empty and its data requests are refused. Sends nothing if the server copied something itself
    /// since (its own clipboard stays) or nothing was offered.
    pub fn withdraw_clipboard_offer(&self) {
        let _ = self.cmd.send(Command::WithdrawClipboard);
    }

    /// Whether the server's clipboard may be taken over: only with the focus is text the server announces
    /// requested and reported as [`RdpEvent::ClipboardText`]. Without it announcements are ignored for good
    /// (not fetched later when the focus comes back) and data still under way is discarded. A new session
    /// starts without; takes effect at once (no round trip through the session task). Only with
    /// [`ConnectOptions::clipboard`].
    pub fn set_clipboard_focus(&self, focused: bool) {
        self.shared.set_clipboard_focus(focused);
    }

    /// Answers [`SessionState::AwaitingTrust`].
    pub fn answer_certificate(&self, decision: TrustDecision) {
        let _ = self.trust.send(decision);
    }

    /// The open [`RdpEvent::LegacySecurity`] question, if the session is waiting for one.
    pub fn legacy_prompt(&self) -> Option<LegacyPrompt> {
        self.shared.legacy_prompt()
    }

    /// Answers [`RdpEvent::LegacySecurity`]: `Once` continues, `Always` also pins the server's RSA key
    /// (`rdp_known_hosts.toml`, kind `rdp-rsa`), `Reject` ends with
    /// [`crate::DisconnectReason::LegacySecurityRejected`].
    pub fn answer_legacy_security(&self, decision: TrustDecision) {
        let _ = self.trust.send(decision);
    }

    /// Disconnects cleanly (the server keeps the Windows session, like closing mstsc). Ends in
    /// `Disconnected(UserRequested)` unless the session already ended.
    pub fn disconnect(&self) {
        let _ = self.cmd.send(Command::Disconnect);
    }

    /// Counters since connecting.
    pub fn stats(&self) -> SessionStats {
        self.shared.stats()
    }

    /// `true` once the session task has ended (socket closed, nothing left running).
    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::SeqCst)
    }
}

impl Drop for RdpSession {
    fn drop(&mut self) {
        let _ = self.cmd.send(Command::Disconnect);
        let _ = self.trust.send(TrustDecision::Reject);
    }
}
