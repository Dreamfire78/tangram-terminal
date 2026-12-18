//! The view of an RDP block: the desktop image as an egui texture, the server's
//! pointer, the states before and after a session, minimal input. The block's state lives in the app
//! (`rdp.rs`); this view draws it and passes input on.
//!
//! # Image
//!
//! The session task writes into a [`tangram_rdp::SharedFrame`] and wakes the UI when it turns dirty. Each frame
//! the view uploads the merged changed rectangles with `TextureHandle::set_partial` (the whole texture after a
//! size change). On the software adapter (WARP) uploads are bundled: at most one every
//! [`SOFTWARE_UPLOAD_INTERVAL`] (every drawn frame costs WARP ≈ 0.1 s CPU at 1650×1050); what changes in between goes with the next upload, nothing is lost.
//!
//! The image is drawn 1:1 to physical pixels (nearest texel, origin on a whole pixel: the cheap path of the
//! patched egui-wgpu on WARP) when it fits into the block; otherwise – while a resize is under way, or for good
//! when the server cannot change its desktop size (`ResizeSupport` not `Available`) – scaled into the block
//! with its aspect ratio (linear filter). The block asks for its size in physical pixels with the monitor's
//! scale factor; `tangram-rdp` waits until it rests (300 ms) and until Display Control is ready.
//!
//! # Pointer
//!
//! The server's pointer is never part of the image. Over the image it is the system's mouse cursor with the
//! server's shape, hotspot and transparency (`rdpcursor.rs`): moving the mouse then needs no new frame.
//! Where that is not available (other systems, a cursor that could not be made) its shape is drawn as a small
//! texture at the local mouse position (the system pointer hidden over the image). The default shape uses the
//! system arrow.
//!
//! # Input
//!
//! Mouse: movement, buttons, wheel (whole notches) over the image, only while no dialog or menu is open.
//! Losing the focus (block or window) releases held mouse buttons.
//!
//! Keyboard on Windows: while the block is focused and connected, `rdpkeys.rs` takes the key messages
//! of the window and sends them as scancodes; egui then only sees the shortcuts that stay with Tangram, and
//! egui text without a key (typed by programs, IME) goes as Unicode events. Before the capture is armed and on
//! other systems: typed text as Unicode key events, and the keys without text (Enter, Backspace,
//! Tab, Esc, arrows, Insert/Delete, Home/End, Page up/down, F1–F12, also with Shift) as scancodes; keys with
//! Ctrl or Alt stay with the app's shortcuts.

use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, Id, Rect, Sense, pos2, vec2};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::PainterText;
use tangram_layout::{BlockId, BlockSpec};
use tangram_rdp::{InputEvent, MouseButton, PointerShape, ResizeSupport, SessionState};

use super::{BlockContent, Chip, Host, KeyPress, Painted, ui};
use crate::menu::{DisabledReason, MenuCmd, MenuRow};
use crate::rdp::{Phase, RdpBlock};
use crate::style::{self, Tone};
use crate::tiles::BlockGeom;

/// Shortest time between two uploads of image changes on the software adapter. The spike measured mouse
/// movement over a remote program on WARP: 334 % CPU with an upload every frame, 171 % at ≥ 33 ms, 62 % at
/// ≥ 100 ms (measured in the app).
pub(crate) const SOFTWARE_UPLOAD_INTERVAL: Duration = Duration::from_millis(100);
/// Wheel distance in desktop units for one notch (WHEEL_DELTA).
const NOTCH: f32 = 120.0;

const MENU_DISCONNECT: u32 = 1;
const MENU_RECONNECT: u32 = 2;
const MENU_CTRL_ALT_DEL: u32 = 3;
const MENU_FULL_SCREEN: u32 = 4;

/// Texture and input state of a block's view; new for every session.
#[derive(Default)]
pub(crate) struct Render {
    tex: Option<egui::TextureHandle>,
    /// `size_generation` of the frame the texture was made for.
    tex_gen: u64,
    /// The texture uses the linear filter (scaled image).
    tex_linear: bool,
    last_upload: Option<Instant>,
    pointer: Option<(egui::TextureHandle, u64)>,
    /// Mouse buttons pressed in the session (released when the focus goes).
    held: Vec<MouseButton>,
    last_pos: Option<(u16, u16)>,
    /// Wheel distance not sent yet (vertical, horizontal), in desktop units.
    wheel: [f32; 2],
}

/// Where the image goes in the block body.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Place {
    /// In points.
    pub rect: Rect,
    /// One texel per physical pixel.
    pub one_to_one: bool,
}

/// Size of `body` in whole physical pixels (at least 1).
pub(crate) fn body_pixels(body: Rect, ppp: f32) -> (u16, u16) {
    let px = |v: f32| (v * ppp).floor().clamp(1.0, f32::from(u16::MAX)) as u16;
    (px(body.width()), px(body.height()))
}

