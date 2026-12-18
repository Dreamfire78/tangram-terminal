//! Section "Keyboard shortcuts": list of all actions grouped by category, recording of shortcuts by
//! pressing them, removal, per-action and global reset, conflict display.
//!
//! Recording: while a recording is running, the window passes every key press to
//! [`capture`] (hook in `input.rs`) instead of running app shortcuts or sending it to a
//! terminal; the keys are collected in a queue that [`ui`] drains each frame.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui;
use tangram_config::{
    ActionDef, Chord, Config, Conflict, ConflictKind, Key, KeyCombo, Keymap, Modifiers, RdpRoute,
    action_defs, rdp_route, reset_keybinding, reset_rdp_route, set_keybinding, set_rdp_route,
};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText, UiText, rich};

use super::{Cx, SearchItem, SectionId, widgets};
use crate::app::{ACCENT_TEXT, DIM_TEXT};
use crate::icons;
use crate::style::{self, Tone};

// ---------------------------------------------------------------------------------------------
// Capture of key presses (shared with the input handling of the window)
// ---------------------------------------------------------------------------------------------

/// Milliseconds (since `epoch`, plus 1) of the last frame that showed a running recording; 0 =
/// none. A recording that is no longer drawn (tab closed or left) stops capturing by itself.
static RECORDING_SEEN: AtomicU64 = AtomicU64::new(0);
static CAPTURED: Mutex<Vec<KeyCombo>> = Mutex::new(Vec::new());
const CAPTURE_VALID_MS: u64 = 1000;

fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

fn now_ms() -> u64 {
    epoch().elapsed().as_millis() as u64 + 1
}

fn set_recording(on: bool) {
    RECORDING_SEEN.store(if on { now_ms() } else { 0 }, Ordering::Relaxed);
    if !on {
        drain_captured();
    }
}

/// `true` while a shortcut recording is on screen: all keys belong to the editor.
pub(crate) fn capture_active() -> bool {
    let seen = RECORDING_SEEN.load(Ordering::Relaxed);
    seen != 0 && now_ms().saturating_sub(seen) < CAPTURE_VALID_MS
}

/// Hook for the key handling of the window: takes a key press for the running recording.
/// Returns `false` (key not used) if no recording is running.
pub(crate) fn capture(key: egui::Key, physical: Option<egui::Key>, mods: egui::Modifiers) -> bool {
    if !capture_active() {
        return false;
    }
    if let Some(combo) = crate::keys::combo(key, physical, mods)
        && let Ok(mut q) = CAPTURED.lock()
    {
        q.push(combo);
    }
    true
}

fn drain_captured() -> Vec<KeyCombo> {
    CAPTURED
        .lock()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------------------------

/// Result of feeding one key press to a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Feed {
    Cancel,
    More,
    Done,
}

/// Esc (alone) cancels; otherwise the key becomes the next step, up to [`Chord::MAX_STEPS`].
fn feed(steps: &mut Vec<KeyCombo>, combo: KeyCombo) -> Feed {
    if combo.key == Key::Escape && combo.mods == Modifiers::NONE {
        return Feed::Cancel;
    }
    steps.push(combo);
    if steps.len() >= Chord::MAX_STEPS {
        Feed::Done
    } else {
        Feed::More
    }
}

fn texts(chords: &[Chord]) -> Vec<String> {
    chords.iter().map(Chord::to_string).collect()
}

fn default_texts(def: &ActionDef) -> Vec<String> {
    def.defaults
        .iter()
        .filter_map(|s| s.parse::<Chord>().ok())
        .map(|c| c.to_string())
        .collect()
}

/// Another action that already uses exactly `chord`.
fn owner_of(keymap: &Keymap, chord: &Chord, except: &str) -> Option<String> {
    keymap
        .iter()
        .find(|(a, cs)| *a != except && cs.contains(chord))
        .map(|(a, _)| a.to_owned())
}

fn with_added(mut list: Vec<String>, chord: &Chord) -> Vec<String> {
    let t = chord.to_string();
    if !list.contains(&t) {
        list.push(t);
    }
    list
}

