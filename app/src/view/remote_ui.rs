//! What remote view blocks show while their helper is not ready: a placeholder for a
//! block whose views could not be made yet ([`RemoteWait`]), and a strip over views that lost
//! their connection ([`paint_strip`]). Both offer what helps: "Verbinden", "Installieren …",
//! "Erneut versuchen", and as another user "Passwort eingeben …", "Abbrechen",
//! "Mit su versuchen", "Gemerktes Passwort vergessen". The buttons of the user's side go to the
//! app as [`ViewAction::RunAs`] (they change the hub and the block's views).

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Id, Rect, pos2, vec2};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::PainterText;
use tangram_layout::BlockSpec;

use super::remote::{LinkState, UserNeed};
use super::run_as_app::RunAsAct;
use super::source::SourceHandle;
use super::{BlockContent, Chip, Host, KeyPress, Painted, ViewAction, ui};
use crate::style::{self, Tone};
use crate::tiles::BlockGeom;

/// How often the text is drawn again while something is under way (the link wakes the window
/// itself; this is only a fallback).
const BUSY_REPAINT: Duration = Duration::from_millis(500);

/// A button for a state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Offer {
    Connect,
    Install,
    Retry,
    /// As another user: a step of the user's side (password, cancel, su, forget).
    User(RunAsAct),
}

impl Offer {
    pub fn label(self) -> Text {
        match self {
            Offer::Connect => t::blocks::offer_connect(),
            Offer::Install => t::blocks::offer_install(),
            Offer::Retry => t::blocks::offer_retry(),
            Offer::User(a) => a.label(),
        }
    }

    /// Whether Enter may press it: never "Abbrechen" (a second Enter, e.g. a key repeat after the
    /// password question closed, must not stop the attempt that just started).
    pub fn is_default(self) -> bool {
        !matches!(self, Offer::User(RunAsAct::Cancel))
    }

    /// What the button does, in words (shown next to the buttons).
    pub fn hint(self) -> Text {
        match self {
            Offer::Connect => t::blocks::offer_connect_hint(),
            Offer::Install => t::blocks::offer_install_hint(),
            Offer::Retry => t::blocks::offer_retry_hint(),
            Offer::User(a) => a.hint(),
        }
    }
}

/// The buttons offered in `state` (empty: nothing to do, wait).
pub(crate) fn offers(state: &LinkState, can_install: bool) -> Vec<Offer> {
    match state {
        LinkState::NotConnected(_) => vec![Offer::Connect],
        LinkState::Missing { .. } if can_install => vec![Offer::Install],
        LinkState::Failed(_) => vec![Offer::Retry],
        // As another user: the question is the user's to open, nothing pops up.
        LinkState::Authenticating(_) => vec![Offer::User(RunAsAct::Cancel)],
        LinkState::NeedsUser(UserNeed::Password | UserNeed::WrongPassword, _) => {
            vec![Offer::User(RunAsAct::EnterPassword)]
        }
        LinkState::NeedsUser(UserNeed::StoredRejected, _) => vec![
            Offer::User(RunAsAct::EnterPassword),
            Offer::User(RunAsAct::Forget),
        ],
        LinkState::NeedsUser(UserNeed::Refused, _) => {
            vec![Offer::User(RunAsAct::TrySu), Offer::User(RunAsAct::Retry)]
        }
        // Nothing a button could change (switched off, not supported), or under way.
        LinkState::Missing { .. }
        | LinkState::Unavailable(_)
        | LinkState::Connecting
        | LinkState::Starting
        | LinkState::Reconnecting
        | LinkState::Installing
        | LinkState::Ready => Vec::new(),
    }
}

/// Runs the button `o` over `src`: the link's own ones at once (connecting asks for passwords:
/// the user pressed it); a step of the user's side is returned for the app to run.
pub(crate) fn act(src: &SourceHandle, o: Offer) -> Option<RunAsAct> {
    let link = src.link()?;
    match o {
        Offer::Connect | Offer::Retry => link.connect(true),
        Offer::Install => link.install(),
        Offer::User(a) => return Some(a),
    }
    None
}

/// The state of `src` with its buttons: (text, offers).
fn describe(src: &SourceHandle) -> (Text, Vec<Offer>) {
    let state = src.state();
    let host = src.host().unwrap_or_default();
    let can_install = src.link().is_some_and(|l| l.can_install());
    (state.text(host), offers(&state, can_install))
}

/// A remote block whose views wait for the helper: says where it stands, keeps its spec.
pub(crate) struct RemoteWait {
    spec: BlockSpec,
    src: Arc<SourceHandle>,
}