/// Where a `frame` (pixels) is drawn in `body` (points). 1:1 when it fits; when the server cannot resize
/// (`scale_up`), a smaller image is scaled up too unless it differs by at most 2 pixels (the even width of
/// Display Control). The origin lies on a whole physical pixel.
pub(crate) fn place(body: Rect, ppp: f32, frame: (u16, u16), scale_up: bool) -> Option<Place> {
    let (fw, fh) = (f32::from(frame.0), f32::from(frame.1));
    if frame.0 == 0 || frame.1 == 0 || ppp <= 0.0 {
        return None;
    }
    let (bw, bh) = body_pixels(body, ppp);
    let (bw, bh) = (f32::from(bw), f32::from(bh));
    let fits = fw <= bw && fh <= bh;
    let close = bw - fw <= 2.0 && bh - fh <= 2.0;
    if fits && (!scale_up || close) {
        let min = pos2(
            (body.min.x * ppp).ceil() / ppp,
            (body.min.y * ppp).ceil() / ppp,
        );
        return Some(Place {
            rect: Rect::from_min_size(min, vec2(fw / ppp, fh / ppp)),
            one_to_one: true,
        });
    }
    let s = (body.width() / fw).min(body.height() / fh);
    let size = vec2(fw * s, fh * s);
    let c = body.center() - size / 2.0;
    let min = pos2((c.x * ppp).round() / ppp, (c.y * ppp).round() / ppp);
    Some(Place {
        rect: Rect::from_min_size(min, size),
        one_to_one: false,
    })
}

/// The desktop pixel under `pos` (clamped to the image; `None` if the image is empty).
pub(crate) fn to_desktop(rect: Rect, frame: (u16, u16), pos: egui::Pos2) -> Option<(u16, u16)> {
    if frame.0 == 0 || frame.1 == 0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return None;
    }
    let map = |p: f32, min: f32, len: f32, n: u16| {
        let v = ((p - min) / len * f32::from(n)).floor();
        v.clamp(0.0, f32::from(n - 1)) as u16
    };
    Some((
        map(pos.x, rect.min.x, rect.width(), frame.0),
        map(pos.y, rect.min.y, rect.height(), frame.1),
    ))
}

/// How long an upload of image changes has to wait (`None`: now). Only the software adapter waits.
pub(crate) fn upload_wait(software: bool, last: Option<Instant>, now: Instant) -> Option<Duration> {
    if !software {
        return None;
    }
    let since = now.saturating_duration_since(last?);
    SOFTWARE_UPLOAD_INTERVAL
        .checked_sub(since)
        .filter(|d| !d.is_zero())
}

/// Scancode (set 1) and E0 flag of a key without text.
pub(crate) fn scancode(key: egui::Key) -> Option<(u8, bool)> {
    use egui::Key as K;
    Some(match key {
        K::Enter => (0x1C, false),
        K::Backspace => (0x0E, false),
        K::Tab => (0x0F, false),
        K::Escape => (0x01, false),
        K::ArrowUp => (0x48, true),
        K::ArrowDown => (0x50, true),
        K::ArrowLeft => (0x4B, true),
        K::ArrowRight => (0x4D, true),
        K::Insert => (0x52, true),
        K::Delete => (0x53, true),
        K::Home => (0x47, true),
        K::End => (0x4F, true),
        K::PageUp => (0x49, true),
        K::PageDown => (0x51, true),
        K::F1 => (0x3B, false),
        K::F2 => (0x3C, false),
        K::F3 => (0x3D, false),
        K::F4 => (0x3E, false),
        K::F5 => (0x3F, false),
        K::F6 => (0x40, false),
        K::F7 => (0x41, false),
        K::F8 => (0x42, false),
        K::F9 => (0x43, false),
        K::F10 => (0x44, false),
        K::F11 => (0x57, false),
        K::F12 => (0x58, false),
        _ => return None,
    })
}

/// Press and release of a key without text (with Shift around it if held).
pub(crate) fn key_tap(key: egui::Key, shift: bool) -> Option<Vec<InputEvent>> {
    let (scancode, extended) = scancode(key)?;
    let ev = |scancode, extended, pressed| InputEvent::Key {
        scancode,
        extended,
        pressed,
    };
    let mut out = Vec::with_capacity(4);
    if shift {
        out.push(ev(0x2A, false, true));
    }
    out.push(ev(scancode, extended, true));
    out.push(ev(scancode, extended, false));
    if shift {
        out.push(ev(0x2A, false, false));
    }
    Some(out)
}

/// Typed text as Unicode key events (press and release per UTF-16 unit).
pub(crate) fn text_events(text: &str) -> Vec<InputEvent> {
    text.chars()
        .filter(|c| !c.is_control())
        .flat_map(|c| {
            let mut buf = [0u16; 2];
            c.encode_utf16(&mut buf).to_vec()
        })
        .flat_map(|u| {
            [
                InputEvent::Unicode {
                    code_unit: u,
                    pressed: true,
                },
                InputEvent::Unicode {
                    code_unit: u,
                    pressed: false,
                },
            ]
        })
        .collect()
}

/// Whole wheel notches in `acc` (desktop units) after adding `delta`; the rest stays.
pub(crate) fn wheel_notches(acc: &mut f32, delta: f32) -> i32 {
    *acc += delta;
    let notches = (*acc / NOTCH).trunc();
    *acc -= notches * NOTCH;
    notches as i32 * NOTCH as i32
}

/// Sense of the image: clickable, so a press on it makes it the widget egui sees as interacted with
/// (it stays hovered while the button is down), and a clickable widget on top of it (same layer) still takes
/// its own clicks. Not draggable: egui treats a draggable widget under a clickable one as a background and
/// hovers both. A press that turns into a drag is followed by the held buttons (`held`).
pub(crate) const IMAGE_SENSE: Sense = Sense::CLICK;

/// Whether mouse input over the image `resp` (made with [`IMAGE_SENSE`]) goes to the session: the pointer is on
/// it and no other widget covers it or holds the pointer. With a hover-only image egui cleared
/// `hovered` while a button was down, so a press that arrives in its own frame (every real click; press and
/// release in one frame only come from synthetic input) was never sent and the click got lost.
pub(crate) fn pointer_over(resp: &egui::Response) -> bool {
    resp.hovered() || resp.is_pointer_button_down_on()
}