fn without(mut list: Vec<String>, chord: &str) -> Vec<String> {
    list.retain(|c| c != chord);
    list
}

/// A single key without Ctrl/Alt/Meta would swallow normal typing in the terminal.
fn is_bare_key(steps: &[KeyCombo]) -> bool {
    matches!(steps, [c] if !c.mods.ctrl && !c.mods.alt && !c.mods.meta && !matches!(c.key, Key::F(_)))
}

fn label_of(defs: &[ActionDef], id: &str) -> Text {
    defs.iter()
        .find(|d| d.id == id)
        .map_or_else(|| Text::data(id), ActionDef::label)
}

/// A stored (canonical, English) shortcut as shown: the key names follow the language.
fn chord_label(canonical: &str) -> Text {
    canonical
        .parse::<Chord>()
        .map_or_else(|_| Text::data(canonical), |c| c.label())
}

/// The texts joined with `", "`.
fn join_comma(items: impl IntoIterator<Item = Text>) -> Option<Text> {
    items.into_iter().reduce(t::settings_keys::comma_join)
}

// ---------------------------------------------------------------------------------------------
// State and UI
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
enum Mode {
    #[default]
    Idle,
    Record {
        action: String,
        steps: Vec<KeyCombo>,
    },
    /// The recorded chord is used by `owner`: ask whether to take it over.
    Confirm {
        action: String,
        chord: Chord,
        owner: String,
    },
    ResetAll,
}

#[derive(Default)]
pub(crate) struct State {
    mode: Mode,
}

/// Writes the list of chords of an action (the defaults again means: remove the own entry).
fn store(cx: &mut Cx<'_>, def: &ActionDef, list: Vec<String>) {
    let id = def.id.as_str();
    if list == default_texts(def) {
        cx.write(id, |p| reset_keybinding(p, id).map(|_| ()));
    } else {
        cx.write(id, |p| set_keybinding(p, id, &list));
    }
}

fn current(cx: &Cx<'_>, id: &str) -> Vec<String> {
    texts(cx.config.keymap.bindings_for(id))
}

/// Where the action's shortcuts go while an RDP block has the focus.
fn route(cx: &Cx<'_>, id: &str) -> RdpRoute {
    rdp_route(&cx.config.settings.rdp_shortcuts, id)
}

/// The action differs from its defaults: own shortcuts or its own RDP route.
fn is_changed(cx: &Cx<'_>, d: &ActionDef) -> bool {
    current(cx, &d.id) != default_texts(d) || route(cx, &d.id) != RdpRoute::default_for(&d.id)
}

/// Back to the defaults: shortcuts and RDP route.
fn reset_action(cx: &mut Cx<'_>, id: &str) {
    cx.write(id, |p| {
        reset_keybinding(p, id)?;
        reset_rdp_route(p, id).map(|_| ())
    });
}

/// Switches the RDP route of an action (the default again means: remove the own entry).
fn store_route(cx: &mut Cx<'_>, id: &str, new: RdpRoute) {
    if new == RdpRoute::default_for(id) {
        cx.write(id, |p| reset_rdp_route(p, id).map(|_| ()));
    } else {
        cx.write(id, |p| set_rdp_route(p, id, new));
    }
}

/// Text and tooltip of the RDP switch of a row.
fn route_text(r: RdpRoute) -> (Text, Text) {
    match r {
        RdpRoute::Session => (
            t::settings_keys::rdp_session(),
            t::settings_keys::rdp_session_tip(),
        ),
        RdpRoute::Local => (
            t::settings_keys::rdp_local(),
            t::settings_keys::rdp_local_tip(),
        ),
    }
}

