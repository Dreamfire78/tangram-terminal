//! The application: global state (configuration, session, terminals, fonts, notices), block,
//! tab and window operations, actions and the frame loop over all windows.
//!
//! Model: one `tangram_layout::Session` (windows → tabs → tiled blocks). Every block has a
//! [`BlockView`] with its terminal in one table for all windows. Each session window is an
//! egui viewport; its own state (input, capture, rename, dialogs) is a
//! [`WinState`](crate::window::WinState). While a window's frame runs, its state is in
//! `TangramApp::win` and its id in `win.id`, so the helpers (`tab()`, `focused()`, …) refer to
//! that window. Per-window drawing/input: `window.rs`, `tabbar.rs`, `tiles.rs`, `input.rs`,
//! `overlay.rs`; drag & drop: `dnd.rs`; closing rules: `closing.rs`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, FontId, Rect, ViewportCommand, ViewportId, pos2, vec2};
use tangram_config::{Config, ConfigIssue, ConfigWatcher, DEFAULT_POLL_INTERVAL, ReloadEvent};
use tangram_layout::{
    BlockId, BlockSpec, Connection, DEFAULT_ZOOM_PERCENT, Direction, Session, TabId, WindowId,
};
use tangram_ssh::{ConnState, ConnectionKey, DisconnectReason, PromptPolicy, SshEvent};
use tangram_term::{History, TermEvent, TermSize, Waker, shell_integration};

use crate::actions::Action;
use crate::block::{self, BlockView};
use crate::blockstate::ConnHost;
use crate::closing::{self, ClosePlan, CloseTarget, Confirm};
use crate::dnd::Drag;
use crate::input::Capture;
use crate::menu::{self, Menu, MenuCmd};
use crate::palette::{AppColor, Tok};
use crate::persist::{self, Persist, Restored};
use crate::picker::{self as pick, Choice, ConnPicker, PickerTarget};
use crate::prompt::{Dialog, DialogResult, FormAction};
use crate::remote::{self, BlockStyle, Remote, SshSlot, SshStarter};
use crate::render::Metrics;
use crate::search::SearchBar;
use crate::tabbar::{self, TABBAR_H};
use crate::window::{Rename, WinState};
use crate::{fontfallback, fonts, zoom};
use tangram_i18n::{Text, t};

pub(crate) const HEADER_H: f32 = 24.0;
pub(crate) const GAP: f32 = 4.0;
pub(crate) const PAD: f32 = 4.0;
/// Lines scrolled per wheel notch.
pub(crate) const WHEEL_LINES: f32 = 3.0;
/// Two clicks closer than this count as double/triple click.
pub(crate) const MULTI_CLICK: Duration = Duration::from_millis(500);
/// Cursor blink half-period and how long it blinks after the last input.
pub(crate) const BLINK_INTERVAL: Duration = Duration::from_millis(530);
pub(crate) const BLINK_TIMEOUT: Duration = Duration::from_secs(5);
/// Zoom steps and limits (`app:zoom-*`, factor on the terminal font size).
pub(crate) const ZOOM_STEP: f32 = 1.1;
pub(crate) const ZOOM_MIN: f32 = crate::view::zscale::GLOBAL_MIN;
pub(crate) const ZOOM_MAX: f32 = crate::view::zscale::GLOBAL_MAX;
/// Offset of a new window from the window it was opened from.
const CASCADE: f32 = 32.0;

// Colours of the app design; each converts into its current value when used.
pub(crate) const GAP_COLOR: Tok = Tok(AppColor::WindowBg);
pub(crate) const HEADER_BG: Tok = Tok(AppColor::BlockHeaderBg);
/// Header of the focused block (a tint of the accent by default).
pub(crate) const HEADER_BG_FOCUSED: Tok = Tok(AppColor::BlockHeaderFocused);

/// Where a notice comes from (config notices are replaced on every reload).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoticeSource {
    Config,
    Fonts,
    /// Loading or saving the state (session, terminal text).
    State,
    /// SSH connections (warnings, remembering typed targets, known_hosts).
    Connection,
    /// Directory blocks and other block views (opening blocks, system calls).
    Files,
}

/// A message at the bottom of the windows (configuration problems etc.). Notices are global:
/// every window shows them, closing one in any window removes it.
pub(crate) struct Notice {
    pub id: u64,
    pub source: NoticeSource,
    pub error: bool,
    /// Resolved when drawn: a language switch changes the notices already shown.
    pub text: Text,
    /// Removed by itself at this time (brief messages); `None`: until closed.
    pub expires: Option<Instant>,
    /// Its button, next to the text.
    pub action: Option<NoticeAction>,
    /// A chip next to the button that highlights what matters in the text.
    pub chip: Option<(Text, crate::style::Tone)>,
}

/// What the button of a notice does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NoticeAction {
    /// "Show": the durable sessions of a connection.
    ShowSessions { name: String, key: ConnectionKey },
}

impl NoticeAction {
    pub(crate) fn label(&self) -> Text {
        match self {
            Self::ShowSessions { .. } => t::sesswatch::show(),
        }
    }
}

pub struct TangramApp {
    pub(crate) config: Config,
    pub(crate) watcher: Option<ConfigWatcher>,
    pub(crate) session: Session,
    /// What is kept for each block of all windows (`blockstate.rs`); only `forget_block` removes a block from it.
    pub(crate) blocks: crate::blockstate::Blocks,
    /// How local shells start (a pseudo-terminal; in tests in memory).
    pub(crate) local_start: block::LocalStart,
    pub(crate) clipboard: Option<tangram_clipboard::Clipboard>,
    pub(crate) zoom: f32,
    /// Terminal font family the fonts were built for.
    pub(crate) font_family: String,
    /// Own fonts of connections in the current fonts (extra font `i`, `fonts::family`).
    pub(crate) extra_fonts: Vec<String>,
    /// Extra fonts handed to egui this frame; they are usable from the next frame on.
    pub(crate) pending_fonts: Option<Vec<String>>,
    pub(crate) notices: Vec<Notice>,
    pub(crate) next_notice: u64,
    /// State of the window whose frame is running (see module docs).
    pub(crate) win: WinState,
    /// A window frame is running: `win` is that window's state (else it is a placeholder).
    win_active: bool,
    /// State of all other windows (while a frame runs) / of all windows (between frames). Only
    /// reached through `wins()`, `wins_mut()`, `other_wins()`, `win_state()`, `win_state_mut()`,
    /// `insert_window()` and `remove_window()`: whether `win` counts depends on `win_active`.
    other_windows: BTreeMap<WindowId, WinState>,
    /// GPU blur behind magnified blocks (shared by all windows).
    pub(crate) backdrop: crate::backdrop::Backdrop,
    /// Block that was told it has the focus (focus reports, mode 1004).
    pub(crate) reported_focus: Option<BlockId>,
    /// Start of the current blink period (reset by input).
    pub(crate) blink_start: Instant,
    pub(crate) last_cursor: Option<(BlockId, usize, usize)>,
    /// The cursor after a key press waits for the echo (`cursor_hold.rs`).
    pub(crate) cursor_hold: crate::cursor_hold::CursorHold,
    /// A tab or block being dragged (may cross windows).
    pub(crate) drag: Option<Drag>,
    pub(crate) waker: Waker,
    /// Saving the state across restarts (`persist.rs`).
    pub(crate) persist: Persist,
    /// The last window was closed: the state is saved, then the program ends.
    pub(crate) quitting: bool,
    /// "Speichern" was chosen in the close question: closes when the saves are done.
    pub(crate) close_after_save: Option<ClosePlan>,
    /// SSH connections (manager, states, targets to remember).
    pub(crate) remote: Remote,
    /// Questions of connections, each shown over a block (`prompt.rs`).
    pub(crate) dialogs: Vec<Dialog>,
    pub(crate) next_dialog: u64,
    /// State of the "run as another user" interface.
    pub(crate) run_as_ui: crate::run_as_ui::RunAsUi,
    /// RDP blocks and their sessions (`rdp.rs`).
    pub(crate) rdp: crate::rdp::RdpBlocks,
    /// Block zoom of a view that is taken out of `views` while it handles a key and runs a shortcut itself (the
    /// connections block): `block:zoom-*` changes it here and the view picks it up afterwards.
    pub(crate) taken_view_zoom: Option<(BlockId, u16)>,
    /// Commands of connections blocks and the status bar, run at the end of the frame.
    pub(crate) pending_conn: Vec<(Option<ConnHost>, crate::connview::ConnCmd)>,
    /// State of the settings tabs (`settings/`).
    pub(crate) settings_ui: crate::settings::SettingsHub,
    /// What the views asked for, run at the end of the window's frame.
    pub(crate) pending_views: Vec<(BlockId, crate::view::ViewAction)>,
    pub(crate) focus_seq: u64,
    /// Where the views get files and system data: one shared handle per source.
    pub(crate) sources: crate::view::source::Sources,
    /// Receives `tangram view` requests; `None` if another instance has the pipe.
    pub(crate) ipc: Option<crate::ipc::Server>,
    /// Network paths whose directory block asks before it opens (`opening.rs`).
    pub(crate) net_questions: Vec<String>,
    /// Output streams of `tt view` waiting for their block (`streams.rs`).
    pub(crate) streams: crate::streams::PendingStreams,
    /// Sessions just handed to new blocks ("Alle öffnen").
    pub(crate) durable_reserved: crate::durable_pick::Reserved,
    /// Sessions of PuTTY and SuperPuTTY, read in the background (`foreign.rs`).
    pub(crate) foreign: crate::foreign::Foreign,
    /// Linked connection files, read on threads of their own (`linked.rs`).
    pub(crate) linked: crate::linked::Linked,
    /// Blocks to start again as durable sessions, found outside a window's frame (after the helper was installed);
    /// the window that shows them takes them (`apply_durable_actions`).
    pub(crate) durable_restart: Vec<BlockId>,
    /// Downloads, uploads and copies between directory blocks.
    pub(crate) transfers: crate::transfers::Transfers,
    /// The entries of a drag of `DragKind::Files`.
    pub(crate) file_drag: Option<crate::dnd::FileDrag>,
    /// The open paste question: one for the whole app, shown in every window.
    pub(crate) paste_ask: Option<crate::pasteguard::PasteAsk>,
    /// Multiexec per tab; only in memory, off after a restart.
    pub(crate) multiexec: crate::multiexec::Multiexec,
    /// Saved workspaces and tabs, and the loaded blocks that wait to connect.
    pub(crate) saved: crate::saved::Saved,
}

/// What [`TangramApp::with_parts`] takes from the app's surroundings. The program gets it from eframe
/// (`TangramApp::new`); tests give stand-ins: no window, no GPU, no processes (`app_tests.rs`).
pub(crate) struct Parts<'a> {
    pub config: Config,
    /// Problems found while loading the configuration (shown as errors).
    pub notices: Vec<Text>,
    /// Wakes the UI thread (output of terminals, finished background work).
    pub waker: Waker,
    pub watcher: Option<ConfigWatcher>,
    /// Why the configuration is not watched (shown as a warning).
    pub watch_error: Option<Text>,
    pub clipboard: Option<tangram_clipboard::Clipboard>,
    /// The GPU device: the blur behind magnified blocks, and whether the adapter rasters on the CPU.
    pub render_state: Option<eframe::egui_wgpu::RenderState>,
    /// The context whose fonts are set up (`None`: the fonts stay as they are).
    pub fonts: Option<&'a egui::Context>,
    pub local_start: block::LocalStart,
}

/// The start of a durable SSH terminal as every such block has it: session `id` (or a new one), the
/// connection's orphan timeout, the program's environment and the waits. The session runs the login shell,
/// shows no notes and makes its own session without looking for free ones; callers change that.
fn durable_config(
    name: &str,
    resolved: &tangram_config::ResolvedHost,
    policy: PromptPolicy,
    mode: crate::durable::StartMode,
    id: Option<String>,
) -> crate::durable::DurableConfig {
    crate::durable::DurableConfig {
        id,
        orphan_s: resolved.app.durable_orphan.unwrap_or_default().seconds(),
        env: crate::durable::session_env(),
        name: name.to_owned(),
        interactive: policy == PromptPolicy::Interactive,
        mode,
        decide_wait: crate::durable::DECIDE_WAIT,
        create_wait: crate::durable::CREATE_WAIT,
        command: None,
        plain_command: None,
        notes: Vec::new(),
        lookup: false,
        hint: None,
    }
}

pub(crate) fn to_layout(r: Rect) -> tangram_layout::Rect {
    tangram_layout::Rect::new(r.min.x, r.min.y, r.width(), r.height())
}

pub(crate) fn from_layout(r: tangram_layout::Rect) -> Rect {
    Rect::from_min_size(pos2(r.x, r.y), vec2(r.w, r.h))
}

/// The windows of [`TangramApp::wins`]: `current` only while its frame runs, then the others.
fn wins_of<'a>(
    active: bool,
    current: &'a WinState,
    others: &'a BTreeMap<WindowId, WinState>,
) -> impl Iterator<Item = &'a WinState> {
    active.then_some(current).into_iter().chain(others.values())
}

#[cfg(test)]
mod wins_tests {
    use super::*;

    fn ws(id: u64) -> WinState {
        WinState::new(WindowId(id), vec2(100.0, 100.0), None)
    }

    #[test]
    fn between_frames_the_placeholder_is_not_a_window() {
        let others: BTreeMap<_, _> = [(WindowId(1), ws(1)), (WindowId(2), ws(2))].into();
        let ids: Vec<_> = wins_of(false, &WinState::default(), &others)
            .map(|w| w.id.0)
            .collect();
        assert_eq!(ids, [1, 2]);
    }

    #[test]
    fn in_a_frame_the_current_window_comes_first() {
        let others: BTreeMap<_, _> = [(WindowId(2), ws(2)), (WindowId(3), ws(3))].into();
        let cur = ws(1);
        let ids: Vec<_> = wins_of(true, &cur, &others).map(|w| w.id.0).collect();
        assert_eq!(ids, [1, 2, 3]);
    }
}

