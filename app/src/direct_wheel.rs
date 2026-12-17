//! Mouse wheel without smoothing on a software adapter, where every picture is rastered on the
//! CPU and each extra one costs a frame of delay.
//!
//! egui spreads a wheel notch over several frames (`smooth_scroll_delta`: 90 % in 0.1 s, the rest in
//! ever smaller steps). With a GPU that is smooth; on a software adapter (WARP, RDP sessions) every
//! one of these frames is rastered on the CPU, so a notch costs several full pictures and the content
//! only stands still after the last of them. This plugin takes the wheel deltas away from egui before
//! it processes its input and hands the whole delta to the frame of the event: one notch, one
//! picture; notches that pile up while a frame is drawn come in one picture too.
//!
//! The events themselves stay as they are for code that reads them (terminal, zoom keys): only egui's
//! own smoothing state never sees their delta. Zoom (the zoom modifier held) becomes an
//! `Event::Zoom` with the factor egui would have reached in total.

use eframe::egui::{
    self, Event, InputOptions, Modifiers, MouseWheelUnit, RawInput, TouchPhase, Vec2, ViewportId,
};

/// What one wheel event does to scrolling and zoom when applied at once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WheelEffect {
    /// Points to add to `smooth_scroll_delta`.
    pub scroll: Vec2,
    /// Factor for the zoom (1.0: none).
    pub zoom: f32,
}

/// The effect of one `TouchPhase::Move` wheel event, worked out like egui 0.38 does (`WheelState`):
/// the unit scaled to points, the horizontal/vertical modifiers, zoom with the zoom modifier. The
/// sum over a notch is what egui's smoothing reaches in total.
pub(crate) fn effect(
    unit: MouseWheelUnit,
    delta: Vec2,
    modifiers: Modifiers,
    options: &InputOptions,
    viewport_height: f32,
) -> WheelEffect {
    let mut d = match unit {
        MouseWheelUnit::Point => delta,
        MouseWheelUnit::Line => options.line_scroll_speed * delta,
        MouseWheelUnit::Page => viewport_height * delta,
    };
    let horizontal = modifiers.matches_any(options.horizontal_scroll_modifier);
    let vertical = modifiers.matches_any(options.vertical_scroll_modifier);
    if horizontal && !vertical {
        d = Vec2::new(d.x + d.y, 0.0);
    }
    if !horizontal && vertical {
        d = Vec2::new(0.0, d.x + d.y);
    }
    if modifiers.matches_any(options.zoom_modifier) {
        WheelEffect {
            scroll: Vec2::ZERO,
            zoom: (options.scroll_zoom_speed * (d.x + d.y)).exp(),
        }
    } else {
        WheelEffect {
            scroll: d,
            zoom: 1.0,
        }
    }
}

/// Takes the deltas of the wheel events out of `events` (set to zero, so that egui's smoothing gets
/// nothing) and returns them in order, with the total scroll this pass. A zoom is appended as
/// `Event::Zoom`.
pub(crate) fn take_deltas(
    events: &mut Vec<Event>,
    options: &InputOptions,
    viewport_height: f32,
) -> (Vec<Vec2>, Vec2) {
    let mut taken = Vec::new();
    let mut scroll = Vec2::ZERO;
    let mut zoom = 1.0;
    for ev in events.iter_mut() {
        if let Event::MouseWheel {
            unit,
            delta,
            phase: TouchPhase::Move,
            modifiers,
            ..
        } = ev
        {
            let e = effect(*unit, *delta, *modifiers, options, viewport_height);
            scroll += e.scroll;
            zoom *= e.zoom;
            taken.push(*delta);
            *delta = Vec2::ZERO;
        }
    }
    if zoom != 1.0 {
        events.push(Event::Zoom(zoom));
    }
    (taken, scroll)
}

/// Puts the deltas taken by [`take_deltas`] back into the wheel events (same order).
pub(crate) fn restore_deltas(events: &mut [Event], taken: &[Vec2]) {
    let mut it = taken.iter();
    for ev in events.iter_mut() {
        if let Event::MouseWheel {
            delta,
            phase: TouchPhase::Move,
            ..
        } = ev
        {
            match it.next() {
                Some(d) => *delta = *d,
                None => return,
            }
        }
    }
}

/// What the input hook took from one pass's input.
struct Taken {
    viewport: ViewportId,
    deltas: Vec<Vec2>,
    scroll: Vec2,
}