/// Once per frame, before the rows are drawn (in the section or in the search hits): keeps a
/// running recording alive and handles the keys the window collected since the last frame.
fn begin_frame(ui: &egui::Ui, cx: &mut Cx<'_>, defs: &[ActionDef], state: &mut State) {
    if matches!(state.mode, Mode::Record { .. }) {
        RECORDING_SEEN.store(now_ms(), Ordering::Relaxed);
        ui.ctx().request_repaint_after(Duration::from_millis(250));
    }
    for combo in drain_captured() {
        let Mode::Record { action, steps } = &mut state.mode else {
            break;
        };
        match feed(steps, combo) {
            Feed::Cancel => {
                state.mode = Mode::Idle;
                set_recording(false);
            }
            Feed::More => {}
            Feed::Done => {
                let (action, steps) = (std::mem::take(action), std::mem::take(steps));
                finish_recording(cx, defs, state, action, steps);
            }
        }
    }
}

impl State {
    /// Ends a running recording, question or reset prompt (the search text or the section
    /// changed, so the row it belongs to may no longer be on screen).
    pub(crate) fn end_edit(&mut self) {
        if matches!(self.mode, Mode::Record { .. }) {
            set_recording(false);
        }
        self.mode = Mode::Idle;
    }
}

/// What the shortcut rows among the search hits share (built once per frame).
pub(crate) struct HitSet {
    defs: Vec<ActionDef>,
    conflicts: Vec<Conflict>,
}

/// Starts the frame for shortcut hits of the search: see [`begin_frame`].
pub(crate) fn begin_hits(ui: &egui::Ui, cx: &mut Cx<'_>, state: &mut State) -> HitSet {
    let defs = action_defs();
    begin_frame(ui, cx, &defs, state);
    let conflicts = cx.config.keymap.conflicts();
    HitSet { defs, conflicts }
}

/// The row of one action as a search hit: the same row as in the section.
pub(crate) fn hit_row(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    state: &mut State,
    set: &HitSet,
    action: &str,
) {
    if let Some(d) = set.defs.iter().find(|d| d.id == action) {
        action_row(ui, cx, state, &set.defs, d, &set.conflicts);
    }
}

pub(crate) fn ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State) {
    let defs = action_defs();
    begin_frame(ui, cx, &defs, state);

    let changed_count = defs.iter().filter(|d| is_changed(cx, d)).count();
    widgets::row_frame(ui, |ui| {
        widgets::split_row(
            ui,
            330.0,
            |ui| {
                ui.label_rich(widgets::item_title(&t::settings_keys::heading()));
            },
            |ui| {
                if ui
                    .add_enabled(
                        changed_count > 0,
                        widgets::icon_button(
                            ui,
                            "arrow-rotate-left",
                            &t::settings_keys::reset_all(),
                        ),
                    )
                    .clicked()
                {
                    state.mode = Mode::ResetAll;
                }
            },
        );
        widgets::description(ui, &t::settings_keys::intro());
        if let Mode::ResetAll = state.mode {
            ui.add_space(4.0);
            widgets::warn_line(ui, &t::settings_keys::reset_all_question(changed_count));
            ui.horizontal(|ui| {
                if ui.button_t(t::settings_keys::yes_reset()).clicked() {
                    let ids: Vec<&str> = defs
                        .iter()
                        .filter(|d| is_changed(cx, d))
                        .map(|d| d.id.as_str())
                        .collect();
                    for id in ids {
                        reset_action(cx, id);
                    }
                    state.mode = Mode::Idle;
                }
                if ui.button_t(t::settings::cancel()).clicked() {
                    state.mode = Mode::Idle;
                }
            });
        }
    });

    let conflicts = cx.config.keymap.conflicts();
    let mut category = None;
    for d in &defs {
        if category != Some(d.category()) {
            category = Some(d.category());
            widgets::sub_title(ui, &d.category().title());
        }
        action_row(ui, cx, state, &defs, d, &conflicts);
    }
}

/// Handles a finished recording: store it, or ask if another action has the chord.
fn finish_recording(
    cx: &mut Cx<'_>,
    defs: &[ActionDef],
    state: &mut State,
    action: String,
    steps: Vec<KeyCombo>,
) {
    set_recording(false);
    state.mode = Mode::Idle;
    let Some(chord) = Chord::new(steps) else {
        return;
    };
    let Some(def) = defs.iter().find(|d| d.id == action) else {
        return;
    };
    if cx.config.keymap.bindings_for(&action).contains(&chord) {
        return;
    }
    match owner_of(&cx.config.keymap, &chord, &action) {
        Some(owner) => {
            state.mode = Mode::Confirm {
                action,
                chord,
                owner,
            }
        }
        None => {
            let list = with_added(current(cx, &action), &chord);
            store(cx, def, list);
        }
    }
}