impl TangramApp {
    /// `open`: a path given at start (`tangram view` without a running instance), checked.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        config: Config,
        notices: Vec<Text>,
        open: Option<Result<crate::ipc::OpenRequest, crate::ipc::IpcError>>,
    ) -> Self {
        let ctx = cc.egui_ctx.clone();
        crate::rootwin::hide_from_switcher(cc);
        // Linux: the scale for judging restored window positions (onscreen.rs), until the
        // windows report their own.
        crate::onscreen::note_scale(ctx.input(|i| i.viewport().native_pixels_per_point));
        // Wayland: the clipboard goes over the window's own connection (no Xwayland needed).
        tangram_clipboard::init(cc);
        crate::palette::install(&config.app_palette());
        crate::style::apply(&ctx);
        // egui defaults that collide with terminal input: Ctrl+Q quits the app (also with
        // Ctrl+Alt+Q = AltGr+Q = '@' on German keyboards!), Ctrl+Plus/Minus/0 zoom the UI.
        ctx.options_mut(|o| {
            o.quit_shortcuts.clear();
            o.zoom_with_keyboard = false;
        });

        // The windows are immediate viewports drawn from the (hidden) root viewport's frame,
        // so every wake-up repaints the root – and ends a pacing wait of the UI thread at once
        // (uiwait.rs): output, e.g. the echo of a typed key, is shown without delay.
        let wake_ctx = ctx.clone();
        let waker: Waker = Arc::new(move || {
            wake_ctx.request_repaint_of(ViewportId::ROOT);
            crate::uiwait::wake();
        });
        // SIGTERM/SIGHUP (logout, `kill`): saved and ended like closing the last window (`ui`).
        crate::termsig::install(Arc::clone(&waker));
        // Frames that need not be drawn keep the refresh pace with this wait.
        eframe::egui_wgpu::set_pace_wait(crate::uiwait::wait);
        let watch_ctx = ctx.clone();
        let (watcher, watch_error) =
            match ConfigWatcher::start(config.paths.clone(), DEFAULT_POLL_INTERVAL, move || {
                watch_ctx.request_repaint_of(ViewportId::ROOT)
            }) {
                Ok(w) => (Some(w), None),
                Err(e) => (None, Some(t::app::config_not_watched(e))),
            };

        let (mut app, restored) = Self::with_parts(Parts {
            config,
            notices,
            waker,
            watcher,
            watch_error,
            clipboard: tangram_clipboard::Clipboard::new().ok(),
            render_state: cc.wgpu_render_state.clone(),
            fonts: Some(&ctx),
            local_start: block::LocalStart::Pty,
        });
        if app.rdp.software {
            // Every frame is rastered on the CPU: a wheel notch in one frame, not smoothed over
            // several (`direct_wheel.rs`). With a GPU egui's smoothing stays.
            cc.egui_ctx
                .add_plugin(crate::direct_wheel::DirectWheel::default());
        }

        // `tangram view`: only the instance that saves the state takes requests
        // (a second instance would not find its blocks again after a restart).
        if app.persist.is_writable() {
            let wake_ctx = ctx.clone();
            match crate::ipc::Server::start(&app.config.paths.state_dir, move || {
                wake_ctx.request_repaint_of(ViewportId::ROOT)
            }) {
                Ok(s) => app.ipc = Some(s),
                Err(e) => app.notify(NoticeSource::Files, false, e),
            }
        }
        app.start(restored, open);
        app
    }

    /// The app from what it gets from its surroundings (`new`: from eframe; tests: stand-ins without window, GPU
    /// or processes), with its notices, before any window exists. [`Self::start`] then shows the saved session.
    pub(crate) fn with_parts(parts: Parts<'_>) -> (Self, Restored) {
        let Parts {
            config,
            notices,
            waker,
            watcher,
            watch_error,
            clipboard,
            render_state,
            fonts,
            local_start,
        } = parts;
        let linked_waker = Arc::clone(&waker);
        let (persist, restored) = Persist::open(&config.paths.state_dir, &config.settings);
        let cfg_dir = config.paths.config_dir.clone();
        let key_approvals = crate::keyapprove::KeyApprovalFile::new(config.paths.clone());
        let sources = crate::view::source::Sources::new(waker.clone());
        // Image uploads are bundled on a software adapter (WARP).
        let software = render_state
            .as_ref()
            .is_some_and(|rs| rs.adapter.get_info().device_type == eframe::wgpu::DeviceType::Cpu);
        let mut app = Self {
            persist,
            quitting: false,
            close_after_save: None,
            zoom: config.settings.window.zoom,
            font_family: String::new(),
            extra_fonts: Vec::new(),
            pending_fonts: None,
            config,
            watcher,
            session: Session::new(),
            blocks: Default::default(),
            local_start,
            clipboard,
            notices: Vec::new(),
            next_notice: 1,
            win: WinState::default(),
            win_active: false,
            other_windows: BTreeMap::new(),
            backdrop: crate::backdrop::Backdrop::new(render_state),
            reported_focus: None,
            blink_start: Instant::now(),
            last_cursor: None,
            cursor_hold: Default::default(),
            drag: None,
            waker,
            remote: Remote::with_key_approvals(Arc::new(key_approvals)),
            dialogs: Vec::new(),
            next_dialog: 1,
            run_as_ui: Default::default(),
            rdp: crate::rdp::RdpBlocks {
                software,
                ..Default::default()
            },
            taken_view_zoom: None,
            pending_conn: Vec::new(),
            settings_ui: Default::default(),
            pending_views: Vec::new(),
            focus_seq: 0,
            sources,
            ipc: None,
            net_questions: Vec::new(),
            streams: crate::streams::PendingStreams::default(),
            durable_reserved: crate::durable_pick::Reserved::default(),
            foreign: crate::foreign::Foreign::default(),
            linked: crate::linked::Linked::new(move || linked_waker()),
            durable_restart: Vec::new(),
            transfers: crate::transfers::Transfers::default(),
            file_drag: None,
            paste_ask: None,
            multiexec: Default::default(),
            saved: crate::saved::Saved::open(&cfg_dir),
        };
        crate::view::zscale::set_global(app.zoom);
        // PuTTY and SuperPuTTY: read in the background, the start does not wait.
        app.refresh_foreign();
        // Linked connection files: each on a thread of its own (none without such files), nothing waits.
        app.sync_linked();
        for n in notices {
            app.notify(NoticeSource::Config, true, n);
        }
        if let Some(e) = watch_error {
            app.notify(NoticeSource::Config, false, e);
        }
        app.config_warnings();
        if let Some(ctx) = fonts {
            app.load_fonts(ctx);
        }
        // The first frame already uses the fonts set here.
        if let Some(f) = app.pending_fonts.take() {
            app.extra_fonts = f;
        }
        for n in &restored.notices {
            app.notify(NoticeSource::State, false, n.clone());
        }
        if let Some(n) = app.saved.unreadable_notice() {
            app.notify(NoticeSource::State, false, n);
        }
        (app, restored)
    }

    /// Shows the saved session (nothing saved: one window with an empty tab, no shell) and then the path given
    /// at start.
    pub(crate) fn start(
        &mut self,
        restored: Restored,
        open: Option<Result<crate::ipc::OpenRequest, crate::ipc::IpcError>>,
    ) {
        // A restored session starts its shells right away, in parallel with the first frame.
        if restored.session.windows.is_empty() {
            self.new_window(None);
        } else {
            self.restore(restored);
        }
        match open {
            Some(Ok(r)) => self.queue_open_request(&r),
            Some(Err(e)) => self.notify(NoticeSource::Files, true, t::app::view_failed(e.text())),
            None => {}
        }
    }

    /// Shows a restored session: every window with its bounds, every block's shell started
    /// in its last directory with the saved text above the new prompt.
    fn restore(&mut self, restored: Restored) {
        let Restored {
            session, mut texts, ..
        } = restored;
        self.session = session;
        self.ask_for_restored_network_blocks();
        let separator = persist::separator(persist::local_now());
        let s = &self.config.settings.window;
        let default_size = vec2(s.width as f32, s.height as f32);
        // Only detached windows were left: their blocks come back docked in one window of the default size.
        let area = tangram_layout::Rect::new(0.0, 0.0, default_size.x, default_size.y - TABBAR_H);
        self.session.attach_all_detached(area, GAP);
        let windows: Vec<_> = self
            .session
            .windows
            .iter()
            .map(|w| (w.id, w.bounds))
            .collect();
        // `window.connect_on_start` off: SSH blocks and remote views wait for a click or Enter, nothing
        // connects before (local and WSL blocks start as usual, RDP waits anyway).
        let connect = self.config.settings.window.connect_on_start;
        if !connect {
            self.hold_restored_connections();
        } else {
            self.hold_for_foreign();
            self.hold_for_linked();
        }
        for (wid, bounds) in windows {
            let (size, pos, maximized) =
                persist::window_placement(bounds.as_ref(), default_size, persist::point_on_screen);
            self.show_session_window(wid, size, pos, maximized, |id| {
                persist::history(texts.remove(&id), &separator)
            });
        }
        if connect {
            self.rdp_mark_start();
        }
    }

    /// Starts the blocks of session window `wid` (all tabs, without prompts: SSH blocks connect in the
    /// background without asking, admin and command blocks wait) with `history` above them, and shows the
    /// window with inner size `size` at `pos`.
    pub(crate) fn show_session_window(
        &mut self,
        wid: WindowId,
        size: egui::Vec2,
        pos: Option<egui::Pos2>,
        maximized: bool,
        mut history: impl FnMut(BlockId) -> Option<History>,
    ) {
        // Into the work area of a monitor (a taskbar, a monitor that is gone); without a saved
        // position: centered, at most 90 % of it. A maximized window is the system's business.
        let (size, pos) = if maximized {
            (size, pos)
        } else {
            let scale = self
                .session
                .window(wid)
                .and_then(|w| w.bounds)
                .map(|b| b.scale);
            crate::onscreen::place_window_now(pos, size, scale, true)
        };
        let blocks = self.estimated_block_sizes(wid, size);
        for (id, term) in blocks {
            let h = history(id);
            self.spawn_block_with(id, term, h.as_ref(), PromptPolicy::NoPrompts);
        }
        let mut ws = WinState::new(wid, size, pos);
        ws.initial_maximized = maximized;
        self.insert_window(ws);
    }

    /// Rough terminal sizes for all blocks of a window of `size` points (all tabs), before any
    /// frame measured the font (the first frame showing a tab corrects them).
    fn estimated_block_sizes(&self, wid: WindowId, size: egui::Vec2) -> Vec<(BlockId, TermSize)> {
        let area = tangram_layout::Rect::new(0.0, 0.0, size.x, size.y - TABBAR_H);
        persist::window_blocks(&self.session, wid, area, GAP)
            .into_iter()
            .map(|(id, r)| {
                // `estimated_size` subtracts the tab bar again.
                let full = self.estimated_size(r.w, r.h + TABBAR_H);
                // Block zoom / own font size: larger cells, fewer of them.
                let f = 1.0 / self.block_factor(id).max(0.01);
                let scaled = |n: u16| ((f32::from(n) * f) as u16).max(1);
                (id, TermSize::new(scaled(full.rows), scaled(full.cols)))
            })
            .collect()
    }

    // ----- configuration --------------------------------------------------------------------

    /// Shows a notice in every window until it is closed. `text` is resolved when drawn, so it follows a
    /// language switch.
    pub(crate) fn notify(&mut self, source: NoticeSource, error: bool, text: Text) {
        self.push_notice(source, error, text, None, None);
    }

    /// A short message that goes away by itself after `shown` (e.g. "helper updated").
    pub(crate) fn notify_brief(&mut self, source: NoticeSource, text: Text, shown: Duration) {
        self.push_notice(source, false, text, Some(Instant::now() + shown), None);
    }

    /// A message about a connection with a button (and a chip); it goes away by itself after `shown`.
    pub(crate) fn notify_action(
        &mut self,
        text: Text,
        chip: Option<(Text, crate::style::Tone)>,
        shown: Duration,
        action: NoticeAction,
    ) {
        let expires = Some(Instant::now() + shown);
        self.push_notice(NoticeSource::Connection, false, text, expires, Some(action));
        if let Some(n) = self.notices.last_mut() {
            n.chip = chip;
        }
    }

    fn push_notice(
        &mut self,
        source: NoticeSource,
        error: bool,
        text: Text,
        expires: Option<Instant>,
        action: Option<NoticeAction>,
    ) {
        let id = self.next_notice;
        self.next_notice += 1;
        self.notices.push(Notice {
            id,
            source,
            error,
            text,
            expires,
            action,
            chip: None,
        });
    }

    /// The text of a configuration problem (follows the language).
    pub(crate) fn issue_text(issue: &ConfigIssue) -> Text {
        issue.text()
    }

    pub(crate) fn config_warnings(&mut self) {
        let warnings: Vec<Text> = self.config.warnings.iter().map(Self::issue_text).collect();
        for w in warnings {
            self.notify(NoticeSource::Config, false, w);
        }
    }

    /// (Re)builds the fonts if the configured family or the own fonts of the connections
    /// changed.
    pub(crate) fn load_fonts(&mut self, ctx: &egui::Context) {
        // Opening programs that failed after they were started (opener.rs).
        #[cfg(unix)]
        for failure in crate::opener::take_failures(ctx) {
            self.notify(NoticeSource::Config, true, failure);
        }
        let family = self.config.settings.terminal.font_family.clone();
        let extra = extra_font_families(&self.config, &family);
        let current = self.pending_fonts.as_ref().unwrap_or(&self.extra_fonts);
        // Substitute fonts for newly seen characters (fontfallback.rs) also rebuild the fonts.
        fontfallback::process(ctx);
        let fallbacks_changed = fontfallback::take_dirty();
        if family == self.font_family && extra == *current && !fallbacks_changed {
            return;
        }
        let loaded = fonts::definitions(&family, &extra);
        ctx.set_fonts(loaded.defs);
        self.notices.retain(|n| n.source != NoticeSource::Fonts);
        if let Some(w) = loaded.warning {
            self.notify(NoticeSource::Fonts, false, w);
        }
        self.font_family = family;
        // egui switches to the new fonts at the start of the next frame.
        self.pending_fonts = Some(extra);
    }

    /// Extra font of block `id` (own font of its connection), if loaded.
    pub(crate) fn block_font(&self, id: BlockId) -> Option<u8> {
        let fam = self.blocks.term(&id)?.style.font_family.as_deref()?;
        let i = self
            .extra_fonts
            .iter()
            .position(|f| f.eq_ignore_ascii_case(fam.trim()))?;
        u8::try_from(i).ok()
    }

    pub(crate) fn poll_config(&mut self, ctx: &egui::Context) {
        // Fonts handed to egui in the last frame are active now.
        if let Some(f) = self.pending_fonts.take() {
            self.extra_fonts = f;
        }
        // Substitute fonts for characters the text font lacks (rebuilds the fonts if needed).
        if fontfallback::busy() {
            self.load_fonts(ctx);
        }
        let mut events = Vec::new();
        if let Some(w) = &self.watcher {
            while let Some(ev) = w.try_recv() {
                events.push(ev);
            }
        }
        self.poll_foreign();
        self.poll_linked(ctx);
        for ev in events {
            self.notices.retain(|n| n.source != NoticeSource::Config);
            match ev {
                ReloadEvent::Loaded(config) => self.apply_config(ctx, *config),
                ReloadEvent::Failed(issue) => {
                    let text = t::app::config_reload_failed(Self::issue_text(&issue));
                    self.notify(NoticeSource::Config, true, text);
                }
            }
        }
    }

    pub(crate) fn apply_config(&mut self, ctx: &egui::Context, config: Config) {
        let old_zoom = self.config.settings.window.zoom;
        self.config = config;
        // The sessions of PuTTY and SuperPuTTY stay (a reload reads only the own files); a changed setting reads
        // them again.
        self.config
            .connections
            .set_foreign(Arc::clone(&self.foreign.data));
        if self.foreign.outdated(&self.config) {
            self.refresh_foreign();
        }
        // The list of linked files may have changed; what was read of them stays.
        self.sync_linked();
        if (self.config.settings.window.zoom - old_zoom).abs() > f32::EPSILON {
            self.set_global_zoom(self.config.settings.window.zoom);
        }
        self.config_warnings();
        // A deleted connection takes its last known sessions with it.
        self.drop_gone_last_sessions();
        self.sync_helper_policies();
        // A changed `window.language` takes effect with the repaint below (texts resolve when drawn).
        crate::lang::apply(&self.config);
        crate::style::apply_config(ctx, &self.config);
        self.load_fonts(ctx);
        self.restyle_blocks();
        for b in self.blocks.term_views_mut() {
            let options = block::term_options_for(&self.config, &b.style);
            if let Some(t) = &mut b.term {
                t.set_options(options);
            }
        }
        ctx.request_repaint_of(ViewportId::ROOT);
    }

    /// Takes the look of every SSH block from the (reloaded) connection settings.
    fn restyle_blocks(&mut self) {
        let ids: Vec<(BlockId, String)> = self
            .blocks
            .terms()
            .filter_map(|(id, b)| b.ssh.as_ref().map(|s| (*id, s.name.clone())))
            .collect();
        for (id, name) in ids {
            let style = self
                .config
                .connections
                .resolve_ssh(&name)
                .map(|h| BlockStyle::of(&h.app))
                .unwrap_or_default();
            if let Some(b) = self.blocks.term_mut(&id) {
                b.style = style;
            }
        }
    }

    // ----- model helpers (for the window in `self.win`) -------------------------------------

    pub(crate) fn tab_id(&self) -> Option<TabId> {
        self.session.window(self.win.id)?.active_tab
    }

    pub(crate) fn tab(&self) -> Option<&tangram_layout::Tab> {
        self.session.tab(self.tab_id()?)
    }

    pub(crate) fn tab_mut(&mut self) -> Option<&mut tangram_layout::Tab> {
        let id = self.tab_id()?;
        self.session.tab_mut(id)
    }

    pub(crate) fn focused(&self) -> Option<BlockId> {
        self.tab()?.focused
    }

    pub(crate) fn focused_view(&self) -> Option<&BlockView> {
        self.blocks.term(&self.focused()?)
    }

    /// State of any window, also the one whose frame is running.
    pub(crate) fn win_state(&self, id: WindowId) -> Option<&WinState> {
        if self.win.id == id {
            Some(&self.win)
        } else {
            self.other_windows.get(&id)
        }
    }

    pub(crate) fn win_state_mut(&mut self, id: WindowId) -> Option<&mut WinState> {
        if self.win.id == id {
            Some(&mut self.win)
        } else {
            self.other_windows.get_mut(&id)
        }
    }

    /// All windows: the one whose frame runs (only then) and the others. Between frames that is
    /// every window (`win` is a placeholder and not part of it).
    pub(crate) fn wins(&self) -> impl Iterator<Item = &WinState> {
        wins_of(self.win_active, &self.win, &self.other_windows)
    }

    pub(crate) fn wins_mut(&mut self) -> impl Iterator<Item = &mut WinState> {
        self.win_active
            .then_some(&mut self.win)
            .into_iter()
            .chain(self.other_windows.values_mut())
    }

    /// The windows other than the one whose frame runs (all of them between frames).
    pub(crate) fn other_wins(&self) -> impl Iterator<Item = &WinState> {
        self.other_windows.values()
    }

    /// Registers the state of a new window (shown from the next frame on).
    pub(crate) fn insert_window(&mut self, ws: WinState) {
        self.other_windows.insert(ws.id, ws);
    }

    /// Forgets the state of a closed window.
    pub(crate) fn remove_window(&mut self, id: WindowId) {
        self.other_windows.remove(&id);
    }

    /// The frame of window `wid` begins: its state becomes `win` (see module docs). `false`: no such window.
    fn enter_window(&mut self, wid: WindowId) -> bool {
        let Some(ws) = self.other_windows.remove(&wid) else {
            return false;
        };
        self.win = ws;
        self.win_active = true;
        true
    }

    /// The frame of window `wid` ends: its state goes back among the others, unless the window was closed
    /// during the frame.
    fn leave_window(&mut self, wid: WindowId) {
        let ws = std::mem::take(&mut self.win);
        self.win_active = false;
        if self.session.window(wid).is_some() {
            self.insert_window(ws);
        }
    }

    pub(crate) fn metrics(&self, ctx: &egui::Context) -> Metrics {
        self.metrics_with(ctx, 1.0, None)
    }

    /// Metrics with an extra factor on the font size (block zoom) and an own font.
    pub(crate) fn metrics_with(
        &self,
        ctx: &egui::Context,
        factor: f32,
        slot: Option<u8>,
    ) -> Metrics {
        let t = &self.config.settings.terminal;
        let size = (t.font_size * self.zoom * factor).clamp(4.0, 200.0);
        let font = FontId::new(size, fonts::family(slot, fonts::Style::Regular));
        let (w, h) = ctx.fonts_mut(|f| (f.glyph_width(&font, 'M'), f.row_height(&font)));
        // Rows on whole physical pixels, so backgrounds and box drawing have no seams.
        let ppp = ctx.pixels_per_point();
        let cell_h = ((h * t.line_height * ppp).round() / ppp).max(1.0);
        let cell_w = if w > 0.0 { w } else { size * 0.55 };
        Metrics {
            font_size: size,
            cell_w,
            cell_h,
            font: slot,
        }
    }

    pub(crate) fn term_size(m: &Metrics, ppp: f32, w: f32, h: f32) -> TermSize {
        let (cols, rows) = m.grid_for(w, h);
        TermSize {
            rows,
            cols,
            cell_width: (m.cell_w * ppp).round() as u16,
            cell_height: (m.cell_h * ppp).round() as u16,
        }
    }

    /// Rough terminal size for a block filling a window of `w`×`h` points, before any frame
    /// measured the font (the first frame corrects it).
    fn estimated_size(&self, w: f32, h: f32) -> TermSize {
        let s = &self.config.settings;
        let fs = s.terminal.font_size * self.zoom;
        let cell_w = (fs * 0.55).max(1.0);
        let cell_h = (fs * 1.2 * s.terminal.line_height).max(1.0);
        let w = w - 2.0 * PAD;
        let h = h - TABBAR_H - HEADER_H - 2.0 * PAD;
        TermSize::new(
            (h / cell_h).clamp(1.0, 500.0) as u16,
            (w / cell_w).clamp(2.0, 1000.0) as u16,
        )
    }

    /// Sets the global zoom (`app:zoom-*`, `window.zoom`): terminals and editors take it from
    /// [`Self::metrics_with`], the drawn views from [`zscale`](crate::view::zscale). Views that
    /// scroll in points keep the same rows in view.
    pub(crate) fn set_global_zoom(&mut self, zoom: f32) {
        use crate::view::zscale;
        let old = zscale::clamp_global(self.zoom);
        self.zoom = zoom;
        zscale::set_global(zoom);
        let ratio = zscale::clamp_global(zoom) / old;
        if (ratio - 1.0).abs() > f32::EPSILON {
            for st in self.blocks.view_stacks_mut() {
                st.rescale(ratio);
            }
        }
    }

    /// Factor on the terminal font size of a block: its zoom times the own font size of its
    /// connection (relative to `terminal.font_size`).
    pub(crate) fn block_factor(&self, id: BlockId) -> f32 {
        let own = self
            .blocks
            .term(&id)
            .and_then(|b| b.style.font_size)
            .map_or(1.0, |s| {
                s / self.config.settings.terminal.font_size.max(1.0)
            });
        zoom::factor(self.block_percent(id)) * own
    }

    /// Block zoom in percent (`BlockSpec`).
    pub(crate) fn block_percent(&self, id: BlockId) -> u16 {
        if let Some(p) = self.view_zoom_percent(id) {
            return p;
        }
        match self.session.spec(id) {
            Some(BlockSpec::Terminal { zoom_percent, .. }) => *zoom_percent,
            _ => DEFAULT_ZOOM_PERCENT,
        }
    }

    /// Sets the zoom of block `id` (not the focused one) back to 100 %.
    pub(crate) fn reset_block_zoom(&mut self, id: BlockId) {
        self.set_block_zoom(id, |_| zoom::reset());
    }

    pub(crate) fn set_block_zoom(&mut self, id: BlockId, f: impl FnOnce(u16) -> u16) {
        // A file view zooms itself (a picture around the pointer).
        let mut f = Some(f);
        if self.view_set_zoom(id, |p| f.take().map_or(p, |f| f(p))) {
            return;
        }
        let Some(f) = f else {
            return;
        };
        if let Some((b, z)) = &mut self.taken_view_zoom
            && *b == id
        {
            *z = f(*z);
            return;
        }
        if let Some(BlockSpec::Terminal { zoom_percent, .. }) = self.session.spec_mut(id) {
            *zoom_percent = f(*zoom_percent);
        }
    }

    /// Spec for a new terminal ("new terminal here"): shell and working directory of the
    /// focused block of the current window; without one the default shell in the profile's or
    /// the home folder. Used for new blocks, tabs and windows.
    pub(crate) fn new_spec(&self) -> BlockSpec {
        match self.focused().and_then(|id| self.session.spec(id)) {
            // Remote: the same connection (SSH: a new channel on it, as the same user), in the home
            // folder.
            Some(BlockSpec::Terminal {
                profile,
                connection: connection @ (Connection::Ssh { .. } | Connection::Wsl { .. }),
                run_as,
                ..
            }) => {
                return BlockSpec::terminal(profile.clone())
                    .with_connection(connection.clone())
                    .with_run_as(
                        run_as
                            .clone()
                            .filter(|_| matches!(connection, Connection::Ssh { .. })),
                    );
            }
            // A remote view as another user: a terminal on its connection as that user. (As the login
            // user a view keeps giving the local default shell, as before.)
            Some(spec)
                if let Some(tangram_layout::Source::Remote {
                    connection,
                    run_as: Some(run_as),
                }) = spec.source() =>
            {
                return BlockSpec::ssh_terminal(connection.clone())
                    .with_run_as(Some(run_as.clone()));
            }
            Some(BlockSpec::Terminal {
                profile,
                connection: Connection::Local,
                cwd,
                ..
            }) if self.config.shell(profile).is_some() => {
                return BlockSpec::terminal(profile.clone()).with_cwd(cwd.clone());
            }
            _ => {}
        }
        let id = self
            .config
            .default_shell()
            .map(|p| p.id.clone())
            .unwrap_or_default();
        BlockSpec::terminal(id)
    }

    /// Starts the terminal for a block of the session.
    pub(crate) fn spawn_block(&mut self, id: BlockId, size: TermSize) {
        self.spawn_block_with(id, size, None, PromptPolicy::Interactive);
    }

    /// Starts the terminal for a block, with restored text above the new shell's output.
    /// `policy`: whether an SSH connection may ask the user (not when restoring).
    pub(crate) fn spawn_block_with(
        &mut self,
        id: BlockId,
        size: TermSize,
        history: Option<&History>,
        policy: PromptPolicy,
    ) {
        // A block of a loaded workspace or tab: SSH and WSL wait for a click or Enter (once).
        let deferred = self.saved.defer.remove(&id);
        if matches!(
            self.session.spec(id),
            Some(
                BlockSpec::Connections { .. }
                    | BlockSpec::Rdp { .. }
                    | BlockSpec::Directory { .. }
                    | BlockSpec::System { .. }
                    | BlockSpec::Processes { .. }
                    | BlockSpec::Log { .. }
                    | BlockSpec::Stream { .. }
                    | BlockSpec::File { .. }
            )
        ) {
            // No terminal: the block shows a view (`view/`), e.g. the connections.
            self.blocks.take_term(&id);
            // Deferred: a remote source does not connect before "Verbinden".
            self.saved.no_connect = deferred;
            self.create_view(id);
            self.saved.no_connect = false;
            self.reanchor_dialogs();
            return;
        }
        // A terminal (again): views of an earlier kind go.
        self.drop_view(id);
        if deferred && let Some(view) = self.waiting_to_connect(id) {
            // A restored block keeps its text for the start after the click.
            if let Some(h) = history {
                self.saved.held_history.insert(id, h.clone());
            }
            self.blocks.set_term(id, view);
            self.reanchor_dialogs();
            return;
        }
        let held = self.saved.held_history.remove(&id);
        let history = history.or(held.as_ref());
        self.saved.start_restored = self.saved.held_restored.remove(&id);
        let (profile_id, connection, cwd, run, durable, run_as, admin) = match self.session.spec(id)
        {
            Some(BlockSpec::Terminal {
                profile,
                connection,
                cwd,
                run,
                durable,
                durable_mode,
                resume,
                run_as,
                admin,
                ..
            }) => (
                profile.clone(),
                connection.clone(),
                cwd.clone(),
                run.clone(),
                (
                    durable.as_ref().map(|d| d.id.clone()),
                    *durable_mode,
                    resume.as_ref().map(|d| d.id.clone()),
                ),
                run_as.clone(),
                // A profile "immer als Administrator" makes every block of it one (only where admin shells
                // exist: elsewhere the profile starts as it is).
                *admin
                    || (matches!(connection, Connection::Local)
                        && crate::admin::supported()
                        && self
                            .config
                            .shell(profile)
                            .or_else(|| self.config.default_shell())
                            .is_some_and(|p| p.admin)),
            ),
            _ => (
                String::new(),
                Connection::Local,
                None,
                None,
                (None, None, None),
                None,
                false,
            ),
        };
        let history = history.unwrap_or(&History::default()).clone();
        let view = match (&run, policy) {
            // A restored command block does not run before the user presses Enter.
            (Some(r), PromptPolicy::NoPrompts) => crate::sidebar::waiting_view(r),
            _ => match connection {
                // An admin block never asks Windows by itself after a restart of the program: it waits for a
                // click or Enter. Without admin shells on this system it only says so.
                Connection::Local
                    if admin
                        && (!crate::admin::supported()
                            || (policy == PromptPolicy::NoPrompts
                                && crate::admin::needs_uac())) =>
                {
                    self.admin_waiting_view(&profile_id)
                }
                Connection::Local => {
                    let choice = self.blocks.take_net_start(&id);
                    self.local_view(
                        &profile_id,
                        cwd.as_deref(),
                        run.as_ref(),
                        size,
                        &history,
                        choice,
                        admin,
                    )
                }
                Connection::Wsl { distro } => self.wsl_view(&distro, size, &history),
                Connection::Ssh { name } => self.ssh_view(
                    &name,
                    run.as_ref(),
                    size,
                    &history,
                    policy,
                    durable,
                    run_as.as_ref(),
                ),
            },
        };
        self.saved.start_restored = false;
        if let Some(t) = &view.term {
            self.persist.started(id, t);
        }
        self.blocks.set_term(id, view);
        self.reanchor_dialogs();
    }

    /// An admin block that waits for the user before its UAC prompt.
    fn admin_waiting_view(&self, profile_id: &str) -> BlockView {
        let profile = self
            .config
            .shell(profile_id)
            .or_else(|| self.config.default_shell());
        let name = profile.map_or_else(default_shell_name, |p| p.name.clone());
        let command = block::command_for(profile, None, &crate::ipc::is_remote_drive);
        BlockView::admin_waiting(name, command)
    }

    /// A local shell profile; `admin`: as administrator.
    #[allow(clippy::too_many_arguments)]
    fn local_view(
        &self,
        profile_id: &str,
        cwd: Option<&str>,
        run: Option<&tangram_layout::RunSpec>,
        size: TermSize,
        history: &History,
        choice: Option<block::StartChoice>,
        admin: bool,
    ) -> BlockView {
        // A network folder asks first: no process starts and nothing touches the
        // path before the answer.
        let dir = match block::decide_start(cwd, &crate::ipc::is_remote_drive, choice) {
            block::StartDecision::Start(dir) => dir,
            block::StartDecision::Ask(path) => {
                let name = self
                    .config
                    .shell(profile_id)
                    .or_else(|| self.config.default_shell())
                    .map_or_else(default_shell_name, |p| p.name.clone());
                let mut view = BlockView::asking(name, path);
                if admin {
                    view.admin = Some(crate::admin::AdminState::new(
                        crate::admin::Phase::NeedsRights,
                    ));
                }
                return view;
            }
        };
        let tried = dir.is_some();
        let view = self.local_view_in(profile_id, dir, run, size, history, admin);
        // The reported folder is not checked beforehand (no disk access in the UI thread);
        // if the start fails because of it, start again in the profile's own folder.
        if view.term.is_none() && tried {
            return self.local_view_in(profile_id, None, run, size, history, admin);
        }
        view
    }

    fn local_view_in(
        &self,
        profile_id: &str,
        dir: Option<std::path::PathBuf>,
        run: Option<&tangram_layout::RunSpec>,
        size: TermSize,
        history: &History,
        admin: bool,
    ) -> BlockView {
        let profile = self
            .config
            .shell(profile_id)
            .or_else(|| self.config.default_shell());
        let mut command = block::command_for(profile, None, &crate::ipc::is_remote_drive);
        if dir.is_some() {
            command.cwd = dir;
        }
        let mut name = profile.map_or_else(default_shell_name, |p| p.name.clone());
        if let Some(r) = run {
            crate::sidebar::apply_run(&mut command, r);
            if !r.title.is_empty() {
                name = r.title.clone();
            }
        } else if self.config.settings.terminal.shell_integration {
            let marks = self.config.settings.terminal.prompt_marks;
            let files = shell_integration::init_dir(&self.config.paths.state_dir);
            shell_integration::apply(&mut command, &|k| std::env::var_os(k), marks, files);
        }
        // `tt` from this shell: only in the block's own environment.
        if let Ok(exe) = std::env::current_exe() {
            let tt = shell_integration::tt_dir(&self.config.paths.state_dir);
            shell_integration::add_cli(&mut command, &exe, tt, &|k| std::env::var_os(k));
        }
        if admin {
            return self.admin_view(profile, command, name, size, history);
        }
        BlockView::spawn_in(
            &self.local_start,
            command,
            name,
            size,
            block::term_options(&self.config),
            Arc::clone(&self.waker),
            history,
        )
    }

    /// The shell `command` as administrator: behind the elevated helper after a UAC prompt, or directly when
    /// Tangram itself runs elevated.
    fn admin_view(
        &self,
        profile: Option<&tangram_config::ShellProfile>,
        command: tangram_term::CommandSpec,
        name: String,
        size: TermSize,
        history: &History,
    ) -> BlockView {
        use crate::admin::{AdminState, Phase};
        if !crate::admin::supported() {
            return BlockView::admin_waiting(name, command);
        }
        #[cfg(windows)]
        if crate::admin::needs_uac() {
            // The folder for an elevated session that does not see the wanted one (e.g. a network drive).
            let alt = profile.and_then(|p| p.cwd.clone()).or_else(block::home_dir);
            let state = AdminState::new(Phase::Asking);
            let starter = crate::admin::AdminStarter::new(
                command,
                alt,
                Arc::clone(&state),
                Arc::clone(&self.waker),
            );
            return BlockView::admin(
                starter,
                state,
                name,
                size,
                block::term_options(&self.config),
                Arc::clone(&self.waker),
                history,
            );
        }
        let _ = profile;
        // Tangram already runs as administrator: the shell is started like any other.
        let mut view = BlockView::spawn_in(
            &self.local_start,
            command,
            name,
            size,
            block::term_options(&self.config),
            Arc::clone(&self.waker),
            history,
        );
        view.admin = Some(AdminState::new(Phase::Running));
        view
    }

    /// A WSL distribution: `wsl.exe -d <name> --cd ~` in a local pseudo-terminal.
    fn wsl_view(&self, distro: &str, size: TermSize, history: &History) -> BlockView {
        let (program, args) = tangram_config::WslDistribution::new(distro, false).command();
        let mut command = tangram_term::CommandSpec::new(program);
        command.args = args.into_iter().map(Into::into).collect();
        command.cwd = block::home_dir();
        BlockView::spawn_in(
            &self.local_start,
            command,
            remote::wsl_label(distro),
            size,
            block::term_options(&self.config),
            Arc::clone(&self.waker),
            history,
        )
    }

    /// An SSH connection: a shell channel, opened in the background (never blocks). `run_as`: the shell runs as
    /// another user (not for command blocks).
    #[allow(clippy::too_many_arguments)]
    fn ssh_view(
        &mut self,
        name: &str,
        run: Option<&tangram_layout::RunSpec>,
        size: TermSize,
        history: &History,
        policy: PromptPolicy,
        durable: (Option<String>, Option<bool>, Option<String>),
        run_as: Option<&tangram_layout::RunAs>,
    ) -> BlockView {
        let label = match run {
            Some(r) if !r.title.is_empty() => r.title.clone(),
            _ => remote::ssh_label(name),
        };
        let resolved = match self.config.connections.resolve_ssh(name) {
            Ok(r) => r,
            Err(e) => {
                return BlockView::failed(
                    label,
                    t::block::resolve_failed_retry(
                        e.text(),
                        Text::data(tangram_config::putty::display_name(name).to_owned()),
                    ),
                );
            }
        };
        let mgr = match self.remote.manager(&self.waker) {
            Ok(m) => m,
            Err(e) => return BlockView::failed(label, t::block::error(e)),
        };
        let params = remote::host_params(&resolved, self.ssh_dir().as_ref());
        let style = BlockStyle::of(&resolved.app);
        // The connection's `shell` instead of the login shell (not for a command block, which runs its command).
        let shell = remote::shell_command(&resolved.app).filter(|_| run.is_none());
        // Durable: a session to attach to; durable by the block's choice or the connection's
        // setting; or ask at every new interactive shell (not restored ones, not with the helper off). `tt` exists
        // only in durable sessions (they start through the helper's launcher); normal shells are plain.
        let (durable_id, durable_mode, resume) = durable;
        let mode = crate::durable::start_mode(
            durable_id.is_some(),
            durable_mode,
            resolved.app.durable,
            resolved.app.helper,
            run.is_some(),
            policy == PromptPolicy::NoPrompts || self.saved.start_restored,
        );
        // As another user: the same start (durable or not), through the switch.
        if let Some(r) = run_as.filter(|_| run.is_none()) {
            return self.ssh_run_as_view(
                name, label, params, style, mgr, mode, durable_id, &resolved, size, history,
                policy, r,
            );
        }
        // `manager()` above made the session links: this is always `Some` here.
        if let Some(mode) = mode
            && let Some(links) = self.remote.sessions_if_running().cloned()
        {
            let slot = SshSlot::new(params, policy);
            let env = crate::durable::SshEnv {
                mgr,
                links,
                slot: Arc::clone(&slot),
                name: name.to_owned(),
            };
            let restored = durable_id.is_some();
            let starter = crate::durable::DurableStarter {
                env: Arc::new(env),
                cfg: crate::durable::DurableConfig {
                    command: shell.as_deref().map(tangram_remote::shell_session_argv),
                    plain_command: shell.clone(),
                    notes: self.config.connections.foreign_unused(name),
                    // A session that runs on is taken up before a new one is made (`durable_pick.rs`).
                    lookup: true,
                    hint: resume,
                    ..durable_config(name, &resolved, policy, mode, durable_id)
                },
                waker: Arc::clone(&self.waker),
                current: Arc::default(),
            };
            // The ring replays the session's output; saved text would come twice.
            let empty = History::default();
            let mut view = BlockView::ssh_durable(
                starter,
                slot,
                size,
                block::term_options_for(&self.config, &style),
                Arc::clone(&self.waker),
                if restored { &empty } else { history },
            );
            view.style = style;
            view.profile_name = label;
            return view;
        }
        let starter = SshStarter {
            mgr,
            slot: SshSlot::new(params, policy),
            name: name.to_owned(),
            command: run.map(|r| r.line.clone()).or(shell),
            notes: self.config.connections.foreign_unused(name),
        };
        let mut view = BlockView::ssh(
            starter,
            size,
            block::term_options_for(&self.config, &style),
            Arc::clone(&self.waker),
            history,
        );
        view.style = style;
        view.profile_name = label;
        view
    }

    /// An SSH terminal as another user: the stages run on shell channels or as durable sessions (the
    /// connection's durable setting decides, as for every terminal).
    #[allow(clippy::too_many_arguments)]
    fn ssh_run_as_view(
        &mut self,
        name: &str,
        label: String,
        params: tangram_ssh::HostParams,
        style: BlockStyle,
        mgr: Arc<tangram_ssh::SshManager>,
        mode: Option<crate::durable::StartMode>,
        durable_id: Option<String>,
        resolved: &tangram_config::ResolvedHost,
        size: TermSize,
        history: &History,
        policy: PromptPolicy,
        r: &tangram_layout::RunAs,
    ) -> BlockView {
        let key = tangram_remote::HelperKey::as_user(
            tangram_ssh::ConnectionKey::of(&params),
            crate::view::remote_app::run_as_of(r),
        );
        let term = crate::run_as_term::TermAs::new(key, Arc::clone(&self.waker));
        let slot = SshSlot::new(params, policy);
        let attach = crate::run_as_term::attaches_first(durable_id.as_deref());
        let (runner, current) = match (mode, self.remote.sessions_if_running().cloned()) {
            (Some(mode), Some(links)) => {
                let env = crate::durable::SshEnv {
                    mgr: Arc::clone(&mgr),
                    links,
                    slot: Arc::clone(&slot),
                    name: name.to_owned(),
                };
                let starter = crate::durable::DurableStarter {
                    env: Arc::new(env),
                    cfg: durable_config(name, resolved, policy, mode, durable_id),
                    waker: Arc::clone(&self.waker),
                    current: Arc::default(),
                };
                let current = Arc::clone(&starter.current);
                (
                    crate::run_as_term::Runner::Durable(Box::new(starter)),
                    Some(current),
                )
            }
            _ => (
                crate::run_as_term::Runner::Plain {
                    mgr,
                    slot: Arc::clone(&slot),
                    name: name.to_owned(),
                },
                None,
            ),
        };
        let starter = crate::run_as_term::RunAsStarter {
            runner: Arc::new(std::sync::Mutex::new(runner)),
            term,
            helpers: self
                .remote
                .helpers_if_running()
                .cloned()
                .map(|h| Arc::new(h) as Arc<dyn crate::run_as_term::Latches>),
            restored: policy == PromptPolicy::NoPrompts,
            attach,
        };
        // A durable session's ring replays its output; saved text would come twice.
        let empty = History::default();
        let mut view = BlockView::ssh_run_as(
            starter,
            name.to_owned(),
            slot,
            current,
            size,
            block::term_options_for(&self.config, &style),
            Arc::clone(&self.waker),
            if attach { &empty } else { history },
        );
        view.style = style;
        view.profile_name = label;
        view
    }

    /// Folder with the default keys (`~/.ssh` of the home the configuration reads).
    pub(crate) fn ssh_dir(&self) -> Option<std::path::PathBuf> {
        self.config
            .connections
            .locations
            .as_ref()
            .filter(|l| !l.home.as_os_str().is_empty())
            .map(|l| l.home.join(".ssh"))
    }

    /// Size estimate for a block that was just added (the next frame corrects it). `area` is
    /// the block area of the window the block is in.
    pub(crate) fn size_of_block(&self, id: BlockId, area: Rect, m: &Metrics, ppp: f32) -> TermSize {
        let rect = self
            .session
            .locate_block(id)
            .and_then(|(_, tab)| self.session.tab(tab))
            .map(|t| t.compute(to_layout(area), GAP).0)
            .and_then(|v| v.into_iter().find(|(b, _)| *b == id).map(|(_, r)| r))
            .map_or(area, from_layout);
        Self::term_size(
            m,
            ppp,
            rect.width() - 2.0 * PAD,
            rect.height() - HEADER_H - 2.0 * PAD,
        )
    }

    pub(crate) fn split(
        &mut self,
        target: Option<BlockId>,
        dir: Direction,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        let Some(target) = target else {
            self.new_block(area, m, ppp);
            return;
        };
        let spec = self.new_spec();
        if let Ok(id) = self.session.split_block(target, dir, spec) {
            let size = self.size_of_block(id, area, m, ppp);
            self.spawn_block(id, size);
        }
    }

    /// New terminal next to the active block of this window's active tab (an empty tab gets its first
    /// block); where blocks open in tabs (`opentabs.rs`) in the tab of its connection.
    pub(crate) fn new_block(&mut self, area: Rect, m: &Metrics, ppp: f32) {
        let spec = match self.open_by_tab_rule(self.new_spec().into(), area, m, ppp) {
            crate::opentabs::ByRule::Done(_) => return,
            crate::opentabs::ByRule::NotApplied(job) => job.spec,
        };
        let Some(tab) = self.tab_id() else {
            return;
        };
        if let Ok(id) = self.add_beside_active(tab, spec, area) {
            let size = self.size_of_block(id, area, m, ppp);
            self.spawn_block(id, size);
        }
    }

    /// Closes a block (close button, shortcut, block menu); with unsaved files or a
    /// terminal that asks it asks first.
    pub(crate) fn close_block(&mut self, id: BlockId) {
        self.request_close(CloseTarget::Block(id));
    }

    pub(crate) fn close_block_now(&mut self, id: BlockId) {
        let Ok(closed) = self.session.close_block(id) else {
            return;
        };
        self.drop_views(&closed.blocks);
    }

    /// Ends the terminals of removed blocks and forgets state that refers to them.
    fn drop_views(&mut self, blocks: &[BlockId]) {
        for b in blocks {
            self.forget_block(*b);
        }
        self.reanchor_dialogs();
    }

    /// The one place that cleans up after a closed block: its terminal and views end, and everything kept per
    /// block goes. Block IDs are never used again, so nothing keyed by a block may outlive it. New per-block state
    /// of the app belongs into `BlockState` (`blockstate.rs`), which goes as a whole here; per-block state of a
    /// subsystem the app owns is removed here, too.
    fn forget_block(&mut self, b: BlockId) {
        // The views close first (they may still look at the app); dropping the terminal ends its program.
        self.drop_view(b);
        self.blocks.forget(b);
        self.saved.defer.remove(&b);
        self.saved.held_history.remove(&b);
        self.saved.held_restored.remove(&b);
        self.foreign.quiet.remove(&b);
        self.run_as_ui.auto_ask.remove(&b);
        self.run_as_ui.pending_recent.remove(&b);
        if self.reported_focus == Some(b) {
            self.reported_focus = None;
        }
        for w in self.wins_mut() {
            if matches!(w.capture, Some(Capture::Select { block, .. } | Capture::Report { block, .. }) if block == b)
            {
                w.capture = None;
            }
            if w.search.as_ref().is_some_and(|s| s.block == b) {
                w.search = None;
            }
        }
    }

    /// The connection list (Alt+G, terminal widget of the sidebar): the choice
    /// opens a new terminal block, the connection of an existing block never changes. Needs no
    /// block; the list is anchored at the top of the window area.
    pub(crate) fn open_new_block_picker(&mut self, cwd: Option<String>) {
        // PuTTY and SuperPuTTY are read again in the background (shown from the next opening on).
        self.refresh_foreign();
        self.win.picker = Some(
            ConnPicker::new(PickerTarget::NewBlock { cwd }, None, self.picker_items())
                .with_files(self.linked.heads(&self.config.connections)),
        );
    }

    /// The list of the widget "RDP": only RDP targets; the choice opens an RDP block that connects
    /// at once.
    pub(crate) fn open_rdp_picker(&mut self) {
        self.win.picker = Some(
            ConnPicker::rdp_only(
                PickerTarget::NewBlock { cwd: None },
                pick::rdp_items(&self.config.connections.rdp()),
            )
            .with_files(self.linked.heads(&self.config.connections)),
        );
    }

    fn picker_items(&self) -> Vec<pick::Item> {
        // The WSL list is read now (registry, fast), never at program start.
        let mut items = pick::with_targets(
            pick::with_unused_tips(
                pick::with_wsl_tags(
                    pick::items(
                        &self.config.shells,
                        self.config.default_shell().map(|p| p.id.as_str()),
                        &tangram_config::list_wsl_distributions(),
                        &self.config.connections.entries(),
                        &self.config.connections.rdp(),
                    ),
                    &self.config.connections,
                ),
                &self.config.connections,
            ),
            &self.config.connections,
        );
        // "… als Administrator" after the local shells (Windows only).
        if crate::admin::supported() {
            let at = items
                .iter()
                .rposition(|i| i.group == pick::Group::Local)
                .map_or(0, |i| i + 1);
            items.splice(at..at, pick::admin_items(&self.config.shells));
        }
        items
    }

    /// Applies the choice of the picker: a new terminal block.
    pub(crate) fn picker_choose(
        &mut self,
        target: PickerTarget,
        choice: &Choice,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        match target {
            PickerTarget::NewBlock { cwd } => {
                if let Choice::Many(choices) = choice {
                    self.picker_open_many(choices);
                    return;
                }
                // A typed `rdp://...` becomes an entry (an existing one, or a new one that is saved once the
                // connection works).
                let resolved;
                let choice = if let Choice::RdpNew(input) = choice {
                    let Some(name) = self.rdp_typed_entry(input) else {
                        self.notify(
                            NoticeSource::Connection,
                            true,
                            t::app::rdp_invalid_target(input),
                        );
                        return;
                    };
                    resolved = Choice::Rdp(name);
                    &resolved
                } else {
                    choice
                };
                let mut job =
                    crate::opentabs::OpenJob::from(pick::new_block_spec(cwd.as_deref(), choice));
                if let Choice::Rdp(name) = choice {
                    // Chosen in the list: an explicit action, the block connects at once (a restored one
                    // waits).
                    self.rdp.autoconnect.insert(name.clone());
                    job.follow.rdp_mark = Some(name.clone());
                }
                if let Choice::Ssh { name, typed: true } = choice {
                    // Put the typed target into connections.toml once the connection works (also when the tab
                    // question comes first; cancelled, nothing is remembered).
                    job.follow.remember = Some(name.clone());
                }
                self.open_job_block(&t::app::terminal(), job, area, m, ppp);
            }
        }
    }

    /// The answer to the network-folder question of block `id`: starts the shell in
    /// that folder or in the default one.
    pub(crate) fn answer_net_start(
        &mut self,
        id: BlockId,
        choice: block::StartChoice,
        m: &Metrics,
        ppp: f32,
        area: Rect,
    ) {
        if !self.blocks.term(&id).is_some_and(|b| b.net_ask.is_some()) {
            return;
        }
        self.blocks.set_net_start(id, choice);
        let size = self.size_of_block(id, area, m, ppp);
        self.spawn_block(id, size);
    }

    /// Applies the answers given with the mouse during painting.
    pub(crate) fn apply_net_answers(&mut self, m: &Metrics, ppp: f32, area: Rect) {
        let answered: Vec<(BlockId, block::StartChoice)> = self
            .blocks
            .terms_mut()
            .filter_map(|(id, b)| Some((*id, b.net_ask.as_mut()?.take_answer()?)))
            .collect();
        for (id, choice) in answered {
            self.answer_net_start(id, choice, m, ppp, area);
        }
        // A click into an admin block that waits for its UAC prompt, or into a loaded block that waits to
        // connect: starts it, like Enter.
        let clicked: Vec<BlockId> = self
            .blocks
            .terms_mut()
            .filter_map(|(id, b)| std::mem::take(&mut b.admin_start).then_some(*id))
            .collect();
        for id in clicked {
            if self
                .blocks
                .term(&id)
                .is_some_and(|b| b.admin_needs_rights() || b.connect_on_click)
            {
                self.restart_block(id, m, ppp, area);
            }
        }
    }

    /// Starts block `id` again: the program (local), a new channel (SSH, with prompts) or the
    /// whole block if nothing could be started before.
    pub(crate) fn restart_block(&mut self, id: BlockId, m: &Metrics, ppp: f32, area: Rect) {
        let Some(view) = self.blocks.term(&id) else {
            return;
        };
        // A durable session that still runs is not started again: connect it now.
        if let Some(d) = view.durable().filter(|d| d.is_live()) {
            d.reconnect();
            return;
        }
        if view.term.is_none() {
            let size = self.size_of_block(id, area, m, ppp);
            if self.foreign.quiet.remove(&id) {
                // Restored, waited for the sessions of PuTTY: starts like the other restored blocks.
                self.spawn_block_with(id, size, None, PromptPolicy::NoPrompts);
            } else {
                self.spawn_block(id, size);
            }
            return;
        }
        // SSH: the configuration may have changed since the block was opened.
        if let Some(name) = view.ssh.as_ref().map(|s| s.name.clone()) {
            match self.config.connections.resolve_ssh(&name) {
                Ok(r) => {
                    let params = remote::host_params(&r, self.ssh_dir().as_ref());
                    if let Some(s) = self.blocks.term(&id).and_then(|b| b.ssh.as_ref()) {
                        s.slot.set_params(params);
                    }
                }
                Err(e) => {
                    if let Some(t) = self.blocks.term(&id).and_then(|b| b.term.as_ref()) {
                        // Written into the terminal: stays in the language of this moment.
                        t.show_message(
                            &t::block::resolve_failed(
                                e.text(),
                                Text::data(tangram_config::putty::display_name(&name).to_owned()),
                            )
                            .resolve(),
                        );
                    }
                    return;
                }
            }
        }
        if let Some(b) = self.blocks.term_mut(&id) {
            b.restart();
        }
        self.reanchor_dialogs();
    }

    // ----- connections ------------------------------------------------------------------------

    /// Blocks on SSH connection `key`.
    pub(crate) fn blocks_on(&self, key: &ConnectionKey) -> Vec<BlockId> {
        self.blocks
            .terms()
            .filter(|(_, b)| b.connection().as_ref() == Some(key))
            .map(|(id, _)| *id)
            .collect()
    }

    /// View blocks showing a remote machine over SSH connection `key`.
    pub(crate) fn view_blocks_on(&self, key: &ConnectionKey) -> Vec<BlockId> {
        self.blocks
            .view_ids()
            .filter(|id| self.view_connection(**id).as_ref() == Some(key))
            .copied()
            .collect()
    }

    /// The SSH connection a remote view block `id` shows.
    pub(crate) fn view_connection(&self, id: BlockId) -> Option<ConnectionKey> {
        self.blocks.view(&id)?.remote()?.link()?.connection_key()
    }

    /// Whether block `id` uses connection `key` (a terminal on it or a remote view block).
    fn block_uses(&self, id: BlockId, key: &ConnectionKey) -> bool {
        self.blocks
            .term(&id)
            .is_some_and(|b| b.connection().as_ref() == Some(key))
            || self.view_blocks_on(key).contains(&id)
            || self.survey_block(key) == Some(id)
    }

    /// The block a dialog of connection `key` is shown over: the focused block of the focused
    /// window if it uses the connection, else one in a visible tab, else any. Terminals come
    /// first; a remote view block carries the dialog when no terminal uses the
    /// connection ("Verbinden" in a restored directory block).
    fn anchor_block(&self, key: &ConnectionKey) -> Option<BlockId> {
        let mut on = self.blocks_on(key);
        on.extend(self.view_blocks_on(key));
        let focused_window = self
            .wins()
            .filter(|w| w.focused)
            .filter_map(|w| self.session.window(w.id))
            .filter_map(|w| w.active())
            .filter_map(|t| t.focused)
            .find(|b| on.contains(b));
        let visible = || {
            self.session
                .windows
                .iter()
                .filter_map(|w| w.active())
                .flat_map(|t| on.iter().copied().filter(|b| t.number_of(*b).is_some()))
                .next()
        };
        focused_window
            .or_else(visible)
            .or_else(|| on.first().copied())
            // A connection made from the menu of a connections block asks over that block.
            .or_else(|| self.survey_block(key))
    }

    /// Moves dialogs whose block is gone (or now runs something else) to another block of
    /// their connection; without one, a question is cancelled and a warning dropped.
    pub(crate) fn reanchor_dialogs(&mut self) {
        let mut i = 0;
        while i < self.dialogs.len() {
            let d = &self.dialogs[i];
            // An RDP dialog belongs to its block and its session: gone with the block.
            if self.is_rdp_dialog(i) {
                if self.rdp.blocks.contains_key(&d.block) {
                    i += 1;
                } else {
                    self.dialogs.remove(i);
                }
                continue;
            }
            if self.block_uses(d.block, &d.connection) {
                i += 1;
                continue;
            }
            // A run-as dialog belongs to its block: never moved to another one.
            if self.is_run_as_dialog(i) {
                self.dialogs.remove(i);
                continue;
            }
            match self.anchor_block(&d.connection) {
                Some(b) => {
                    self.dialogs[i].block = b;
                    i += 1;
                }
                None => {
                    // Dropping cancels an open question (the connection attempt ends).
                    self.dialogs.remove(i);
                }
            }
        }
    }

    /// Handles the events of the SSH connections (each frame).
    pub(crate) fn poll_ssh(&mut self) {
        for ev in self.remote.drain() {
            match ev {
                SshEvent::State {
                    connection,
                    state,
                    prompts,
                } => {
                    self.connection_state(&connection, &state, prompts);
                    // After `connection_state`: a typed target is remembered there first.
                    self.helper_connection_state(&connection, &state);
                    self.remote.states.insert(connection, state);
                }
                SshEvent::Prompt(req) => match self.anchor_block(&req.connection) {
                    Some(block) => {
                        let id = self.next_dialog;
                        self.next_dialog += 1;
                        self.dialogs.push(Dialog::prompt(id, block, req));
                    }
                    // No block wants this connection any more.
                    None => req.cancel(),
                },
                SshEvent::PromptClosed { id } => {
                    self.dialogs.retain(|d| d.prompt_id() != Some(id));
                }
                SshEvent::Warning {
                    connection,
                    warning,
                } => {
                    self.notify(
                        NoticeSource::Connection,
                        false,
                        t::app::connection_warning(
                            connection,
                            crate::conntext::warning_text(&warning),
                        ),
                    );
                }
                // Login banner: printed into the terminals of the blocks waiting for the login.
                SshEvent::Banner {
                    connection, text, ..
                } => {
                    for id in self.blocks_on(&connection) {
                        if let Some(ssh) = self.blocks.term(&id).and_then(|v| v.ssh.as_ref()) {
                            ssh.slot.show_banner(&text);
                        }
                    }
                }
            }
        }
        self.poll_helpers();
    }

    /// `prompts`: the attempt could ask the user (the user is waiting for it).
    fn connection_state(&mut self, key: &ConnectionKey, state: &ConnState, prompts: bool) {
        if !matches!(state, ConnState::Connected) {
            self.remote.since.remove(key);
        }
        if matches!(state, ConnState::Disconnected(_)) && self.remote.reconnect_after.remove(key) {
            // "Neu verbinden": the old connection is gone, its blocks connect again.
            self.remote.reconnect_ready.push(key.clone());
        }
        match state {
            ConnState::Connected => {
                self.remote.since.insert(key.clone(), Instant::now());
                if let Some(typed) = self.remote.remember.remove(key) {
                    match tangram_config::remember_target(&self.config.paths, &typed) {
                        Ok(_) => {}
                        Err(e) => self.notify(
                            NoticeSource::Connection,
                            true,
                            t::app::remember_failed(e.text(), typed),
                        ),
                    }
                }
            }
            ConnState::Disconnected(DisconnectReason::HostKeyChanged(m)) => {
                self.remote.remember.remove(key);
                // Only for an attempt the user started (restored blocks show the reason in the
                // block; Enter connects with questions and then shows this warning). The
                // manager knows it for every way of connecting: normal and durable terminals,
                // terminals as another user and remote view blocks.
                if prompts && let Some(block) = self.anchor_block(key) {
                    self.dialogs.retain(|d| &d.connection != key);
                    let id = self.next_dialog;
                    self.next_dialog += 1;
                    self.dialogs
                        .push(Dialog::host_key_changed(id, block, key.clone(), m.clone()));
                }
            }
            ConnState::Disconnected(_) | ConnState::NeedsInput(_) => {
                self.remote.remember.remove(key);
            }
            ConnState::Connecting | ConnState::WaitingForInput => {}
        }
    }

    /// Runs a dialog action (button, Enter, Esc) of dialog `idx`.
    pub(crate) fn dialog_action(
        &mut self,
        idx: usize,
        action: FormAction,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        if self.is_run_as_dialog(idx) {
            self.run_as_dialog_action(idx, action);
            return;
        }
        if self.is_rdp_dialog(idx) {
            self.rdp_dialog_action(idx, action);
            return;
        }
        let Some(d) = self.dialogs.get_mut(idx) else {
            return;
        };
        match d.act(action) {
            DialogResult::Keep => {}
            DialogResult::Close => {
                self.dialogs.remove(idx);
            }
            DialogResult::RemoveKey(mismatch) => {
                match tangram_ssh::known_hosts::remove_changed_entry(&mismatch) {
                    Ok(()) => {
                        let block = d.block;
                        self.dialogs.remove(idx);
                        // Connect again: the new key is asked for.
                        self.restart_block(block, m, ppp, area);
                    }
                    // The error of the library is structured; the app words it (conntext.rs).
                    Err(e) => {
                        d.form.error = Some(t::app::not_removed(
                            crate::conntext::known_hosts_error_text(&e),
                        ))
                    }
                }
            }
        }
    }

    /// Index of the dialog shown over block `id`.
    pub(crate) fn dialog_of(&self, id: BlockId) -> Option<usize> {
        self.dialogs.iter().position(|d| d.block == id)
    }

    /// "Diese Sitzung beenden": closes the channel of this block only.
    pub(crate) fn end_session(&mut self, id: BlockId) {
        // A durable session ends on the target.
        if self
            .blocks
            .term(&id)
            .and_then(BlockView::durable)
            .is_some_and(|d| d.is_live())
        {
            self.end_durable(&[id]);
            return;
        }
        if let Some(s) = self.blocks.term(&id).and_then(|b| b.ssh.as_ref()) {
            s.slot.close_shell();
        }
    }

    /// "Trennen" in the block menu: ends the session of this block only. A durable session is
    /// detached and keeps running on the target; a normal SSH shell or a WSL program ends. The block
    /// stays; "Neu verbinden" (or Enter) starts it again.
    pub(crate) fn disconnect_block(&mut self, id: BlockId) {
        let Some(view) = self.blocks.term(&id) else {
            return;
        };
        if let Some(d) = view.durable().filter(|d| d.is_live()) {
            if d.is_attached() {
                d.detach_by_user();
            }
            return;
        }
        if let Some(s) = view.ssh.as_ref() {
            s.slot.close_shell();
        } else if let Some(t) = view.term.as_ref() {
            t.end();
        }
    }

    /// "Verbindung trennen": all blocks of the connection; asks first if several use it.
    pub(crate) fn request_disconnect(&mut self, id: BlockId) {
        let Some(key) = self.blocks.term(&id).and_then(BlockView::connection) else {
            return;
        };
        self.request_disconnect_key(key);
    }

    /// Closes connection `key`; asks first if several blocks use it.
    pub(crate) fn request_disconnect_key(&mut self, key: ConnectionKey) {
        // A restored command waiting for Enter counts as a terminal of the connection.
        let waiting = self.waiting_blocks().get(&key).copied().unwrap_or(0);
        let (terms, views) = (
            self.blocks_on(&key).len() + waiting,
            self.view_blocks_on(&key).len(),
        );
        if terms + views > 1 {
            self.win.disconnect = Some(crate::window::DisconnectConfirm {
                text: disconnect_text(&key, terms, views),
                keys: vec![key],
                open_many: None,
                seen: false,
            });
        } else {
            self.remote.disconnect(&key);
        }
    }

    /// "Alle trennen": every live connection; asks first if blocks use them.
    pub(crate) fn request_disconnect_all(&mut self, keys: Vec<ConnectionKey>) {
        let waiting = self.waiting_blocks();
        let blocks: usize = keys
            .iter()
            .map(|k| {
                self.blocks_on(k).len()
                    + self.view_blocks_on(k).len()
                    + waiting.get(k).copied().unwrap_or(0)
            })
            .sum();
        if blocks > 0 {
            let n = keys.len();
            self.win.disconnect = Some(crate::window::DisconnectConfirm {
                text: disconnect_all_text(n, blocks),
                keys,
                open_many: None,
                seen: false,
            });
        } else {
            for k in &keys {
                self.remote.disconnect(k);
            }
        }
    }

    // ----- tabs and windows -----------------------------------------------------------------

    /// New empty tab (no block, no process) in this window, activated.
    pub(crate) fn new_tab(&mut self) {
        let wid = self.win.id;
        let name = self.session.window(wid).map(|w| {
            let names: Vec<&str> = w.tabs.iter().map(|t| t.name.as_str()).collect();
            tabbar::next_tab_name(&names)
        });
        if self
            .session
            .add_empty_tab(wid, name.as_deref(), true)
            .is_ok()
        {
            self.win.scroll_to_active = true;
        }
    }

    pub(crate) fn start_rename(&mut self, tab: TabId) {
        if let Some(t) = self.session.tab(tab) {
            let name = crate::settings::tab_label(t.kind, &t.name);
            self.win.rename = Some(Rename::new(tab, &name));
        }
    }

    /// Opens a new window with one empty tab (no terminal: the start actions of the empty tab are
    /// the starting point). `from`: the window it was opened from (the new one gets its size,
    /// slightly offset).
    pub(crate) fn new_window(&mut self, from: Option<WindowId>) {
        let (window, _) = self
            .session
            .new_empty_window(Some(&tabbar::next_tab_name(&[])));
        let s = &self.config.settings.window;
        let mut size = vec2(s.width as f32, s.height as f32);
        let mut pos = None;
        if let Some(w) = from.and_then(|w| self.win_state(w)) {
            // A detached window is sized for its block: the new one gets the default size.
            if let Some(r) = w.screen.filter(|_| !self.window_is_detached(w.id)) {
                size = r.size();
            }
            // The position of a viewport is that of its outer frame (inner on X11).
            pos = w.placed().map(|r| r.min + vec2(CASCADE, CASCADE));
        }
        // A new window never reaches under the taskbar or off the monitor; the first one (no
        // position to cascade from) is centered and at most 90 % of the work area.
        let (size, pos) = crate::onscreen::place_window_now(pos, size, None, true);
        self.insert_window(WinState::new(window, size, pos));
    }

    /// Asks to close a block, tab, window or the program (closing rules: `closing.rs`). With
    /// terminals that ask (`window.confirm_close_terminal`), unsaved files or detached
    /// windows that close along, a question is shown in that window first.
    pub(crate) fn request_close(&mut self, target: CloseTarget) {
        // The program quits as soon as the durable sessions ended (`sessquit.rs`).
        if self.remote.quit_end.is_some() {
            return;
        }
        let Some(plan) = closing::plan(&self.session, target) else {
            return;
        };
        // Running transfers: asked first, on their own.
        let transfers = self.transfers.running_in(&plan.blocks);
        if transfers > 0 {
            let text = closing::transfer_text(transfers, &plan);
            if let Some(w) = self.win_state_mut(plan.window) {
                w.confirm = Some(Confirm {
                    plan,
                    text,
                    unsaved: Vec::new(),
                    // "Weiterlaufen lassen" (the last button) is the safe default.
                    cursor: 1,
                    seen: false,
                    durable: Vec::new(),
                    transfers,
                    detached_choice: false,
                    quit: None,
                    root: None,
                });
                return;
            }
        }
        self.request_close_plan(plan);
    }

    /// The other questions of closing (unsaved files, terminals, durable sessions, detached windows), then closing.
    pub(crate) fn request_close_plan(&mut self, plan: ClosePlan) {
        // The last main window with detached windows open: close all of them, keep them, or cancel.
        if closing::asks_detached_choice(&plan) {
            let text = closing::detached_text(&plan, &self.detached_entries(&plan.detached));
            if let Some(w) = self.win_state_mut(plan.window) {
                w.confirm = Some(Confirm {
                    plan,
                    text,
                    unsaved: Vec::new(),
                    cursor: 0,
                    seen: false,
                    durable: Vec::new(),
                    transfers: 0,
                    detached_choice: true,
                    quit: None,
                    root: None,
                });
                return;
            }
        }
        let unsaved = self.unsaved_files(&plan.blocks);
        // Listed once: when the choice was asked, the windows are known.
        let lists_detached = !plan.detached.is_empty() && !plan.detached_asked;
        let mode = self.config.settings.window.confirm_close_terminal;
        // Durable sessions: their own question; their programs keep running if wanted.
        let live = self.live_durable(&plan.blocks);
        let durable = if closing::asks_durable(&plan, &live) {
            live.clone()
        } else {
            Vec::new()
        };
        let terminals: Vec<closing::TermEntry> = self
            .terminal_entries(&plan.blocks)
            .into_iter()
            // The programs of a durable session do not end with its block or the program.
            .filter(|e| closing::asks(mode, &e.activity) && !live.contains(&e.block))
            .collect();
        if !unsaved.is_empty() || !terminals.is_empty() || lists_detached || !durable.is_empty() {
            let mut busy_text = match (&terminals[..], plan.target) {
                ([], _) => None,
                ([one], CloseTarget::Block(_)) => Some(closing::block_guard_text(one)),
                (list, _) => Some(closing::guard_text(&self.session, &plan, list)),
            };
            // Detached windows that close along are always listed, first.
            if lists_detached {
                let list = closing::detached_text(&plan, &self.detached_entries(&plan.detached));
                busy_text = Some(match busy_text {
                    Some(b) => closing::paragraphs(list, b),
                    None => list,
                });
            }
            if !durable.is_empty() {
                let titles: Vec<String> = durable.iter().map(|b| self.block_title(*b)).collect();
                let d = closing::durable_text(&titles, !unsaved.is_empty());
                busy_text = Some(match busy_text {
                    Some(b) => closing::paragraphs(b, d),
                    None => d,
                });
            }
            // Without unsaved files the question about sessions that run on is part of this one.
            if plan.quits && unsaved.is_empty() {
                let servers = self.sessions_running_on();
                if !servers.is_empty() {
                    let s = crate::sessquit::sessions_text(&servers);
                    let root = crate::sessquit::root_text(&servers);
                    let text = match busy_text {
                        Some(b) => closing::paragraphs(b, s),
                        None => s,
                    };
                    let mut plan = plan;
                    plan.sessions_asked = true;
                    // Programs end: a stray Enter must not do it.
                    let cursor = if terminals.is_empty() { 0 } else { 2 };
                    self.ask_sessions_on_quit(plan, (text, root), cursor);
                    return;
                }
            }
            let text = if unsaved.is_empty() {
                busy_text.unwrap_or_else(|| Text::data(""))
            } else {
                let names: Vec<String> = unsaved.iter().map(|u| u.1.clone()).collect();
                closing::unsaved_text(&plan, &names, busy_text)
            };
            let mut ids: Vec<BlockId> = unsaved.iter().map(|u| u.0).collect();
            ids.dedup();
            // Terminals that ask start on "Abbrechen" (the last button).
            let cursor = match (terminals.is_empty() && durable.is_empty(), ids.is_empty()) {
                (true, _) => 0,
                (false, true) if !durable.is_empty() => 2,
                (false, true) => 1,
                (false, false) => 2,
            };
            if let Some(w) = self.win_state_mut(plan.window) {
                w.confirm = Some(Confirm {
                    plan,
                    text,
                    unsaved: ids,
                    cursor,
                    seen: false,
                    durable,
                    transfers: 0,
                    detached_choice: false,
                    quit: None,
                    root: None,
                });
                return;
            }
        }
        self.close_or_ask_sessions(plan);
    }

    /// The terminal blocks among `blocks` with what they are doing (for the close question).
    fn terminal_entries(&self, blocks: &[BlockId]) -> Vec<closing::TermEntry> {
        let mut out = Vec::new();
        for b in blocks {
            let Some(tangram_layout::BlockSpec::Terminal { connection, .. }) =
                self.session.spec(*b)
            else {
                continue;
            };
            let Some(view) = self.blocks.term(b) else {
                continue;
            };
            out.push(closing::TermEntry {
                block: *b,
                title: self.block_title(*b),
                activity: closing::activity_of(view, connection),
            });
        }
        // The output of `tt view` while its command runs (or the pipe is open): the same question.
        for (b, programs) in self.running_commands(blocks) {
            out.push(closing::TermEntry {
                block: b,
                title: self.block_title(b),
                activity: closing::TermActivity::Running(programs),
            });
        }
        out
    }

    /// Kind and name of the block of each detached window in `windows`, for the close question.
    fn detached_entries(&self, windows: &[WindowId]) -> Vec<(Text, String)> {
        let mut out = Vec::new();
        for w in windows {
            let Some(win) = self.session.window(*w) else {
                continue;
            };
            for b in win.tabs.iter().flat_map(|t| t.blocks()) {
                // A file block says which view it shows (editor, table, ...).
                let chip = self.view_header(b).and_then(|h| h.kind_label);
                let kind = match self.session.spec(b) {
                    Some(s @ tangram_layout::BlockSpec::File { .. }) => {
                        chip.unwrap_or_else(|| closing::kind_label(s))
                    }
                    Some(s) => closing::kind_label(s),
                    None => t::closing::kind_block(),
                };
                out.push((kind, closing::plain_title(&self.block_title(b))));
            }
        }
        out
    }

    /// Closes without asking.
    pub(crate) fn close_now(&mut self, plan: ClosePlan) {
        // Worked out now: the question may have been open for a while (or waited for saving).
        let (last_window, detached) = match plan.target {
            // The detached windows stay: the window closes like any other.
            CloseTarget::Window(_) if plan.keep_detached => (false, Vec::new()),
            CloseTarget::Window(w) => (
                closing::closes_program(&self.session, w),
                closing::owned_detached(&self.session, w),
            ),
            _ => (false, Vec::new()),
        };
        if let CloseTarget::Block(b) = plan.target {
            self.close_block_now(b);
            return;
        }
        let closed = match plan.target {
            CloseTarget::Block(_) => return,
            CloseTarget::Window(_) if last_window => None,
            CloseTarget::App(_) => None,
            CloseTarget::Tab(tab) => Some(self.session.close_tab(tab)),
            CloseTarget::Window(w) => Some(self.session.close_window(w)),
        };
        let Some(closed) = closed else {
            // The program ends; the session keeps its windows so that they come back at the
            // next start (saved in `ui` before the shells end).
            self.quitting = true;
            return;
        };
        if let Ok(closed) = closed {
            self.drop_views(&closed.blocks);
            if let Some(w) = closed.window {
                // The viewport disappears when it is no longer shown.
                self.remove_window(w);
            }
            // Its detached windows close with it and do not come back.
            for d in detached {
                if let Ok(c) = self.session.close_window(d) {
                    self.drop_views(&c.blocks);
                    self.remove_window(d);
                }
            }
        }
    }

    /// Runs the entry the user chose in the app menu.
    pub(crate) fn run_menu(&mut self, cmd: MenuCmd, area: Rect, m: &Metrics, ppp: f32) {
        let wid = self.win.id;
        let opened = match cmd {
            MenuCmd::Action(id) | MenuCmd::Switch(id, _) => {
                if let Some(a) = Action::from_id(id) {
                    self.run_action(a, area, m, ppp);
                }
                return;
            }
            MenuCmd::CloseWindow => {
                self.request_close(CloseTarget::Window(wid));
                return;
            }
            MenuCmd::About => {
                self.win.about = true;
                return;
            }
            MenuCmd::Saved(c) => {
                self.run_saved(c, area, m, ppp);
                return;
            }
            MenuCmd::View(block, item) => {
                self.view_menu_item(block, item);
                return;
            }
            MenuCmd::Toggle(block, item, _) => {
                self.view_menu_item(block, item);
                // The open menu shows the new state.
                for row in &mut self.win.menu_rows {
                    if let Some(MenuCmd::Toggle(b, it, mark)) = &mut row.cmd
                        && (*b, *it) == (block, item)
                    {
                        mark.on = !mark.on;
                    }
                }
                return;
            }
            MenuCmd::OpenDirectory(from) => {
                self.open_directory_block(from, area, m, ppp);
                return;
            }
            MenuCmd::OpenSystem(from) => {
                self.open_system_block(from, area, m, ppp);
                return;
            }
            MenuCmd::OpenProcesses(from) => {
                self.open_processes_block(from, area, m, ppp);
                return;
            }
            MenuCmd::ChipClick(b, click) => {
                self.click_chip(b, click);
                return;
            }
            MenuCmd::DurableToggle(b) => {
                self.request_durable_toggle(b);
                return;
            }
            MenuCmd::DurableServer(i) => {
                self.choose_free_sessions(i);
                return;
            }
            MenuCmd::AdminTerminalHere(b) => {
                self.open_admin_terminal_here(b, area, m, ppp);
                return;
            }
            MenuCmd::Block(b, op) => {
                match op {
                    menu::BlockOp::SplitRight => {
                        self.split(Some(b), Direction::Right, area, m, ppp)
                    }
                    menu::BlockOp::SplitDown => self.split(Some(b), Direction::Down, area, m, ppp),
                    menu::BlockOp::Magnify => {
                        if let Some(t) = self.tab_mut() {
                            if t.magnified == Some(b) {
                                t.magnified = None;
                            } else {
                                let _ = t.set_magnified(Some(b));
                            }
                        }
                    }
                    // The whole block, with the questions of the close button.
                    menu::BlockOp::Close => self.close_block(b),
                    menu::BlockOp::Find | menu::BlockOp::Clear => {
                        if let Some(t) = self.tab_mut() {
                            let _ = t.focus(b);
                        }
                        let a = if op == menu::BlockOp::Find {
                            Action::Find
                        } else {
                            Action::Clear
                        };
                        self.run_action(a, area, m, ppp);
                    }
                    menu::BlockOp::Undock => self.detach_in_place(b),
                    menu::BlockOp::ToNewTab => {
                        self.move_block_to_new_tab(b, wid);
                    }
                    // Needs the egui context: done by the frame loop.
                    menu::BlockOp::Dock => self.win.dock_request = Some(b),
                }
                return;
            }
            MenuCmd::BlockDisconnect(b) => {
                self.disconnect_block(b);
                return;
            }
            MenuCmd::BlockReconnect(b) => {
                self.restart_block(b, m, ppp, area);
                return;
            }
            MenuCmd::FileTab(b, tab, op) => {
                self.run_file_tab_op(b, tab, op);
                return;
            }
            MenuCmd::DockFileBlock(from, into) => {
                self.dock_file_block(from, into);
                return;
            }
            // Greyed-out rows are never chosen; nothing to do if one gets here anyway.
            MenuCmd::Disabled(_) => return,
            // Opened and left by the menu itself (`Menu::own`), never reported.
            MenuCmd::Submenu(_) | MenuCmd::Back => return,
            MenuCmd::OpenSettings => menu::open_path(&self.config.paths.settings_file()),
            MenuCmd::OpenConfigDir => menu::open_path(&self.config.paths.config_dir),
        };
        if let Err(e) = opened {
            self.notify(NoticeSource::Config, true, e);
        }
    }

    // ----- actions ---------------------------------------------------------------------------

    pub(crate) fn copy(&mut self, id: Option<BlockId>) {
        let text = id
            .and_then(|id| self.blocks.term(&id))
            .and_then(|b| b.term.as_ref())
            .and_then(|t| t.selected_text());
        if let (Some(text), Some(cb)) = (text, self.clipboard.as_mut()) {
            let _ = cb.set_text(text);
        }
    }

    /// Pastes the clipboard into the terminal of block `id` (asking first if the paste protection
    /// says so, `pasteguard.rs`).
    pub(crate) fn paste(&mut self, id: Option<BlockId>) {
        let Some(id) = id.filter(|id| self.blocks.term(id).is_some_and(|b| b.term.is_some()))
        else {
            return;
        };
        if let Some(text) = self.clipboard.as_mut().and_then(|cb| cb.get_text().ok()) {
            self.request_paste(&[id], text);
        }
    }

    pub(crate) fn run_action(&mut self, action: Action, area: Rect, m: &Metrics, ppp: f32) {
        let focused = self.focused();
        fn term(app: &TangramApp) -> Option<&tangram_term::Terminal> {
            app.focused_view().and_then(|b| b.term.as_ref())
        }
        let wid = self.win.id;
        if self.in_detached_window() && !crate::undock::allowed_in_detached(action) {
            return; // the slim window of a detached block has no tabs
        }
        match action {
            Action::NewBlock => self.new_block(area, m, ppp),
            Action::Split(dir) => self.split(focused, dir, area, m, ppp),
            Action::CloseBlock => {
                if let Some(id) = focused {
                    self.close_block_by_key(id);
                }
            }
            Action::Magnify => {
                if let Some(t) = self.tab_mut() {
                    t.toggle_magnify();
                }
            }
            Action::FocusNumber(n) => {
                if let Some(t) = self.tab_mut() {
                    t.focus_number(n);
                }
            }
            Action::Focus(dir) => {
                if let Some(t) = self.tab_mut() {
                    t.focus_direction(dir, to_layout(area), GAP);
                }
            }
            Action::Copy => self.copy(focused),
            Action::Paste => self.paste(focused),
            Action::Clear => {
                if let Some(t) = term(self) {
                    t.clear();
                    // ConPTY keeps its own copy of the screen and repaints it when the block is
                    // resized, which would bring the cleared text back. A shell waiting at its
                    // prompt (OSC 133) is asked to clear itself (Ctrl+L: PSReadLine, readline), so
                    // ConPTY's buffer is emptied too; the typed input line is kept.
                    if t.prompt_state() == tangram_term::PromptState::Idle {
                        t.write_raw(b"\x0c");
                    }
                }
            }
            Action::ScrollTop => {
                if let Some(t) = term(self) {
                    t.scroll_to_top();
                }
            }
            Action::ScrollBottom => {
                if let Some(t) = term(self) {
                    t.scroll_to_bottom();
                }
            }
            Action::PageUp => {
                if let Some(t) = term(self) {
                    t.scroll_pages(1);
                }
            }
            Action::PageDown => {
                if let Some(t) = term(self) {
                    t.scroll_pages(-1);
                }
            }
            Action::ZoomIn => self.set_global_zoom((self.zoom * ZOOM_STEP).min(ZOOM_MAX)),
            Action::ZoomOut => self.set_global_zoom((self.zoom / ZOOM_STEP).max(ZOOM_MIN)),
            Action::ZoomReset => self.set_global_zoom(self.config.settings.window.zoom),
            Action::NewTab => self.new_tab(),
            Action::CloseTab => {
                if let Some(tab) = self.tab_id() {
                    self.request_close(CloseTarget::Tab(tab));
                }
            }
            Action::RenameTab => {
                if let Some(tab) = self.tab_id() {
                    self.start_rename(tab);
                }
            }
            Action::NextTab | Action::PrevTab | Action::GotoTab(_) => {
                if let Some(w) = self.session.window_mut(wid) {
                    match action {
                        Action::NextTab => w.next_tab(),
                        Action::PrevTab => w.prev_tab(),
                        Action::GotoTab(n) => w.activate_number(n),
                        _ => None,
                    };
                    self.win.scroll_to_active = true;
                }
            }
            Action::NewWindow => self.new_window(Some(wid)),
            Action::Quit => self.request_close(CloseTarget::App(wid)),
            Action::Menu => {
                self.win.menu = Some(Menu::new(&self.app_menu_rows()));
                self.win.menu_block = None;
            }
            Action::Sidebar => self.toggle_sidebar(),
            // In the full screen of an RDP block the window's own full screen key leaves it.
            Action::Fullscreen if self.win.rdp_full.is_some() => {
                self.win.rdp_full_cmd = Some(crate::rdpfull::FullCmd::Leave);
            }
            Action::Fullscreen => self.win.fullscreen_toggle = true,
            Action::RdpFullscreen => {
                if let Some(id) = focused {
                    self.rdp_full_toggle(id);
                }
            }
            // Always the list for a new terminal block, whatever block is active; the
            // settings tab ignores it.
            Action::ChooseShell => {
                if !self.settings_tab_active() {
                    self.open_new_block_picker(None);
                }
            }
            Action::EndSession => {
                if let Some(id) = focused {
                    self.end_session(id);
                }
            }
            Action::Disconnect => {
                if let Some(id) = focused {
                    self.request_disconnect(id);
                }
            }
            Action::Connections => self.open_connections_block(area, m, ppp),
            Action::Multiexec => self.toggle_multiexec(),
            Action::ArrangeBlocks => {
                if let Some(tab) = self.multiexec_tab() {
                    self.arrange_tab(tab, area);
                }
            }
            Action::DistributeBlocks => self.distribute_selected(area),
            Action::MergeTabs => self.merge_selected(area),
            Action::BlockToNewTab => {
                if let Some(id) = focused {
                    self.move_block_to_new_tab(id, self.win.id);
                }
            }
            Action::OpenDirectory => self.open_directory_block(focused, area, m, ppp),
            // Of the SSH machine if the active block is an SSH block.
            Action::OpenSystem => self.open_system_block(focused, area, m, ppp),
            Action::OpenProcesses => self.open_processes_block(focused, area, m, ppp),
            Action::Settings(section) => self.open_settings(section),
            Action::Find if self.settings_tab_active() => self.settings_find(),
            Action::Find => {
                if let Some(id) = focused {
                    match &mut self.win.search {
                        Some(bar) if bar.block == id => bar.focused = true,
                        _ => self.win.search = Some(SearchBar::new(id)),
                    }
                }
            }
            Action::BlockZoomIn | Action::BlockZoomOut | Action::BlockZoomReset => {
                if let Some(id) = focused {
                    self.set_block_zoom(id, |p| match action {
                        Action::BlockZoomIn => zoom::step_in(p),
                        Action::BlockZoomOut => zoom::step_out(p),
                        _ => zoom::reset(),
                    });
                }
            }
            Action::FileTabNext | Action::FileTabPrev => {
                if let Some(id) = focused {
                    self.file_tab_step(id, if action == Action::FileTabNext { 1 } else { -1 });
                }
            }
            Action::FileTabClose => {
                if let Some(id) = focused {
                    self.file_tab_close_active(id);
                }
            }
        }
    }

    /// Tells terminals about focus changes (focus reports, mode 1004): the focused block of the
    /// window that has the keyboard focus.
    pub(crate) fn report_focus(&mut self) {
        let now_focused = self
            .wins()
            .find(|w| w.focused)
            .and_then(|w| self.session.window(w.id))
            .and_then(|w| w.active())
            .and_then(|t| t.focused);
        if now_focused == self.reported_focus {
            return;
        }
        if let Some(t) = self
            .reported_focus
            .and_then(|id| self.blocks.term(&id))
            .and_then(|b| b.term.as_ref())
        {
            t.set_focus(false);
        }
        if let Some(t) = now_focused
            .and_then(|id| self.blocks.term(&id))
            .and_then(|b| b.term.as_ref())
        {
            t.set_focus(true);
        }
        self.reported_focus = now_focused;
        self.blink_start = Instant::now();
    }

    /// Returns when to look again (a started program is searched shortly after Enter).
    pub(crate) fn drain_terminal_events(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let mut wake: Option<Instant> = None;
        let mut cwds = Vec::new();
        for (id, b) in self.blocks.terms_mut() {
            let Some(t) = &b.term else {
                continue;
            };
            let events = t.drain_events();
            // Only local shells need the program (to translate MSYS paths); directories of
            // remote shells are not local paths.
            let program = t.command().map(|c| c.program.clone()).unwrap_or_default();
            let local = matches!(
                self.session.spec(*id),
                Some(BlockSpec::Terminal {
                    connection: Connection::Local,
                    ..
                })
            );
            for ev in events {
                match ev {
                    TermEvent::Title(title) => {
                        b.note_title(&title, now);
                        b.title = title;
                    }
                    TermEvent::Cwd(dir) if local => {
                        cwds.push((*id, shell_integration::resolve_cwd(dir, &program)));
                    }
                    // A path on the SSH machine: kept in the block only, for "Verzeichnis hier
                    // öffnen" there.
                    TermEvent::Cwd(dir) => {
                        if let Some(ssh) = &mut b.ssh {
                            ssh.cwd = Some(dir);
                        }
                    }
                    TermEvent::Exited(_)
                    | TermEvent::Disconnected(_)
                    | TermEvent::Bell
                    | TermEvent::ClipboardStore(_) => {}
                }
            }
            if let Some(t) = b.update_program(now, &self.waker) {
                wake = Some(wake.map_or(t, |w| w.min(t)));
            }
        }
        // Remember the working directory in the model (for "new terminal here" and saving).
        for (id, dir) in cwds {
            if let Some(BlockSpec::Terminal { cwd, .. }) = self.session.spec_mut(id) {
                *cwd = Some(dir);
            }
        }
        wake
    }
}

