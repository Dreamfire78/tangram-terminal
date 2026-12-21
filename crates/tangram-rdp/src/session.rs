//! The session task: connection setup, then the active session.
//!
//! One task owns IronRDP's `ActiveStage` and the decoded image and reads the socket's read half; it selects
//! over reading (cancel-safe), commands and a resize timer. Everything sent to the server – answers, input,
//! resize requests – goes through a channel to a separate writer task that owns the write half, so nothing
//! waits for a socket write and input (encoded on the app's thread) never waits for decoding.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ironrdp_connector::connection_activation::{
    ConnectionActivationFactory, ConnectionActivationSequence, ConnectionActivationState,
};
use ironrdp_pdu::geometry::{InclusiveRectangle, Rectangle as _};
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStage, ActiveStageOutput, GracefulDisconnectReason};
use ironrdp_tokio::{FramedWrite as _, TokioFramed};
use tokio::io::{AsyncWriteExt as _, ReadHalf, WriteHalf};
use tokio::sync::{mpsc, oneshot};

use crate::activation::{self, Phase};
use crate::client::{RdpWarning, ResizeSupport, SessionStats, Waker};
use crate::clipboard::{ClipboardState, ClipboardText};
use crate::connect::{self, Established, Transport};
use crate::error::DisconnectReason;
use crate::frame::{FrameAllocError, FrameSink, FrameView, PointerBitmap, PointerUpdate, Rect};
use crate::legacy::LegacyPrompt;
use crate::legacy::connect::{frame_error, protect_all};
use crate::legacy::frames::{Incoming, Outgoing};
use crate::options::{ConnectOptions, DesktopSize};
use crate::{RdpEvent, SessionState, TrustDecision};

type Reader = TokioFramed<ReadHalf<Transport>>;
type Writer = TokioFramed<WriteHalf<Transport>>;

/// Debounce for resize requests (ask the server only after the size has settled).
const RESIZE_DEBOUNCE: Duration = Duration::from_millis(300);
/// How long a clean disconnect waits for the server's answer.
const DISCONNECT_WAIT: Duration = Duration::from_secs(2);

/// Commands from the handle (input goes to the writer directly, see [`Shared::send_frame`]).
#[derive(Debug)]
pub(crate) enum Command {
    Resize(DesktopSize),
    OfferClipboard(ClipboardText),
    /// Withdraws the offer, but only while the server still holds it (see [`ClipboardState::withdraw`]).
    WithdrawClipboard,
    Disconnect,
}

/// State shared between the handle and the task.
pub(crate) struct Shared {
    state: Mutex<SessionState>,
    events: mpsc::UnboundedSender<RdpEvent>,
    waker: Waker,
    stats: Mutex<SessionStats>,
    /// Set while the session is active: frames for the writer task.
    writer: Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>,
    /// Open legacy-security question.
    legacy_prompt: Mutex<Option<LegacyPrompt>>,
    /// Whether the server's clipboard may be taken over (`RdpSession::set_clipboard_focus`); read by the
    /// clipboard channel. Starts without.
    clipboard_focus: Arc<AtomicBool>,
}

