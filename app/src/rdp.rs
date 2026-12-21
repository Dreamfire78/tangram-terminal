//! RDP blocks: one remote desktop session per block of kind
//! [`BlockSpec::Rdp`](tangram_layout::BlockSpec::Rdp).
//!
//! The state of every RDP block lives here, in [`RdpBlocks`] of the app, keyed by block id (a
//! subsystem of its own, not in `blockstate.rs`): the block's view (`view/rdp.rs`) draws it, the dialogs (certificate, login), the block menu,
//! the connections block and the status bar reach it without the view.
//!
//! # Life of a block
//!
//! - A block starts **idle** ("Verbinden"): after a restart of the program and after the session ended (with
//!   the reason, `docs/requirements.md` §7). It connects on a click on "Verbinden", on Enter, or on "Neu
//!   verbinden" in the block menu. A block opened from the connections block connects at once (the user just
//!   chose "Verbinden" there): its connection name is in [`RdpBlocks::autoconnect`] until the view is made.
//! - Connecting asks for user name and password first (dialog over the block; the password is not kept), then
//!   [`tangram_rdp::RdpClient::connect`]. The session's events are polled every frame ([`TangramApp::poll_rdp`]),
//!   also for blocks in hidden tabs: an unknown or changed certificate opens its dialog, the end of the session
//!   makes the block idle again.
//! - Closing the block drops the session handle: `tangram-rdp` disconnects cleanly in the background.
//!
//! Pins of server certificates are kept in `rdp_known_hosts.toml` in the configuration folder (like
//! `~/.ssh/known_hosts`), the RDS license cache `rdp_licenses.toml` in the state folder.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use tangram_i18n::{Text, t};
use tangram_layout::BlockId;
use tangram_rdp::{
    ConnectOptions, DesktopSize, DisconnectReason, KnownHosts, LicenseStore, Password, RdpClient,
    RdpEvent, RdpSession, ResizeSupport, SessionState, SharedFrame,
};

pub(crate) mod text;

use crate::app::{NoticeSource, TangramApp};
use crate::prompt::{Dialog, DialogKind, Form, FormAction, RdpRemember};
use crate::rdpcred::{LoginAttempt, PasswordSource};

/// Desktop size before the block was ever drawn (physical pixels).
const DEFAULT_SIZE: DesktopSize = DesktopSize {
    width: 1024,
    height: 768,
    scale_percent: 100,
};

/// All RDP blocks of the program and the runtime of their sessions.
#[derive(Default)]
pub(crate) struct RdpBlocks {
    /// Started with the first connect (no thread, no network before).
    pub(crate) client: Option<RdpClient>,
    pub blocks: BTreeMap<BlockId, RdpBlock>,
    /// Connection names of blocks being opened by "Verbinden" in the connections block: they connect at once.
    pub autoconnect: BTreeSet<String>,
    /// Entries of typed `rdp://...` targets that are not in `connections.toml` yet; the blocks use them
    /// like entries of the file.
    pub typed: BTreeMap<String, tangram_config::OwnRdp>,
    /// Names of `typed` that are saved once a session of theirs is up.
    pub remember: BTreeSet<String>,
    /// The program draws with a software adapter (WARP): image uploads are bundled, the wheel is
    /// not smoothed (`direct_wheel.rs`) and the cursor waits for the echo (`cursor_hold.rs`).
    pub software: bool,
    /// Stored passwords the server refused: the next connect asks instead of sending them again.
    pub rejected: crate::rdpcred::Rejected,
    /// Passwords typed into the editor without "merken": each is for the next connection attempt only.
    pub one_shot_passwords: crate::rdpcred::OneShotPasswords,
    /// Text clipboard shared by all sessions.
    pub clip: crate::rdpclip::ClipSync,
    /// Sign-ins ([`crate::rdpstart::login_key`]) the server refused at program start: the other restored blocks
    /// of them do not send the password again.
    pub refused_logins: BTreeSet<String>,
    /// Restored blocks wait to connect by themselves (`window.connect_on_start`): since when, and whether the
    /// windows were drawn once since then.
    pub start: Option<(std::time::Instant, bool)>,
}

/// One RDP block.
pub(crate) struct RdpBlock {
    /// Name of the `[[rdp]]` entry.
    pub connection: String,
    pub phase: Phase,
    /// Size of the block's body in physical pixels and the monitor's scale, as last drawn (used when a
    /// connection starts outside of drawing, e.g. from a dialog).
    pub size: DesktopSize,
    /// Connect at the next frame (opened by "Verbinden" in the connections block).
    pub connect_soon: bool,
    /// Texture and pointer of the view (`view/rdp.rs`); new for every session.
    pub render: crate::view::rdp::Render,
    /// How the running login got its password; settled when the session is up or has failed.
    pub attempt: Option<LoginAttempt>,
    /// The automatic connect at program start (`rdpstart.rs`).
    pub auto: crate::rdpstart::Auto,
    /// The view drew the block at least once (`size` is measured, not estimated).
    pub painted: bool,
}

/// Where a block stands.
pub(crate) enum Phase {
    /// Not connected: "Connect". `reason`: why the last session ended (a [`Text`], resolved when drawn, so it
    /// follows the language), `None` before the first one;
    /// `error`: the session ended by a failure (shown as an error), not by "Disconnect".
    /// `first`: the button reads "Connect", not "Reconnect" (the user logged off in the session, or a restored
    /// block that did not connect by itself at start says why).
    Idle {
        reason: Option<Text>,
        error: bool,
        first: bool,
    },
    /// A session exists (connecting, waiting for the certificate decision, logging in or connected).
    Live(Box<Live>),
}

/// A running session.
pub(crate) struct Live {
    pub session: Arc<RdpSession>,
    pub frame: Arc<SharedFrame>,
    /// Last state seen by [`TangramApp::poll_rdp`].
    pub state: SessionState,
    pub resize: ResizeSupport,
    /// `host:port` for texts.
    pub target: String,
    /// The desktop size last asked for (initial size or `resize`).
    pub requested: DesktopSize,
    /// The text clipboard is shared with this session (`[[rdp]] clipboard`).
    pub clipboard: bool,
    /// The navigation keys go to the session (`[[rdp]] send_navigation_keys`).
    pub send_navigation: bool,
    /// The session runs with the insecure legacy encryption (RC4 without TLS): the block says so as long as
    /// it lives.
    pub legacy: bool,
}

impl RdpBlock {
    fn new(connection: String) -> Self {
        Self {
            connection,
            phase: Phase::Idle {
                reason: None,
                error: false,
                first: false,
            },
            size: DEFAULT_SIZE,
            connect_soon: false,
            render: Default::default(),
            attempt: None,
            auto: crate::rdpstart::Auto::Off,
            painted: false,
        }
    }

    /// The session, if one runs.
    pub fn live(&self) -> Option<&Live> {
        match &self.phase {
            Phase::Live(l) => Some(l),
            Phase::Idle { .. } => None,
        }
    }

    /// Connected and showing the desktop.
    pub fn connected(&self) -> bool {
        self.live()
            .is_some_and(|l| matches!(l.state, SessionState::Connected(_)))
    }
}