impl eframe::App for TangramApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if crate::glass::enabled() {
            // Transparent swap chain: every window paints its whole area itself (glass.rs);
            // what is not painted stays see-through.
            [0.0; 4]
        } else {
            // eframe's default (every window paints its whole area anyway).
            egui::Color32::from_rgba_unmultiplied(12, 12, 12, 180).to_normalized_gamma_f32()
        }
    }

    /// The root viewport is hidden; every session window is an immediate viewport shown from
    /// here (one process, one GPU device, one egui context).
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        crate::uiwait::begin_frame();
        // The system asked the program to end (SIGTERM/SIGHUP): no questions, the state is saved
        // as when the last window closes.
        if crate::termsig::requested() {
            self.quitting = true;
        }
        if self.quitting {
            // Save while the shells still run, then end (no window is shown any more).
            self.save_for_exit();
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
            return;
        }
        self.poll_config(&ctx);
        // Background opacity and blur, live for all windows.
        let w = &self.config.settings.window;
        crate::glass::apply(w.background_opacity, w.background_blur);
        self.poll_ssh();
        // RDP sessions: states, certificate questions, ends.
        self.poll_rdp();
        // Restored RDP blocks connecting by themselves at start (`window.connect_on_start`).
        if let Some(t) = self.poll_rdp_start(Instant::now()) {
            ctx.request_repaint_after_for(t, ViewportId::ROOT);
        }
        // Helpers of remote views: follow their connections, reload after a reconnect.
        self.poll_remote_views();
        if let Some(t) = self.drain_terminal_events() {
            ctx.request_repaint_after_for(
                t.saturating_duration_since(Instant::now()),
                ViewportId::ROOT,
            );
        }
        // Durable sessions: IDs into the specs, countdown of the reconnect bar.
        if let Some(t) = self.poll_durable() {
            ctx.request_repaint_after_for(
                t.saturating_duration_since(Instant::now()),
                ViewportId::ROOT,
            );
        }

        // Durable sessions without a block: the message when connecting and the chip of the status bar.
        if let Some(t) = self.poll_session_watch() {
            ctx.request_repaint_after_for(
                t.saturating_duration_since(Instant::now()),
                ViewportId::ROOT,
            );
        }

        let session = &self.session;
        self.transfers.poll(|b| session.locate_block(b).is_some());
        let ids: Vec<WindowId> = self.session.windows.iter().map(|w| w.id).collect();
        self.other_windows.retain(|id, _| ids.contains(id));
        self.poll_open_requests();
        self.prune_multiexec();
        for &wid in &ids {
            if !self.enter_window(wid) {
                continue;
            }
            let builder = self.win.builder(self.window_title(wid));
            let viewport = self.win.viewport;
            ctx.show_viewport_immediate(viewport, builder, |ui, _class| self.window_frame(ui));
            self.leave_window(wid);
        }
        // The RDP server's pointer as the system cursor: what a view over an RDP image claimed in this pass, or
        // the windows' own cursor again.
        crate::rdpcursor::end_pass();
        // Drag sources of closed windows are no more (dragsource.rs).
        let open: Vec<u64> = self.wins().map(|w| w.id.0).collect();
        crate::dragsource::retain(&open);
        // Windows opened during this frame are shown in the next one.
        if self.wins().any(|w| !ids.contains(&w.id)) {
            ctx.request_repaint_of(ViewportId::ROOT);
        }

        // Nothing magnified any more: the GPU memory of the blur goes back.
        if self
            .session
            .windows
            .iter()
            .all(|w| w.active().is_none_or(|t| t.magnified.is_none()))
        {
            self.backdrop.release();
        }
        self.drive_window_move(&ctx);
        self.finish_drag(&ctx);
        self.report_focus();
        // The local clipboard follows a focus change made in this pass at once.
        self.rdp_clip_poll();
        // After all windows ran their frame (a moved block is never missing in between): SSH connections no block
        // uses any more close. Not while the program ends (its blocks stay for the saved state).
        if !self.quitting {
            self.auto_disconnect();
        }
        if self.quitting {
            // The last window was closed during this frame: one more frame saves and quits.
            ctx.request_repaint_of(ViewportId::ROOT);
        } else if self.session.windows.is_empty() {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
        } else {
            self.save_state(&ctx);
        }
    }

    fn on_exit(&mut self) {
        // Normally already done when the last window closed; else (e.g. the system ends the
        // program) now, before the shells end.
        self.save_for_exit();
        // Running transfers stop and remove their temporary files.
        self.transfers.shutdown();
        // Ends all programs (dropping a terminal kills its process) and connections.
        self.dialogs.clear();
        self.blocks.end_terms();
        self.remote = Remote::default();
    }
}