impl Shared {
    pub(crate) fn new(events: mpsc::UnboundedSender<RdpEvent>, waker: Waker) -> Self {
        Self {
            state: Mutex::new(SessionState::Connecting),
            events,
            waker,
            stats: Mutex::new(SessionStats::default()),
            writer: Mutex::new(None),
            legacy_prompt: Mutex::new(None),
            clipboard_focus: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn clipboard_focus(&self) -> Arc<AtomicBool> {
        self.clipboard_focus.clone()
    }

    pub(crate) fn set_clipboard_focus(&self, focused: bool) {
        self.clipboard_focus.store(focused, Ordering::SeqCst);
    }

    pub(crate) fn legacy_prompt(&self) -> Option<LegacyPrompt> {
        tangram_base::lock(&self.legacy_prompt).clone()
    }

    pub(crate) fn set_legacy_prompt(&self, p: Option<LegacyPrompt>) {
        *tangram_base::lock(&self.legacy_prompt) = p;
    }

    pub(crate) fn state(&self) -> SessionState {
        tangram_base::lock(&self.state).clone()
    }

    pub(crate) fn set_state(&self, s: SessionState) {
        {
            let mut cur = tangram_base::lock(&self.state);
            if cur.is_finished() {
                return;
            }
            *cur = s.clone();
        }
        self.event(RdpEvent::State(s));
    }

    pub(crate) fn event(&self, e: RdpEvent) {
        let _ = self.events.send(e);
        (self.waker)();
    }

    pub(crate) fn warn(&self, warning: RdpWarning) {
        self.event(RdpEvent::Warning(warning));
    }

    pub(crate) fn stats(&self) -> SessionStats {
        *tangram_base::lock(&self.stats)
    }

    fn with_stats(&self, f: impl FnOnce(&mut SessionStats)) {
        f(&mut tangram_base::lock(&self.stats));
    }

    fn set_writer(&self, w: Option<mpsc::UnboundedSender<Vec<u8>>>) {
        *tangram_base::lock(&self.writer) = w;
    }

    /// Queues a frame for the server; dropped unless the session is active.
    pub(crate) fn send_frame(&self, frame: Vec<u8>) {
        if let Some(w) = tangram_base::lock(&self.writer).as_ref() {
            let _ = w.send(frame);
        }
    }
}

/// The whole life of one session.
pub(crate) async fn run(
    opts: ConnectOptions,
    shared: Arc<Shared>,
    sink: Arc<dyn FrameSink>,
    mut cmds: mpsc::UnboundedReceiver<Command>,
    mut trust: mpsc::UnboundedReceiver<TrustDecision>,
) {
    let mut pending_resize: Option<DesktopSize> = None;
    let mut pending_offer: Option<ClipboardText> = None;
    shared.set_state(SessionState::Connecting);
    let established = {
        let setup = connect::establish(&opts, &shared, &mut trust);
        tokio::pin!(setup);
        loop {
            tokio::select! {
                r = &mut setup => break r,
                c = cmds.recv() => match c {
                    None | Some(Command::Disconnect) => break Err(DisconnectReason::UserRequested),
                    Some(Command::Resize(s)) => pending_resize = Some(s),
                    Some(Command::OfferClipboard(t)) => pending_offer = Some(t),
                    Some(Command::WithdrawClipboard) => pending_offer = None,
                },
            }
        }
    };
    // The sink's picture for the negotiated size (checked against the limit in `connect::finish`).
    let established = established.and_then(|est| {
        sink.resize(est.info.width, est.info.height)
            .map_err(|FrameAllocError| DisconnectReason::DesktopOutOfMemory {
                width: est.info.width,
                height: est.info.height,
            })?;
        Ok(est)
    });
    let reason = match established {
        Ok(est) => {
            let mut active = Active::start(est, &opts, &shared, sink, pending_resize);
            if let Some(t) = pending_offer {
                active.offer_clipboard(t);
            }
            active.pump_clipboard();
            let reason = active.run(&mut cmds).await;
            active.close().await;
            reason
        }
        Err(reason) => reason,
    };
    shared.set_writer(None);
    shared.set_state(SessionState::Disconnected(reason));
}

struct Active<'a> {
    shared: &'a Shared,
    sink: Arc<dyn FrameSink>,
    stage: ActiveStage,
    image: DecodedImage,
    activation: ConnectionActivationFactory,
    reader: Reader,
    /// Legacy mode: checks and decrypts every frame before IronRDP sees it.
    incoming: Option<Incoming>,
    writer_tx: mpsc::UnboundedSender<Vec<u8>>,
    writer_failed: oneshot::Receiver<std::io::Error>,
    writer_task: tokio::task::JoinHandle<()>,
    setup_timeout: Duration,
    /// Last size the server has or was asked for.
    current: DesktopSize,
    pending_resize: Option<DesktopSize>,
    resize_at: Option<tokio::time::Instant>,
    resize_support: ResizeSupport,
    clipboard: Option<Arc<ClipboardState>>,
}

impl<'a> Active<'a> {
    fn start(
        est: Established,
        opts: &ConnectOptions,
        shared: &'a Shared,
        sink: Arc<dyn FrameSink>,
        pending_resize: Option<DesktopSize>,
    ) -> Self {
        let (reader, writer) = ironrdp_tokio::split_tokio_framed(est.framed);
        let (outgoing, incoming) = match est.legacy {
            Some((o, i)) => (Some(o), Some(i)),
            None => (None, None),
        };
        let (writer_tx, writer_rx) = mpsc::unbounded_channel();
        let (failed_tx, writer_failed) = oneshot::channel();
        let writer_task = tokio::spawn(write_loop(writer, outgoing, writer_rx, failed_tx));
        shared.set_writer(Some(writer_tx.clone()));
        let mut current = opts.size;
        current.width = est.info.width;
        current.height = est.info.height;
        let mut active = Self {
            shared,
            sink,
            stage: est.stage,
            image: est.image,
            activation: est.activation,
            reader,
            incoming,
            writer_tx,
            writer_failed,
            writer_task,
            setup_timeout: opts.setup_timeout,
            current,
            pending_resize: None,
            resize_at: None,
            resize_support: ResizeSupport::Pending,
            clipboard: est.clipboard,
        };
        shared.set_state(SessionState::Connected(est.info));
        active.check_resize_support();
        if let Some(s) = pending_resize {
            active.request_resize(s);
        }
        active
    }

