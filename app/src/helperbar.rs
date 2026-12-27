//! The remote helper in the app: tells `tangram_remote::Helpers` when SSH
//! connections connect and end (with the connection's settings), shows its question in the
//! SSH blocks ("Installieren" / "Nicht jetzt" / "Nie für diesen Rechner"), stores the answers in
//! `connections.toml` and shows its messages.
//!
//! The question is a bar at the bottom of each SSH block of the connection. It is not modal:
//! the shell keeps the keyboard, and without an answer nothing happens.

use std::time::Duration;

use eframe::egui::{self, Id, Rect, Stroke, StrokeKind, pos2, vec2};
use tangram_config::HostAppSettings;
use tangram_i18n::{Text, t};
use tangram_i18n_egui::PainterText;
use tangram_remote::{HelperEvent, HelperPolicy, HelperState, InstallPolicy, Offer, UpdatePolicy};
use tangram_ssh::{ConnState, ConnectionKey};

use crate::app::{NoticeSource, TangramApp};
use crate::style;
use crate::tiles::BlockGeom;
use crate::view::ui;
use crate::view::ui::ButtonLook;

/// How long the message after an automatic update stays.
const BRIEF: Duration = Duration::from_secs(6);

/// The connection's helper settings from its configuration.
pub(crate) fn policy_of(app: &HostAppSettings) -> HelperPolicy {
    HelperPolicy {
        install: InstallPolicy::from_setting(app.helper),
        update: match app.helper_update {
            Some(tangram_config::HelperUpdate::Ask) => UpdatePolicy::Ask,
            Some(tangram_config::HelperUpdate::Auto) | None => UpdatePolicy::Auto,
        },
    }
}

/// Size for texts: "0,8 MB" (de) / "0.8 MB" (en).
fn size_text(bytes: u64) -> Text {
    let mb = (bytes as f64 / 1_000_000.0 * 10.0).round() / 10.0;
    t::helperbar::size_mb(Text::decimal(mb, 1))
}

/// Text, explanation of the answers and the label of the first button.
pub(crate) fn offer_texts(offer: &Offer, host: &str, dir: &str) -> (Text, Text, Text) {
    let size = size_text(offer.size);
    // Host and directory are data.
    let (host, dir) = (Text::data(host.to_owned()), Text::data(dir.to_owned()));
    if offer.update {
        (
            t::helperbar::offer_update(dir, host, size),
            t::helperbar::offer_update_hint(),
            t::helperbar::button_update(),
        )
    } else {
        (
            t::helperbar::offer_install(dir, host, size),
            t::helperbar::offer_install_hint(),
            t::helperbar::button_install(),
        )
    }
}

/// An answer in the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Install,
    NotNow,
    Never,
}

impl TangramApp {
    /// Name of the connection `key` in the configuration (from one of its SSH blocks).
    pub(crate) fn helper_name(&self, key: &ConnectionKey) -> String {
        self.blocks_on(key)
            .iter()
            .find_map(|b| self.blocks.term(b)?.ssh.as_ref().map(|s| s.name.clone()))
            .or_else(|| self.remote.helper_names.get(key).cloned())
            .unwrap_or_else(|| key.name.clone())
    }

    pub(crate) fn helper_settings(&self, name: &str) -> HostAppSettings {
        self.config
            .connections
            .resolve_ssh(name)
            .map(|h| h.app)
            .unwrap_or_default()
    }

    /// A connection changed its state (from the SSH events).
    pub(crate) fn helper_connection_state(&mut self, key: &ConnectionKey, state: &ConnState) {
        let Some(helpers) = self.remote.helpers_if_running().cloned() else {
            return;
        };
        match state {
            ConnState::Connected => {
                let name = self.helper_name(key);
                let mut policy = policy_of(&self.helper_settings(&name));
                // A connection made only to look at the durable sessions never installs or updates the
                // helper without asking (it says so instead, `sessmanage.rs`).
                if self.survey_connected(key) {
                    policy.update = tangram_remote::UpdatePolicy::Ask;
                }
                self.remote.helper_names.insert(key.clone(), name.clone());
                helpers.connected(key, policy);
                // Durable sessions ended while offline.
                self.durable_connected(key, &name);
            }
            ConnState::Disconnected(_) | ConnState::NeedsInput(_) => {
                self.remote.helper_asked.remove(key);
                helpers.disconnected(key);
                let dir = self.config.paths.state_dir.clone();
                let shells = self.remote.watch.last.shells(&dir);
                shells.disconnected(key, std::time::Instant::now());
                if let Some(s) = self.remote.sessions_if_running() {
                    s.disconnected(key);
                }
            }
            ConnState::Connecting | ConnState::WaitingForInput => {}
        }
    }