/// The link state of a block for overviews.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RdpLink {
    Idle,
    Busy,
    Up,
}

impl RdpLink {
    fn of(b: &RdpBlock) -> Self {
        match b.live().map(|l| &l.state) {
            None | Some(SessionState::Disconnected(_)) => RdpLink::Idle,
            Some(SessionState::Connected(_)) => RdpLink::Up,
            Some(_) => RdpLink::Busy,
        }
    }
}

/// RDP blocks of one connection, for the "Offen" list of the connections block.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RdpInfo {
    /// `host:port` (or the reason why the entry cannot be used).
    pub detail: String,
    pub blocks: usize,
    /// Blocks with a session that is connected.
    pub up: usize,
    /// Blocks with a session that is being set up.
    pub busy: usize,
}

/// User name and domain as typed: `DOMAIN\user` is split, `user@domain` stays (the server resolves it),
/// otherwise the domain of the entry.
pub(crate) fn split_user(typed: &str, entry_domain: Option<&str>) -> (String, Option<String>) {
    let typed = typed.trim();
    if let Some((d, u)) = typed.split_once('\\')
        && !d.is_empty()
    {
        return (u.to_owned(), Some(d.to_owned()));
    }
    let domain = entry_domain
        .map(str::trim)
        .filter(|d| !d.is_empty() && !typed.contains('@'))
        .map(str::to_owned);
    (typed.to_owned(), domain)
}

/// The user name shown in the login dialog (and used with a stored password): `DOMAIN\user` when the
/// entry has a domain.
fn login_user(user: &str, domain: Option<&str>) -> String {
    let user = user.trim();
    match domain.map(str::trim) {
        Some(d) if !d.is_empty() && !user.is_empty() && !user.contains(['\\', '@']) => {
            format!("{d}\\{user}")
        }
        _ => user.to_owned(),
    }
}

/// Keyboard layout id sent to the server: the entry's (`server` = 0), for `auto` the system's.
fn keyboard_layout(entry: &tangram_config::OwnRdp) -> u32 {
    entry.keyboard().id().unwrap_or_else(system_keyboard_layout)
}

/// The keyboard layout the user types with in tangram: the active layout of the UI thread (connecting happens
/// in the foreground window, which is ours; with "a different input method per app window" this is the one of
/// Tangram) as its layout id (KLID: 0x00000407 German, 0x00000807 Swiss German, 0x00010407 German IBM). The low
/// word of the HKL would be the input language, not the layout (English language with a German keyboard:
/// 0x0409).
#[cfg(windows)]
fn system_keyboard_layout() -> u32 {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyboardLayout, GetKeyboardLayoutNameW,
    };
    let mut name = [0u16; 9]; // KL_NAMELENGTH
    // SAFETY: `name` has room for the 8 hex digits and the terminating zero.
    if unsafe { GetKeyboardLayoutNameW(name.as_mut_ptr()) } != 0
        && let Some(id) = parse_klid(&String::from_utf16_lossy(&name))
    {
        return id;
    }
    // SAFETY: no preconditions; thread 0 = the calling thread.
    let hkl = unsafe { GetKeyboardLayout(0) };
    (hkl as usize & 0xFFFF) as u32
}

/// A layout id from `GetKeyboardLayoutNameW` ("00000407"); own layouts (KLID "A0000407", made with the
/// Keyboard Layout Creator) are unknown to the server: their language id instead.
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_klid(text: &str) -> Option<u32> {
    let v = u32::from_str_radix(text.trim_end_matches('\0'), 16).ok()?;
    match v {
        0 => None,
        v if v & 0xF000_0000 != 0 => Some(v & 0xFFFF),
        v => Some(v),
    }
}

/// Linux: the desktop's XKB layout as a layout id, else the locale's (`kbdlayout.rs`).
#[cfg(unix)]
fn system_keyboard_layout() -> u32 {
    crate::kbdlayout::system_layout()
}

/// Elsewhere the server chooses.
#[cfg(not(any(windows, unix)))]
fn system_keyboard_layout() -> u32 {
    0
}

impl RdpBlocks {
    /// The entry for a typed `rdp://[user@]host[:port]`: the one of `connections.toml` (`saved`, or an
    /// unsaved one typed before) for the same host, port, user and domain, else a new one with a free name. A new
    /// entry is saved with the first successful connection ([`RdpBlocks::take_unsaved`]). `None`: not a valid
    /// target.
    pub(crate) fn typed_entry(
        &mut self,
        saved: &[tangram_config::OwnRdp],
        input: &str,
    ) -> Option<String> {
        let target = tangram_config::parse_rdp_target(input).ok()?;
        if let Some(e) = saved
            .iter()
            .chain(self.typed.values())
            .find(|e| e.is_target(&target))
        {
            return Some(e.name.clone());
        }
        let taken: Vec<&str> = self.typed.keys().map(String::as_str).collect();
        let entry = tangram_config::OwnRdp::for_target(saved, &taken, &target);
        let name = entry.name.clone();
        self.remember.insert(name.clone());
        self.typed.insert(name.clone(), entry);
        Some(name)
    }

    /// The typed entry `name` if it still has to be saved (once: the next call gives `None`).
    fn take_unsaved(&mut self, name: &str) -> Option<tangram_config::OwnRdp> {
        if !self.remember.remove(name) {
            return None;
        }
        self.typed.get(name).cloned()
    }

    /// Forgets typed entries that `connections.toml` has now.
    fn drop_saved_typed(&mut self, saved: &[tangram_config::OwnRdp]) {
        let remember = &self.remember;
        self.typed
            .retain(|n, _| remember.contains(n) || !saved.iter().any(|e| e.name == *n));
    }
}

impl TangramApp {
    /// The `[[rdp]]` entry `name`.
    fn rdp_entry(&self, name: &str) -> Option<tangram_config::OwnRdp> {
        self.config
            .connections
            .find_rdp(name)
            .filter(|e| e.name == name)
            .or_else(|| self.rdp.typed.get(name).cloned())
    }

    /// The entry for a typed `rdp://[user@]host[:port]`, see [`RdpBlocks::typed_entry`].
    pub(crate) fn rdp_typed_entry(&mut self, input: &str) -> Option<String> {
        self.rdp.typed_entry(&self.config.connections.rdp(), input)
    }

    /// A session of `name` is up: a typed target is saved to `connections.toml` now (never before).
    fn rdp_remember_typed(&mut self, name: &str) {
        let Some(entry) = self.rdp.take_unsaved(name) else {
            return;
        };
        if let Err(e) = tangram_config::remember_rdp(&self.config.paths, &entry) {
            let text = t::rdp::not_remembered(
                e.text(),
                Text::data(tangram_config::putty::display_name(name).to_owned()),
            );
            self.notify(NoticeSource::Connection, true, text);
        }
    }