/// Row width from which an action row has its three columns side by side.
const KEY_ROW_WIDE_W: f32 = 620.0;

fn action_row(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    state: &mut State,
    defs: &[ActionDef],
    d: &ActionDef,
    conflicts: &[Conflict],
) {
    let now = current(cx, &d.id);
    let rdp = route(cx, &d.id);
    let changed = is_changed(cx, d);
    let mut add = false;
    let mut remove: Option<String> = None;
    let mut reset = false;
    let mut toggle_rdp = false;
    widgets::row_frame(ui, |ui| {
        // Three columns with the same widths in every row: title / description / TOML name on
        // the left, the shortcuts as chips in the middle, the buttons (with the RDP switch) on
        // the right.
        const RIGHT_W: f32 = 320.0;
        const GAP: f32 = 12.0;
        let total = ui.available_width();
        let left_w = ((total - RIGHT_W - 2.0 * GAP) * 0.45).clamp(160.0, 360.0);
        let mid_w = (total - RIGHT_W - left_w - 2.0 * GAP).max(80.0);
        let left_part = |ui: &mut egui::Ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label_rich(widgets::item_title(&d.label()));
                if changed {
                    style::chip(ui, &t::settings::changed(), Tone::Warn)
                        .on_hover_t(t::settings::differs_from_default());
                }
            });
            widgets::description(ui, &d.description());
            // The action id is a technical name.
            widgets::detail(ui, &Text::data(d.id.as_str()));
        };
        let mid_part = |ui: &mut egui::Ui, remove: &mut Option<String>| {
            ui.horizontal_wrapped(|ui| {
                if now.is_empty() {
                    ui.label_rich(
                        rich(t::settings_keys::no_shortcut())
                            .italics()
                            .color(DIM_TEXT),
                    );
                }
                for t in &now {
                    chip(ui, t, remove);
                }
            });
        };
        // "Reset" is always the last button: right-to-left in the wide row (so it sits at the far right) and
        // reversed in the line below the text of the narrow page: the same place in both forms.
        let mut buttons = |ui: &mut egui::Ui, right_to_left: bool| {
            let order = if right_to_left { [0, 1, 2] } else { [2, 1, 0] };
            for step in order {
                match step {
                    0 => {
                        reset = ui
                            .add_enabled(
                                changed,
                                widgets::icon_button(
                                    ui,
                                    "arrow-rotate-left",
                                    &t::settings::reset(),
                                ),
                            )
                            .on_hover_t(t::settings_keys::reset_tip())
                            .clicked();
                    }
                    1 => {
                        let busy = !matches!(state.mode, Mode::Idle);
                        let label = icons::with_text(
                            "keyboard",
                            &t::settings_keys::add(),
                            13.0,
                            ui.visuals().widgets.inactive.text_color(),
                        );
                        add = ui
                            .add_enabled(!busy, tangram_i18n_egui::button_job(label))
                            .on_hover_t(t::settings_keys::add_tip())
                            .clicked();
                    }
                    _ => {
                        let (text, tip) = route_text(rdp);
                        let label = icons::with_text(
                            "desktop",
                            &text,
                            13.0,
                            ui.visuals().widgets.inactive.text_color(),
                        );
                        toggle_rdp = ui
                            .add(
                                tangram_i18n_egui::button_job(label)
                                    .selected(rdp == RdpRoute::Local),
                            )
                            .on_hover_t(tip)
                            .clicked();
                    }
                }
            }
        };
        if total >= KEY_ROW_WIDE_W {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                ui.allocate_ui_with_layout(
                    egui::vec2(left_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(left_w);
                        left_part(ui);
                    },
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(mid_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(mid_w);
                        mid_part(ui, &mut remove);
                    },
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(RIGHT_W, 0.0),
                    egui::Layout::right_to_left(egui::Align::Min),
                    |ui| buttons(ui, true),
                );
            });
        } else {
            // Narrow page: the three columns lie below each other, nothing is cut off.
            ui.vertical(|ui| {
                left_part(ui);
                ui.add_space(2.0);
                mid_part(ui, &mut remove);
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| buttons(ui, false));
            });
        }
        for c in conflicts
            .iter()
            .filter(|c| c.action_a == d.id || c.action_b == d.id)
        {
            let (other, mine, theirs) = if c.action_a == d.id {
                (&c.action_b, &c.chord_a, &c.chord_b)
            } else {
                (&c.action_a, &c.chord_b, &c.chord_a)
            };
            let other = label_of(defs, other);
            let (mine, theirs) = (
                chord_label(&mine.to_string()),
                chord_label(&theirs.to_string()),
            );
            let text = match c.kind {
                ConflictKind::SameKeys => t::settings_keys::conflict_same(mine, other),
                ConflictKind::HidesChord => t::settings_keys::conflict_hides(mine, other, theirs),
            };
            widgets::error_line(ui, &text);
        }
        if let Some(e) = cx.error(&d.id) {
            widgets::error_line(ui, e);
        }
        mode_panel(ui, cx, state, defs, d);
    });
    if add {
        drain_captured();
        state.mode = Mode::Record {
            action: d.id.clone(),
            steps: Vec::new(),
        };
        RECORDING_SEEN.store(now_ms(), Ordering::Relaxed);
    }
    if let Some(t) = remove {
        store(cx, d, without(now, &t));
    } else if reset {
        reset_action(cx, &d.id);
    } else if toggle_rdp {
        let new = match rdp {
            RdpRoute::Session => RdpRoute::Local,
            RdpRoute::Local => RdpRoute::Session,
        };
        store_route(cx, &d.id, new);
    }
}