/// Own fonts of the connections (`connections.toml`, `font_family`) other than the terminal
/// font `primary`, each once (ignoring case), in file order.
pub(crate) fn extra_font_families(config: &Config, primary: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for f in config
        .connections
        .own
        .ssh
        .iter()
        .filter_map(|e| e.font_family.as_deref())
        .map(str::trim)
        .filter(|f| !f.is_empty() && !f.eq_ignore_ascii_case(primary.trim()))
    {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(f)) {
            out.push(f.to_owned());
        }
    }
    out
}

/// The terminals whose text is saved for the next start. Not the shells as administrator: their output would be
/// readable on disk by any process of the user without admin rights.
fn terms<'a>(
    blocks: impl Iterator<Item = (&'a BlockId, &'a BlockView)> + Clone,
) -> impl Iterator<Item = (BlockId, &'a tangram_term::Terminal)> + Clone {
    blocks
        .filter(|(_, b)| b.admin.is_none())
        .filter_map(|(id, b)| b.term.as_ref().map(|t| (*id, t)))
}

impl TangramApp {
    /// End of a frame: hand changes to the background writer, show its errors.
    fn save_state(&mut self, ctx: &egui::Context) {
        let (errors, wait) = self.persist.tick(
            Instant::now(),
            &self.session,
            terms(self.blocks.terms()),
            &self.config.settings,
        );
        if let Some(e) = errors.into_iter().last() {
            // One notice is enough; a new error replaces the old one.
            self.notices
                .retain(|n| !(n.source == NoticeSource::State && n.error));
            // tangram-state's own wording (structured kinds).
            self.notify(NoticeSource::State, true, e);
        }
        if let Some(w) = wait {
            ctx.request_repaint_after_for(w, ViewportId::ROOT);
        }
    }