    /// After the configuration changed: the connections take their (new) helper settings.
    pub(crate) fn sync_helper_policies(&mut self) {
        let Some(helpers) = self.remote.helpers_if_running().cloned() else {
            return;
        };
        let names: Vec<(ConnectionKey, String)> = self
            .remote
            .helper_names
            .iter()
            .map(|(k, n)| (k.clone(), n.clone()))
            .collect();
        for (key, name) in names {
            if matches!(self.remote.states.get(&key), Some(ConnState::Connected)) {
                helpers.set_policy(&key, policy_of(&self.helper_settings(&name)));
            }
        }
    }

    /// Messages of the helpers (each frame, after the SSH events).
    pub(crate) fn poll_helpers(&mut self) {
        self.poll_session_tree();
        let Some(helpers) = self.remote.helpers_if_running().cloned() else {
            return;
        };
        for ev in helpers.drain_events() {
            match ev {
                HelperEvent::Notice { key, kind, error } => {
                    self.remote.helper_asked.remove(&key);
                    let text = crate::remote_text::notice(&kind);
                    if error {
                        self.notify(NoticeSource::Connection, true, text);
                    } else {
                        self.notify_brief(NoticeSource::Connection, text, BRIEF);
                    }
                }
                HelperEvent::Consented { key } => {
                    self.store_helper_choice(&key, Some(true));
                    // The helper is there: durable sessions follow, for the connection and its blocks.
                    self.enable_durable_after_install(&key);
                }
                HelperEvent::Shell { key, event, target } => {
                    self.open_from_shell(&key, &event, target.as_ref());
                }
                // Views opened from such a shell follow by themselves: their source is the user, and the hub serves
                // it over the bridge or as another user.
                HelperEvent::Target { key, shell, change } => {
                    let new = self.tt_shell_changed(&key, &shell, change);
                    self.tt_switch_done(&shell, change, new);
                }
                HelperEvent::Prompt {
                    key,
                    session,
                    prompt,
                } => self.tt_password_asked(&key, &session, &prompt),
            }
        }
        self.start_helpers_for_shells(&helpers);
    }

    /// `tt` in the durable sessions of a connection and what is told about its sessions (`sesswatch.rs`) need the
    /// helper of the login user running: start it for [`Self::helpers_to_start`]. A helper that keeps ending is left
    /// `Failed` by `Helpers` itself.
    fn start_helpers_for_shells(&mut self, helpers: &tangram_remote::Helpers) {
        for key in self.helpers_to_start(|k| helpers.state(k)) {
            helpers.ensure(&key);
        }
    }

    /// The connections whose helper is to be started: it is installed and not running (`Idle`, so the connection is
    /// up), the user accepted it (`helper = true`), and a block uses the connection. A view counts as well as a
    /// terminal: one as another user has a helper of its own and never starts that of the login user.
    pub(crate) fn helpers_to_start(
        &self,
        state: impl Fn(&ConnectionKey) -> HelperState,
    ) -> Vec<ConnectionKey> {
        self.remote
            .helper_names
            .iter()
            .filter(|(key, name)| {
                state(key) == HelperState::Idle
                    && self.helper_settings(name).helper == Some(true)
                    && !(self.blocks_on(key).is_empty() && self.view_blocks_on(key).is_empty())
            })
            .map(|(key, _)| key.clone())
            .collect()
    }

    /// Writes `helper` of the connection into `connections.toml` (its update setting stays).
    pub(crate) fn store_helper_choice(&mut self, key: &ConnectionKey, helper: Option<bool>) {
        let name = self.helper_name(key);
        let update = self.helper_settings(&name).helper_update;
        // The entry changed outside the connections block: an old line below its list ("… gespeichert",
        // "keine Abweichungen …") would now be wrong.
        for v in self.blocks.conn_views_mut() {
            v.info = None;
        }
        if let Err(e) = tangram_config::set_ssh_helper(&self.config.paths, &name, helper, update) {
            self.notify(
                NoticeSource::Connection,
                true,
                t::helperbar::not_saved(e.text(), Text::data(name.clone())),
            );
        }
    }

    fn answer_offer(&mut self, key: &ConnectionKey, answer: Answer) {
        let Some(helpers) = self.remote.helpers_if_running().cloned() else {
            return;
        };
        match answer {
            Answer::Install => {
                self.remote.helper_asked.insert(key.clone());
                helpers.install(key);
            }
            Answer::NotNow => helpers.dismiss(key),
            Answer::Never => {
                let name = self.helper_name(key);
                let mut policy = policy_of(&self.helper_settings(&name));
                policy.install = InstallPolicy::Never;
                helpers.set_policy(key, policy);
                self.store_helper_choice(key, Some(false));
            }
        }
    }

