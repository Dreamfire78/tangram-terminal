//! The question at every new SSH shell when a durable session is possible:
//! "Use a durable session?" with "Normal" (preselected, Enter), "Durable" and the box "Don't ask again", which
//! stores the answer for the connection (`durable` in `connections.toml`, changeable in the
//! connection settings). A bar in the block like the helper's question (`helperbar.rs`); nothing runs before the
//! answer ([`crate::durable::Phase::Asking`]). The answer also goes into the block's spec (`durable_mode`), so the
//! block starts the same way after Enter or a restart of the program.

use std::collections::HashMap;
use tangram_i18n::{Text, t};
use tangram_i18n_egui::PainterText;

use eframe::egui::{self, Id, Rect, Stroke, StrokeKind, pos2, vec2};
use tangram_layout::{BlockId, BlockSpec};

use crate::app::{NoticeSource, TangramApp};
use crate::style;
use crate::tiles::BlockGeom;
use crate::view::ui;

/// The answer to the question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AskAnswer {
    /// `true` = durable session.
    pub durable: bool,
    /// "Don't ask again": store it for the connection.
    pub remember: bool,
}

/// State of the question in one block: keyboard position and the box.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DurableAsk {
    /// Keyboard position: `false` = "Normal" (the default), `true` = "Durable".
    pub on_durable: bool,
    /// "Don't ask again".
    pub remember: bool,
}

impl DurableAsk {
    /// A key while the question has the keyboard; `Some` once it is answered. Enter takes the selected button
    /// (default "Normal"), Tab and the arrows switch, Space toggles "Don't ask again", Esc is "Normal" for this
    /// shell only.
    pub fn key(&mut self, key: egui::Key) -> Option<AskAnswer> {
        use egui::Key;
        match key {
            Key::Tab | Key::ArrowLeft | Key::ArrowRight => {
                self.on_durable = !self.on_durable;
                None
            }
            Key::Space => {
                self.remember = !self.remember;
                None
            }
            Key::Enter => Some(AskAnswer {
                durable: self.on_durable,
                remember: self.remember,
            }),
            Key::Escape => Some(AskAnswer {
                durable: false,
                remember: false,
            }),
            _ => None,
        }
    }
}

/// The texts of the bar: question and explanation.
pub(crate) fn ask_texts(host: &str) -> (Text, Text) {
    (
        t::durable::ask_question(),
        t::durable::ask_hint(Text::data(host)),
    )
}

/// Questions of all blocks (kept by the app between frames).
pub(crate) type Asks = HashMap<BlockId, DurableAsk>;

impl TangramApp {
    /// Whether block `id` shows the question now.
    pub(crate) fn durable_asking(&self, id: BlockId) -> bool {
        self.blocks
            .get(&id)
            .and_then(|b| b.durable())
            .is_some_and(|d| d.is_asking())
    }

    /// A key in a block that asks: the question takes the keyboard. Returns whether it did.
    pub(crate) fn durable_ask_key(
        &mut self,
        id: BlockId,
        key: egui::Key,
        mods: egui::Modifiers,
    ) -> bool {
        if !self.durable_asking(id) {
            return false;
        }
        if !mods.any() || (mods.shift_only() && key == egui::Key::Tab) {
            let answer = self.durable_asks.entry(id).or_default().key(key);
            if let Some(a) = answer {
                self.answer_durable(id, a);
            }
        }
        true
    }