    async fn run(&mut self, cmds: &mut mpsc::UnboundedReceiver<Command>) -> DisconnectReason {
        loop {
            let resize_at = self.resize_at;
            let timer = async move {
                match resize_at {
                    Some(t) => tokio::time::sleep_until(t).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                biased;
                c = cmds.recv() => match c {
                    None | Some(Command::Disconnect) => return self.disconnect().await,
                    Some(Command::Resize(s)) => self.request_resize(s),
                    Some(Command::OfferClipboard(t)) => {
                        self.offer_clipboard(t);
                        self.pump_clipboard();
                    }
                    Some(Command::WithdrawClipboard) => {
                        self.withdraw_clipboard();
                        self.pump_clipboard();
                    }
                },
                e = &mut self.writer_failed => {
                    if let Ok(e) = e {
                        return DisconnectReason::from_io(&e);
                    }
                    return DisconnectReason::Protocol("writer ended".into());
                }
                r = self.reader.read_pdu() => {
                    let (action, payload) = match r {
                        Ok(p) => p,
                        Err(e) => return DisconnectReason::from_io(&e),
                    };
                    let payload = match self.unprotect(&payload) {
                        Ok(p) => p,
                        Err(reason) => return reason,
                    };
                    if let Err(reason) = self.process(action, &payload, false, Some(&mut *cmds)).await {
                        return reason;
                    }
                }
                () = timer => {
                    self.resize_at = None;
                    self.send_resize();
                }
            }
        }
    }

    /// Legacy mode: checks and decrypts a frame (unchanged with TLS).
    fn unprotect<'p>(
        &mut self,
        frame: &'p [u8],
    ) -> Result<std::borrow::Cow<'p, [u8]>, DisconnectReason> {
        match &mut self.incoming {
            None => Ok(std::borrow::Cow::Borrowed(frame)),
            Some(i) => i
                .frame(frame)
                .map(std::borrow::Cow::Owned)
                .map_err(frame_error),
        }
    }

    /// Reads the next frame the sequence expects (frames it does not expect are dropped, like IronRDP's own
    /// `single_sequence_step_read`; so are informational PDUs IronRDP does not expect, [`activation`]) and
    /// steps it.
    async fn sequence_step_read(
        &mut self,
        seq: &mut ConnectionActivationSequence,
        buf: &mut ironrdp_core::WriteBuf,
    ) -> Result<ironrdp_connector::Written, DisconnectReason> {
        use ironrdp_connector::{Sequence as _, State as _};
        buf.clear();
        let Some(hint) = seq.next_pdu_hint() else {
            return seq
                .step_no_input(buf)
                .map_err(|e| DisconnectReason::from_connector(&e));
        };
        loop {
            let (_, raw) = self
                .reader
                .read_pdu()
                .await
                .map_err(|e| DisconnectReason::from_io(&e))?;
            let frame = self.unprotect(&raw)?;
            if let Ok(Some((true, _))) = hint.find_size(&frame) {
                let state = seq.connection_activation_state();
                let skipped = activation::skip(Phase::of_activation(&state), &frame);
                activation::trace(state.name(), &frame, skipped.is_some());
                if skipped.is_none() {
                    return seq
                        .step(&frame, self.reader.last_read_at(), buf)
                        .map_err(|e| DisconnectReason::from_connector(&e));
                }
            }
        }
    }