fn mouse_button(b: egui::PointerButton) -> MouseButton {
    match b {
        egui::PointerButton::Primary => MouseButton::Left,
        egui::PointerButton::Secondary => MouseButton::Right,
        egui::PointerButton::Middle => MouseButton::Middle,
        egui::PointerButton::Extra1 => MouseButton::X1,
        egui::PointerButton::Extra2 => MouseButton::X2,
    }
}

/// The view of an RDP block.
pub(crate) struct RdpView {
    connection: String,
    /// As last drawn, for the block menu (which cannot reach the app).
    live: bool,
    connected: bool,
    /// What the block says about its state, for the tooltip (a `Text`, resolved when asked).
    title_state: Option<Text>,
    target: String,
    /// The session runs with the insecure legacy encryption (RC4 without TLS).
    legacy: bool,
    /// The first key of the full screen shortcut, for the menu (canonical form like the app menu).
    full_screen_key: String,
}

impl RdpView {
    pub fn new(host: &mut Host, connection: &str) -> Self {
        host.app.rdp_attach(host.block, connection);
        Self {
            connection: connection.to_owned(),
            live: false,
            connected: false,
            title_state: None,
            target: String::new(),
            legacy: false,
            full_screen_key: String::new(),
        }
    }
}

/// What a click in the body asks for.
enum Click {
    Connect,
    Disconnect,
}

impl BlockContent for RdpView {
    fn shows_location(&self) -> bool {
        false
    }

    fn chip(&self) -> Option<Chip> {
        // An insecurely encrypted session says so in the header for as long as it runs.
        Some(if self.legacy {
            Chip {
                label: t::rdp::chip_insecure(),
                tone: Tone::Warn,
            }
        } else {
            Chip {
                label: t::rdp::chip(),
                tone: Tone::Info,
            }
        })
    }

    fn title(&self) -> String {
        // A connection of a linked connection file shows its own name, not its id.
        tangram_config::putty::display_name(&self.connection).to_owned()
    }

    fn tooltip(&self) -> String {
        let name = Text::data(tangram_config::putty::display_name(&self.connection).to_owned());
        let mut tip = if self.target.is_empty() {
            t::rdp::tooltip(name).resolve()
        } else {
            t::rdp::tooltip_target(name, Text::data(self.target.clone())).resolve()
        };
        if let Some(state) = &self.title_state {
            tip.push('\n');
            tip.push_str(&state.resolve());
        }
        if self.legacy {
            tip.push('\n');
            tip.push_str(&t::rdp::tooltip_insecure().resolve());
        }
        tip
    }

    fn menu(&self, block: BlockId) -> Vec<MenuRow> {
        // `MenuRow` holds `&'static str` labels: fixed catalog texts.
        let row = |label: Text, icon, item| MenuRow {
            label: Some(label),
            icon,
            shortcut: String::new(),
            cmd: Some(MenuCmd::View(block, item)),
        };
        vec![
            if self.live {
                row(t::rdp::menu_disconnect(), "link-slash", MENU_DISCONNECT)
            } else {
                MenuRow::disabled(
                    t::rdp::menu_disconnect(),
                    "link-slash",
                    DisabledReason::RdpNotConnected,
                )
            },
            row(
                t::rdp::menu_reconnect(),
                "arrow-rotate-right",
                MENU_RECONNECT,
            ),
            MenuRow::sep(),
            if self.connected {
                MenuRow {
                    shortcut: self.full_screen_key.clone(),
                    ..row(t::rdp::menu_full_screen(), "expand", MENU_FULL_SCREEN)
                }
            } else {
                MenuRow::disabled(
                    t::rdp::menu_full_screen(),
                    "expand",
                    DisabledReason::RdpAfterConnect,
                )
            },
            if self.connected {
                row(t::rdp::menu_ctrl_alt_del(), "keyboard", MENU_CTRL_ALT_DEL)
            } else {
                MenuRow::disabled(
                    t::rdp::menu_ctrl_alt_del(),
                    "keyboard",
                    DisabledReason::RdpAfterConnect,
                )
            },
        ]
    }

    fn menu_item(&mut self, host: &mut Host, item: u32) {
        match item {
            MENU_DISCONNECT => host.app.rdp_disconnect(host.block),
            MENU_RECONNECT => host.app.rdp_reconnect(host.block),
            MENU_CTRL_ALT_DEL => host.app.rdp_ctrl_alt_del(host.block),
            MENU_FULL_SCREEN => host.app.rdp_full_toggle(host.block),
            _ => {}
        }
    }