/// The plugin (registered only on a software adapter).
#[derive(Default)]
pub(crate) struct DirectWheel {
    taken: Option<Taken>,
    /// Viewports whose current pass scrolled: run it again before painting (see `on_end_pass`).
    /// More than one while an immediate viewport runs its pass inside its parent's.
    scrolled: Vec<ViewportId>,
}

impl egui::Plugin for DirectWheel {
    fn debug_name(&self) -> &'static str {
        "tangram_direct_wheel"
    }

    fn input_hook(&mut self, ctx: &egui::Context, input: &mut RawInput) {
        // Called right before egui processes the input of a pass; `on_begin_pass` of the same pass
        // follows (also for immediate viewports, which run their own pass inside the parent's).
        self.taken = None;
        if !input
            .events
            .iter()
            .any(|e| matches!(e, Event::MouseWheel { .. }))
        {
            return;
        }
        let options = ctx.options(|o| o.input_options);
        let height = input
            .screen_rect
            .or_else(|| ctx.input_for(input.viewport_id, |i| Some(i.viewport_rect())))
            .map_or(0.0, |r| r.height());
        let (deltas, scroll) = take_deltas(&mut input.events, &options, height);
        self.taken = Some(Taken {
            viewport: input.viewport_id,
            deltas,
            scroll,
        });
    }

    fn on_begin_pass(&mut self, ui: &mut egui::Ui) {
        let Some(t) = self.taken.take() else {
            return;
        };
        let ctx = ui.ctx();
        if ctx.viewport_id() != t.viewport {
            return;
        }
        ctx.input_mut(|i| {
            restore_deltas(&mut i.events, &t.deltas);
            restore_deltas(&mut i.raw.events, &t.deltas);
            i.smooth_scroll_delta += t.scroll;
        });
        if t.scroll != Vec2::ZERO {
            self.scrolled.push(t.viewport);
        }
    }

    fn on_end_pass(&mut self, ui: &mut egui::Ui) {
        // An `egui::ScrollArea` takes the wheel at the end of its `show`, after its content is laid
        // out: the content moves only in the next pass. Without a second pass that is a second
        // picture after the one with just the moved scroll bar. egui runs the discarded pass again
        // at once (no input), and only that one is painted.
        let id = ui.ctx().viewport_id();
        if let Some(k) = self.scrolled.iter().position(|v| *v == id) {
            self.scrolled.remove(k);
            ui.ctx()
                .request_discard("wheel: scroll areas move their content one pass late");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::MouseWheelSource;

    fn wheel(unit: MouseWheelUnit, y: f32, modifiers: Modifiers) -> Event {
        Event::MouseWheel {
            unit,
            delta: Vec2::new(0.0, y),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers,
        }
    }

    fn opts() -> InputOptions {
        InputOptions::default()
    }

    #[test]
    fn one_notch_is_the_whole_line_distance_at_once() {
        let o = opts();
        let mut ev = vec![wheel(MouseWheelUnit::Line, -1.0, Modifiers::NONE)];
        let (taken, scroll) = take_deltas(&mut ev, &o, 800.0);
        assert_eq!(scroll, Vec2::new(0.0, -o.line_scroll_speed));
        assert_eq!(taken, vec![Vec2::new(0.0, -1.0)]);
        // egui's own state gets nothing.
        assert!(matches!(ev[0], Event::MouseWheel { delta, .. } if delta == Vec2::ZERO));
    }

    #[test]
    fn notches_that_piled_up_are_summed() {
        let o = opts();
        let mut ev = vec![
            wheel(MouseWheelUnit::Line, -1.0, Modifiers::NONE),
            Event::Text("x".into()),
            wheel(MouseWheelUnit::Line, -1.0, Modifiers::NONE),
            wheel(MouseWheelUnit::Line, 1.0, Modifiers::NONE),
            wheel(MouseWheelUnit::Line, -1.0, Modifiers::NONE),
        ];
        let (taken, scroll) = take_deltas(&mut ev, &o, 800.0);
        assert_eq!(scroll, Vec2::new(0.0, -2.0 * o.line_scroll_speed));
        assert_eq!(taken.len(), 4);
        restore_deltas(&mut ev, &taken);
        let ys: Vec<f32> = ev
            .iter()
            .filter_map(|e| match e {
                Event::MouseWheel { delta, .. } => Some(delta.y),
                _ => None,
            })
            .collect();
        assert_eq!(ys, vec![-1.0, -1.0, 1.0, -1.0]);
    }

    #[test]
    fn pixel_deltas_of_a_touchpad_pass_unchanged() {
        let o = opts();
        let mut ev = vec![
            wheel(MouseWheelUnit::Point, -3.5, Modifiers::NONE),
            wheel(MouseWheelUnit::Point, -12.0, Modifiers::NONE),
        ];
        let (_, scroll) = take_deltas(&mut ev, &o, 800.0);
        assert_eq!(scroll, Vec2::new(0.0, -15.5));
    }

    #[test]
    fn page_unit_uses_the_viewport_height() {
        let o = opts();
        let mut ev = vec![wheel(MouseWheelUnit::Page, 1.0, Modifiers::NONE)];
        let (_, scroll) = take_deltas(&mut ev, &o, 640.0);
        assert_eq!(scroll, Vec2::new(0.0, 640.0));
    }

    #[test]
    fn shift_scrolls_horizontally() {
        let o = opts();
        let e = effect(
            MouseWheelUnit::Line,
            Vec2::new(0.0, 1.0),
            Modifiers::SHIFT,
            &o,
            800.0,
        );
        assert_eq!(e.scroll, Vec2::new(o.line_scroll_speed, 0.0));
    }

    #[test]
    fn the_zoom_modifier_zooms_instead_of_scrolling() {
        let o = opts();
        let mut ev = vec![wheel(MouseWheelUnit::Line, 1.0, Modifiers::COMMAND)];
        let (_, scroll) = take_deltas(&mut ev, &o, 800.0);
        assert_eq!(scroll, Vec2::ZERO);
        let want = (o.scroll_zoom_speed * o.line_scroll_speed).exp();
        assert!(matches!(ev.last(), Some(Event::Zoom(z)) if (z - want).abs() < 1e-6));
    }

    #[test]
    fn start_and_end_phases_are_left_to_egui() {
        let o = opts();
        let mut ev = vec![Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: Vec2::new(0.0, 5.0),
            phase: TouchPhase::End,
            source: MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        }];
        let (taken, scroll) = take_deltas(&mut ev, &o, 800.0);
        assert!(taken.is_empty());
        assert_eq!(scroll, Vec2::ZERO);
    }

    #[test]
    fn a_scrolled_pass_runs_again_before_painting() {
        // `egui::ScrollArea` moves its content one pass after taking the wheel: the pass that
        // scrolled is discarded and run again, so the painted one shows the new position.
        let ctx = egui::Context::default();
        ctx.add_plugin(DirectWheel::default());
        let passes = |events: Vec<Event>| {
            let mut n = 0;
            ctx.run_ui(
                RawInput {
                    events,
                    ..Default::default()
                },
                |_| n += 1,
            )
            .drop_without_applying_deltas();
            n
        };
        assert_eq!(passes(vec![Event::Text("x".into())]), 1);
        assert_eq!(
            passes(vec![wheel(MouseWheelUnit::Line, -1.0, Modifiers::NONE)]),
            2
        );
        assert_eq!(passes(vec![]), 1);
    }

    #[test]
    fn total_distance_matches_eguis_smoothing() {
        // egui with smoothing, frame by frame, against the plugin: same sum.
        let ctx = egui::Context::default();
        let run = |ctx: &egui::Context, time: f64, events: Vec<Event>| {
            let mut got = Vec2::ZERO;
            ctx.run_ui(
                RawInput {
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                // Summed over the passes of the frame (a scrolled pass runs twice).
                |ui| got += ui.input(|i| i.smooth_scroll_delta),
            )
            .drop_without_applying_deltas();
            got
        };
        let mut smooth = run(
            &ctx,
            0.0,
            vec![wheel(MouseWheelUnit::Line, -1.0, Modifiers::NONE)],
        );
        for k in 1..200 {
            smooth += run(&ctx, f64::from(k) / 60.0, vec![]);
        }
        let ctx2 = egui::Context::default();
        ctx2.add_plugin(DirectWheel::default());
        let mut direct = run(
            &ctx2,
            0.0,
            vec![wheel(MouseWheelUnit::Line, -1.0, Modifiers::NONE)],
        );
        let first = direct;
        for k in 1..200 {
            direct += run(&ctx2, f64::from(k) / 60.0, vec![]);
        }
        assert!((smooth.y - direct.y).abs() < 1e-3, "{smooth:?} {direct:?}");
        assert_eq!(first, direct, "everything in the first frame");
    }
}