    fn save_for_exit(&mut self) {
        self.drop_gone_last_sessions();
        let dir = self.config.paths.state_dir.clone();
        self.remote
            .watch
            .leave_all(&dir, std::time::SystemTime::now());
        self.persist.shutdown(
            &self.session,
            terms(self.blocks.terms()),
            &self.config.settings,
        );
    }
}

/// What uses a connection, for the question before it is closed: "3 terminals and 2 views"
/// (view blocks of remote sources count).
fn users_text(terminals: usize, views: usize) -> Text {
    let t = (terminals > 0).then(|| t::app::terminals(terminals));
    let v = (views > 0).then(|| t::app::views(views));
    match (t, v) {
        (Some(t), Some(v)) => t::app::users_both(t, v),
        (Some(x), None) | (None, Some(x)) => x,
        (None, None) => t::app::no_block(),
    }
}

/// The question "Disconnect" when several blocks use the connection.
fn disconnect_text(key: &ConnectionKey, terminals: usize, views: usize) -> Text {
    t::app::disconnect_one(
        terminals + views,
        t::window::cancel(),
        t::app::connect(),
        key,
        users_text(terminals, views),
    )
}

/// The question "Disconnect all": `connections` live ones, used by `blocks` blocks.
fn disconnect_all_text(connections: usize, blocks: usize) -> Text {
    t::app::disconnect_all(
        connections,
        t::app::blocks_used(blocks),
        t::window::cancel(),
    )
}