    /// The host of entry `name` or why it cannot be used.
    fn rdp_host(&self, name: &str) -> Result<(tangram_config::OwnRdp, String), Text> {
        let Some(entry) = self.rdp_entry(name) else {
            return Err(t::rdp::no_entry(Text::data(
                tangram_config::putty::display_name(name).to_owned(),
            )));
        };
        let host = entry.host.as_deref().map(str::trim).unwrap_or_default();
        if host.is_empty() {
            return Err(t::rdp::no_host(Text::data(
                tangram_config::putty::display_name(name).to_owned(),
            )));
        }
        let host = host.to_owned();
        Ok((entry, host))
    }

    /// Makes sure block `id` has its state (view creation). A block opened by "Verbinden" in the connections
    /// block connects at once.
    pub(crate) fn rdp_attach(&mut self, id: BlockId, connection: &str) {
        let auto = self.rdp.autoconnect.remove(connection);
        let b = self
            .rdp
            .blocks
            .entry(id)
            .or_insert_with(|| RdpBlock::new(connection.to_owned()));
        if b.connection != connection {
            *b = RdpBlock::new(connection.to_owned());
        }
        b.connect_soon |= auto;
    }

    /// The block is gone: its session ends (dropping the handle disconnects cleanly in the background), its
    /// dialogs go (an open certificate question is rejected).
    pub(crate) fn rdp_close(&mut self, id: BlockId) {
        let name = self.rdp.blocks.remove(&id).map(|b| b.connection);
        // A typed target that never connected is forgotten with its last block.
        if let Some(name) = name
            && self.rdp.remember.contains(&name)
            && !self.rdp.blocks.values().any(|b| b.connection == name)
        {
            self.rdp.remember.remove(&name);
            self.rdp.typed.remove(&name);
        }
        self.rdp_drop_dialogs(id);
    }

    fn rdp_drop_dialogs(&mut self, id: BlockId) {
        self.dialogs
            .retain(|d| d.block != id || !is_rdp_kind(&d.kind));
    }

    /// Whether dialog `idx` belongs to an RDP block.
    pub(crate) fn is_rdp_dialog(&self, idx: usize) -> bool {
        self.dialogs.get(idx).is_some_and(|d| is_rdp_kind(&d.kind))
    }

    /// "Verbinden" (button, Enter, block menu): asks for the login, then connects. A running session is
    /// replaced (its handle is dropped: clean disconnect in the background).
    pub(crate) fn rdp_connect(&mut self, id: BlockId) {
        let Some(b) = self.rdp.blocks.get_mut(&id) else {
            return;
        };
        // The user connects: an automatic connect at start that did not run yet is dropped.
        b.auto = crate::rdpstart::Auto::Off;
        let name = b.connection.clone();
        let (entry, host) = match self.rdp_host(&name) {
            Ok(v) => v,
            Err(e) => {
                self.rdp_set_idle(id, Some(e), true, false);
                return;
            }
        };
        if self.dialog_of(id).is_some() {
            // A question over the block is open already (e.g. the login): it stays.
            return;
        }
        let target = crate::prompt::rdp_target(&host, entry.port_or_default());
        // `password_secret` or a remembered password logs in without asking; a missing secret
        // or an unreadable store is shown instead of silently asking.
        let store = self.remote.secrets.store();
        // A password typed into the editor without "merken" is for this attempt only: it is taken out (and
        // wiped once used), whatever happens next; any later connect, a reconnect included, asks again.
        let one_shot = self.rdp.one_shot_passwords.take(&name);
        let creds = match crate::rdpcred::rdp_credentials(&entry, store.as_deref(), one_shot) {
            Ok(c) => c,
            Err(e) => {
                self.rdp_set_idle(id, Some(e), true, false);
                return;
            }
        };
        let user = login_user(&creds.user, creds.domain.as_deref());
        // A stored password the server refused is not sent again: the dialog asks.
        let refused = crate::rdpcred::refused_source(&self.rdp.rejected, &name);
        if refused == Some(PasswordSource::OneShot) {
            // That password is gone: the dialog says once why it asks.
            self.rdp.rejected.remove(&name);
        }
        if let Some(pw) = creds
            .password
            .filter(|_| !user.is_empty() && refused.is_none())
        {
            self.rdp_start(
                id,
                &user,
                Password::new(pw.as_str()),
                LoginAttempt::stored(creds.source),
            );
            return;
        }
        let (remember, error) = login_dialog_offer(refused, store.is_some(), &entry);
        let key = rdp_dialog_key(&name, &entry, &host);
        // The form holds the text as a string (`connview/rdp_form.rs` converts it).
        let form = Form::rdp_login(&name, &target, &user, remember, error);
        let did = self.next_dialog;
        self.next_dialog += 1;
        self.dialogs
            .push(Dialog::rdp(did, id, key, DialogKind::RdpLogin, form));
        (self.waker)();
    }

    /// Program start with `window.connect_on_start`: every RDP block of the restored session connects by itself,
    /// once, without asking (`rdpstart.rs`). Nothing happens before the windows were drawn.
    pub(crate) fn rdp_mark_start(&mut self) {
        let mut any = false;
        for b in self.rdp.blocks.values_mut() {
            b.auto = crate::rdpstart::Auto::Pending;
            any = true;
        }
        if any {
            self.rdp.start = Some((std::time::Instant::now(), false));
        }
    }

    /// Each frame, before the windows: starts the pending automatic connects whose window is ready. Returns when
    /// to look again (a window that opens maximized is not yet).
    pub(crate) fn poll_rdp_start(
        &mut self,
        now: std::time::Instant,
    ) -> Option<std::time::Duration> {
        let (since, drawn) = self.rdp.start?;
        if !drawn {
            // The windows draw in this frame for the first time: the blocks they show measure their size.
            self.rdp.start = Some((since, true));
            return Some(std::time::Duration::ZERO);
        }
        let pending: Vec<BlockId> = self
            .rdp
            .blocks
            .iter()
            .filter(|(_, b)| b.auto == crate::rdpstart::Auto::Pending)
            .map(|(id, _)| *id)
            .collect();
        if pending.is_empty() {
            self.rdp.start = None;
            return None;
        }
        let elapsed = now.saturating_duration_since(since);
        let mut again = None;
        for id in pending {
            let place = self.session.locate_block(id).and_then(|(wid, tab)| {
                let ws = self.win_state(wid)?;
                Some((ws, tab))
            });
            let ready = place.is_some_and(|(ws, _)| {
                crate::rdpstart::window_ready(
                    ws.hit.area.is_positive(),
                    ws.initial_maximized,
                    ws.maximized,
                    elapsed,
                )
            }) || elapsed >= crate::rdpstart::SETTLE;
            if !ready {
                again = Some(std::time::Duration::from_millis(100));
                continue;
            }
            // A block in a hidden tab: the size its tab gives it in its window.
            let estimate = place.and_then(|(ws, tab)| {
                let rect = self
                    .session
                    .tab(tab)?
                    .compute(crate::app::to_layout(ws.hit.area), crate::app::GAP)
                    .0
                    .into_iter()
                    .find(|(b, _)| *b == id)
                    .map(|(_, r)| crate::app::from_layout(r))?;
                crate::rdpstart::body_size(rect, ws.ppp)
            });
            if let Some(b) = self.rdp.blocks.get_mut(&id)
                && !b.painted
                && let Some(size) = estimate
            {
                b.size = size;
            }
            self.rdp_connect_auto(id);
        }
        again
    }