    fn paint(
        &mut self,
        host: &mut Host,
        ui: &egui::Ui,
        g: &BlockGeom,
        active: bool,
        now: Instant,
    ) -> Painted {
        let id = host.block;
        let ctx = ui.ctx();
        let ppp = ctx.pixels_per_point();
        let native = ctx
            .input(|i| i.viewport().native_pixels_per_point)
            .unwrap_or(ppp);
        let (w, h) = body_pixels(g.body, ppp);
        let scale = (native * 100.0).round().clamp(100.0, 500.0) as u32;
        let want = tangram_rdp::DesktopSize::new(w, h, scale);
        // Mouse input only when nothing lies over the block (dialog, menu, question, connections popup), and
        // never under an overlay that is only painted (notice, picker, bar).
        let free = host.app.dialog_of(id).is_none() && host.app.views_have_pointer();
        let overlays = host.app.win.overlays.clone();
        let software = host.app.rdp.software;
        self.full_screen_key = host
            .app
            .config
            .keymap
            .bindings_for(crate::rdpfull::ACTION)
            .first()
            .map(ToString::to_string)
            .unwrap_or_default();
        let Some(b) = host.app.rdp.blocks.get_mut(&id) else {
            return Painted::default();
        };
        b.size = want;
        b.painted = true;
        // Opened by "Verbinden" in the connections block: connect with the size just measured.
        if std::mem::take(&mut b.connect_soon) {
            host.app.rdp_connect(id);
            return Painted {
                wait: Some(Duration::ZERO),
            };
        }
        self.live = b.live().is_some();
        self.connected = b.connected();
        self.target = b.live().map(|l| l.target.clone()).unwrap_or_default();
        self.legacy = b.live().is_some_and(|l| l.legacy);
        self.title_state = Some(match &b.phase {
            Phase::Idle { reason, .. } => reason.clone().unwrap_or_else(t::rdp::not_connected),
            Phase::Live(l) => crate::rdp::text::state_text(&l.state),
        });
        let p = ui.painter_at(g.body);
        p.rect_filled(g.body, body_corners(g), crate::glass::bg(ui::BG.c()));
        let mut painted = Painted::default();
        let click = if self.connected {
            let mouse = Mouse {
                active: active && free,
                free,
                overlays: &overlays,
            };
            painted = paint_desktop(b, ui, g, &mouse, software, want, now);
            None
        } else {
            paint_state(b, ui, g, active, id)
        };
        match click {
            Some(Click::Connect) => host.app.rdp_connect(id),
            Some(Click::Disconnect) => host.app.rdp_disconnect(id),
            None => {}
        }
        painted
    }

    fn key(&mut self, host: &mut Host, k: &KeyPress) -> bool {
        let id = host.block;
        let Some(b) = host.app.rdp.blocks.get(&id) else {
            return false;
        };
        if crate::rdpkeys::capturing(id) {
            // The window messages went to the session already (rdpkeys.rs); what egui still sees is a
            // shortcut that stays with Tangram.
            return false;
        }
        if k.mods.ctrl || k.mods.alt || k.mods.command {
            return false;
        }
        match &b.phase {
            Phase::Idle { .. } => {
                if k.key == egui::Key::Enter {
                    host.app.rdp_connect(id);
                    return true;
                }
                false
            }
            Phase::Live(l) if matches!(l.state, SessionState::Connected(_)) => {
                match key_tap(k.key, k.mods.shift) {
                    Some(events) => {
                        crate::rdptrace::rdp_trace!("egui key sent as scancodes (not captured)");
                        l.session.send_input(&events);
                        true
                    }
                    None => false,
                }
            }
            Phase::Live(_) => false,
        }
    }

    fn text(&mut self, host: &mut Host, text: &str) {
        if let Some(l) = host
            .app
            .rdp
            .blocks
            .get(&host.block)
            .and_then(RdpBlock::live)
            && matches!(l.state, SessionState::Connected(_))
        {
            crate::rdptrace::rdp_trace!(
                "egui text sent as unicode: {} chars",
                text.chars().count()
            );
            l.session.send_input(&text_events(text));
        }
    }

    fn spec(&self) -> Option<BlockSpec> {
        Some(BlockSpec::Rdp {
            connection: self.connection.clone(),
        })
    }

    fn close(&mut self, host: &mut Host) {
        host.app.rdp_close(host.block);
    }
}

/// Corners of the body: rounded at the bottom like every block, square in full screen.
fn body_corners(g: &BlockGeom) -> egui::CornerRadius {
    if g.full_screen {
        egui::CornerRadius::ZERO
    } else {
        style::round_bottom(style::RADIUS)
    }
}

/// The states without image: name, target, state or reason and the button ("Verbinden", or "Abbrechen"
/// while connecting).
fn paint_state(
    b: &RdpBlock,
    ui: &egui::Ui,
    g: &BlockGeom,
    active: bool,
    id: BlockId,
) -> Option<Click> {
    let p = ui.painter_at(g.body);
    let inner = g.body.shrink2(vec2(16.0, 12.0));
    let (line, error, button) = match &b.phase {
        Phase::Idle { reason: None, .. } => (
            t::rdp::not_connected_hint(),
            false,
            t::rdp::button_connect(),
        ),
        Phase::Idle {
            reason: Some(r),
            error,
            first,
        } => (
            r.clone(),
            *error,
            if *first {
                t::rdp::button_connect()
            } else {
                t::rdp::button_reconnect()
            },
        ),
        Phase::Live(l) => (
            match &l.state {
                SessionState::Connecting => t::rdp::connecting_to(Text::data(l.target.clone())),
                SessionState::AwaitingTrust(_) => t::rdp::checking_certificate(),
                s => crate::rdp::text::state_text(s),
            },
            false,
            t::rdp::button_cancel(),
        ),
    };
    let width = inner.width().max(40.0);
    let title = p.layout_t(
        Text::data(tangram_config::putty::display_name(&b.connection).to_owned()),
        ui::font(16.0),
        ui::STRONG.c(),
        width,
    );
    let text = p.layout_t(
        line,
        ui::font(13.0),
        if error { ui::ERROR.c() } else { ui::DIM.c() },
        width,
    );
    let bw = ui::button_width(&p, &button);
    let total = title.size().y + 8.0 + text.size().y + 14.0 + 26.0;
    let top = (inner.center().y - total / 2.0).max(inner.min.y);
    let cx = inner.center().x;
    let tw = title.size().x;
    p.galley(pos2(cx - tw / 2.0, top), title.clone(), ui::STRONG.c());
    let y = top + title.size().y + 8.0;
    let xw = text.size().x;
    p.galley(pos2(cx - xw / 2.0, y), text.clone(), ui::TEXT.c());
    let r = Rect::from_min_size(
        pos2(cx - bw / 2.0, y + text.size().y + 14.0),
        vec2(bw, 26.0),
    );
    let idle = matches!(b.phase, Phase::Idle { .. });
    if ui::button(
        ui,
        &p,
        r,
        Id::unique(("rdp-state-button", id)),
        &button,
        false,
        active && idle,
        true,
    ) {
        return Some(if idle {
            Click::Connect
        } else {
            Click::Disconnect
        });
    }
    if active && idle {
        p.text_t(
            pos2(cx, r.max.y + 10.0),
            Align2::CENTER_TOP,
            t::rdp::enter_connects(),
            ui::font(11.0),
            ui::MUTED.c(),
        );
    }
    None
}