    /// Decodes one PDU and handles everything it produced. `Err` ends the session with that reason.
    async fn process(
        &mut self,
        action: ironrdp_pdu::Action,
        payload: &[u8],
        disconnecting: bool,
        mut cmds: Option<&mut mpsc::UnboundedReceiver<Command>>,
    ) -> Result<(), DisconnectReason> {
        let received_at = self.reader.last_read_at();
        if action == ironrdp_pdu::Action::X224 {
            activation::trace_active(payload);
        }
        let t = Instant::now();
        let outputs = self
            .stage
            .process(&mut self.image, action, payload, received_at)
            .map_err(|e| DisconnectReason::Protocol(crate::error::error_chain(&e)))?;
        let decode = t.elapsed();
        let mut rects: Vec<Rect> = Vec::new();
        for out in outputs {
            match out {
                ActiveStageOutput::ResponseFrame(frame) => self.send(frame),
                ActiveStageOutput::GraphicsUpdate(r) => rects.push(rect(&r)),
                ActiveStageOutput::PointerDefault => self.sink.pointer(PointerUpdate::Default),
                ActiveStageOutput::PointerHidden => self.sink.pointer(PointerUpdate::Hidden),
                ActiveStageOutput::PointerPosition { x, y } => {
                    self.sink.pointer(PointerUpdate::Position { x, y })
                }
                ActiveStageOutput::PointerBitmap(p) => {
                    self.sink
                        .pointer(PointerUpdate::Bitmap(Arc::new(PointerBitmap {
                            width: p.width,
                            height: p.height,
                            hotspot_x: p.hotspot_x,
                            hotspot_y: p.hotspot_y,
                            rgba: p.bitmap_data.clone(),
                        })))
                }
                ActiveStageOutput::Terminate(reason) => {
                    // Only after our own Shutdown Request is the end "ours"; a server-sent "user requested"
                    // ultimatum means someone ended it on the server side.
                    let _: &GracefulDisconnectReason = &reason;
                    return Err(DisconnectReason::from_terminate(
                        &reason.description(),
                        disconnecting,
                    ));
                }
                ActiveStageOutput::DeactivateAll => {
                    if disconnecting {
                        continue;
                    }
                    self.reactivate_interruptible(cmds.as_deref_mut()).await?;
                }
                ActiveStageOutput::ServerRedirection(_) => {
                    // Never followed and never logged (it may carry credentials).
                    return Err(DisconnectReason::Redirected);
                }
                // Auto-reconnect cookies are dropped: Tangram never reconnects on its own (requirements §7).
                _ => {}
            }
        }
        if !rects.is_empty() {
            let view = FrameView {
                data: self.image.data(),
                width: self.image.width(),
                height: self.image.height(),
                stride: self.image.stride(),
            };
            self.sink.update(view, &rects);
        }
        self.shared.with_stats(|s| {
            s.pdus += 1;
            s.bytes_in += payload.len() as u64;
            s.decode_time += decode;
            s.graphics_updates += rects.len() as u64;
            s.updated_pixels += rects.iter().map(Rect::area).sum::<u64>();
        });
        self.check_resize_support();
        self.pump_clipboard();
        Ok(())
    }

    /// Stores the text offered to the server (announced by the next [`Self::pump_clipboard`]).
    fn offer_clipboard(&mut self, text: ClipboardText) {
        if let Some(clip) = &self.clipboard
            && !clip.set_offer(Some(text.into_string()))
        {
            self.shared.warn(RdpWarning::ClipboardOfferTooLarge);
        }
    }