    /// The automatic connect of block `id` at start: like "Verbinden", but it never asks and sends a stored
    /// password only once per sign-in (`rdpstart.rs`). Otherwise the block waits and says why.
    fn rdp_connect_auto(&mut self, id: BlockId) {
        use crate::rdpstart::{Auto, Step};
        let Some(name) = self.rdp.blocks.get(&id).map(|b| b.connection.clone()) else {
            return;
        };
        let hold_with = |app: &mut Self, text: Text, error: bool| {
            if let Some(b) = app.rdp.blocks.get_mut(&id) {
                b.auto = Auto::Off;
            }
            app.rdp_set_idle(id, Some(text), error, true);
        };
        let entry = match self.rdp_host(&name) {
            Ok((entry, _)) => entry,
            Err(e) => return hold_with(self, e, true),
        };
        if self.dialog_of(id).is_some() {
            if let Some(b) = self.rdp.blocks.get_mut(&id) {
                b.auto = Auto::Off;
            }
            return;
        }
        let key = crate::rdpstart::login_key(&entry);
        let in_flight = self
            .rdp
            .blocks
            .iter()
            .any(|(other, b)| *other != id && b.auto == Auto::Running(key.clone()));
        let refused_here = crate::rdpcred::refused_source(&self.rdp.rejected, &name);
        match crate::rdpstart::first_step(&key, refused_here, &self.rdp.refused_logins, in_flight) {
            // Settled by the other block's events; this one stays pending.
            Step::Wait => return,
            Step::Hold(h) => return hold_with(self, h.text(), false),
            Step::Go => {}
        }
        let store = self.remote.secrets.store();
        // A password typed into the editor without "merken" is not used: it is for an attempt the user starts.
        let creds = match crate::rdpcred::rdp_credentials(&entry, store.as_deref(), None) {
            Ok(c) => c,
            Err(e) => return hold_with(self, e, true),
        };
        let user = login_user(&creds.user, creds.domain.as_deref());
        if let Err(h) = crate::rdpstart::credentials_step(&creds, &user) {
            return hold_with(self, h.text(), false);
        }
        let Some(pw) = creds.password else {
            return;
        };
        if let Some(b) = self.rdp.blocks.get(&id) {
            crate::rdptrace::rdp_trace!(
                "automatic connect at start: block {} {}x{} at {}%, measured {}",
                id.0,
                b.size.width,
                b.size.height,
                b.size.scale_percent,
                b.painted
            );
        }
        self.rdp_start(
            id,
            &user,
            Password::new(pw.as_str()),
            LoginAttempt::stored(creds.source),
        );
        if let Some(b) = self.rdp.blocks.get_mut(&id)
            && b.live().is_some()
        {
            b.auto = Auto::Running(key);
        } else if let Some(b) = self.rdp.blocks.get_mut(&id) {
            b.auto = Auto::Off;
        }
    }

    /// Starts the session of block `id` with these credentials.
    fn rdp_start(
        &mut self,
        id: BlockId,
        typed_user: &str,
        password: Password,
        mut attempt: LoginAttempt,
    ) {
        let Some(name) = self.rdp.blocks.get(&id).map(|b| b.connection.clone()) else {
            return;
        };
        let (entry, host) = match self.rdp_host(&name) {
            Ok(v) => v,
            Err(e) => {
                self.rdp_set_idle(id, Some(e), true, false);
                return;
            }
        };
        if self.rdp.client.is_none() {
            match RdpClient::new() {
                Ok(c) => self.rdp.client = Some(c),
                Err(e) => {
                    self.rdp_set_idle(
                        id,
                        Some(t::rdp::start_failed(Text::data(e.to_string()))),
                        true,
                        false,
                    );
                    return;
                }
            }
        }
        let Some(client) = &self.rdp.client else {
            return;
        };
        if tangram_config::is_linked_id(&entry.name) {
            // Remembered for the target the password goes to now (with the user typed into the dialog).
            let mut sent = entry.clone();
            if !typed_user.trim().is_empty() {
                sent.user = Some(typed_user.trim().to_owned());
            }
            attempt.secret_name = Some(tangram_config::rdp_secret_name(&sent));
        }
        let paths = &self.config.paths;
        let known = KnownHosts::new(paths.rdp_known_hosts_file());
        let mut o = connect_options(&entry, &host, typed_user, password, known);
        o.keyboard_layout = keyboard_layout(&entry);
        o.licenses = Some(LicenseStore::new(paths.rdp_licenses_file()));
        let size = self.rdp.blocks.get(&id).map_or(DEFAULT_SIZE, |b| b.size);
        o.size = size;
        if o.clipboard {
            crate::rdpclip::watch(Arc::clone(&self.waker));
        }
        let waker: tangram_rdp::Waker = Arc::clone(&self.waker);
        let frame = SharedFrame::new(Arc::clone(&waker));
        let sink: Arc<dyn tangram_rdp::FrameSink> = frame.clone();
        let session = client.connect(o, sink, waker);
        let live = Live {
            session: Arc::new(session),
            frame,
            state: SessionState::Connecting,
            resize: ResizeSupport::Pending,
            target: crate::prompt::rdp_target(&host, entry.port_or_default()),
            requested: size,
            clipboard: entry.clipboard_enabled(),
            send_navigation: entry.send_navigation(),
            legacy: false,
        };
        // The dialogs of the old session (if any) answer nobody any more.
        self.rdp_drop_dialogs(id);
        // A new session starts with an empty clipboard.
        self.rdp.clip.ended(id);
        if let Some(b) = self.rdp.blocks.get_mut(&id) {
            b.phase = Phase::Live(Box::new(live));
            b.render = Default::default();
            b.attempt = Some(attempt);
        }
    }

    /// The block becomes idle ("Verbinden") with `reason`; a session is dropped.
    fn rdp_set_idle(&mut self, id: BlockId, reason: Option<Text>, error: bool, first: bool) {
        self.rdp_drop_dialogs(id);
        if let Some(b) = self.rdp.blocks.get_mut(&id) {
            b.phase = Phase::Idle {
                reason,
                error,
                first,
            };
            b.render = Default::default();
            b.attempt = None;
        }
        (self.waker)();
    }

    /// "Trennen": ends the session cleanly (the Windows session keeps running on the server, like closing
    /// mstsc). The block shows "Verbinden" once the session ended.
    pub(crate) fn rdp_disconnect(&mut self, id: BlockId) {
        self.rdp_drop_dialogs(id);
        if let Some(l) = self.rdp.blocks.get(&id).and_then(RdpBlock::live) {
            l.session.disconnect();
        }
    }

    /// "Neu verbinden": the running session (if any) is dropped and a new one starts (login first).
    pub(crate) fn rdp_reconnect(&mut self, id: BlockId) {
        if let Some(b) = self.rdp.blocks.get_mut(&id)
            && let Phase::Live(l) = &b.phase
        {
            l.session.disconnect();
            b.phase = Phase::Idle {
                reason: None,
                error: false,
                first: false,
            };
            b.render = Default::default();
        }
        self.rdp_drop_dialogs(id);
        self.rdp_connect(id);
    }