/// Recording / confirmation panel inside the row of the action it belongs to.
fn mode_panel(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    state: &mut State,
    defs: &[ActionDef],
    d: &ActionDef,
) {
    match &state.mode {
        Mode::Record { action, steps } if *action == d.id => {
            // The keys pressed so far as shown ("…" while there are none).
            let shown = steps
                .iter()
                .map(KeyCombo::label)
                .reduce(t::settings_keys::then_join)
                .unwrap_or_else(|| Text::data("…"));
            let bare = is_bare_key(steps);
            let can_accept = !steps.is_empty();
            ui.add_space(4.0);
            ui.label_rich(
                rich(t::settings_keys::recording(shown))
                    .size(14.0)
                    .color(ACCENT_TEXT),
            );
            if bare {
                widgets::warn_line(ui, &t::settings_keys::bare_key());
            }
            if can_accept {
                widgets::detail(ui, &t::settings_keys::second_key());
            }
            let mut accept = false;
            let mut cancel = false;
            ui.horizontal(|ui| {
                accept = ui
                    .add_enabled(
                        can_accept,
                        tangram_i18n_egui::button(t::settings_keys::accept()),
                    )
                    .clicked();
                cancel = ui.button_t(t::settings_keys::cancel_esc()).clicked();
            });
            if cancel {
                state.mode = Mode::Idle;
                set_recording(false);
            } else if accept && let Mode::Record { action, steps } = &mut state.mode {
                let (a, s) = (std::mem::take(action), std::mem::take(steps));
                finish_recording(cx, defs, state, a, s);
            }
        }
        Mode::Confirm {
            action,
            chord,
            owner,
        } if *action == d.id => {
            let (chord, owner) = (chord.clone(), owner.clone());
            ui.add_space(4.0);
            widgets::warn_line(
                ui,
                &t::settings_keys::taken(chord_label(&chord.to_string()), label_of(defs, &owner)),
            );
            ui.horizontal(|ui| {
                if ui.button_t(t::settings_keys::accept()).clicked() {
                    let others = without(current(cx, &owner), &chord.to_string());
                    if let Some(od) = defs.iter().find(|x| x.id == owner) {
                        store(cx, od, others);
                    }
                    let list = with_added(current(cx, &d.id), &chord);
                    store(cx, d, list);
                    state.mode = Mode::Idle;
                }
                if ui.button_t(t::settings::cancel()).clicked() {
                    state.mode = Mode::Idle;
                }
            });
        }
        _ => {}
    }
}