    /// Withdraws the text offered to the server, if it still holds it.
    fn withdraw_clipboard(&mut self) {
        if let Some(clip) = &self.clipboard {
            clip.withdraw();
        }
    }

    /// Lets the clipboard channel do what the backend recorded (announce, fetch, answer).
    fn pump_clipboard(&mut self) {
        let Some(clip) = self.clipboard.clone() else {
            return;
        };
        let out = clip.pump(&mut self.stage);
        for frame in out.frames {
            self.send(frame);
        }
        for event in out.events {
            self.shared.event(event);
        }
    }

    fn send(&self, frame: Vec<u8>) {
        let _ = self.writer_tx.send(frame);
    }

    /// Notices when the Display Control channel became ready (or does not exist).
    fn check_resize_support(&mut self) {
        if self.resize_support != ResizeSupport::Pending {
            return;
        }
        let now = match self.stage.display_control_ready() {
            None => ResizeSupport::Unsupported,
            Some(true) => ResizeSupport::Available,
            Some(false) => return,
        };
        self.resize_support = now;
        self.shared.event(RdpEvent::ResizeSupport(now));
        if now == ResizeSupport::Available
            && self.pending_resize.is_some()
            && self.resize_at.is_none()
        {
            self.resize_at = Some(tokio::time::Instant::now());
        }
    }

    fn request_resize(&mut self, size: DesktopSize) {
        self.pending_resize = Some(size);
        self.resize_at = Some(tokio::time::Instant::now() + RESIZE_DEBOUNCE);
    }

    fn send_resize(&mut self) {
        let Some(want) = self.pending_resize else {
            return;
        };
        if self.resize_support != ResizeSupport::Available {
            return; // kept until the channel is ready (or forever if unsupported: the app scales)
        }
        let same = want.for_display_control() == self.current.for_display_control()
            && want.scale() == self.current.scale();
        if same {
            self.pending_resize = None;
            return;
        }
        let (w, h) = want.for_display_control();
        match self.stage.encode_resize(w, h, Some(want.scale()), None) {
            None => {} // not ready after all: stays pending
            Some(Ok(frame)) => {
                self.send(frame);
                self.current = want;
                self.pending_resize = None;
            }
            Some(Err(e)) => {
                self.pending_resize = None;
                self.shared.warn(RdpWarning::ResizeFailed(e.to_string()));
            }
        }
    }

    /// Runs [`Self::reactivate`] but watches the command channel: `disconnect()` (or dropping the handle) ends
    /// the reactivation at once instead of after the setup timeout. Other commands wait until it is done.
    async fn reactivate_interruptible(
        &mut self,
        cmds: Option<&mut mpsc::UnboundedReceiver<Command>>,
    ) -> Result<(), DisconnectReason> {
        let Some(cmds) = cmds else {
            return self.reactivate().await;
        };
        let mut deferred = Vec::new();
        let result = {
            let inner = self.reactivate();
            tokio::pin!(inner);
            loop {
                tokio::select! {
                    r = &mut inner => break r,
                    c = cmds.recv() => match c {
                        None | Some(Command::Disconnect) => break Err(DisconnectReason::UserRequested),
                        Some(other) => deferred.push(other),
                    },
                }
            }
        };
        for c in deferred {
            match c {
                Command::Resize(s) => self.request_resize(s),
                Command::OfferClipboard(t) => self.offer_clipboard(t),
                Command::WithdrawClipboard => self.withdraw_clipboard(),
                Command::Disconnect => {}
            }
        }
        result
    }