    /// "Strg+Alt+Entf senden".
    pub(crate) fn rdp_ctrl_alt_del(&self, id: BlockId) {
        if let Some(l) = self.rdp.blocks.get(&id).and_then(RdpBlock::live) {
            l.session.send_ctrl_alt_del();
        }
    }

    /// Runs an action of an RDP dialog (`dialog_action`).
    pub(crate) fn rdp_dialog_action(&mut self, idx: usize, action: FormAction) {
        let Some(d) = self.dialogs.get_mut(idx) else {
            return;
        };
        let block = d.block;
        match &mut d.kind {
            DialogKind::RdpLogin => match action {
                FormAction::Submit => {
                    let user = d.form.field_text(0);
                    let remember = d.form.remember();
                    let values = d.form.take_values();
                    let typed = values
                        .get(1)
                        .map(|s| zeroize::Zeroizing::new(s.expose().to_owned()));
                    let password = typed
                        .as_deref()
                        .map(|s| Password::new(s.as_str()))
                        .unwrap_or_default();
                    let attempt =
                        LoginAttempt::typed(typed.as_ref().map_or("", |s| s.as_str()), remember);
                    drop(typed);
                    drop(values);
                    if user.trim().is_empty() {
                        // The form holds the text as a string (`connview/rdp_form.rs`).
                        d.form.error = Some(t::rdp::user_required());
                        return;
                    }
                    self.dialogs.remove(idx);
                    self.rdp_start(block, &user, password, attempt);
                }
                FormAction::Cancel => {
                    d.form.clear_fields();
                    self.dialogs.remove(idx);
                }
                _ => {}
            },
            DialogKind::RdpCertificate(session) => {
                let decision = match action {
                    FormAction::TrustAndSave => tangram_rdp::TrustDecision::Always,
                    FormAction::TrustOnce => tangram_rdp::TrustDecision::Once,
                    FormAction::Cancel => tangram_rdp::TrustDecision::Reject,
                    _ => return,
                };
                if let Some(s) = session.take() {
                    s.answer_certificate(decision);
                }
                self.dialogs.remove(idx);
            }
            DialogKind::RdpLegacy(session) => {
                let decision = match action {
                    FormAction::TrustAndSave => tangram_rdp::TrustDecision::Always,
                    FormAction::TrustOnce => tangram_rdp::TrustDecision::Once,
                    FormAction::Cancel => tangram_rdp::TrustDecision::Reject,
                    _ => return,
                };
                if let Some(s) = session.take() {
                    s.answer_legacy_security(decision);
                }
                self.dialogs.remove(idx);
                if decision != tangram_rdp::TrustDecision::Reject
                    && let Some(b) = self.rdp.blocks.get_mut(&block)
                    && let Phase::Live(l) = &mut b.phase
                {
                    l.legacy = true;
                }
            }
            _ => {}
        }
        (self.waker)();
    }