/// One shortcut (`canonical`: the stored form) as a pill with a remove button; text and × are
/// centred in it.
fn chip(ui: &mut egui::Ui, canonical: &str, remove: &mut Option<String>) {
    const H: f32 = 22.0;
    const PAD: f32 = 10.0;
    const X_W: f32 = 18.0;
    let font = egui::FontId::monospace(12.0);
    let colors = style::chip_colors(style::Tone::Key);
    let galley = ui
        .painter()
        .layout_no_wrap_t(chord_label(canonical), font.clone(), colors.text);
    let w = PAD + galley.size().x + 4.0 + X_W + 4.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, H), egui::Sense::hover());
    let x_rect = egui::Rect::from_min_max(
        egui::pos2(rect.max.x - 4.0 - X_W, rect.min.y + 2.0),
        egui::pos2(rect.max.x - 4.0, rect.max.y - 2.0),
    );
    let x_resp = ui
        .interact(
            x_rect,
            ui.scope_id().with(("kb-chip-x", canonical)),
            egui::Sense::click(),
        )
        .on_hover_t(t::settings_keys::remove_tip());
    if x_resp.clicked() {
        *remove = Some(canonical.to_owned());
    }
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter();
    let r = style::round(H / 2.0);
    p.rect_filled(rect, r, colors.fill);
    p.rect_stroke(
        rect,
        r,
        egui::Stroke::new(1.0, colors.border),
        egui::StrokeKind::Inside,
    );
    let cy = rect.center().y;
    p.galley(
        egui::pos2(rect.min.x + PAD, cy - style::visual_center(p, &font)),
        galley,
        colors.text,
    );
    if x_resp.hovered() {
        p.circle_filled(x_rect.center(), X_W / 2.0 - 1.0, crate::app::BUTTON_HOVER);
    }
    // The × as two lines: exactly centred, independent of the font.
    let c = x_rect.center();
    let d = 3.5;
    let color = if x_resp.hovered() {
        crate::app::STRONG_TEXT.c()
    } else {
        DIM_TEXT.c()
    };
    let stroke = egui::Stroke::new(1.3, color);
    p.line_segment([c + egui::vec2(-d, -d), c + egui::vec2(d, d)], stroke);
    p.line_segment([c + egui::vec2(-d, d), c + egui::vec2(d, -d)], stroke);
}