    /// The helper questions (and the progress after "Installieren") over the SSH blocks shown.
    pub(crate) fn paint_helper_offers(
        &mut self,
        ui: &egui::Ui,
        geoms: &[BlockGeom],
        overlays: &mut Vec<Rect>,
    ) {
        let Some(helpers) = self.remote.helpers_if_running().cloned() else {
            return;
        };
        let dir = helpers.dir_display();
        let mut answers = Vec::new();
        for g in geoms {
            let Some(key) = self.blocks.term(&g.id).and_then(|b| b.connection()) else {
                continue;
            };
            let offer = helpers.offer(&key);
            let installing = self.remote.helper_asked.contains(&key)
                && helpers.state(&key) == HelperState::Installing;
            if offer.is_none() && !installing {
                continue;
            }
            let host = key.display_name().to_owned();
            let cursor = self
                .blocks
                .term(&g.id)
                .and_then(|b| b.cursor_line)
                .map(|l| {
                    let top = g.origin.y + l as f32 * g.m.cell_h;
                    (top, top + g.m.cell_h)
                });
            if let Some(a) = paint_bar(ui, g, &host, &dir, offer.as_ref(), cursor, overlays) {
                answers.push((key, a));
            }
        }
        for (key, a) in answers {
            self.answer_offer(&key, a);
            ui.ctx().request_repaint();
        }
    }
}

/// Where the bar of height `h` goes: at the bottom of the body, or at the top if it would
/// cover the line of the cursor (`cursor`: its top and bottom), so the shell stays usable.
fn bar_rect(body: Rect, h: f32, cursor: Option<(f32, f32)>) -> Rect {
    let h = h.min(body.height() - 8.0);
    let (left, right) = (body.min.x + 8.0, body.max.x - 8.0);
    let bottom = Rect::from_min_max(
        pos2(left, body.max.y - 8.0 - h),
        pos2(right, body.max.y - 8.0),
    );
    match cursor {
        Some((top, bot)) if bot > bottom.min.y && top < bottom.max.y => Rect::from_min_max(
            pos2(left, body.min.y + 8.0),
            pos2(right, body.min.y + 8.0 + h),
        ),
        _ => bottom,
    }
}

/// Top of the buttons of a bar `r`: below the text (`below`), but never lower than the bar lets them
/// stay inside.
fn buttons_top(below: f32, r: Rect) -> f32 {
    below.min(r.max.y - 26.0 - 6.0)
}