    /// Each frame: the events of all RDP sessions (also of blocks that are not shown).
    pub(crate) fn poll_rdp(&mut self) {
        if !self.rdp.typed.is_empty() {
            self.rdp.drop_saved_typed(&self.config.connections.rdp());
        }
        self.rdp_clip_poll();
        let ids: Vec<BlockId> = self
            .rdp
            .blocks
            .iter()
            .filter(|(_, b)| b.live().is_some())
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            let Some(l) = self.rdp.blocks.get(&id).and_then(RdpBlock::live) else {
                continue;
            };
            let events = l.session.poll_events();
            for ev in events {
                self.rdp_event(id, ev);
            }
        }
    }

    /// The local clipboard goes only to the connected session (sharing it) whose block has the keyboard focus:
    /// a change is offered to it (never back to the session it came from), a block that gets the focus is offered
    /// the current text, one that loses it has the offer withdrawn (`rdpclip.rs`, security review SC-05). Only
    /// that session may set the local clipboard, too: it alone has the clipboard focus in `tangram-rdp`. Runs
    /// before the sessions' events and again after all windows ran their frame (so a focus change made in this
    /// pass is not left for a later one). Cheap: only the sequence number is looked at unless it changed.
    pub(crate) fn rdp_clip_poll(&mut self) {
        let sharing = |l: &Live| l.clipboard && matches!(l.state, SessionState::Connected(_));
        if !self
            .rdp
            .blocks
            .values()
            .any(|b| b.live().is_some_and(sharing))
        {
            // Nobody to offer to; a block that had the focus has no session any more.
            self.rdp.clip.ended_all();
            return;
        }
        let focus = self.rdp_keyboard_block().filter(|id| {
            self.rdp
                .blocks
                .get(id)
                .and_then(RdpBlock::live)
                .is_some_and(sharing)
        });
        let mut cb = crate::rdpclip::SystemClip(&mut self.clipboard);
        let sends = self.rdp.clip.sync(&mut cb, focus);
        if self.rdp.clip.wants_retry() {
            (self.waker)();
        }
        for (id, send) in sends {
            let Some(l) = self.rdp.blocks.get(&id).and_then(RdpBlock::live) else {
                continue;
            };
            match send {
                crate::rdpclip::ToSession::Focus => l.session.set_clipboard_focus(true),
                crate::rdpclip::ToSession::Offer(t) => {
                    l.session
                        .offer_clipboard_text(crate::rdpclip::for_server(&t));
                }
                crate::rdpclip::ToSession::Withdraw => {
                    l.session.set_clipboard_focus(false);
                    l.session.withdraw_clipboard_offer();
                }
            }
        }
    }

    /// The block that has the keyboard focus: the focused block of the active tab in the window that has the
    /// system's keyboard focus (detached blocks have windows of their own). `None` while another program, or
    /// a minimized window, has the focus.
    fn rdp_keyboard_block(&self) -> Option<BlockId> {
        let window = self
            .wins()
            .filter(|w| self.session.window(w.id).is_some())
            .find(|w| w.focused && !w.minimized)?;
        let tab = self.session.window(window.id)?.active_tab?;
        self.session.tab(tab)?.focused
    }

    fn rdp_event(&mut self, id: BlockId, ev: RdpEvent) {
        let Some(b) = self.rdp.blocks.get_mut(&id) else {
            return;
        };
        let name = b.connection.clone();
        // The login is settled when the session is up or ended.
        let settled = matches!(
            ev,
            RdpEvent::State(SessionState::Connected(_) | SessionState::Disconnected(_))
        );
        let attempt = if settled { b.attempt.take() } else { None };
        // An automatic attempt at start never asks: a question ends it before the login, the block says why.
        let auto_key = match &b.auto {
            crate::rdpstart::Auto::Running(key) => Some(key.clone()),
            _ => None,
        };
        let Phase::Live(l) = &mut b.phase else {
            return;
        };
        if let Some(key) = &auto_key {
            let hold = match &ev {
                RdpEvent::State(SessionState::AwaitingTrust(prompt)) => {
                    l.session
                        .answer_certificate(tangram_rdp::TrustDecision::Reject);
                    Some(crate::rdpstart::certificate_hold(prompt))
                }
                RdpEvent::LegacySecurity(prompt) if legacy_step(prompt) != LegacyStep::Continue => {
                    l.session
                        .answer_legacy_security(tangram_rdp::TrustDecision::Reject);
                    Some(crate::rdpstart::Hold::Legacy)
                }
                RdpEvent::State(SessionState::Disconnected(reason)) => {
                    let refused = matches!(reason, DisconnectReason::AuthenticationFailed { .. });
                    crate::rdpstart::settle(key, refused, &mut self.rdp.refused_logins);
                    None
                }
                _ => None,
            };
            if settled || hold.is_some() {
                b.auto = crate::rdpstart::Auto::Off;
            }
            if let Some(hold) = hold {
                // Nothing was sent: the stored password is not marked as refused.
                drop(b.attempt.take());
                self.rdp_set_idle(id, Some(hold.text()), false, true);
                return;
            }
        }
        let Some(b) = self.rdp.blocks.get_mut(&id) else {
            return;
        };
        let Phase::Live(l) = &mut b.phase else {
            return;
        };
        let mut up = false;
        match ev {
            RdpEvent::State(SessionState::Disconnected(reason)) => {
                if let Some(a) = attempt {
                    let refused = matches!(reason, DisconnectReason::AuthenticationFailed { .. });
                    crate::rdpcred::login_failed(a, &name, refused, &mut self.rdp.rejected);
                }
                let logoff = reason.is_user_logoff();
                let error = !logoff && !matches!(reason, DisconnectReason::UserRequested);
                self.rdp_set_idle(id, Some(text::reason_text(&reason)), error, logoff);
            }
            RdpEvent::State(s @ SessionState::Connected(_)) => {
                l.state = s;
                up = true;
                // The local clipboard follows in `rdp_clip_poll`, if (and only if) the block has the focus.
                if let Some(a) = attempt {
                    let store = self.remote.secrets.store();
                    if let Err(e) = crate::rdpcred::login_succeeded(
                        a,
                        &name,
                        store.as_deref(),
                        &mut self.rdp.rejected,
                    ) {
                        let text = t::rdp::password_not_saved(
                            e,
                            Text::data(tangram_config::putty::display_name(&name).to_owned()),
                        );
                        self.notify(NoticeSource::Connection, true, text);
                    }
                }
            }
            RdpEvent::State(SessionState::AwaitingTrust(prompt)) => {
                l.state = SessionState::AwaitingTrust(prompt.clone());
                let session = Arc::clone(&l.session);
                let save_to = self
                    .config
                    .paths
                    .rdp_known_hosts_file()
                    .display()
                    .to_string();
                let form = Form::rdp_certificate(&name, &prompt, &save_to);
                let key = tangram_ssh::ConnectionKey {
                    name: format!("rdp:{name}"),
                    user: String::new(),
                    host: prompt.host.clone(),
                    port: prompt.port,
                };
                self.rdp_drop_dialogs(id);
                let did = self.next_dialog;
                self.next_dialog += 1;
                self.dialogs.push(Dialog::rdp(
                    did,
                    id,
                    key,
                    DialogKind::RdpCertificate(Some(session)),
                    form,
                ));
            }
            RdpEvent::LegacySecurity(prompt) => {
                let session = Arc::clone(&l.session);
                if legacy_step(&prompt) == LegacyStep::Continue {
                    // Trusted before with "Vertrauen und speichern" (same key, still 128 bit).
                    l.legacy = true;
                    session.answer_legacy_security(tangram_rdp::TrustDecision::Once);
                } else {
                    let save_to = self
                        .config
                        .paths
                        .rdp_known_hosts_file()
                        .display()
                        .to_string();
                    let form = Form::rdp_legacy(&name, &prompt, &save_to);
                    let key = tangram_ssh::ConnectionKey {
                        name: format!("rdp:{name}"),
                        user: String::new(),
                        host: prompt.host.clone(),
                        port: prompt.port,
                    };
                    self.rdp_drop_dialogs(id);
                    let did = self.next_dialog;
                    self.next_dialog += 1;
                    self.dialogs.push(Dialog::rdp(
                        did,
                        id,
                        key,
                        DialogKind::RdpLegacy(Some(session)),
                        form,
                    ));
                }
            }
            RdpEvent::State(s) => l.state = s,
            RdpEvent::ResizeSupport(r) => l.resize = r,
            RdpEvent::Warning(warning) => {
                let text = t::rdp::notice(
                    Text::data(tangram_config::putty::display_name(&name).to_owned()),
                    text::warning_text(&warning),
                );
                self.notify(NoticeSource::Connection, false, text);
            }
            // The frame sink has the new size already.
            RdpEvent::Resized { .. } => {}
            RdpEvent::ClipboardText(t) => {
                let mut cb = crate::rdpclip::SystemClip(&mut self.clipboard);
                self.rdp.clip.session_text(&mut cb, id, t.as_str());
            }
            // Never says what was on the clipboard.
            RdpEvent::ClipboardTooLarge { .. } => {
                let text = t::rdp::notice(
                    Text::data(tangram_config::putty::display_name(&name).to_owned()),
                    t::rdp::warn_clipboard_too_large(),
                );
                self.notify(NoticeSource::Connection, false, text);
            }
            _ => {}
        }
        if up {
            self.rdp_remember_typed(&name);
        }
    }

    /// RDP blocks per connection name, for the "Offen" list.
    pub(crate) fn rdp_open_info(&self) -> BTreeMap<String, RdpInfo> {
        let mut out: BTreeMap<String, RdpInfo> = BTreeMap::new();
        for b in self.rdp.blocks.values() {
            let e = out.entry(b.connection.clone()).or_default();
            e.blocks += 1;
            match RdpLink::of(b) {
                RdpLink::Up => e.up += 1,
                RdpLink::Busy => e.busy += 1,
                RdpLink::Idle => {}
            }
        }
        for (name, info) in &mut out {
            info.detail = match self.rdp_host(name) {
                Ok((entry, host)) => crate::prompt::rdp_target(&host, entry.port_or_default()),
                // Made again every time the rows are built, so it follows the language.
                Err(_) => t::rdp::not_entered().resolve(),
            };
        }
        out
    }

    /// The RDP blocks of connection `name`.
    pub(crate) fn rdp_blocks_of(&self, name: &str) -> Vec<BlockId> {
        self.rdp
            .blocks
            .iter()
            .filter(|(_, b)| b.connection == name)
            .map(|(id, _)| *id)
            .collect()
    }
}

/// The dialogs `rdp.rs` runs (login, certificate, legacy encryption).
fn is_rdp_kind(kind: &DialogKind) -> bool {
    matches!(
        kind,
        DialogKind::RdpLogin | DialogKind::RdpCertificate(_) | DialogKind::RdpLegacy(_)
    )
}