    /// Deactivation-Reactivation sequence (MS-RDPBCGR 1.3.1.3), e.g. after a resize: new size, new image.
    async fn reactivate(&mut self) -> Result<(), DisconnectReason> {
        let mut seq = self.activation.create();
        let mut buf = ironrdp_core::WriteBuf::new();
        let limit = tokio::time::Instant::now() + self.setup_timeout;
        loop {
            let step = tokio::time::timeout_at(limit, self.sequence_step_read(&mut seq, &mut buf))
                .await
                .map_err(|_| DisconnectReason::Protocol("reactivation timed out".into()))??;
            if let Some(n) = step.size()
                && let Some(bytes) = buf.filled().get(..n)
            {
                self.send(bytes.to_vec());
            }
            match seq.connection_activation_state() {
                ConnectionActivationState::Finalized {
                    desktop_size,
                    share_id,
                    enable_server_pointer,
                    pointer_software_rendering,
                    static_channel_chunk_size,
                    ..
                } => {
                    self.image = crate::connect::desktop_image(
                        self.image.pixel_format(),
                        desktop_size.width,
                        desktop_size.height,
                    )?;
                    if !self.stage.reactivate(
                        seq.io_channel_id(),
                        seq.user_channel_id(),
                        share_id,
                        enable_server_pointer,
                        pointer_software_rendering,
                        static_channel_chunk_size,
                    ) {
                        return Err(DisconnectReason::Protocol(
                            "reactivation: invalid channel chunk size".into(),
                        ));
                    }
                    self.current.width = desktop_size.width;
                    self.current.height = desktop_size.height;
                    self.sink
                        .resize(desktop_size.width, desktop_size.height)
                        .map_err(|FrameAllocError| DisconnectReason::DesktopOutOfMemory {
                            width: desktop_size.width,
                            height: desktop_size.height,
                        })?;
                    self.shared.event(RdpEvent::Resized {
                        width: desktop_size.width,
                        height: desktop_size.height,
                    });
                    return Ok(());
                }
                ConnectionActivationState::Redirected { .. } => {
                    return Err(DisconnectReason::Redirected);
                }
                _ => {}
            }
        }
    }

    /// Clean disconnect: Shutdown Request, then wait briefly for the server to answer and end the session.
    async fn disconnect(&mut self) -> DisconnectReason {
        self.shared.set_writer(None);
        if let Ok(outputs) = self.stage.graceful_shutdown() {
            for out in outputs {
                if let ActiveStageOutput::ResponseFrame(frame) = out {
                    self.send(frame);
                }
            }
        }
        let deadline = tokio::time::Instant::now() + DISCONNECT_WAIT;
        loop {
            let r = tokio::time::timeout_at(deadline, self.reader.read_pdu()).await;
            let Ok(Ok((action, payload))) = r else {
                break; // timeout or the server closed the connection
            };
            let Ok(payload) = self.unprotect(&payload) else {
                break;
            };
            if self.process(action, &payload, true, None).await.is_err() {
                break; // Terminate (after Shutdown Denied the ultimatum was queued) or an error
            }
        }
        DisconnectReason::UserRequested
    }

    /// Lets the writer flush and close the TLS stream; never waits long.
    async fn close(self) {
        self.shared.set_writer(None);
        let Self {
            writer_tx,
            writer_task,
            ..
        } = self;
        drop(writer_tx);
        let mut writer_task = writer_task;
        if tokio::time::timeout(Duration::from_secs(1), &mut writer_task)
            .await
            .is_err()
        {
            writer_task.abort();
        }
    }
}

fn rect(r: &InclusiveRectangle) -> Rect {
    Rect::new(r.left, r.top, r.width(), r.height())
}

/// Writes queued frames (legacy mode: encrypted here, so the RC4 stream follows the order on the wire); on
/// channel close, shuts the stream down (TLS close_notify, FIN).
async fn write_loop(
    mut writer: Writer,
    mut outgoing: Option<Outgoing>,
    mut frames: mpsc::UnboundedReceiver<Vec<u8>>,
    failed: oneshot::Sender<std::io::Error>,
) {
    while let Some(frame) = frames.recv().await {
        let frame = match &mut outgoing {
            None => frame,
            Some(out) => match protect_all(out, &frame) {
                Ok(f) => f,
                Err(e) => {
                    let _ = failed.send(std::io::Error::other(format!("legacy security: {e:?}")));
                    return;
                }
            },
        };
        if let Err(e) = writer.write_all(&frame).await {
            let _ = failed.send(e);
            return;
        }
    }
    let mut stream = writer.into_inner_no_leftover();
    let _ = stream.shutdown().await;
}