/// Search entries: one per action, findable by label, description, category and shortcut text
/// (as shown, and in the stored English form).
pub(crate) fn search_items(config: &Config) -> Vec<SearchItem> {
    action_defs()
        .iter()
        .map(|d| {
            let chords = texts(config.keymap.bindings_for(&d.id));
            let shown = join_comma(chords.iter().map(|c| chord_label(c)))
                .unwrap_or_else(t::settings_keys::no_shortcut);
            let rdp = route_text(rdp_route(&config.settings.rdp_shortcuts, &d.id)).0;
            // The stored form of the shortcuts is searchable too (`Ctrl+K` in a German page).
            let key = std::iter::once(d.id.as_str())
                .chain(chords.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" ");
            SearchItem::action(
                SectionId::Keybindings,
                &d.id,
                t::settings_keys::search_label(d.label()),
                t::settings_keys::search_description(
                    d.category().title(),
                    d.description(),
                    rdp,
                    shown,
                ),
                &key,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(s: &str) -> KeyCombo {
        s.parse().unwrap()
    }

    #[test]
    fn feed_collects_up_to_two_steps_and_esc_cancels() {
        let mut steps = Vec::new();
        assert_eq!(feed(&mut steps, c("Ctrl+K")), Feed::More);
        assert_eq!(feed(&mut steps, c("Ctrl+C")), Feed::Done);
        assert_eq!(steps.len(), 2);
        let mut steps = vec![c("Ctrl+K")];
        assert_eq!(feed(&mut steps, c("Escape")), Feed::Cancel);
        // Esc with a modifier is an ordinary key.
        assert_eq!(feed(&mut Vec::new(), c("Ctrl+Escape")), Feed::More);
    }

    #[test]
    fn list_edits() {
        let chord: Chord = "Ctrl+K".parse().unwrap();
        let l = with_added(vec!["Alt+T".into()], &chord);
        assert_eq!(l, ["Alt+T", "Ctrl+K"]);
        assert_eq!(with_added(l.clone(), &chord), l);
        assert_eq!(without(l, "Alt+T"), ["Ctrl+K"]);
    }

    #[test]
    fn finds_the_owner_of_a_chord() {
        let km = Keymap::defaults();
        let (action, chords) = km.iter().find(|(_, c)| !c.is_empty()).unwrap();
        let chord = chords[0].clone();
        assert_eq!(
            owner_of(&km, &chord, "other:action").as_deref(),
            Some(action)
        );
        assert_eq!(owner_of(&km, &chord, action), None);
    }

    #[test]
    fn defaults_are_not_changed() {
        let km = Keymap::defaults();
        for d in action_defs() {
            assert_eq!(texts(km.bindings_for(&d.id)), default_texts(&d), "{}", d.id);
        }
    }

    #[test]
    fn shortcuts_are_shown_in_the_language_but_stored_canonically() {
        use tangram_i18n::{Lang, with_language};
        let canonical = "Ctrl+Shift+D";
        assert_eq!(chord_label(canonical).resolve_in(Lang::En), "Ctrl+Shift+D");
        assert_eq!(
            chord_label(canonical).resolve_in(Lang::De),
            "Strg+Umschalt+D"
        );
        // the search finds a shortcut by its stored form and by its shown form
        let config = Config::defaults(&tangram_config::Paths::in_home(std::env::temp_dir()));
        let items = search_items(&config);
        // an action with a default chord of the form `Ctrl+<key>`
        let (id, rest) = action_defs()
            .iter()
            .find_map(|d| {
                texts(config.keymap.bindings_for(&d.id))
                    .iter()
                    .find_map(|c| {
                        c.strip_prefix("Ctrl+")
                            .filter(|r| !r.contains('+'))
                            .map(|r| (d.id.clone(), r.to_lowercase()))
                    })
            })
            .expect("a default Ctrl chord");
        let hit = |lang: Lang, q: &str| {
            with_language(lang, || {
                super::super::search::filter(&items, q)
                    .iter()
                    .any(|i| i.key.starts_with(id.as_str()))
            })
        };
        assert!(hit(Lang::De, &format!("ctrl+{rest}")));
        assert!(hit(Lang::De, &format!("strg+{rest}")));
        assert!(hit(Lang::En, &format!("ctrl+{rest}")));
        assert!(!hit(Lang::En, &format!("strg+{rest}")));
    }

    #[test]
    fn search_hits_are_actions_of_the_row() {
        let config = Config::defaults(&tangram_config::Paths::in_home(std::env::temp_dir()));
        let items = search_items(&config);
        assert_eq!(items.len(), action_defs().len());
        for (item, d) in items.iter().zip(action_defs()) {
            assert!(matches!(&item.target, super::super::search::Target::Action(a) if *a == d.id));
        }
    }

    #[test]
    fn ending_the_edit_stops_a_recording() {
        let mut state = State {
            mode: Mode::Record {
                action: "x".into(),
                steps: vec![c("Ctrl+K")],
            },
        };
        set_recording(true);
        assert!(capture_active());
        state.end_edit();
        assert!(!capture_active());
        assert!(matches!(state.mode, Mode::Idle));
        // a question is ended too
        state.mode = Mode::ResetAll;
        state.end_edit();
        assert!(matches!(state.mode, Mode::Idle));
    }

    #[test]
    fn bare_keys_are_flagged() {
        assert!(is_bare_key(&[c("A")]));
        assert!(!is_bare_key(&[c("Ctrl+A")]));
        assert!(!is_bare_key(&[c("F5")]));
        assert!(!is_bare_key(&[c("A"), c("B")]));
    }
}