/// Name of a block whose shell profile is unknown. The same word in both languages; it becomes the block's
/// name (a string kept with the block), so it is resolved once.
fn default_shell_name() -> String {
    t::app::shell().resolve()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_config::OwnSsh;
    use tangram_i18n::Lang;

    #[test]
    fn the_text_of_shells_as_administrator_is_never_saved() {
        let waker: tangram_term::Waker = Arc::new(|| {});
        let view = || {
            let mut c = if cfg!(windows) {
                tangram_term::CommandSpec::new("cmd.exe")
            } else {
                tangram_term::CommandSpec::new("sh")
            };
            c.args = if cfg!(windows) {
                vec!["/d".into(), "/c".into(), "exit".into()]
            } else {
                vec!["-c".into(), "true".into()]
            };
            BlockView::spawn_in(
                &block::LocalStart::Pty,
                c,
                "X".into(),
                tangram_term::TermSize::default(),
                tangram_term::TermOptions::default(),
                Arc::clone(&waker),
                &tangram_term::History::default(),
            )
        };
        let mut admin = view();
        admin.admin = Some(crate::admin::AdminState::new(crate::admin::Phase::Running));
        let blocks: BTreeMap<BlockId, BlockView> = [(BlockId(1), view()), (BlockId(2), admin)]
            .into_iter()
            .collect();
        assert!(blocks.values().all(|b| b.term.is_some()));
        let saved: Vec<BlockId> = terms(blocks.iter()).map(|(id, _)| id).collect();
        assert_eq!(saved, [BlockId(1)]);
    }

    #[test]
    fn disconnect_question_counts_terminals_and_views() {
        let de = |t: Text| t.resolve_in(Lang::De);
        assert_eq!(de(users_text(3, 2)), "3 Terminals und 2 Ansichten");
        assert_eq!(de(users_text(1, 1)), "1 Terminal und 1 Ansicht");
        assert_eq!(de(users_text(2, 0)), "2 Terminals");
        assert_eq!(de(users_text(0, 4)), "4 Ansichten");
        let key = ConnectionKey::of(&tangram_ssh::HostParams::new("web"));
        let t = de(disconnect_text(&key, 1, 2));
        assert!(t.contains("1 Terminal und 2 Ansichten nutzen diese Verbindung"));
        let en = disconnect_text(&key, 1, 2).resolve_in(Lang::En);
        assert!(
            en.contains("1 terminal and 2 views use this connection"),
            "{en}"
        );
        assert_eq!(users_text(1, 0).resolve_in(Lang::En), "1 terminal");
    }

    #[test]
    fn disconnect_all_counts_connections_and_blocks() {
        let text = |c, b, l| disconnect_all_text(c, b).resolve_in(l);
        let one = text(1, 1, Lang::En);
        assert!(
            one.starts_with("Disconnect 1 connection?\nUsed by 1 block;"),
            "{one}"
        );
        let many = text(2, 3, Lang::En);
        assert!(
            many.starts_with("Disconnect all 2 connections?\nUsed by 3 blocks;"),
            "{many}"
        );
        let one = text(1, 3, Lang::De);
        assert!(
            one.starts_with("1 Verbindung trennen?\nGenutzt von 3 Blöcken;"),
            "{one}"
        );
        let many = text(2, 1, Lang::De);
        assert!(
            many.starts_with("Alle 2 Verbindungen trennen?\nGenutzt von 1 Block;"),
            "{many}"
        );
    }

    #[test]
    fn notices_follow_the_language() {
        // A stored notice is resolved when drawn: switching the language changes it too.
        let n = Notice {
            id: 1,
            source: NoticeSource::Fonts,
            error: false,
            text: fonts::missing_font_warning("Nope", Some("Consolas")),
            expires: None,
            action: None,
            chip: None,
        };
        let en = tangram_i18n::with_language(Lang::En, || n.text.resolve());
        let de = tangram_i18n::with_language(Lang::De, || n.text.resolve());
        assert!(en.starts_with("Font “Nope” not found"), "{en}");
        assert!(de.starts_with("Schriftart „Nope“ nicht gefunden"), "{de}");
    }

    #[test]
    fn extra_fonts_come_from_the_connections() {
        let dir = std::env::temp_dir().join("tangram-app-test-extra-fonts");
        let mut config = Config::defaults(&tangram_config::Paths::in_home(&dir));
        let entry = |name: &str, font: Option<&str>| OwnSsh {
            name: name.into(),
            font_family: font.map(Into::into),
            ..OwnSsh::default()
        };
        config.connections.own.ssh = vec![
            entry("a", Some("Consolas")),
            entry("b", Some(" consolas ")),
            entry("c", None),
            entry("d", Some("Cascadia Mono")),
            entry("e", Some("Lucida Console")),
        ];
        assert_eq!(
            extra_font_families(&config, "cascadia mono"),
            ["Consolas", "Lucida Console"]
        );
    }
}

#[cfg(test)]
#[path = "app_tests.rs"]
mod app_tests;