impl RemoteWait {
    pub fn new(spec: BlockSpec, src: Arc<SourceHandle>) -> Self {
        Self { spec, src }
    }

    fn path(&self) -> Option<&str> {
        match &self.spec {
            BlockSpec::Directory { path, .. } | BlockSpec::Log { path, .. } => Some(path),
            BlockSpec::File { file, .. } => Some(&file.path),
            _ => None,
        }
    }
}

impl BlockContent for RemoteWait {
    fn chip(&self) -> Option<Chip> {
        Some(match self.spec {
            BlockSpec::System { .. } | BlockSpec::Processes { .. } => Chip {
                label: t::blocks::chip_system(),
                tone: Tone::System,
            },
            _ => Chip {
                label: t::blocks::chip_files(),
                tone: Tone::Files,
            },
        })
    }

    fn title(&self) -> String {
        crate::closing::kind_label(&self.spec).resolve()
    }

    fn tooltip(&self) -> String {
        let (text, _) = describe(&self.src);
        match self.path().filter(|p| !p.is_empty()) {
            Some(p) => format!("{p}\n{}", text.resolve()),
            None => text.resolve(),
        }
    }

    fn paint(
        &mut self,
        host: &mut Host,
        ui: &egui::Ui,
        g: &BlockGeom,
        active: bool,
        _now: Instant,
    ) -> Painted {
        // No own block zoom: the global zoom only.
        let _z = super::zscale::Scope::global();
        let sc = super::zscale::sc;
        let body = g.body;
        let p = ui.painter_at(body);
        p.rect_filled(
            body,
            style::round_bottom(style::RADIUS),
            crate::glass::bg(ui::BG.c()),
        );
        let inner = body.shrink2(vec2(sc(16.0), sc(12.0)));
        let (text, offers) = describe(&self.src);
        let mut shown = text;
        if let Some(path) = self.path().filter(|p| !p.is_empty()) {
            shown = t::dir::join_lines(t::dir::join_lines(shown, ""), path);
        }
        let galley = p.layout_t(
            &shown,
            ui::font(13.0),
            ui::TEXT.c(),
            inner.width().max(40.0),
        );
        let text_h = galley.size().y;
        let buttons_h = if offers.is_empty() {
            0.0
        } else {
            sc(26.0 + 14.0)
        };
        let top = (inner.center().y - (text_h + buttons_h) / 2.0).max(inner.min.y);
        let y_btn = (top + text_h + sc(14.0))
            .min(inner.max.y - sc(26.0))
            .max(inner.min.y);
        let clip = Rect::from_min_max(inner.min, pos2(inner.max.x, y_btn - sc(6.0)));
        p.with_clip_rect(clip.intersect(body))
            .galley(pos2(inner.min.x, top), galley, ui::TEXT.c());
        let mut x = inner.min.x;
        let mut clicked = None;
        for (i, o) in offers.iter().enumerate() {
            let w = ui::button_width(&p, &o.label());
            let r = Rect::from_min_size(pos2(x, y_btn), vec2(w, sc(26.0)));
            if ui::button(
                ui,
                &p,
                r,
                Id::unique(("remote-wait", host.block, i)),
                &o.label(),
                false,
                active && o.is_default() && offers.iter().position(|d| d.is_default()) == Some(i),
                true,
            ) {
                clicked = Some(*o);
            }
            x = r.max.x + sc(8.0);
        }
        if let Some(o) = offers.first()
            && x + sc(4.0 + 200.0) <= inner.max.x
        {
            p.text_t(
                pos2(x + sc(4.0), y_btn + sc(13.0)),
                Align2::LEFT_CENTER,
                o.hint(),
                ui::font(11.0),
                ui::MUTED.c(),
            );
        }
        if let Some(o) = clicked
            && let Some(a) = act(&self.src, o)
        {
            host.act(ViewAction::RunAs(a));
        }
        Painted {
            wait: self.src.state().busy().then_some(BUSY_REPAINT),
        }
    }

    fn key(&mut self, host: &mut Host, k: &KeyPress) -> bool {
        // Esc stops a running attempt as another user (Enter never does).
        if k.key == egui::Key::Escape
            && !k.mods.any()
            && matches!(self.src.state(), LinkState::Authenticating(_))
        {
            host.act(ViewAction::RunAs(RunAsAct::Cancel));
            return true;
        }
        if k.key == egui::Key::Enter && !k.mods.any() {
            if let Some(o) = describe(&self.src).1.into_iter().find(|o| o.is_default())
                && let Some(a) = act(&self.src, o)
            {
                host.act(ViewAction::RunAs(a));
            }
            return true;
        }
        false
    }