    /// Applies an answer: the shell starts; the choice goes into the block's spec and, with "Nicht mehr fragen",
    /// into the connection's settings (other blocks of the connection that ask get the same answer).
    pub(crate) fn answer_durable(&mut self, id: BlockId, a: AskAnswer) {
        let Some(name) = self
            .blocks
            .get(&id)
            .and_then(|b| b.ssh.as_ref())
            .map(|s| s.name.clone())
        else {
            return;
        };
        let mut blocks = vec![id];
        if a.remember {
            blocks.extend(
                self.blocks
                    .iter()
                    .filter(|(b, v)| **b != id && v.ssh.as_ref().is_some_and(|s| s.name == name))
                    .map(|(b, _)| *b),
            );
        }
        for b in blocks {
            let Some(d) = self
                .blocks
                .get(&b)
                .and_then(|v| v.durable())
                .filter(|d| d.is_asking())
            else {
                continue;
            };
            d.answer(a.durable);
            self.durable_asks.remove(&b);
            if let Some(BlockSpec::Terminal { durable_mode, .. }) = self.session.spec_mut(b) {
                *durable_mode = Some(a.durable);
            }
        }
        if a.remember {
            // The entry changed outside the connections block: an old line below its list would be wrong now.
            for v in self.conn_views.values_mut() {
                v.info = None;
            }
            if let Err(e) =
                tangram_config::set_ssh_durable(&self.config.paths, &name, Some(a.durable))
            {
                self.notify(
                    NoticeSource::Connection,
                    true,
                    t::durable::ask_not_saved(e.text(), Text::data(name.as_str())),
                );
            }
        }
    }

    /// The questions over the blocks shown; answers given with the mouse are applied.
    pub(crate) fn paint_durable_asks(
        &mut self,
        ui: &egui::Ui,
        geoms: &[BlockGeom],
        overlays: &mut Vec<Rect>,
    ) {
        let asking: Vec<BlockId> = self
            .blocks
            .keys()
            .copied()
            .filter(|b| self.durable_asking(*b))
            .collect();
        self.durable_asks.retain(|b, _| asking.contains(b));
        let mut answers = Vec::new();
        for g in geoms.iter().filter(|g| asking.contains(&g.id)) {
            let host = self
                .blocks
                .get(&g.id)
                .and_then(|b| b.connection())
                .map(|k| if k.name.is_empty() { k.host } else { k.name })
                .unwrap_or_default();
            let ask = self.durable_asks.entry(g.id).or_default();
            if let Some(a) = paint_ask(ui, g, &host, ask, overlays) {
                answers.push((g.id, a));
            }
        }
        for (id, a) in answers {
            self.answer_durable(id, a);
            ui.ctx().request_repaint();
        }
    }
}