/// One bar over the block body (away from the cursor); returns a clicked answer.
fn paint_bar(
    ui: &egui::Ui,
    g: &BlockGeom,
    host: &str,
    dir: &str,
    offer: Option<&Offer>,
    cursor: Option<(f32, f32)>,
    overlays: &mut Vec<Rect>,
) -> Option<Answer> {
    let body = g.body;
    if body.width() < 120.0 || body.height() < 60.0 {
        return None;
    }
    let p = ui.painter_at(body);
    let inner_w = (body.width() - 16.0 - 20.0).max(40.0);
    let (text, hint, first) = match offer {
        Some(o) => {
            let (t, h, f) = offer_texts(o, host, dir);
            (t, Some(h), Some(f))
        }
        None => (
            t::helperbar::installing(Text::data(dir.to_owned()), Text::data(host.to_owned())),
            None,
            None,
        ),
    };
    let text_g = p.layout_t(&text, ui::font(13.0), ui::TEXT.c(), inner_w);
    let hint_g = hint.map(|h| p.layout_t(&h, ui::font(11.5), ui::DIM.c(), inner_w));
    let buttons_h = if first.is_some() { 26.0 + 8.0 } else { 0.0 };
    let h = 10.0
        + text_g.size().y
        + hint_g.as_ref().map_or(0.0, |g| g.size().y + 4.0)
        + 8.0
        + buttons_h;
    let r = bar_rect(body, h, cursor);
    overlays.push(r);
    p.rect_filled(r, style::round(style::RADIUS), ui::PANEL.c());
    p.rect_stroke(
        r,
        style::round(style::RADIUS),
        Stroke::new(1.0, ui::ACCENT.c()),
        StrokeKind::Inside,
    );
    let clip = p.with_clip_rect(r.intersect(body));
    let mut y = r.min.y + 10.0;
    let x = r.min.x + 10.0;
    let text_h = text_g.size().y;
    // The buttons stay visible in a low block; the text above them is cut off there (like in
    // `ui::two_button_question`).
    let by = buttons_top(
        y + text_h + hint_g.as_ref().map_or(0.0, |g| g.size().y + 4.0) + 4.0,
        r,
    );
    let text_clip = if first.is_some() {
        clip.with_clip_rect(
            clip.clip_rect()
                .intersect(Rect::from_min_max(r.min, pos2(r.max.x, by - 4.0))),
        )
    } else {
        clip.clone()
    };
    text_clip.galley(pos2(x, y), text_g, ui::TEXT.c());
    y += text_h + 4.0;
    if let Some(hg) = hint_g {
        text_clip.galley(pos2(x, y), hg, ui::DIM.c());
    }
    let first = first?;
    let labels = [
        first,
        t::helperbar::button_not_now(),
        t::helperbar::button_never(),
    ];
    let answers = [Answer::Install, Answer::NotNow, Answer::Never];
    let mut bx = x;
    let mut clicked = None;
    for (i, label) in labels.iter().enumerate() {
        let w = ui::button_width(&p, label);
        if bx + w > r.max.x - 6.0 && i > 0 {
            break;
        }
        let br = Rect::from_min_size(pos2(bx, by), vec2(w, 26.0));
        if ui::button(
            ui,
            &clip,
            br,
            Id::unique(("helper-offer", g.id, i)),
            label,
            ButtonLook::PLAIN.focus(i == 0),
        ) {
            clicked = Some(answers[i]);
        }
        bx += w + 8.0;
    }
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_i18n::Lang;

    #[test]
    fn settings_become_policies() {
        let mut a = HostAppSettings::default();
        assert_eq!(policy_of(&a), HelperPolicy::default());
        a.helper = Some(false);
        assert_eq!(policy_of(&a).install, InstallPolicy::Never);
        a.helper = Some(true);
        a.helper_update = Some(tangram_config::HelperUpdate::Ask);
        assert_eq!(
            policy_of(&a),
            HelperPolicy {
                install: InstallPolicy::Allowed,
                update: UpdatePolicy::Ask
            }
        );
    }

    #[test]
    fn the_bar_keeps_clear_of_the_cursor() {
        let body = Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 300.0));
        // Cursor at the top: bar at the bottom.
        let r = bar_rect(body, 100.0, Some((20.0, 36.0)));
        assert_eq!((r.min.y, r.max.y), (192.0, 292.0));
        assert_eq!(bar_rect(body, 100.0, None), r);
        // Cursor at the bottom (full screen): bar at the top.
        let r = bar_rect(body, 100.0, Some((270.0, 286.0)));
        assert_eq!((r.min.y, r.max.y), (8.0, 108.0));
        // Small block: the bar never gets taller than the body.
        let small = Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 80.0));
        assert!(bar_rect(small, 200.0, None).height() <= 72.0);
    }

    #[test]
    fn the_buttons_stay_inside_a_low_bar() {
        let r = Rect::from_min_max(pos2(0.0, 100.0), pos2(300.0, 180.0));
        // Room enough: right below the text.
        assert_eq!(buttons_top(110.0, r), 110.0);
        // Text too long for the bar: the buttons keep their place at the lower edge.
        assert_eq!(buttons_top(400.0, r), 148.0);
    }

    #[test]
    fn question_texts_say_what_each_answer_does() {
        let o = Offer {
            update: false,
            size: 836_144,
        };
        let (t, h, b) = offer_texts(&o, "web", "~/.tangram");
        assert_eq!(
            t.resolve_in(Lang::De),
            "Für Dateien, System und dauerhafte Sitzungen kann Tangram Terminal einen kleinen Helfer \
             (ca. 0,8 MB) nach ~/.tangram/ auf web kopieren."
        );
        assert_eq!(
            t.resolve_in(Lang::En),
            "For files, system, and durable sessions, Tangram Terminal can copy a small helper \
             (about 0.8 MB) to ~/.tangram/ on web."
        );
        assert_eq!(b.resolve_in(Lang::De), "Installieren");
        assert_eq!(b.resolve_in(Lang::En), "Install");
        for (lang, words) in [
            (
                Lang::De,
                [
                    "Installieren:",
                    "Nicht jetzt:",
                    "Nie:",
                    "Ohne Antwort passiert nichts",
                ],
            ),
            (
                Lang::En,
                [
                    "Install:",
                    "Not now:",
                    "Never:",
                    "Nothing happens without an answer",
                ],
            ),
        ] {
            let h = h.resolve_in(lang);
            for w in words {
                assert!(h.contains(w), "{w}");
            }
        }
        let (t, _, b) = offer_texts(
            &Offer {
                update: true,
                size: 746_672,
            },
            "pi",
            "~/.tangram",
        );
        let de = t.resolve_in(Lang::De);
        assert!(
            de.contains("andere Version") && de.contains("0,7 MB"),
            "{de}"
        );
        let en = t.resolve_in(Lang::En);
        assert!(
            en.contains("different version") && en.contains("0.7 MB"),
            "{en}"
        );
        assert_eq!(b.resolve_in(Lang::De), "Aktualisieren");
    }
}