    fn text(&mut self, _host: &mut Host, _text: &str) {}

    /// Unchanged: the block comes back as it was once the helper is ready.
    fn spec(&self) -> Option<BlockSpec> {
        Some(self.spec.clone())
    }
}

/// Height of the strip over views that lost their connection.
const STRIP_H: f32 = 30.0;

/// What drawing the strip produced.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct StripOut {
    /// Draw again after this time.
    pub wait: Option<Duration>,
    /// A button of the user's side was pressed (the app runs it).
    pub act: Option<RunAsAct>,
}

/// The strip at the bottom of `body` while `src` is not ready (the views keep their content;
/// an unsaved file can still be saved once the connection is back).
pub(crate) fn paint_strip(
    ui: &egui::Ui,
    body: Rect,
    block: tangram_layout::BlockId,
    src: &SourceHandle,
) -> StripOut {
    let mut out = StripOut::default();
    if src.state() == LinkState::Ready || body.height() < STRIP_H {
        return out;
    }
    let (text, offers) = describe(src);
    let strip = Rect::from_min_max(pos2(body.min.x, body.max.y - STRIP_H), body.max);
    let p = ui.painter_at(strip);
    // Swallow clicks on the strip (they must not reach the view below).
    let _ = ui.interact(
        strip,
        Id::unique(("remote-strip-bg", block)),
        egui::Sense::click(),
    );
    p.rect_filled(strip, style::round_bottom(style::RADIUS), ui::NOTICE.c());
    let mut right = strip.max.x - 8.0;
    for (i, o) in offers.iter().enumerate().rev() {
        let w = ui::button_width(&p, &o.label());
        let r = Rect::from_min_size(pos2(right - w, strip.min.y + 3.0), vec2(w, STRIP_H - 6.0));
        if ui::button(
            ui,
            &p,
            r,
            Id::unique(("remote-strip", block, i)),
            &o.label(),
            false,
            false,
            true,
        ) {
            out.act = act(src, *o);
        }
        right = r.min.x - 8.0;
    }
    let text_rect = Rect::from_min_max(
        pos2(strip.min.x + 10.0, strip.min.y),
        pos2(right, strip.max.y),
    );
    let galley = p.layout_no_wrap_t(&text, ui::font(12.0), ui::TEXT.c());
    p.with_clip_rect(text_rect).galley(
        pos2(text_rect.min.x, strip.center().y - galley.size().y / 2.0),
        galley,
        ui::TEXT.c(),
    );
    out.wait = src.state().busy().then_some(BUSY_REPAINT);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_state_offers_what_helps() {
        assert_eq!(
            offers(&LinkState::NotConnected(None), false),
            vec![Offer::Connect]
        );
        let missing = LinkState::Missing { update: false };
        assert_eq!(offers(&missing, true), vec![Offer::Install]);
        assert!(offers(&missing, false).is_empty());
        assert_eq!(
            offers(&LinkState::Failed("x".into()), true),
            vec![Offer::Retry]
        );
        for s in [
            LinkState::Unavailable("aus".into()),
            LinkState::Connecting,
            LinkState::Starting,
            LinkState::Reconnecting,
            LinkState::Installing,
            LinkState::Ready,
        ] {
            assert!(offers(&s, true).is_empty(), "{s:?}");
        }
        assert_eq!(
            LinkState::Reconnecting
                .text("web")
                .resolve_in(tangram_i18n::Lang::De),
            "Verbindung getrennt – verbinde neu …"
        );
    }

    #[test]
    fn as_another_user_every_state_has_its_buttons() {
        use RunAsAct::*;
        let need = |n| LinkState::NeedsUser(n, "t".into());
        let user = |v: &[RunAsAct]| v.iter().map(|a| Offer::User(*a)).collect::<Vec<_>>();
        assert_eq!(
            offers(&need(UserNeed::Password), true),
            user(&[EnterPassword])
        );
        assert_eq!(
            offers(&need(UserNeed::WrongPassword), true),
            user(&[EnterPassword])
        );
        assert_eq!(
            offers(&need(UserNeed::StoredRejected), true),
            user(&[EnterPassword, Forget])
        );
        assert_eq!(
            offers(&need(UserNeed::Refused), true),
            user(&[TrySu, Retry])
        );
        assert_eq!(
            offers(&LinkState::Authenticating("t".into()), true),
            user(&[Cancel])
        );
    }
}