/// Whether a pointer position may reach the session: not on an overlay that is painted over the blocks
/// without an egui layer of its own (notices, picker, bars, the connections popup; `WinState::overlays`, the
/// rectangles of the previous frame, like terminal blocks use them). Over its empty parts egui still sees the
/// image as hovered.
pub(crate) fn uncovered(overlays: &[Rect], pos: egui::Pos2) -> bool {
    !overlays.iter().any(|r| r.contains(pos))
}

/// When the mouse may reach the session.
struct Mouse<'a> {
    /// The block has the focus and nothing lies over it.
    active: bool,
    /// Nothing lies over the block (dialog, menu, question, connections popup).
    free: bool,
    /// Painted overlays ([`uncovered`]).
    overlays: &'a [Rect],
}

/// The connected session: upload, image, pointer, mouse. Returns when to draw again for a bundled upload.
fn paint_desktop(
    b: &mut RdpBlock,
    ui: &egui::Ui,
    g: &BlockGeom,
    mouse: &Mouse,
    software: bool,
    want: tangram_rdp::DesktopSize,
    now: Instant,
) -> Painted {
    let (active, free) = (mouse.active, mouse.free);
    let open = |pos: egui::Pos2| uncovered(mouse.overlays, pos);
    let Phase::Live(l) = &mut b.phase else {
        return Painted::default();
    };
    if l.requested != want {
        l.requested = want;
        l.session.resize(want);
    }
    let ctx = ui.ctx();
    let ppp = ctx.pixels_per_point();
    let frame = l.frame.lock().size();
    let scale_up = l.resize != ResizeSupport::Available;
    let Some(place) = place(g.body, ppp, frame, scale_up) else {
        let p = ui.painter_at(g.body);
        p.text_t(
            g.body.center(),
            Align2::CENTER_CENTER,
            t::rdp::waiting_for_image(),
            ui::font(13.0),
            ui::DIM.c(),
        );
        return Painted::default();
    };
    let r = &mut b.render;
    let wait = upload(r, ctx, &l.frame, !place.one_to_one, software, now);
    let p = ui.painter_at(g.body);
    p.rect_filled(g.body, body_corners(g), Color32::BLACK);
    if let Some(tex) = &r.tex {
        p.image(
            tex.id(),
            place.rect,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }
    // Mouse and pointer.
    let resp = ui.interact(place.rect, Id::unique(("rdp-image", g.id)), IMAGE_SENSE);
    let over =
        free && pointer_over(&resp) && ctx.input(|i| i.pointer.latest_pos()).is_none_or(open);
    let mut events = Vec::new();
    if !active || !free || !ctx.input(|i| i.focused) {
        // The focus went (block or window) or something lies over the block: nothing stays pressed
        // in the session. (The keys are released by `rdpkeys`.)
        let pos = r.last_pos.unwrap_or((0, 0));
        for button in r.held.drain(..) {
            events.push(InputEvent::MouseButton {
                button,
                pressed: false,
                x: pos.0,
                y: pos.1,
            });
        }
    }
    if free {
        let input = ctx.input(|i| i.events.clone());
        for ev in input {
            match ev {
                // A drag that started on the image follows `held` anywhere (also over an overlay).
                egui::Event::PointerMoved(pos) if (over && open(pos)) || !r.held.is_empty() => {
                    if let Some(d) = to_desktop(place.rect, frame, pos)
                        && r.last_pos != Some(d)
                    {
                        r.last_pos = Some(d);
                        events.push(InputEvent::MouseMove { x: d.0, y: d.1 });
                    }
                }
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } => {
                    let button = mouse_button(button);
                    let Some(d) = to_desktop(place.rect, frame, pos) else {
                        continue;
                    };
                    if pressed && over && place.rect.contains(pos) && open(pos) {
                        r.held.push(button);
                    } else if !pressed && r.held.contains(&button) {
                        r.held.retain(|b| *b != button);
                    } else {
                        continue;
                    }
                    r.last_pos = Some(d);
                    crate::rdptrace::rdp_trace!(
                        "mouse {} sent",
                        if pressed { "press" } else { "release" }
                    );
                    events.push(InputEvent::MouseButton {
                        button,
                        pressed,
                        x: d.0,
                        y: d.1,
                    });
                }
                egui::Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                    ..
                } if over && !modifiers.ctrl => {
                    let per = match unit {
                        egui::MouseWheelUnit::Line => NOTCH,
                        egui::MouseWheelUnit::Page => NOTCH * 3.0,
                        egui::MouseWheelUnit::Point => NOTCH / crate::zoom::POINTS_PER_NOTCH,
                    };
                    let pos = r.last_pos.unwrap_or((0, 0));
                    // egui: positive y scrolls up; RDP: positive = up / right (egui's x is the other way).
                    let v = wheel_notches(&mut r.wheel[0], delta.y * per);
                    let h = wheel_notches(&mut r.wheel[1], -delta.x * per);
                    for (d, horizontal) in [(v, false), (h, true)] {
                        if d != 0 {
                            events.push(InputEvent::Wheel {
                                delta: d,
                                horizontal,
                                x: pos.0,
                                y: pos.1,
                            });
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if !events.is_empty() {
        l.session.send_input(&events);
    }
    if over || !r.held.is_empty() {
        paint_pointer(r, ui, &p, &l.frame, place.rect, frame);
    }
    Painted { wait }
}

/// Uploads the changes of the frame (all of it after a size or filter change); returns the wait of a bundled
/// upload. The pixels are copied under the frame's lock, the upload happens after it.
fn upload(
    r: &mut Render,
    ctx: &egui::Context,
    frame: &tangram_rdp::SharedFrame,
    linear: bool,
    software: bool,
    now: Instant,
) -> Option<Duration> {
    let options = if linear {
        egui::TextureOptions::LINEAR
    } else {
        egui::TextureOptions::NEAREST
    };
    let mut s = frame.lock();
    let (w, h) = s.size();
    if w == 0 || h == 0 {
        return None;
    }
    let full = r.tex.is_none() || r.tex_gen != s.size_generation() || r.tex_linear != linear;
    if !full {
        if !s.has_dirty() {
            return None;
        }
        if let Some(wait) = upload_wait(software, r.last_upload, now) {
            return Some(wait);
        }
        let parts: Vec<_> = s
            .take_dirty()
            .into_iter()
            .map(|rect| (rect, s.copy_rect(rect)))
            .collect();
        drop(s);
        if let Some(tex) = &mut r.tex {
            for (rect, data) in parts {
                let image = egui::ColorImage::from_rgba_premultiplied(
                    [usize::from(rect.width), usize::from(rect.height)],
                    &data,
                );
                tex.set_partial([usize::from(rect.x), usize::from(rect.y)], image, options);
            }
        }
    } else {
        let generation = s.size_generation();
        let pixels = s.pixels().to_vec();
        let _ = s.take_dirty();
        drop(s);
        let image =
            egui::ColorImage::from_rgba_premultiplied([usize::from(w), usize::from(h)], &pixels);
        match &mut r.tex {
            Some(tex) => tex.set(image, options),
            None => r.tex = Some(ctx.load_texture("rdp-desktop", image, options)),
        }
        r.tex_gen = generation;
        r.tex_linear = linear;
    }
    r.last_upload = Some(now);
    None
}

/// The server's pointer at the mouse position (over the image): as the system cursor, else drawn.
fn paint_pointer(
    r: &mut Render,
    ui: &egui::Ui,
    p: &egui::Painter,
    frame: &tangram_rdp::SharedFrame,
    rect: Rect,
    size: (u16, u16),
) {
    let (shape, generation) = {
        let s = frame.lock();
        (s.pointer().clone(), s.pointer_generation())
    };
    // Physical pixels per desktop pixel (1 for the 1:1 image).
    let scale = rect.width() * ui.ctx().pixels_per_point() / f32::from(size.0.max(1));
    if crate::rdpcursor::claim(&shape, scale) {
        // egui's cursor stays visible: winit hides a hidden cursor for the whole window, ours included.
        ui.ctx().set_cursor_icon(egui::CursorIcon::Default);
        r.pointer = None;
        return;
    }
    match shape {
        PointerShape::Default => ui.ctx().set_cursor_icon(egui::CursorIcon::Default),
        PointerShape::Hidden => ui.ctx().set_cursor_icon(egui::CursorIcon::None),
        PointerShape::Bitmap(bmp) => {
            ui.ctx().set_cursor_icon(egui::CursorIcon::None);
            if bmp.width == 0 || bmp.height == 0 {
                return;
            }
            if r.pointer.as_ref().is_none_or(|(_, g)| *g != generation) {
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [usize::from(bmp.width), usize::from(bmp.height)],
                    &bmp.rgba,
                );
                let tex =
                    ui.ctx()
                        .load_texture("rdp-pointer", image, egui::TextureOptions::NEAREST);
                r.pointer = Some((tex, generation));
            }
            let Some(pos) = ui.input(|i| i.pointer.hover_pos()) else {
                return;
            };
            let Some((tex, _)) = &r.pointer else {
                return;
            };
            // Points per desktop pixel.
            let k = rect.width() / f32::from(size.0.max(1));
            let min = pos - vec2(f32::from(bmp.hotspot_x), f32::from(bmp.hotspot_y)) * k;
            let ppp = ui.ctx().pixels_per_point();
            let min = pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
            let r = Rect::from_min_size(min, vec2(f32::from(bmp.width), f32::from(bmp.height)) * k);
            p.image(
                tex.id(),
                r,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body() -> Rect {
        Rect::from_min_size(pos2(10.0, 20.0), vec2(400.0, 300.0))
    }

    #[test]
    fn body_size_is_in_whole_physical_pixels() {
        assert_eq!(body_pixels(body(), 1.5), (600, 450));
        assert_eq!(
            body_pixels(Rect::from_min_size(pos2(0.0, 0.0), vec2(100.3, 0.0)), 1.0),
            (100, 1)
        );
    }

    #[test]
    fn a_fitting_image_is_drawn_one_to_one_on_whole_pixels() {
        let pl = place(body(), 1.5, (600, 450), false).unwrap();
        assert!(pl.one_to_one);
        assert_eq!(pl.rect.size(), vec2(400.0, 300.0));
        // A smaller one (resize under way) stays 1:1 in the top left corner.
        let pl = place(body(), 1.5, (300, 200), false).unwrap();
        assert!(pl.one_to_one);
        assert_eq!(pl.rect.min, pos2(10.0, 20.0));
        assert_eq!(pl.rect.size(), vec2(200.0, 200.0 / 1.5));
        // Origin on a whole pixel at 125 %.
        let b = Rect::from_min_size(pos2(10.3, 20.1), vec2(400.0, 300.0));
        let pl = place(b, 1.25, (400, 300), false).unwrap();
        assert_eq!((pl.rect.min.x * 1.25).fract(), 0.0);
        assert_eq!((pl.rect.min.y * 1.25).fract(), 0.0);
        assert!(pl.rect.min.x >= b.min.x && pl.rect.min.y >= b.min.y);
    }

    #[test]
    fn a_larger_image_or_one_that_cannot_resize_is_scaled_with_its_aspect() {
        let pl = place(body(), 1.0, (800, 300), false).unwrap();
        assert!(!pl.one_to_one);
        assert_eq!(pl.rect.width(), 400.0);
        assert_eq!(pl.rect.height(), 150.0);
        assert_eq!(pl.rect.center().y, body().center().y);
        // Without Display Control a small image fills the block too ...
        let pl = place(body(), 1.0, (200, 150), true).unwrap();
        assert!(!pl.one_to_one);
        assert_eq!(pl.rect.size(), vec2(400.0, 300.0));
        // ... unless it only lacks the odd pixel of the even width.
        let pl = place(body(), 1.0, (398, 300), true).unwrap();
        assert!(pl.one_to_one);
        assert!(place(body(), 1.0, (0, 300), false).is_none());
    }

    #[test]
    fn points_map_to_desktop_pixels_and_clamp() {
        let r = Rect::from_min_size(pos2(10.0, 20.0), vec2(200.0, 100.0));
        assert_eq!(to_desktop(r, (400, 200), pos2(10.0, 20.0)), Some((0, 0)));
        assert_eq!(
            to_desktop(r, (400, 200), pos2(110.0, 70.0)),
            Some((200, 100))
        );
        assert_eq!(to_desktop(r, (400, 200), pos2(500.0, -5.0)), Some((399, 0)));
        assert_eq!(to_desktop(r, (0, 200), pos2(10.0, 20.0)), None);
    }

    #[test]
    fn uploads_are_bundled_only_on_the_software_adapter() {
        let t0 = Instant::now();
        let t = |ms| t0 + Duration::from_millis(ms);
        assert_eq!(upload_wait(false, Some(t0), t(1)), None);
        assert_eq!(upload_wait(true, None, t0), None);
        assert_eq!(
            upload_wait(true, Some(t0), t(30)),
            Some(Duration::from_millis(70))
        );
        assert_eq!(upload_wait(true, Some(t0), t(100)), None);
        assert_eq!(upload_wait(true, Some(t0), t(250)), None);
    }

    #[test]
    fn keys_without_text_become_scancodes() {
        assert_eq!(scancode(egui::Key::Enter), Some((0x1C, false)));
        assert_eq!(scancode(egui::Key::ArrowLeft), Some((0x4B, true)));
        assert_eq!(scancode(egui::Key::F12), Some((0x58, false)));
        assert_eq!(scancode(egui::Key::A), None);
        let tap = key_tap(egui::Key::Tab, true).unwrap();
        assert_eq!(tap.len(), 4);
        assert_eq!(
            tap[0],
            InputEvent::Key {
                scancode: 0x2A,
                extended: false,
                pressed: true
            }
        );
        assert_eq!(
            tap[3],
            InputEvent::Key {
                scancode: 0x2A,
                extended: false,
                pressed: false
            }
        );
        assert_eq!(key_tap(egui::Key::Delete, false).unwrap().len(), 2);
    }

    #[test]
    fn text_goes_as_utf16_units_pressed_and_released() {
        let ev = text_events("a€😀\n");
        // a, €: one unit each; the emoji: two; the line feed is dropped.
        assert_eq!(ev.len(), 2 * 4);
        assert_eq!(
            ev[0],
            InputEvent::Unicode {
                code_unit: u16::from(b'a'),
                pressed: true
            }
        );
        assert_eq!(
            ev[1],
            InputEvent::Unicode {
                code_unit: u16::from(b'a'),
                pressed: false
            }
        );
    }

    #[test]
    fn the_wheel_sends_whole_notches_and_keeps_the_rest() {
        let mut acc = 0.0;
        assert_eq!(wheel_notches(&mut acc, 50.0), 0);
        assert_eq!(wheel_notches(&mut acc, 80.0), 120);
        assert!((acc - 10.0).abs() < 1e-3);
        assert_eq!(wheel_notches(&mut acc, -250.0), -240);
        assert_eq!(wheel_notches(&mut acc, 360.0), 360);
    }

    /// Runs one egui frame with `events` over the image at (100, 100)–(300, 250) and, optionally, a drag handle
    /// beside it and a button on top of its corner; returns (`Response::hovered`, [`pointer_over`]) of the image.
    fn image_frame(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        handle: Option<Rect>,
        sense: Sense,
    ) -> (bool, bool) {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0))),
            events,
            ..Default::default()
        };
        let mut out = (false, false);
        let mut full = ctx.run_ui(raw, |ui| {
            if let Some(h) = handle {
                let _ = ui.interact(h, Id::unique("handle"), Sense::drag());
            }
            let image = Rect::from_min_max(pos2(100.0, 100.0), pos2(300.0, 250.0));
            let resp = ui.interact(image, Id::unique("image"), sense);
            // A button over the top-left corner of the image (e.g. a notice in the same layer).
            let button = Rect::from_min_max(pos2(100.0, 100.0), pos2(140.0, 120.0));
            let _ = ui.interact(button, Id::unique("button"), Sense::click());
            out = (resp.hovered(), pointer_over(&resp));
        });
        full.textures_delta.clear();
        out
    }

    fn press(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn moved(x: f32, y: f32) -> egui::Event {
        egui::Event::PointerMoved(pos2(x, y))
    }

    #[test]
    fn a_hover_only_image_loses_a_press_in_its_own_frame() {
        // The cause. egui clears `hovered` of a widget it does not see as interacted with while a
        // button is down, so a real click (press and release in different frames) never reached the session.
        let ctx = egui::Context::default();
        let _ = image_frame(&ctx, vec![moved(150.0, 150.0)], None, Sense::hover());
        assert!(image_frame(&ctx, vec![moved(150.0, 150.0)], None, Sense::hover()).1);
        assert!(
            !image_frame(
                &ctx,
                vec![press(pos2(150.0, 150.0), true)],
                None,
                Sense::hover()
            )
            .1
        );
    }

    #[test]
    fn a_press_in_its_own_frame_and_a_drag_go_to_the_session() {
        let ctx = egui::Context::default();
        let at = pos2(150.0, 150.0);
        let _ = image_frame(&ctx, vec![moved(150.0, 150.0)], None, IMAGE_SENSE);
        assert_eq!(
            image_frame(&ctx, vec![moved(150.0, 150.0)], None, IMAGE_SENSE),
            (true, true)
        );
        assert!(image_frame(&ctx, vec![press(at, true)], None, IMAGE_SENSE).1);
        // Held: within egui's click distance still over the image; beyond it egui gives up the click and the
        // moves and the release follow `held` instead (`paint_desktop`).
        assert!(image_frame(&ctx, vec![moved(152.0, 151.0)], None, IMAGE_SENSE).1);
        let _ = image_frame(&ctx, vec![moved(220.0, 200.0)], None, IMAGE_SENSE);
        assert!(
            image_frame(
                &ctx,
                vec![press(pos2(220.0, 200.0), false)],
                None,
                IMAGE_SENSE
            )
            .1
        );
        // Press and release in one frame (synthetic input) as before.
        assert!(
            image_frame(
                &ctx,
                vec![press(at, true), press(at, false)],
                None,
                IMAGE_SENSE
            )
            .1
        );
    }

    #[test]
    fn a_widget_on_top_of_the_image_keeps_its_clicks() {
        let ctx = egui::Context::default();
        let on_button = pos2(120.0, 110.0);
        let _ = image_frame(&ctx, vec![moved(120.0, 110.0)], None, IMAGE_SENSE);
        assert!(!image_frame(&ctx, vec![moved(120.0, 110.0)], None, IMAGE_SENSE).1);
        assert!(!image_frame(&ctx, vec![press(on_button, true)], None, IMAGE_SENSE).1);
        assert!(!image_frame(&ctx, vec![press(on_button, false)], None, IMAGE_SENSE).1);
    }

    #[test]
    fn a_painted_overlay_over_the_image_keeps_the_mouse_from_the_session() {
        // The connections popup (like notices, picker, bars) is only painted over the blocks; over its
        // empty parts egui still reports the image as hovered. Its rectangle (`WinState::overlays`) decides.
        let ctx = egui::Context::default();
        let in_popup = pos2(200.0, 200.0);
        let _ = image_frame(&ctx, vec![moved(200.0, 200.0)], None, IMAGE_SENSE);
        assert!(
            image_frame(&ctx, vec![moved(201.0, 200.0)], None, IMAGE_SENSE).1,
            "the cause: still over the image for egui"
        );
        let popup = [Rect::from_min_max(pos2(150.0, 180.0), pos2(400.0, 300.0))];
        assert!(!uncovered(&popup, in_popup));
        assert!(!uncovered(&popup, pos2(150.0, 180.0)), "edge belongs to it");
        assert!(uncovered(&popup, pos2(120.0, 150.0)));
        assert!(uncovered(&[], in_popup));
    }

    #[test]
    fn not_over_the_image_while_something_else_is_dragged() {
        let ctx = egui::Context::default();
        let handle = Some(Rect::from_min_max(pos2(10.0, 100.0), pos2(30.0, 250.0)));
        let _ = image_frame(&ctx, vec![moved(20.0, 150.0)], handle, IMAGE_SENSE);
        let _ = image_frame(
            &ctx,
            vec![press(pos2(20.0, 150.0), true)],
            handle,
            IMAGE_SENSE,
        );
        let _ = image_frame(&ctx, vec![moved(60.0, 150.0)], handle, IMAGE_SENSE);
        // The handle is dragged onto the image: no input for the session.
        assert!(!image_frame(&ctx, vec![moved(150.0, 150.0)], handle, IMAGE_SENSE).1);
        let _ = image_frame(
            &ctx,
            vec![press(pos2(150.0, 150.0), false)],
            handle,
            IMAGE_SENSE,
        );
        assert!(image_frame(&ctx, vec![moved(151.0, 150.0)], handle, IMAGE_SENSE).1);
    }
}