/// The bar of one block; returns the answer clicked.
fn paint_ask(
    ui: &egui::Ui,
    g: &BlockGeom,
    host: &str,
    ask: &mut DurableAsk,
    overlays: &mut Vec<Rect>,
) -> Option<AskAnswer> {
    let body = g.body;
    if body.width() < 160.0 || body.height() < 60.0 {
        return None;
    }
    let p = ui.painter_at(body);
    let inner_w = (body.width() - 16.0 - 20.0).max(40.0);
    let (text, hint) = ask_texts(host);
    let text_g = p.layout_t(&text, ui::font(14.0), ui::TEXT.c(), inner_w);
    let hint_g = p.layout_t(&hint, ui::font(11.5), ui::DIM.c(), inner_w);
    let h = (10.0 + text_g.size().y + 4.0 + hint_g.size().y + 10.0 + 26.0 + 10.0)
        .min(body.height() - 16.0);
    let r = Rect::from_min_max(
        pos2(body.min.x + 8.0, body.min.y + 8.0),
        pos2(body.max.x - 8.0, body.min.y + 8.0 + h),
    );
    overlays.push(r);
    p.rect_filled(r, style::round(style::RADIUS), ui::PANEL.c());
    p.rect_stroke(
        r,
        style::round(style::RADIUS),
        Stroke::new(1.0, ui::ACCENT.c()),
        StrokeKind::Inside,
    );
    let clip = p.with_clip_rect(r.intersect(body));
    let x = r.min.x + 10.0;
    let mut y = r.min.y + 10.0;
    let th = text_g.size().y;
    clip.galley(pos2(x, y), text_g, ui::TEXT.c());
    y += th + 4.0;
    let hh = hint_g.size().y;
    clip.galley(pos2(x, y), hint_g, ui::DIM.c());
    y += hh + 10.0;
    let by = y.min(r.max.y - 26.0 - 8.0);
    let mut bx = x;
    let mut answer = None;
    for (i, (label, durable)) in [
        (t::durable::ask_normal(), false),
        (t::durable::ask_durable(), true),
    ]
    .into_iter()
    .enumerate()
    {
        let w = ui::button_width(&p, &label);
        let br = Rect::from_min_size(pos2(bx, by), vec2(w, 26.0));
        if ui::button(
            ui,
            &clip,
            br,
            Id::unique(("durable-ask", g.id, i)),
            &label,
            false,
            ask.on_durable == durable,
            true,
        ) {
            answer = Some(AskAnswer {
                durable,
                remember: ask.remember,
            });
        }
        bx += w + 8.0;
    }
    // "Don't ask again": a box with its label.
    let label = t::durable::ask_remember();
    let lw = p
        .layout_no_wrap_t(&label, ui::font(13.0), ui::TEXT.c())
        .size()
        .x;
    let cr = Rect::from_min_size(pos2(bx + 8.0, by), vec2(16.0 + 6.0 + lw, 26.0));
    let resp = ui.interact(
        cr,
        Id::unique(("durable-ask-remember", g.id)),
        egui::Sense::CLICK,
    );
    if resp.clicked() {
        ask.remember = !ask.remember;
    }
    let bxr = Rect::from_center_size(pos2(cr.min.x + 8.0, cr.center().y), vec2(14.0, 14.0));
    let stroke = if resp.hovered() {
        ui::ACCENT.c()
    } else {
        ui::DIM.c()
    };
    clip.rect_stroke(
        bxr,
        style::round(2.0),
        Stroke::new(1.2, stroke),
        StrokeKind::Inside,
    );
    if ask.remember {
        clip.rect_filled(bxr.shrink(1.0), style::round(2.0), ui::ACCENT.c());
        let c = style::text_on(ui::ACCENT.c());
        clip.line_segment(
            [
                pos2(bxr.min.x + 3.0, bxr.center().y),
                pos2(bxr.min.x + 6.0, bxr.max.y - 3.5),
            ],
            Stroke::new(1.6, c),
        );
        clip.line_segment(
            [
                pos2(bxr.min.x + 6.0, bxr.max.y - 3.5),
                pos2(bxr.max.x - 2.5, bxr.min.y + 3.0),
            ],
            Stroke::new(1.6, c),
        );
    }
    clip.text_t(
        pos2(bxr.max.x + 6.0, cr.center().y),
        egui::Align2::LEFT_CENTER,
        &label,
        ui::font(13.0),
        ui::TEXT.c(),
    );
    answer
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Key;

    #[test]
    fn enter_takes_normal_unless_moved() {
        let mut a = DurableAsk::default();
        assert_eq!(
            a.key(Key::Enter),
            Some(AskAnswer {
                durable: false,
                remember: false
            })
        );
        assert_eq!(a.key(Key::ArrowRight), None);
        assert_eq!(
            a.key(Key::Enter),
            Some(AskAnswer {
                durable: true,
                remember: false
            })
        );
        assert_eq!(a.key(Key::Tab), None);
        assert!(!a.on_durable);
        assert_eq!(a.key(Key::A), None);
    }

    #[test]
    fn space_ticks_do_not_ask_again_and_esc_is_normal_once() {
        let mut a = DurableAsk::default();
        assert_eq!(a.key(Key::Space), None);
        assert!(a.remember);
        a.key(Key::ArrowLeft);
        assert_eq!(
            a.key(Key::Enter),
            Some(AskAnswer {
                durable: true,
                remember: true
            })
        );
        assert_eq!(
            a.key(Key::Escape),
            Some(AskAnswer {
                durable: false,
                remember: false
            })
        );
    }

    #[test]
    fn the_texts_name_the_host_and_tt() {
        use tangram_i18n::Lang::{De, En};
        let (q, h) = ask_texts("web");
        assert_eq!(q.resolve_in(De), "Dauerhafte Sitzung verwenden?");
        for w in ["auf web", "„tt“", "Nicht mehr fragen", "Enter"] {
            assert!(h.resolve_in(De).contains(w), "{w}");
        }
        assert_eq!(q.resolve_in(En), "Use a durable session?");
        for w in ["on web", "“tt”", "Don't ask again", "Enter"] {
            assert!(h.resolve_in(En).contains(w), "{w}");
        }
    }
}