/// The options of a session for `entry` from its settings (keyboard layout, size and license cache are set by
/// the caller). The insecure legacy encryption is offered only when the entry allows it, the user name goes out
/// before TLS only when the entry says so: both are off unless switched on.
fn connect_options(
    entry: &tangram_config::OwnRdp,
    host: &str,
    typed_user: &str,
    password: Password,
    known: KnownHosts,
) -> ConnectOptions {
    let (user, domain) = split_user(typed_user, entry.domain.as_deref());
    let mut o = ConnectOptions::new(host.to_owned(), user, password, known);
    o.port = entry.port_or_default();
    o.domain = domain;
    o.clipboard = entry.clipboard_enabled();
    o.legacy_security = entry.legacy_security_allowed();
    o.user_name_cookie = entry.sends_user_name();
    o
}

/// What to do when a session asks about the legacy encryption.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LegacyStep {
    /// The key is the one the user trusted with "Vertrauen und speichern": go on without asking.
    Continue,
    /// Unknown or changed key (also a host that used TLS before): warn and ask.
    Ask,
}

fn legacy_step(p: &tangram_rdp::LegacyPrompt) -> LegacyStep {
    if p.pinned && p.previous.is_none() {
        LegacyStep::Continue
    } else {
        LegacyStep::Ask
    }
}

/// What the login dialog offers: the "merken" checkbox (ticked when a remembered password was refused, so the
/// new one replaces it) and the text for a refused stored password.
fn login_dialog_offer(
    refused: Option<PasswordSource>,
    has_store: bool,
    entry: &tangram_config::OwnRdp,
) -> (RdpRemember, Option<Text>) {
    let remember = match refused {
        // `password_secret` wins over a remembered password: remembering would change nothing.
        Some(PasswordSource::NamedSecret) => RdpRemember::Not,
        _ if !has_store => RdpRemember::NoStore,
        // The refused password was not remembered on purpose: no tick.
        Some(PasswordSource::OneShot) | None => RdpRemember::Offer { checked: false },
        Some(_) => RdpRemember::Offer { checked: true },
    };
    let error = refused.map(|s| match s {
        PasswordSource::NamedSecret => t::rdp::refused_secret(Text::data(
            entry.password_secret.clone().unwrap_or_default(),
        )),
        PasswordSource::OneShot => t::rdp::refused_once(),
        _ => t::rdp::refused_stored(),
    });
    (remember, error)
}

/// The key that keeps the dialogs of RDP targets apart from those of SSH connections.
fn rdp_dialog_key(
    name: &str,
    entry: &tangram_config::OwnRdp,
    host: &str,
) -> tangram_ssh::ConnectionKey {
    tangram_ssh::ConnectionKey {
        name: format!("rdp:{name}"),
        user: entry.user.clone().unwrap_or_default(),
        host: host.to_owned(),
        port: entry.port_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(user: Option<&str>, domain: Option<&str>) -> tangram_config::OwnRdp {
        tangram_config::OwnRdp {
            name: "pc".into(),
            host: Some("pc.example.org".into()),
            port: None,
            user: user.map(Into::into),
            domain: domain.map(Into::into),
            ..Default::default()
        }
    }

    #[test]
    fn typed_user_names_split_into_user_and_domain() {
        assert_eq!(
            split_user("FIRMA\\ich", None),
            ("ich".into(), Some("FIRMA".into()))
        );
        // The typed domain wins over the entry's.
        assert_eq!(
            split_user("A\\ich", Some("B")),
            ("ich".into(), Some("A".into()))
        );
        assert_eq!(
            split_user(" ich ", Some("B")),
            ("ich".into(), Some("B".into()))
        );
        // user@domain is left to the server.
        assert_eq!(
            split_user("ich@firma.de", Some("B")),
            ("ich@firma.de".into(), None)
        );
        assert_eq!(split_user("ich", Some(" ")), ("ich".into(), None));
        assert_eq!(split_user("\\ich", None), ("\\ich".into(), None));
    }

    #[test]
    fn login_dialog_shows_the_domain_in_front_of_the_user() {
        assert_eq!(login_user("ich", Some("FIRMA")), "FIRMA\\ich");
        assert_eq!(login_user(" ich ", None), "ich");
        assert_eq!(login_user("ich@x", Some("FIRMA")), "ich@x");
        assert_eq!(login_user("", Some("FIRMA")), "");
    }

    #[test]
    fn keyboard_layout_comes_from_the_entry() {
        let mut e = entry(Some("ich"), None);
        e.keyboard_layout = Some("server".into());
        assert_eq!(keyboard_layout(&e), 0);
        e.keyboard_layout = Some("0x0407".into());
        assert_eq!(keyboard_layout(&e), 0x0407);
        e.keyboard_layout = None;
        assert_eq!(keyboard_layout(&e), system_keyboard_layout());
    }

    #[test]
    fn layout_ids_come_from_the_layout_name() {
        assert_eq!(parse_klid("00000407\0"), Some(0x0407));
        assert_eq!(parse_klid("00010407"), Some(0x0001_0407));
        assert_eq!(parse_klid("a0000407"), Some(0x0407));
        assert_eq!(parse_klid("00000000"), None);
        assert_eq!(parse_klid("x"), None);
    }

    #[test]
    fn login_dialog_offers_the_checkbox_and_names_a_refusal() {
        let e = entry(Some("ich"), None);
        let (r, err) = login_dialog_offer(None, true, &e);
        assert_eq!(r, RdpRemember::Offer { checked: false });
        assert!(err.is_none());
        // A refused remembered password: ticked, so the new one replaces it.
        let (r, err) = login_dialog_offer(Some(PasswordSource::Remembered), true, &e);
        assert_eq!(r, RdpRemember::Offer { checked: true });
        let err = err.unwrap();
        assert!(
            err.resolve_in(tangram_i18n::Lang::De)
                .starts_with("Anmeldung fehlgeschlagen")
        );
        assert!(
            err.resolve_in(tangram_i18n::Lang::En)
                .starts_with("Sign-in failed")
        );
        // A refused named secret: nothing to remember (the secret wins).
        let mut e = e;
        e.password_secret = Some("firma".into());
        let (r, err) = login_dialog_offer(Some(PasswordSource::NamedSecret), true, &e);
        assert_eq!(r, RdpRemember::Not);
        let err = err.unwrap();
        assert!(err.resolve_in(tangram_i18n::Lang::De).contains("„firma“"));
        assert!(err.resolve_in(tangram_i18n::Lang::En).contains("“firma”"));
        // No store: a hint instead of the box.
        assert_eq!(login_dialog_offer(None, false, &e).0, RdpRemember::NoStore);
        // A refused password of the program session: not ticked (it was not remembered on purpose).
        let e = entry(Some("ich"), None);
        let (r, err) = login_dialog_offer(Some(PasswordSource::OneShot), true, &e);
        assert_eq!(r, RdpRemember::Offer { checked: false });
        assert!(
            err.unwrap()
                .resolve_in(tangram_i18n::Lang::De)
                .contains("Verbindungs-Editor")
        );
    }

    #[test]
    fn legacy_encryption_and_user_name_cookie_only_with_their_switch() {
        let known = KnownHosts::new("unused-rdp-known-hosts.toml");
        let mut e = entry(Some("ich"), Some("FIRMA"));
        let o = connect_options(&e, "pc", "ich", Password::default(), known.clone());
        assert!(!o.legacy_security, "never offered without the switch");
        assert!(
            !o.user_name_cookie,
            "no user name before TLS without the switch"
        );
        assert_eq!(
            (o.user.as_str(), o.domain.as_deref()),
            ("ich", Some("FIRMA"))
        );
        e.legacy_security = Some(false);
        e.send_user_name = Some(false);
        let o = connect_options(&e, "pc", "ich", Password::default(), known.clone());
        assert!(!o.legacy_security && !o.user_name_cookie);
        e.legacy_security = Some(true);
        e.send_user_name = Some(true);
        let o = connect_options(&e, "pc", "ich", Password::default(), known);
        assert!(o.legacy_security && o.user_name_cookie);
    }

    fn legacy_prompt(
        pinned: bool,
        previous: Option<tangram_rdp::PinKind>,
    ) -> tangram_rdp::LegacyPrompt {
        tangram_rdp::LegacyPrompt {
            host: "pc".into(),
            port: 3389,
            fingerprint: tangram_rdp::Fingerprint([1; 32]),
            key_bits: 2048,
            source: tangram_rdp::ServerKeySource::Proprietary,
            strength: tangram_rdp::KeyStrength::Bits128,
            level: tangram_rdp::LegacyLevel::High,
            pinned,
            previous: previous.map(|kind| tangram_rdp::PreviousPin {
                fingerprint: tangram_rdp::Fingerprint([2; 32]),
                kind,
            }),
        }
    }

    #[test]
    fn a_trusted_key_goes_on_and_anything_else_asks() {
        assert_eq!(
            legacy_step(&legacy_prompt(true, None)),
            LegacyStep::Continue
        );
        assert_eq!(legacy_step(&legacy_prompt(false, None)), LegacyStep::Ask);
        // Another key, or a host that used TLS before: warn again.
        for kind in [
            tangram_rdp::PinKind::RsaKey,
            tangram_rdp::PinKind::Certificate,
        ] {
            assert_eq!(
                legacy_step(&legacy_prompt(false, Some(kind))),
                LegacyStep::Ask
            );
        }
    }

    #[test]
    fn the_legacy_warning_offers_once_and_always_and_starts_on_cancel() {
        let de = |t: &Text| t.resolve_in(tangram_i18n::Lang::De);
        let f = Form::rdp_legacy("pc", &legacy_prompt(false, None), "kh.toml");
        assert!(f.warning);
        let actions: Vec<FormAction> = f.buttons.iter().map(|b| b.action).collect();
        assert_eq!(
            actions,
            [
                FormAction::TrustAndSave,
                FormAction::TrustOnce,
                FormAction::Cancel
            ]
        );
        assert_eq!(f.cursor, 2, "Enter must not agree by accident");
        assert!(de(&f.text).contains("RC4 mit 128 bit"), "{}", de(&f.text));
        assert!(de(&f.text).contains("kh.toml"));
        // A changed key: only the explicit "trust the new key" or cancel.
        let f = Form::rdp_legacy(
            "pc",
            &legacy_prompt(false, Some(tangram_rdp::PinKind::RsaKey)),
            "kh.toml",
        );
        assert_eq!(f.buttons.len(), 2);
        assert_eq!(f.cursor, 1);
        assert!(de(&f.title).contains("Schlüssel geändert"));
        // A host that used TLS before: named as a possible downgrade.
        let f = Form::rdp_legacy(
            "pc",
            &legacy_prompt(false, Some(tangram_rdp::PinKind::Certificate)),
            "kh.toml",
        );
        assert!(de(&f.title).contains("kein TLS mehr"));
        assert!(
            f.text
                .resolve_in(tangram_i18n::Lang::En)
                .contains("forces the connection down")
        );
    }

    #[test]
    fn login_form_has_the_remember_checkbox_only_when_offered() {
        let f = Form::rdp_login(
            "pc",
            "h:3389",
            "ich",
            RdpRemember::Offer { checked: true },
            None,
        );
        assert!(f.remember());
        let f = Form::rdp_login(
            "pc",
            "h:3389",
            "ich",
            RdpRemember::Offer { checked: false },
            None,
        );
        assert!(f.check.is_some() && !f.remember());
        let f = Form::rdp_login(
            "pc",
            "h:3389",
            "ich",
            RdpRemember::Not,
            Some(tangram_i18n::Text::data("x")),
        );
        assert!(
            f.check.is_none()
                && f.text
                    .resolve_in(tangram_i18n::Lang::De)
                    .contains("nicht gespeichert")
        );
        assert_eq!(f.error.map(|e| e.resolve()).as_deref(), Some("x"));
    }

    #[test]
    fn typed_target_reuses_an_entry_and_is_saved_only_once_after_a_success() {
        let saved = vec![tangram_config::OwnRdp {
            name: "pc".into(),
            host: Some("pc.example".into()),
            user: Some("bob".into()),
            ..Default::default()
        }];
        let mut blocks = RdpBlocks::default();
        // The same host, port and user: the entry of the file, nothing new.
        assert_eq!(
            blocks.typed_entry(&saved, "rdp://BOB@PC.example"),
            Some("pc".to_owned())
        );
        assert!(blocks.typed.is_empty() && blocks.remember.is_empty());
        // Invalid input: no entry.
        assert_eq!(blocks.typed_entry(&saved, "bob@pc.example"), None);
        assert_eq!(blocks.typed_entry(&saved, "rdp://pc.example:0"), None);
        // A new target: an unsaved entry, nothing written until a session is up.
        let name = blocks.typed_entry(&saved, "rdp://alice@pc.example:3390");
        assert_eq!(name.as_deref(), Some("pc.example"));
        let e = &blocks.typed["pc.example"];
        assert_eq!(
            (e.user.as_deref(), e.port, e.host.as_deref()),
            (Some("alice"), Some(3390), Some("pc.example"))
        );
        // Typing it again (before the first success) gives the same one, not a duplicate.
        assert_eq!(
            blocks.typed_entry(&saved, "rdp://alice@pc.example:3390"),
            name
        );
        assert_eq!(blocks.typed.len(), 1);
        // Another user on the same host: a new unsaved entry with another name.
        assert_eq!(
            blocks
                .typed_entry(&saved, "rdp://carol@pc.example:3390")
                .as_deref(),
            Some("carol@pc.example")
        );
        // The success saves it once.
        assert!(blocks.take_unsaved("pc.example").is_some());
        assert!(blocks.take_unsaved("pc.example").is_none());
        // Once the file has it, the unsaved copy goes (the one still waiting for its success stays).
        let mut now_saved = saved.clone();
        now_saved.push(blocks.typed["pc.example"].clone());
        blocks.drop_saved_typed(&now_saved);
        assert!(!blocks.typed.contains_key("pc.example"));
        assert!(blocks.typed.contains_key("carol@pc.example"));
    }
}
