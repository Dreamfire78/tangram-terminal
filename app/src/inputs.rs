//! Input fields and drop-downs of the whole app.
//!
//! Everything is egui's own [`egui::TextEdit`] and [`egui::ComboBox`]: cursor, selection with
//! Shift and the mouse, double click (word), Ctrl+A/C/X/V/Z, Ctrl+←/→, Home/End and the open
//! list come from egui. This module only adds what Windows users expect on top of that:
//!
//! - text field: a right-click menu (Undo, Cut, Copy, Paste, Delete, Select all; unusable
//!   entries greyed out), and a right click no longer drops the selection;
//! - drop-down: Alt+↓ / Alt+↑ / F4 open and close the list, ↑/↓ (also Home/End) change the
//!   value while the list is closed, a letter jumps to the next entry starting with it, Enter
//!   takes the value and closes the list, Esc closes it and restores the value it had when the
//!   list opened; Space and Enter do not open the list (Enter belongs to the form).
//!
//! Password fields stay masked; their menu offers no Undo, Cut or Copy, and egui's undo history
//! of them is emptied every frame (no copies of the typed secret stay in egui's memory).

use std::ops::Range;

use eframe::egui::{
    self, Event, EventFilter, Id, IdSalt, Key, Modifiers, Response, TextBuffer, TextEdit, Ui,
    text::{CCursor, CCursorRange},
};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::UiText;

// ----- text fields ------------------------------------------------------------------------------

/// An entry of the right-click menu of a text field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditAction {
    Undo,
    Cut,
    Copy,
    Paste,
    Delete,
    SelectAll,
}

impl EditAction {
    pub const ALL: [EditAction; 6] = [
        EditAction::Undo,
        EditAction::Cut,
        EditAction::Copy,
        EditAction::Paste,
        EditAction::Delete,
        EditAction::SelectAll,
    ];

    pub fn label(self) -> Text {
        match self {
            EditAction::Undo => t::inputs::undo(),
            EditAction::Cut => t::inputs::cut(),
            EditAction::Copy => t::inputs::copy(),
            EditAction::Paste => t::inputs::paste(),
            EditAction::Delete => t::inputs::delete(),
            EditAction::SelectAll => t::inputs::select_all(),
        }
    }

    /// The shortcut as shown, formatted by the one key-name formatter of `tangram-config` (Ctrl/Strg ...).
    pub fn shortcut(self) -> Text {
        let canonical = match self {
            EditAction::Undo => "Ctrl+Z",
            EditAction::Cut => "Ctrl+X",
            EditAction::Copy => "Ctrl+C",
            EditAction::Paste => "Ctrl+V",
            EditAction::Delete => "Delete",
            EditAction::SelectAll => "Ctrl+A",
        };
        match canonical.parse::<tangram_config::KeyCombo>() {
            Ok(combo) => combo.label(),
            // Not reachable (fixed names); shown as written, like any data.
            Err(_) => Text::data(canonical),
        }
    }
}

/// What the menu knows about the field when it opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FieldInfo {
    /// Number of characters in the field.
    pub chars: usize,
    /// The selection (characters, `start <= end`); empty: only the caret.
    pub selection: (usize, usize),
    /// A masked field (password).
    pub password: bool,
    /// The text can be changed (not read-only).
    pub editable: bool,
    /// egui has an earlier state to go back to.
    pub can_undo: bool,
}

/// Whether menu entry `action` can be used (like the Windows edit menu: no Copy without a
/// selection, no Undo, Cut or Copy in a password field, ...).
pub(crate) fn enabled(action: EditAction, f: &FieldInfo) -> bool {
    let selected = f.selection.0 < f.selection.1;
    match action {
        EditAction::Undo => f.editable && !f.password && f.can_undo,
        EditAction::Cut => f.editable && !f.password && selected,
        EditAction::Copy => !f.password && selected,
        EditAction::Paste => f.editable,
        EditAction::Delete => f.editable && selected,
        EditAction::SelectAll => f.chars > 0 && !(f.selection.0 == 0 && f.selection.1 == f.chars),
    }
}

/// The result of a menu entry (other than Undo, which needs egui's history).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Applied {
    /// The new selection (characters).
    pub selection: Range<usize>,
    /// Text for the clipboard.
    pub copy: Option<String>,
    /// Ask the window for the clipboard text (it arrives as a paste event in the next frame).
    pub paste: bool,
    /// The text was changed.
    pub changed: bool,
}

/// Runs menu entry `action` on `text` with selection `sel` (characters). Undo is not handled
/// here (see [`Field`]).
pub(crate) fn apply(text: &mut dyn TextBuffer, sel: Range<usize>, action: EditAction) -> Applied {
    let n = text.as_str().chars().count();
    let sel = sel.start.min(n)..sel.end.min(n);
    let selected = || -> String { text_slice(text.as_str(), sel.clone()).to_owned() };
    let mut out = Applied {
        selection: sel.clone(),
        copy: None,
        paste: false,
        changed: false,
    };
    match action {
        EditAction::Undo => {}
        EditAction::Copy => {
            if !sel.is_empty() {
                out.copy = Some(selected());
            }
        }
        EditAction::Cut | EditAction::Delete => {
            if !sel.is_empty() {
                if action == EditAction::Cut {
                    out.copy = Some(selected());
                }
                text.delete_char_range(
                    egui::text::CharIndex(sel.start)..egui::text::CharIndex(sel.end),
                );
                out.selection = sel.start..sel.start;
                out.changed = true;
            }
        }
        EditAction::Paste => out.paste = true,
        EditAction::SelectAll => out.selection = 0..n,
    }
    out
}

fn text_slice(s: &str, r: Range<usize>) -> &str {
    let byte = |c: usize| s.char_indices().nth(c).map_or(s.len(), |(b, _)| b);
    &s[byte(r.start)..byte(r.end)]
}

fn char_range(r: &CCursorRange) -> Range<usize> {
    let (a, b) = (r.primary.index.0, r.secondary.index.0);
    a.min(b)..a.max(b)
}

/// Salt of the id that marks a field to take the keyboard again (after a menu entry).
const REFOCUS: &str = "tangram-refocus";

/// A one-line or multi-line text field: egui's [`TextEdit`] with the right-click menu of
/// Windows. Use it with `ui.add(..)` or `ui.put(rect, ..)`.
pub(crate) struct Field<'t> {
    edit: TextEdit<'t>,
    id: Option<Id>,
    password: bool,
}

impl<'t> Field<'t> {
    /// `edit` gets the id `id` (also when it set one itself).
    pub fn new(id: Id, edit: TextEdit<'t>) -> Self {
        Self {
            edit,
            id: Some(id),
            password: false,
        }
    }

    /// `edit` gets the id egui would give it (the next automatic id of the `Ui`).
    pub fn auto(edit: TextEdit<'t>) -> Self {
        Self {
            edit,
            id: None,
            password: false,
        }
    }

    /// A masked field: dots, no Undo/Cut/Copy, no undo history kept.
    pub fn password(mut self) -> Self {
        self.password = true;
        self
    }
}

impl egui::Widget for Field<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let Field { edit, id, password } = self;
        let id = id.unwrap_or_else(|| {
            // What `TextEdit` does without an id.
            let id = ui.next_auto_id();
            ui.skip_ahead_auto_ids(1);
            id
        });
        let ctx = ui.ctx().clone();
        // A right press would put the caret under the pointer (egui), and a click into the open
        // menu takes egui's focus from the field, which drops the selection: Windows keeps the
        // selection for the menu.
        let before = egui::TextEdit::load_state(&ctx, id).and_then(|s| s.cursor.char_range());
        let menu_was_open = egui::Popup::is_id_open(&ctx, id.with("popup"));
        let right_press = ui.input(|i| i.pointer.secondary_pressed() && !i.pointer.primary_down());
        let editable_hint = !ui.is_enabled();
        note_field(&ctx, id);
        if ctx
            .data_mut(|d| {
                d.get_temp::<bool>(id.with(REFOCUS))
                    .inspect(|_| d.remove::<bool>(id.with(REFOCUS)))
            })
            .is_some()
        {
            ctx.memory_mut(|m| m.request_focus(id));
        }
        if ctx.memory(|m| m.has_focus(id)) {
            altgr_as_text(ui);
        }
        let (out, text) = edit.id(id).password(password).show_returning_text(ui);
        let mut resp = out.response.response.clone();
        let mut state = out.state.clone();
        let mut store = false;
        if (menu_was_open || right_press && resp.hovered()) && before.is_some() {
            state.cursor.set_char_range(before);
            store = true;
        }
        if password {
            state.clear_undoer();
            store = true;
        }
        let range = state
            .cursor
            .char_range()
            .unwrap_or_else(|| CCursorRange::one(CCursor::end_of_str(text.as_str())));
        let sel = char_range(&range);
        let info = FieldInfo {
            chars: text.as_str().chars().count(),
            selection: (sel.start, sel.end),
            password,
            editable: text.is_mutable() && !editable_hint,
            can_undo: !password && state.undoer().has_undo(&(range, text.as_str().to_owned())),
        };
        let had_focus = resp.has_focus() || ui.memory(|m| m.had_focus_last_frame(id));
        let mut chosen = None;
        let menu = crate::menu::context_menu(&resp, |ui| {
            for action in EditAction::ALL {
                if action == EditAction::Delete {
                    ui.separator();
                }
                let b = tangram_i18n_egui::button_shortcut(action.label(), action.shortcut());
                let rr = ui.add_enabled(enabled(action, &info), b);
                if rr.clicked() {
                    chosen = Some(action);
                    ui.close();
                }
            }
        });
        if let Some(m) = &menu {
            note_popup(&ctx, egui::Popup::default_response_id(&resp));
            // A press in the open menu must not take the keyboard from the field (egui gives
            // it up on any press elsewhere).
            let in_menu = ui.input(|i| {
                !i.pointer.any_pressed()
                    || i.pointer
                        .press_origin()
                        .is_some_and(|p| m.response.rect.contains(p))
            });
            if in_menu && had_focus && !resp.has_focus() {
                ui.memory_mut(|mem| mem.request_focus(id));
            }
        }
        if let Some(action) = chosen {
            ui.memory_mut(|mem| mem.request_focus(id));
            // egui may still drop the focus at the end of this frame (the click closed the menu
            // in another layer): the field takes it again in the next frame.
            ctx.data_mut(|d| d.insert_temp(id.with(REFOCUS), true));
            if action == EditAction::Undo {
                let mut undoer = state.undoer();
                if let Some((r, t)) = undoer.undo(&(range, text.as_str().to_owned())) {
                    let (r, t) = (*r, t.clone());
                    text.replace_with(&t);
                    state.cursor.set_char_range(Some(r));
                    resp.mark_changed();
                }
                state.set_undoer(undoer);
            } else {
                let done = apply(text, sel, action);
                if let Some(c) = done.copy {
                    ctx.copy_text(c);
                }
                if done.paste {
                    // The clipboard text arrives as a paste event in the next frame.
                    ctx.data_mut(|d| d.insert_temp(paste_pending_id(), id));
                    ctx.request_repaint();
                }
                if done.changed {
                    resp.mark_changed();
                }
                state.cursor.set_char_range(Some(CCursorRange::two(
                    CCursor::new(done.selection.start),
                    CCursor::new(done.selection.end),
                )));
            }
            store = true;
            ctx.request_repaint();
        }
        if store {
            state.store(&ctx, id);
        }
        resp
    }
}

/// On Windows AltGr arrives as Ctrl+Alt, and egui drops the text of key presses with Ctrl held:
/// the character of the keyboard layout (e.g. `@` on German keyboards) becomes a text event.
fn altgr_as_text(ui: &mut Ui) {
    ui.input_mut(|i| {
        let mut out = Vec::with_capacity(i.events.len());
        for ev in i.events.drain(..) {
            if let Event::Key {
                physical_key,
                pressed: true,
                modifiers,
                ..
            } = &ev
                && modifiers.ctrl
                && modifiers.alt
                && let Some(c) = crate::keys::ctrl_alt_char(*physical_key, modifiers.shift)
            {
                out.push(Event::Text(c.to_string()));
                continue;
            }
            out.push(ev);
        }
        i.events = out;
    });
}

/// Whether the egui widget with the keyboard focus is an input field or drop-down: typed text
/// and editing keys then belong to it, not to the app's own keyboard handling.
pub(crate) fn field_focus(ctx: &egui::Context) -> bool {
    ctx.memory(|m| m.focused()).is_some_and(|f| {
        egui::TextEdit::load_state(ctx, f).is_some()
            || ctx.data(|d| d.get_temp::<ComboMemory>(f.with(COMBO_MEMORY)).is_some())
    })
}

// ----- leaving a field with Esc ---------------------------------------------------------

/// egui drops the keyboard focus of a text field itself when Esc is pressed (before the app sees
/// the key), and the forms of the app take it back in the next frame ([`sync_focus`]). The first
/// Esc in a field must only leave the field: the content stays, the block stays focused, and
/// Ctrl+Shift+Arrow switches the block. Only a further Esc does what Esc does without a field.
///
/// Whether `Esc` (`key`, `mods`) leaves a field: a plain Esc, a field had the keyboard at the end
/// of the last frame (`had_field`), egui has taken it away since (`field_now` is false) and no
/// list or menu is open (those take Esc themselves).
pub(crate) fn esc_leaves_field(
    key: Key,
    mods: Modifiers,
    had_field: bool,
    field_now: bool,
    popup: bool,
) -> bool {
    key == Key::Escape && !mods.any() && had_field && !field_now && !popup
}

/// Whether a key press ends the "fields released" state (the forms may take the keyboard again):
/// everything except Esc itself and the keys that move between blocks (as bound now; factory:
/// Ctrl+Shift+Arrow).
pub(crate) fn key_reclaims_fields(key: Key, mods: Modifiers) -> bool {
    let block_nav = crate::keys::is_nav_key(key, None, mods);
    // The modifier keys alone arrive as key presses of their own (physical keys).
    let modifier = matches!(
        key,
        Key::ShiftLeft
            | Key::ShiftRight
            | Key::ControlLeft
            | Key::ControlRight
            | Key::AltLeft
            | Key::AltRight
            | Key::SuperLeft
            | Key::SuperRight
    );
    !(key == Key::Escape || block_nav || modifier)
}

/// Per window (viewport), like the other keyboard state here.
fn released_id(ctx: &egui::Context) -> Id {
    Id::unique(("tangram-fields-released", ctx.viewport_id()))
}

fn esc_left_id(ctx: &egui::Context) -> Id {
    Id::unique(("tangram-esc-left-field", ctx.viewport_id()))
}

/// Esc left the field: the forms must not take the keyboard back until the user types, presses a
/// key (other than Esc and the block navigation) or clicks.
pub(crate) fn release_fields(ctx: &egui::Context) {
    let pass = ctx.cumulative_pass_nr();
    let (released, left) = (released_id(ctx), esc_left_id(ctx));
    ctx.data_mut(|d| {
        d.insert_temp(released, true);
        d.insert_temp(left, pass);
    });
}

/// The forms may take the keyboard again ([`release_fields`] ends).
pub(crate) fn reclaim_fields(ctx: &egui::Context) {
    let id = released_id(ctx);
    if ctx.data(|d| d.get_temp::<bool>(id).unwrap_or(false)) {
        ctx.data_mut(|d| d.remove::<bool>(id));
    }
}

/// Whether the forms are kept from taking the keyboard ([`release_fields`]).
pub(crate) fn fields_released(ctx: &egui::Context) -> bool {
    let id = released_id(ctx);
    ctx.data(|d| d.get_temp::<bool>(id).unwrap_or(false))
}

/// Whether an Esc left a field in this pass (other readers of Esc, e.g. an editor that closes
/// with it, must then leave the key alone).
pub(crate) fn esc_left_field(ctx: &egui::Context) -> bool {
    let (pass, id) = (ctx.cumulative_pass_nr(), esc_left_id(ctx));
    ctx.data(|d| d.get_temp::<u64>(id)) == Some(pass)
}

/// Where a form of the app wants egui's keyboard focus ([`sync_focus`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Want {
    /// On this field (the form's keyboard position is there).
    Field(Id),
    /// Leave it as it is (e.g. a search field the user may click into).
    Keep,
    /// On no field of the form (a button has the position, or the form has no keyboard).
    Nothing,
}

/// Keeps egui's keyboard focus where a form of the app wants it. The app's forms keep their own
/// keyboard position (Tab order, also over painted buttons) and say with `want` where the focus
/// belongs. `ids`: all fields of the form; `owner` names the form. The focus is only taken when
/// nothing else (another egui widget) has it and no list or menu is open.
pub(crate) fn sync_focus(ctx: &egui::Context, owner: Id, ids: &[Id], want: Want) {
    let key = owner.with("tangram-form-fields");
    let last: Vec<Id> = ctx.data(|d| d.get_temp(key)).unwrap_or_default();
    let focused = ctx.memory(|m| m.focused());
    let ours = |f: Id| ids.contains(&f) || last.contains(&f);
    match want {
        Want::Field(w) => {
            if focused != Some(w)
                && !fields_released(ctx)
                && focused.is_none_or(ours)
                && !popup_open(ctx)
            {
                ctx.memory_mut(|m| m.request_focus(w));
                ctx.request_repaint();
            }
        }
        Want::Keep => {}
        Want::Nothing => {
            if let Some(f) = focused.filter(|&f| ours(f)) {
                ctx.memory_mut(|m| m.surrender_focus(f));
            }
        }
    }
    ctx.data_mut(|d| d.insert_temp(key, ids.to_vec()));
}

/// Whether the user put the keyboard on this field with the mouse in this frame (a press or a
/// click on it); the form then moves its own keyboard position there. Focus the form gave the
/// field itself does not count.
pub(crate) fn taken_by_pointer(resp: &Response) -> bool {
    resp.clicked()
        || (resp.gained_focus() && resp.ctx.input(|i| i.pointer.any_pressed()) && resp.hovered())
}

/// Puts the caret of text field `id` at the end of `text` (before the field gets the focus
/// because text was typed while it had none).
pub(crate) fn caret_to_end(ctx: &egui::Context, id: Id, text: &str) {
    let mut st = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    st.cursor
        .set_char_range(Some(CCursorRange::one(CCursor::end_of_str(text))));
    st.store(ctx, id);
}

/// A child `Ui` of `ui` (which may be shared) for widgets laid out in `rect`, clipped to `clip`;
/// `id` keeps the ids of its widgets stable between frames.
pub(crate) fn child_ui(ui: &Ui, id: Id, rect: egui::Rect, clip: egui::Rect) -> Ui {
    let mut child = Ui::new(
        ui.ctx().clone(),
        id,
        egui::UiBuilder::new()
            .max_rect(rect)
            .layer_id(ui.layer_id()),
    );
    child.set_clip_rect(clip.intersect(ui.clip_rect()));
    // Block zoom of the view being painted: the fields' text follows it.
    let z = crate::view::zscale::get();
    if (z - 1.0).abs() > 0.001 {
        child
            .style_mut()
            .text_styles
            .values_mut()
            .for_each(|f| f.size *= z);
    }
    child
}

/// Whether one of the fields of form `owner` (see [`sync_focus`]) has egui's keyboard focus.
pub(crate) fn form_has_focus(ctx: &egui::Context, owner: Id) -> bool {
    let key = owner.with("tangram-form-fields");
    ctx.memory(|m| m.focused()).is_some_and(|f| {
        ctx.data(|d| d.get_temp::<Vec<Id>>(key))
            .is_some_and(|ids| ids.contains(&f))
    })
}

// ----- drop-downs -------------------------------------------------------------------------------

/// A key or typed character for a focused drop-down.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ComboInput {
    Key(Key, Modifiers),
    Char(char),
}

/// What the drop-down does with a [`ComboInput`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ComboStep {
    /// The new value (index).
    pub select: Option<usize>,
    /// Open (`Some(true)`) or close (`Some(false)`) the list.
    pub open: Option<bool>,
}

/// The keyboard of a focused drop-down with the entries `labels`, value `current` (`None`: the
/// value is none of the entries), list `open`; `opened_with`: the value when the list opened
/// (Esc goes back to it).
pub(crate) fn combo_step(
    input: &ComboInput,
    open: bool,
    current: Option<usize>,
    labels: &[&str],
    opened_with: Option<usize>,
) -> ComboStep {
    let n = labels.len();
    let mut s = ComboStep::default();
    if n == 0 {
        return s;
    }
    let pick = |i: usize| (Some(i) != current).then_some(i);
    match input {
        ComboInput::Key(key, m) => {
            let plain = !m.any();
            match key {
                Key::ArrowDown | Key::ArrowUp if m.alt && !m.ctrl && !m.shift => {
                    s.open = Some(!open);
                }
                Key::F4 if plain => s.open = Some(!open),
                Key::ArrowDown if plain => {
                    s.select = pick(current.map_or(0, |c| (c + 1).min(n - 1)))
                }
                Key::ArrowUp if plain => {
                    s.select = pick(current.map_or(0, |c| c.saturating_sub(1)))
                }
                Key::Home if plain => s.select = pick(0),
                Key::End if plain => s.select = pick(n - 1),
                Key::Enter if plain && open => s.open = Some(false),
                Key::Escape if plain && open => {
                    s.open = Some(false);
                    s.select = opened_with.filter(|&o| o < n).and_then(pick);
                }
                _ => {}
            }
        }
        ComboInput::Char(c) => s.select = letter_jump(labels, current, *c),
    }
    s
}

/// The next entry after `current` (wrapping around; `None`: from the first) whose label starts
/// with `c` (any case): typing the same letter again goes on to the next such entry, like a
/// Windows list.
pub(crate) fn letter_jump(labels: &[&str], current: Option<usize>, c: char) -> Option<usize> {
    if c.is_control() || c.is_whitespace() {
        return None;
    }
    let want: String = c.to_lowercase().collect();
    let n = labels.len();
    let start = current.unwrap_or(n.saturating_sub(1));
    (1..=n)
        .map(|k| (start + k) % n)
        .find(|&i| {
            labels[i]
                .trim_start()
                .chars()
                .next()
                .is_some_and(|f| f.to_lowercase().collect::<String>() == want)
        })
        .filter(|&i| Some(i) != current)
}

/// Salt of the id under which a drop-down keeps its keyboard state.
const COMBO_MEMORY: &str = "tangram-keys";

#[derive(Debug, Clone, Copy, Default)]
struct ComboMemory {
    /// The list is open; the value when it was opened.
    opened_with: Option<Option<usize>>,
}

/// The id egui gives a [`egui::ComboBox::from_id_salt`] with `salt` inside `ui`.
pub(crate) fn combo_id(ui: &Ui, salt: impl egui::AsIdSalt) -> Id {
    ui.make_persistent_id(IdSalt::new(&salt))
}

/// A drop-down list: egui's [`egui::ComboBox`] with the Windows keyboard. `labels` are the
/// shown entries, `selected` the index of the value (changed by the list or the keyboard; the
/// response is then marked changed). `width`: the width of the closed box. (The app uses
/// [`select`] and [`Dropdown`]; this short form is for the tests.)
#[cfg(test)]
pub(crate) fn combo(
    ui: &mut Ui,
    salt: impl egui::AsIdSalt + Copy,
    width: f32,
    selected: &mut usize,
    labels: &[&str],
) -> Response {
    let labels: Vec<Text> = labels.iter().map(|l| Text::data(*l)).collect();
    let (mut resp, chosen) = Dropdown::new(salt, &labels)
        .width(width)
        .current(Some(*selected))
        .show(ui);
    if let Some(i) = chosen {
        *selected = i;
        resp.mark_changed();
    }
    resp
}

/// A drop-down list over values: `options` are the values with their labels; `value` changes to
/// the chosen one (the response is then marked changed). `text`: the text of the closed box
/// (default: the label of the value). `width`: of the closed box (default: egui's).
pub(crate) fn select<T: PartialEq + Clone>(
    ui: &mut Ui,
    salt: impl egui::AsIdSalt + Copy,
    width: Option<f32>,
    value: &mut T,
    options: &[(T, Text)],
    text: Option<Text>,
) -> Response {
    let labels: Vec<Text> = options.iter().map(|(_, l)| l.clone()).collect();
    let current = options.iter().position(|(v, _)| v == value);
    let mut d = Dropdown::new(salt, &labels).current(current);
    if let Some(w) = width {
        d = d.width(w);
    }
    if let Some(t) = text {
        d = d.text(t);
    }
    let (mut resp, chosen) = d.show(ui);
    if let Some((v, _)) = chosen.and_then(|i| options.get(i)) {
        *value = v.clone();
        resp.mark_changed();
    }
    resp
}

/// A drop-down list with more choices than [`select`]: a value that is none of the entries, an
/// own text in the closed box, own drawing of the entries.
pub(crate) struct Dropdown<'a, S> {
    salt: S,
    labels: &'a [Text],
    width: Option<f32>,
    height: Option<f32>,
    current: Option<usize>,
    text: Option<Text>,
}

impl<'a, S: egui::AsIdSalt + Copy> Dropdown<'a, S> {
    /// `labels`: the entries (also for the letter jump and, by default, the closed box).
    pub fn new(salt: S, labels: &'a [Text]) -> Self {
        Self {
            salt,
            labels,
            width: None,
            height: None,
            current: None,
            text: None,
        }
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// The highest the open list gets before it scrolls.
    pub fn height(mut self, height: f32) -> Self {
        self.height = Some(height);
        self
    }

    /// The index of the value (`None`: none of the entries).
    pub fn current(mut self, current: Option<usize>) -> Self {
        self.current = current;
        self
    }

    /// The text of the closed box (default: the label of the value).
    pub fn text(mut self, text: Text) -> Self {
        self.text = Some(text);
        self
    }

    /// Shows the drop-down with plain entries. Returns the response of the box and the entry
    /// chosen in this frame (click or keyboard), if any.
    pub fn show(self, ui: &mut Ui) -> (Response, Option<usize>) {
        let labels = self.labels;
        self.show_with(ui, |ui, i, checked| {
            ui.selectable_label_t(checked, &labels[i])
        })
    }

    /// Like [`Self::show`] with own drawing of the entries: `entry(ui, index, is_value)`
    /// returns the entry's response; a click on it chooses it.
    pub fn show_with(
        self,
        ui: &mut Ui,
        mut entry: impl FnMut(&mut Ui, usize, bool) -> Response,
    ) -> (Response, Option<usize>) {
        let Dropdown {
            salt,
            labels,
            width,
            height,
            current,
            text,
        } = self;
        let ctx = ui.ctx().clone();
        let id = combo_id(ui, salt);
        let popup = id.with("popup");
        let mem_id = id.with(COMBO_MEMORY);
        let mut mem: ComboMemory = ctx.data(|d| d.get_temp(mem_id)).unwrap_or_default();
        let mut open = egui::Popup::is_id_open(&ctx, popup);
        if open && mem.opened_with.is_none() {
            mem.opened_with = Some(current);
        }
        let mut value = current;
        let mut moved = false;
        if ctx.memory(|m| m.has_focus(id)) && ui.is_enabled() {
            // ↑/↓ and Esc act on the drop-down instead of moving or dropping egui's focus.
            ctx.memory_mut(|m| {
                m.set_focus_lock_filter(
                    id,
                    EventFilter {
                        vertical_arrows: true,
                        escape: open,
                        ..Default::default()
                    },
                );
            });
            let inputs = ui.input(|i| combo_inputs(&i.events));
            // The letter jump compares the entries as shown (current language).
            let shown: Vec<String> = if inputs.is_empty() {
                Vec::new()
            } else {
                labels.iter().map(Text::resolve).collect()
            };
            let shown: Vec<&str> = shown.iter().map(String::as_str).collect();
            for input in &inputs {
                let back = mem.opened_with.flatten();
                let step = combo_step(input, open, value, &shown, back);
                if let Some(i) = step.select {
                    value = Some(i);
                    moved = true;
                }
                match step.open {
                    Some(true) => {
                        egui::Popup::open_id(&ctx, popup);
                        mem.opened_with = Some(value);
                        open = true;
                    }
                    Some(false) => {
                        egui::Popup::close_id(&ctx, popup);
                        mem.opened_with = None;
                        open = false;
                    }
                    None => {}
                }
            }
            // Space and Enter would press the box (egui opens the list then); Windows does not.
            ui.input_mut(|i| {
                i.events.retain(|e| {
                    !matches!(
                        e,
                        Event::Key {
                            key: Key::Space | Key::Enter,
                            ..
                        }
                    )
                });
            });
        }
        let text = text.filter(|_| value == current).unwrap_or_else(|| {
            value
                .and_then(|i| labels.get(i))
                .cloned()
                .unwrap_or_else(|| Text::data(""))
        });
        // A long value is cut with "…" instead of running over the arrow.
        let mut b =
            tangram_i18n_egui::combo_selected_text(egui::ComboBox::from_id_salt(salt), text)
                .truncate();
        if let Some(w) = width {
            b = b.width(w);
        }
        if let Some(h) = height {
            b = b.height(h);
        }
        let shown = b.show_ui(ui, |ui| {
            for i in 0..labels.len() {
                let r = entry(ui, i, Some(i) == value);
                if r.clicked() {
                    value = Some(i);
                }
                if moved && Some(i) == value {
                    r.scroll_to_me(None);
                }
            }
        });
        let resp = shown.response;
        if resp.clicked() {
            // A click takes the keyboard too (Windows); the form follows it.
            resp.request_focus();
        }
        if shown.inner.is_some() {
            note_popup(&ctx, popup);
        }
        if !egui::Popup::is_id_open(&ctx, popup) {
            mem.opened_with = None;
        } else if ctx.memory(|m| m.focused()).is_some_and(|f| f != id) {
            // The keyboard went on to another field (Tab): the list closes with the value taken.
            egui::Popup::close_id(&ctx, popup);
            mem.opened_with = None;
        }
        ctx.data_mut(|d| d.insert_temp(mem_id, mem));
        let chosen = value.filter(|_| value != current);
        if chosen.is_some() {
            ctx.request_repaint();
        }
        (resp, chosen)
    }
}

/// The key presses and single typed characters of this frame, for a drop-down.
fn combo_inputs(events: &[Event]) -> Vec<ComboInput> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => Some(ComboInput::Key(*key, *modifiers)),
            Event::Text(t) => {
                let mut cs = t.chars();
                match (cs.next(), cs.next()) {
                    (Some(c), None) => Some(ComboInput::Char(c)),
                    _ => None,
                }
            }
            _ => None,
        })
        .collect()
}

/// Whether an egui list or menu (drop-down, right-click menu) is open: Enter and Esc then
/// belong to it, not to the form around it.
pub(crate) fn popup_open(ctx: &egui::Context) -> bool {
    egui::Popup::is_any_open(ctx)
}

// ----- clipboard ----------------------------------------------------------------------------------
//
// The app builds egui without its clipboard support (the terminal handles Ctrl+C/V itself), so
// egui's copy, cut and paste only reach an egui-internal buffer. The app passes the system
// clipboard in and out for the fields of this module (`clipboard_in` before the widgets,
// `clipboard_out` after them).

fn paste_pending_id() -> Id {
    Id::unique("tangram-inputs-paste")
}

/// Per window (viewport): each one counts its own frames.
fn fields_id(ctx: &egui::Context) -> Id {
    Id::unique(("tangram-inputs-fields", ctx.viewport_id()))
}

/// Notes that text field `id` of this module is shown (as of this frame).
fn note_field(ctx: &egui::Context, id: Id) {
    let frame = ctx.cumulative_frame_nr();
    // Outside the closure: the context must not be locked twice.
    let key = fields_id(ctx);
    ctx.data_mut(|d| {
        let s = d.get_temp_mut_or_default::<(u64, Vec<Id>, Vec<Id>)>(key);
        if s.0 != frame {
            s.2 = std::mem::take(&mut s.1);
            s.0 = frame;
        }
        s.1.push(id);
    });
}

/// The text field of this module with egui's keyboard focus, if any.
fn focused_field(ctx: &egui::Context) -> Option<Id> {
    let f = ctx.memory(|m| m.focused())?;
    let key = fields_id(ctx);
    let known = ctx.data(|d| {
        d.get_temp::<(u64, Vec<Id>, Vec<Id>)>(key)
            .is_some_and(|s| s.1.contains(&f) || s.2.contains(&f))
    });
    known.then_some(f)
}

fn selection_id() -> Id {
    Id::unique("tangram-label-selection")
}

/// egui reports the selection of labels when it settles (mouse released) as the `TextSelectionSettled` output
/// command, but copies it only if the copy event is present while the labels are drawn. This plugin remembers
/// the settled text, so that Ctrl+C can copy it whenever it arrives. It must be a plugin of its own, not an
/// `on_end_pass` callback: egui runs callbacks before the end-of-pass step of the label selection, plugins in
/// the order they were added (so this one after it). Pressing the mouse or Escape ends the selection and makes
/// the plugin forget the text.
struct LabelSelectionTracker;

impl egui::Plugin for LabelSelectionTracker {
    fn debug_name(&self) -> &'static str {
        "tangram-label-selection"
    }

    fn on_end_pass(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx();
        let ends = ctx.input(|i| i.pointer.any_pressed() || i.key_pressed(Key::Escape));
        let settled = ctx.output(|o| {
            o.commands.iter().rev().find_map(|c| match c {
                egui::OutputCommand::TextSelectionSettled(t) => Some(t.clone()),
                _ => None,
            })
        });
        ctx.data_mut(|d| {
            if let Some(t) = settled {
                d.insert_temp(selection_id(), t);
            } else if ends {
                d.remove::<String>(selection_id());
            }
        });
    }
}

/// Forgets the remembered label selection (the dialog with the labels was closed).
pub(crate) fn forget_label_selection(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<String>(selection_id()));
}

/// Ctrl+C / Ctrl+Insert copy the selected text of selectable labels (the About dialog): the window is built
/// with `clipboard_shortcuts: false`, so egui would never copy the selection of a label by itself.
pub(crate) fn copy_keys_to_event(ctx: &egui::Context) {
    // Added once (a plugin type is only registered once).
    ctx.add_plugin(LabelSelectionTracker);
    let copy = ctx.input(|i| {
        i.events.iter().any(|e| {
            matches!(e, Event::Key { key, pressed: true, modifiers, .. }
                if (*key == Key::C && modifiers.command_only())
                    || (*key == Key::Insert
                        && modifiers.ctrl
                        && !modifiers.alt
                        && !modifiers.shift))
        })
    });
    if copy && let Some(t) = ctx.data(|d| d.get_temp::<String>(selection_id())) {
        // Taken from the output by `clipboard_out` in the same frame.
        ctx.copy_text(t);
    }
}

/// Before the widgets of a frame: Ctrl+V / Shift+Insert (or "Einfügen" from the menu) in a
/// text field of this module paste the system clipboard (`get` reads it, only when needed).
/// Ctrl+C / Ctrl+X (also Ctrl+Insert, Shift+Delete) become egui's copy and cut events: the window
/// is built with `clipboard_shortcuts: false` (the terminal needs the keys), so egui gets them as
/// plain key events and a text field would otherwise never copy or cut.
pub(crate) fn clipboard_in(ctx: &egui::Context, get: impl FnOnce() -> Option<String>) {
    let pending = ctx.data_mut(|d| {
        let p = d.get_temp::<Id>(paste_pending_id());
        d.remove::<Id>(paste_pending_id());
        p
    });
    let Some(field) = focused_field(ctx) else {
        return;
    };
    ctx.input_mut(|i| {
        let mut extra = Vec::new();
        for e in &i.events {
            if let Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = e
            {
                let ctrl_only = modifiers.ctrl && !modifiers.alt && !modifiers.shift;
                if (*key == Key::C && modifiers.command_only())
                    || (*key == Key::Insert && ctrl_only)
                {
                    extra.push(Event::Copy);
                }
                if (*key == Key::X && modifiers.command_only())
                    || (*key == Key::Delete && modifiers.shift_only())
                {
                    extra.push(Event::Cut);
                }
            }
        }
        i.events.extend(extra);
    });
    let keys = ctx.input(|i| {
        i.events.iter().any(|e| {
            matches!(e, Event::Key { key, pressed: true, modifiers, .. }
                if (*key == Key::V && modifiers.command_only())
                    || (*key == Key::Insert && modifiers.shift_only()))
        })
    });
    let wanted = keys || pending == Some(field);
    ctx.input_mut(|i| {
        // egui's own paste comes from its internal buffer, not the system clipboard.
        i.events.retain(|e| !matches!(e, Event::Paste(_)));
    });
    if !wanted {
        return;
    }
    if let Some(text) = get().filter(|t| !t.is_empty()) {
        ctx.input_mut(|i| i.events.push(Event::Paste(text.replace("\r\n", "\n"))));
    }
}

/// After the widgets of a frame: text that egui copied (Ctrl+C/X, the menu) for the system
/// clipboard, if any.
pub(crate) fn clipboard_out(ctx: &egui::Context) -> Option<String> {
    ctx.output(|o| {
        o.commands.iter().rev().find_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        })
    })
}

/// The popups (lists, menus) of this module shown in the last frames, by frame number.
#[derive(Debug, Clone, Default)]
struct ShownPopups {
    frame: u64,
    now: Vec<Id>,
    before: Vec<Id>,
}

fn shown_popups_id(ctx: &egui::Context) -> Id {
    Id::unique(("tangram-inputs-popups", ctx.viewport_id()))
}

/// Notes that popup `popup` (its area has the same id) is shown in this frame.
fn note_popup(ctx: &egui::Context, popup: Id) {
    let frame = ctx.cumulative_frame_nr();
    let key = shown_popups_id(ctx);
    ctx.data_mut(|d| {
        let s = d.get_temp_mut_or_default::<ShownPopups>(key);
        if s.frame != frame {
            s.before = std::mem::take(&mut s.now);
            s.frame = frame;
        }
        s.now.push(popup);
    });
}

/// Where the open lists and menus of the input fields are (as of the last frame): presses and
/// the wheel there belong to them, not to a block below (they may reach over other blocks).
pub(crate) fn popup_rects(ctx: &egui::Context) -> Vec<egui::Rect> {
    let frame = ctx.cumulative_frame_nr();
    let key = shown_popups_id(ctx);
    // (id, shown in this frame): a popup shown in this frame counts even if a click in it has
    // just closed it; one of the last frame only while it is still open.
    let ids: Vec<(Id, bool)> = ctx.data(|d| {
        d.get_temp::<ShownPopups>(key)
            .map(|s| {
                if s.frame == frame {
                    let before = s.before.into_iter().map(|id| (id, false));
                    before
                        .chain(s.now.into_iter().map(|id| (id, true)))
                        .collect()
                } else {
                    // Before the first popup of this frame was noted, `now` is the last frame's.
                    s.now.into_iter().map(|id| (id, false)).collect()
                }
            })
            .unwrap_or_default()
    });
    ids.into_iter()
        .filter(|&(id, this_frame)| this_frame || egui::Popup::is_id_open(ctx, id))
        .filter_map(|(id, _)| ctx.memory(|m| m.area_rect(id)))
        .collect()
}

/// Where egui layers of foreground order (context menus, the hamburger menu, block menus, colour
/// pickers, any popup) are, as of the last frame: a press, release or wheel there belongs to the
/// layer, never to a block below. Modal dialogs and tooltips are not asked for here.
pub(crate) fn foreground_layer_rects(ctx: &egui::Context) -> Vec<egui::Rect> {
    ctx.memory(|m| {
        m.layer_ids()
            .filter(|l| l.order == egui::Order::Foreground && m.areas().visible_last_frame(l))
            .filter_map(|l| m.area_rect(l.id))
            .filter(|r| r.is_positive())
            .collect()
    })
}

/// Where things lie over the blocks of this viewport (as of the last frame): popups, foreground
/// layers and the overlays the window painted. Stored for the views, which read the wheel
/// themselves ([`view_wheel`]) and have no access to the window state.
#[derive(Clone, Default)]
struct WheelCovers(Vec<egui::Rect>);

/// Notes `covers` for [`view_wheel`] in this frame. Call before the views are painted.
pub(crate) fn set_wheel_covers(ctx: &egui::Context, mut covers: Vec<egui::Rect>) {
    covers.extend(popup_rects(ctx));
    covers.extend(foreground_layer_rects(ctx));
    let id = Id::unique(("wheel-covers", ctx.viewport_id()));
    ctx.data_mut(|d| d.insert_temp(id, WheelCovers(covers)));
}

/// The wheel (smoothed scroll delta) for a view that scrolls its own content inside `rect`: zero
/// unless the pointer is over `rect` and nothing lies over it there. Modal dialogs and the layers of
/// menus are handled by egui (`rect_contains_pointer` asks the layer under the pointer); the overlays
/// painted into the same layer as the views (search bar, pickers, notices) by the rects of
/// [`set_wheel_covers`]. The dialog on top keeps the wheel; nothing below it moves.
pub(crate) fn view_wheel(ui: &egui::Ui, rect: egui::Rect) -> egui::Vec2 {
    if !ui.rect_contains_pointer(rect) {
        return egui::Vec2::ZERO;
    }
    let ctx = ui.ctx();
    let id = Id::unique(("wheel-covers", ctx.viewport_id()));
    if let (Some(pos), Some(covers)) = (
        ctx.pointer_hover_pos(),
        ctx.data(|d| d.get_temp::<WheelCovers>(id)),
    ) && covers.0.iter().any(|r| r.contains(pos))
    {
        return egui::Vec2::ZERO;
    }
    ui.input(|i| i.smooth_scroll_delta)
}

/// Keys an input field with the keyboard focus uses itself, so they must not run the app's
/// shortcuts: editing combinations with Ctrl (and Shift), Shift+Insert/Delete, Alt+↑/↓. Never the
/// keys bound to moving between blocks or tabs (factory: Ctrl+Shift+Arrow): they leave the field.
pub(crate) fn field_uses(key: Key, m: Modifiers) -> bool {
    if crate::keys::is_nav_key(key, None, m) {
        return false;
    }
    let ctrl_only = m.ctrl && !m.alt;
    (ctrl_only
        && matches!(
            key,
            Key::A
                | Key::C
                | Key::V
                | Key::X
                | Key::Y
                | Key::Z
                | Key::ArrowLeft
                | Key::ArrowRight
                | Key::Backspace
                | Key::Delete
                | Key::Home
                | Key::End
                | Key::Insert
        ))
        || (m.shift && !m.ctrl && !m.alt && matches!(key, Key::Insert | Key::Delete))
        || (m.alt && !m.ctrl && matches!(key, Key::ArrowDown | Key::ArrowUp))
        || (!m.any() && key == Key::F4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreground_layers_cover_clicks_but_the_base_does_not() {
        let ctx = egui::Context::default();
        let (menu_id, base_id) = (Id::unique("menu"), Id::unique("base"));
        let run = |ctx: &egui::Context| {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                egui::Area::new(menu_id)
                    .order(egui::Order::Foreground)
                    .fixed_pos(egui::pos2(50.0, 50.0))
                    .show(ui.ctx(), |ui| {
                        ui.allocate_space(egui::vec2(80.0, 20.0));
                    });
                egui::Area::new(base_id)
                    .order(egui::Order::Middle)
                    .fixed_pos(egui::pos2(300.0, 300.0))
                    .show(ui.ctx(), |ui| {
                        ui.allocate_space(egui::vec2(80.0, 20.0));
                    });
            });
            out.textures_delta.clear();
        };
        run(&ctx);
        run(&ctx);
        let rects = foreground_layer_rects(&ctx);
        assert_eq!(rects.len(), 1, "{rects:?}");
        assert!(rects[0].contains(egui::pos2(55.0, 55.0)));
        assert!(!rects[0].contains(egui::pos2(305.0, 305.0)));
    }

    /// One frame with the pointer at (60, 60) and a wheel notch; returns what `view_wheel` gave to a
    /// view covering the screen, with an optional modal dialog or cover rect over it.
    fn wheel_seen(
        ctx: &egui::Context,
        modal: bool,
        cover: Option<egui::Rect>,
        wheel: bool,
    ) -> egui::Vec2 {
        let mut events = vec![egui::Event::PointerMoved(egui::pos2(60.0, 60.0))];
        if wheel {
            events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -30.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let mut seen = egui::Vec2::ZERO;
        let mut out = ctx.run_ui(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 300.0),
                )),
                ..Default::default()
            },
            |ui| {
                set_wheel_covers(ui.ctx(), cover.into_iter().collect());
                let rect = ui.max_rect();
                if modal {
                    egui::Modal::new(Id::unique("m")).show(ui.ctx(), |ui| {
                        ui.allocate_space(egui::vec2(80.0, 20.0));
                    });
                }
                seen = view_wheel(ui, rect);
            },
        );
        out.textures_delta.clear();
        seen
    }

    #[test]
    fn views_get_the_wheel_only_when_nothing_lies_over_them() {
        // Free view: the wheel reaches it (after the pointer has been seen once).
        let ctx = egui::Context::default();
        wheel_seen(&ctx, false, None, false);
        assert_ne!(wheel_seen(&ctx, false, None, true), egui::Vec2::ZERO);
        // An overlay rect of the window over the pointer: nothing.
        let ctx = egui::Context::default();
        let cover = egui::Rect::from_min_size(egui::pos2(40.0, 40.0), egui::vec2(100.0, 100.0));
        wheel_seen(&ctx, false, Some(cover), false);
        assert_eq!(wheel_seen(&ctx, false, Some(cover), true), egui::Vec2::ZERO);
        // A cover elsewhere does not matter.
        let away = egui::Rect::from_min_size(egui::pos2(200.0, 200.0), egui::vec2(50.0, 50.0));
        assert_ne!(wheel_seen(&ctx, false, Some(away), true), egui::Vec2::ZERO);
        // A modal dialog (egui layer over the view): nothing, even at the pointer outside the dialog.
        let ctx = egui::Context::default();
        wheel_seen(&ctx, true, None, false);
        wheel_seen(&ctx, true, None, false);
        assert_eq!(wheel_seen(&ctx, true, None, true), egui::Vec2::ZERO);
    }

    fn info(chars: usize, sel: (usize, usize)) -> FieldInfo {
        FieldInfo {
            chars,
            selection: sel,
            password: false,
            editable: true,
            can_undo: false,
        }
    }

    #[test]
    fn menu_entries_are_greyed_out_like_windows() {
        let none = info(5, (2, 2));
        assert!(!enabled(EditAction::Cut, &none));
        assert!(!enabled(EditAction::Copy, &none));
        assert!(!enabled(EditAction::Delete, &none));
        assert!(!enabled(EditAction::Undo, &none));
        assert!(enabled(EditAction::Paste, &none));
        assert!(enabled(EditAction::SelectAll, &none));

        let some = info(5, (1, 3));
        for a in [EditAction::Cut, EditAction::Copy, EditAction::Delete] {
            assert!(enabled(a, &some), "{a:?}");
        }
        assert!(!enabled(EditAction::SelectAll, &info(5, (0, 5))));
        assert!(!enabled(EditAction::SelectAll, &info(0, (0, 0))));
        assert!(enabled(
            EditAction::Undo,
            &FieldInfo {
                can_undo: true,
                ..none
            }
        ));

        let pw = FieldInfo {
            password: true,
            can_undo: true,
            ..some
        };
        assert!(!enabled(EditAction::Undo, &pw));
        assert!(!enabled(EditAction::Cut, &pw));
        assert!(!enabled(EditAction::Copy, &pw));
        assert!(enabled(EditAction::Paste, &pw));
        assert!(enabled(EditAction::Delete, &pw));

        let ro = FieldInfo {
            editable: false,
            can_undo: true,
            ..some
        };
        assert!(enabled(EditAction::Copy, &ro));
        for a in [
            EditAction::Undo,
            EditAction::Cut,
            EditAction::Paste,
            EditAction::Delete,
        ] {
            assert!(!enabled(a, &ro), "{a:?}");
        }
    }

    #[test]
    fn menu_actions_change_text_and_selection() {
        let mut t = String::from("Grüße Welt");
        let r = apply(&mut t, 0..5, EditAction::Copy);
        assert_eq!(r.copy.as_deref(), Some("Grüße"));
        assert!(!r.changed);
        assert_eq!(t, "Grüße Welt");

        let r = apply(&mut t, 5..10, EditAction::Cut);
        assert_eq!(r.copy.as_deref(), Some(" Welt"));
        assert!(r.changed);
        assert_eq!(r.selection, 5..5);
        assert_eq!(t, "Grüße");

        let r = apply(&mut t, 1..3, EditAction::Delete);
        assert_eq!(t, "Gße");
        assert_eq!(r.copy, None);
        assert_eq!(r.selection, 1..1);

        let r = apply(&mut t, 2..2, EditAction::SelectAll);
        assert_eq!(r.selection, 0..3);
        assert!(!r.changed);

        let r = apply(&mut t, 1..1, EditAction::Paste);
        assert!(r.paste);
        assert!(!r.changed);

        // Nothing selected: Cut, Copy and Delete do nothing; out-of-range selections are cut.
        let r = apply(&mut t, 1..1, EditAction::Cut);
        assert_eq!((r.copy, r.changed), (None, false));
        let r = apply(&mut t, 2..99, EditAction::Delete);
        assert_eq!(t, "Gß");
        assert_eq!(r.selection, 2..2);
    }

    const L: [&str; 5] = ["", "Agent", "Ja", "Nein", "Automatisch"];

    fn key(k: Key) -> ComboInput {
        ComboInput::Key(k, Modifiers::NONE)
    }

    #[test]
    fn arrows_change_the_value_of_a_closed_list() {
        let s = combo_step(&key(Key::ArrowDown), false, Some(1), &L, None);
        assert_eq!(s.select, Some(2));
        assert_eq!(s.open, None);
        assert_eq!(
            combo_step(&key(Key::ArrowUp), false, Some(1), &L, None).select,
            Some(0)
        );
        // No wrapping at the ends (Windows).
        assert_eq!(
            combo_step(&key(Key::ArrowUp), false, Some(0), &L, None).select,
            None
        );
        assert_eq!(
            combo_step(&key(Key::ArrowDown), false, Some(4), &L, None).select,
            None
        );
        assert_eq!(
            combo_step(&key(Key::Home), false, Some(3), &L, None).select,
            Some(0)
        );
        assert_eq!(
            combo_step(&key(Key::End), false, Some(1), &L, None).select,
            Some(4)
        );
        // Enter and Esc of a closed list belong to the form.
        assert_eq!(
            combo_step(&key(Key::Enter), false, Some(1), &L, None),
            ComboStep::default()
        );
        assert_eq!(
            combo_step(&key(Key::Escape), false, Some(1), &L, None),
            ComboStep::default()
        );
        // Shift/Ctrl + arrows are not for the list.
        let shift = ComboInput::Key(Key::ArrowDown, Modifiers::SHIFT);
        assert_eq!(
            combo_step(&shift, false, Some(1), &L, None),
            ComboStep::default()
        );
        assert_eq!(
            combo_step(&key(Key::ArrowDown), false, Some(0), &[], None),
            ComboStep::default()
        );
    }

    #[test]
    fn alt_down_and_f4_open_enter_takes_esc_restores() {
        let alt_down = ComboInput::Key(Key::ArrowDown, Modifiers::ALT);
        assert_eq!(
            combo_step(&alt_down, false, Some(1), &L, None).open,
            Some(true)
        );
        assert_eq!(
            combo_step(&key(Key::F4), false, Some(1), &L, None).open,
            Some(true)
        );
        assert_eq!(
            combo_step(&alt_down, true, Some(1), &L, Some(1)).open,
            Some(false)
        );
        let alt_up = ComboInput::Key(Key::ArrowUp, Modifiers::ALT);
        assert_eq!(
            combo_step(&alt_up, true, Some(1), &L, Some(1)).open,
            Some(false)
        );
        // Open list: the arrows move, Enter closes with the value, Esc goes back.
        assert_eq!(
            combo_step(&key(Key::ArrowDown), true, Some(1), &L, Some(1)).select,
            Some(2)
        );
        let enter = combo_step(&key(Key::Enter), true, Some(3), &L, Some(1));
        assert_eq!((enter.open, enter.select), (Some(false), None));
        let esc = combo_step(&key(Key::Escape), true, Some(3), &L, Some(1));
        assert_eq!((esc.open, esc.select), (Some(false), Some(1)));
        let esc_same = combo_step(&key(Key::Escape), true, Some(1), &L, Some(1));
        assert_eq!((esc_same.open, esc_same.select), (Some(false), None));
    }

    #[test]
    fn a_letter_jumps_to_the_next_matching_entry() {
        assert_eq!(letter_jump(&L, Some(0), 'a'), Some(1));
        assert_eq!(letter_jump(&L, Some(1), 'A'), Some(4));
        // Again: back round to the first one.
        assert_eq!(letter_jump(&L, Some(4), 'a'), Some(1));
        assert_eq!(letter_jump(&L, Some(0), 'n'), Some(3));
        assert_eq!(letter_jump(&L, Some(0), 'x'), None);
        // The only match is the current entry: nothing changes.
        assert_eq!(letter_jump(&L, Some(2), 'j'), None);
        assert_eq!(letter_jump(&L, Some(0), ' '), None);
        let umlaut = ["Ost", "Übersicht", "über"];
        assert_eq!(letter_jump(&umlaut, Some(0), 'ü'), Some(1));
        assert_eq!(letter_jump(&umlaut, Some(1), 'ü'), Some(2));
        let s = combo_step(&ComboInput::Char('n'), false, Some(0), &L, None);
        assert_eq!(s.select, Some(3));
        // A value that is none of the entries: the search starts at the first entry.
        assert_eq!(letter_jump(&L, None, 'a'), Some(1));
        assert_eq!(letter_jump(&["x", "y"], None, 'x'), Some(0));
    }

    #[test]
    fn a_value_outside_the_list_moves_to_the_first_entry() {
        let down = combo_step(&key(Key::ArrowDown), false, None, &L, None);
        assert_eq!(down.select, Some(0));
        let up = combo_step(&key(Key::ArrowUp), false, None, &L, None);
        assert_eq!(up.select, Some(0));
        assert_eq!(
            combo_step(&key(Key::End), false, None, &L, None).select,
            Some(4)
        );
    }

    #[test]
    fn field_keys_stay_away_from_shortcuts() {
        assert!(field_uses(Key::V, Modifiers::CTRL));
        assert!(field_uses(Key::ArrowLeft, Modifiers::CTRL));
        // Ctrl+Shift+Arrow is the block navigation (factory binding), not the field's.
        assert!(!field_uses(
            Key::ArrowLeft,
            Modifiers::CTRL | Modifiers::SHIFT
        ));
        assert!(field_uses(Key::Insert, Modifiers::SHIFT));
        assert!(field_uses(Key::ArrowDown, Modifiers::ALT));
        assert!(field_uses(Key::F4, Modifiers::NONE));
        assert!(!field_uses(
            Key::T,
            Modifiers::CTRL | Modifiers::SHIFT | Modifiers::ALT
        ));
        assert!(!field_uses(Key::F4, Modifiers::ALT));
        assert!(!field_uses(Key::Tab, Modifiers::CTRL));
    }

    #[test]
    fn esc_leaves_a_field_once() {
        let none = Modifiers::NONE;
        // A field had the keyboard, egui dropped it on Esc: this Esc only leaves the field.
        assert!(esc_leaves_field(Key::Escape, none, true, false, false));
        // No field before: Esc does what it did (close, cancel).
        assert!(!esc_leaves_field(Key::Escape, none, false, false, false));
        // egui still has a field/drop-down (its own Esc), an open list or menu takes Esc itself.
        assert!(!esc_leaves_field(Key::Escape, none, true, true, false));
        assert!(!esc_leaves_field(Key::Escape, none, true, false, true));
        // Only a plain Esc.
        assert!(!esc_leaves_field(
            Key::Escape,
            Modifiers::CTRL,
            true,
            false,
            false
        ));
        assert!(!esc_leaves_field(Key::Enter, none, true, false, false));
    }

    #[test]
    fn block_navigation_and_esc_keep_fields_released() {
        let cs = Modifiers::CTRL | Modifiers::SHIFT;
        for k in [
            Key::ArrowLeft,
            Key::ArrowRight,
            Key::ArrowUp,
            Key::ArrowDown,
        ] {
            assert!(!key_reclaims_fields(k, cs));
        }
        assert!(!key_reclaims_fields(Key::Escape, Modifiers::NONE));
        // The Ctrl and Shift presses in front of the arrow are keys of their own.
        assert!(!key_reclaims_fields(Key::ControlLeft, Modifiers::CTRL));
        assert!(!key_reclaims_fields(Key::ShiftLeft, cs));
        // Everything else (typing, Tab, Ctrl+F, ...) lets the forms take the keyboard again.
        assert!(key_reclaims_fields(Key::Tab, Modifiers::NONE));
        assert!(key_reclaims_fields(Key::F, Modifiers::CTRL));
        assert!(key_reclaims_fields(Key::ArrowLeft, Modifiers::CTRL));
        assert!(key_reclaims_fields(Key::A, Modifiers::NONE));
    }

    #[test]
    fn released_form_does_not_take_the_keyboard_back() {
        let ctx = egui::Context::default();
        let owner = Id::unique("form");
        let field = Id::unique("field");
        let ids = [field];
        let run = |ctx: &egui::Context| {
            frame(ctx, vec![], |ui| {
                let ctx = ui.ctx().clone();
                // The field exists for egui (a text edit state), the form wants it.
                egui::TextEdit::singleline(&mut String::new())
                    .id(field)
                    .show(ui);
                sync_focus(&ctx, owner, &ids, Want::Field(field));
            });
        };
        run(&ctx);
        run(&ctx);
        assert!(
            ctx.memory(|m| m.has_focus(field)),
            "the form takes the field"
        );
        // Esc: egui drops the focus; the app releases the fields.
        ctx.memory_mut(|m| m.surrender_focus(field));
        release_fields(&ctx);
        assert!(fields_released(&ctx));
        run(&ctx);
        run(&ctx);
        assert!(!ctx.memory(|m| m.has_focus(field)), "the form keeps away");
        // A key or a click: the form may take it again.
        reclaim_fields(&ctx);
        run(&ctx);
        run(&ctx);
        assert!(ctx.memory(|m| m.has_focus(field)));
    }

    /// Runs one frame of `f` in a headless egui context with `events`.
    fn frame(ctx: &egui::Context, events: Vec<Event>, mut f: impl FnMut(&mut Ui)) {
        let input = egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| f(ui));
        out.textures_delta.clear();
    }

    fn press(k: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key: k,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn pointer(pos: egui::Pos2, button: egui::PointerButton, pressed: bool) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]
    }

    /// Types `typed` into a field (masked or not) and returns whether egui's undo history
    /// of that field holds a copy of the text afterwards (SA-06).
    fn undo_history_after_typing(masked: bool, typed: &[&str]) -> bool {
        let ctx = egui::Context::default();
        let id = Id::unique("t-undo-field");
        let mut text = String::new();
        let mut now = 0.0;
        let mut show = |events: Vec<Event>, text: &mut String, step: f64| {
            now += step;
            let input = egui::RawInput {
                events,
                time: Some(now),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let field = Field::new(id, egui::TextEdit::singleline(text));
                ui.add(if masked { field.password() } else { field });
            });
            out.textures_delta.clear();
        };
        show(vec![], &mut text, 0.0);
        ctx.memory_mut(|m| m.request_focus(id));
        show(vec![], &mut text, 0.1);
        // The undoer saves a point once the text was stable for a while.
        for t in typed {
            show(vec![Event::Text((*t).to_owned())], &mut text, 2.0);
            show(vec![], &mut text, 2.0);
        }
        assert_eq!(text, typed.concat(), "the text was typed");
        let st = egui::TextEdit::load_state(&ctx, id).unwrap_or_default();
        // An empty history cannot undo from any state; a kept copy can.
        let range = CCursorRange::one(CCursor::new(text.chars().count()));
        st.undoer().has_undo(&(range, text.clone()))
    }

    #[test]
    fn password_field_keeps_no_undo_history() {
        // The control case shows that the check can see a history at all.
        assert!(undo_history_after_typing(false, &["geheim", "er"]));
        assert!(!undo_history_after_typing(true, &["geheim", "er"]));
    }

    #[test]
    fn right_click_keeps_the_selection_and_opens_the_menu() {
        let ctx = egui::Context::default();
        let id = Id::unique("t-field");
        let mut text = String::from("hallo welt");
        let show = |ctx: &egui::Context, events: Vec<Event>, text: &mut String| {
            let mut rect = egui::Rect::NOTHING;
            frame(ctx, events, |ui| {
                rect = ui
                    .add(Field::new(id, egui::TextEdit::singleline(text)))
                    .rect;
            });
            rect
        };
        show(&ctx, vec![], &mut text);
        ctx.memory_mut(|m| m.request_focus(id));
        // Select "hallo" (Home, Shift+Ctrl+→ would be egui's; set the state directly).
        let mut st = egui::TextEdit::load_state(&ctx, id).unwrap_or_default();
        st.cursor
            .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(5))));
        st.store(&ctx, id);
        let rect = show(&ctx, vec![], &mut text);
        let at = rect.right_center() - egui::vec2(10.0, 0.0);
        show(
            &ctx,
            pointer(at, egui::PointerButton::Secondary, true),
            &mut text,
        );
        show(
            &ctx,
            pointer(at, egui::PointerButton::Secondary, false),
            &mut text,
        );
        let range = egui::TextEdit::load_state(&ctx, id).and_then(|s| s.cursor.char_range());
        let r = range.map(|r| char_range(&r));
        assert_eq!(r, Some(0..5), "the selection survives the right click");
        show(&ctx, vec![], &mut text);
        assert!(egui::Popup::is_any_open(&ctx), "the menu is open");
        assert!(ctx.memory(|m| m.has_focus(id)));

        // "Ausschneiden" (second entry): the field keeps the keyboard, the text is cut.
        let area = ctx
            .memory(|m| m.area_rect(id.with("popup")))
            .expect("menu area");
        let cut = egui::pos2(area.center().x, area.min.y + area.height() * 0.24);
        show(&ctx, vec![Event::PointerMoved(cut)], &mut text);
        show(
            &ctx,
            pointer(cut, egui::PointerButton::Primary, true),
            &mut text,
        );
        assert!(
            ctx.memory(|m| m.has_focus(id)),
            "focus stays during the press"
        );
        show(
            &ctx,
            pointer(cut, egui::PointerButton::Primary, false),
            &mut text,
        );
        assert_eq!(text, " welt");
        show(&ctx, vec![], &mut text);
        assert!(!egui::Popup::is_any_open(&ctx), "the menu closed");
        assert!(ctx.memory(|m| m.has_focus(id)));

        // A quick click (press and release in one frame) on "Alles markieren", then "Löschen".
        for (entry, want) in [(0.9, " welt"), (0.76, "")] {
            show(
                &ctx,
                pointer(at, egui::PointerButton::Secondary, true),
                &mut text,
            );
            show(
                &ctx,
                pointer(at, egui::PointerButton::Secondary, false),
                &mut text,
            );
            show(&ctx, vec![], &mut text);
            let area = ctx
                .memory(|m| m.area_rect(id.with("popup")))
                .expect("menu area");
            let p = egui::pos2(area.center().x, area.min.y + area.height() * entry);
            let mut quick = pointer(p, egui::PointerButton::Primary, true);
            quick.extend(pointer(p, egui::PointerButton::Primary, false));
            show(&ctx, quick, &mut text);
            show(&ctx, vec![], &mut text);
            show(&ctx, vec![], &mut text);
            assert_eq!(text, want);
            assert!(ctx.memory(|m| m.has_focus(id)), "focus after {entry}");
        }
    }

    #[test]
    fn ctrl_v_pastes_the_system_clipboard_and_copies_go_out() {
        let ctx = egui::Context::default();
        let id = Id::unique("t-paste");
        let mut text = String::from("ab");
        let run = |ctx: &egui::Context, events: Vec<Event>, text: &mut String, clip: &str| {
            let input = egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 300.0),
                )),
                ..Default::default()
            };
            let mut copied = None;
            let mut out = ctx.run_ui(input, |ui| {
                clipboard_in(ui.ctx(), || Some(clip.to_owned()));
                ui.add(Field::new(id, egui::TextEdit::singleline(text)));
                copied = clipboard_out(ui.ctx());
            });
            out.textures_delta.clear();
            copied
        };
        run(&ctx, vec![], &mut text, "");
        ctx.memory_mut(|m| m.request_focus(id));
        run(&ctx, vec![], &mut text, "");
        // egui-winit without clipboard support sends its internal buffer: replaced.
        let events = vec![
            press(Key::V, Modifiers::COMMAND),
            Event::Paste("intern".into()),
        ];
        run(&ctx, events, &mut text, "x\r\ny");
        assert!(text.starts_with("abx") && text.ends_with('y'), "{text:?}");
        assert!(!text.contains("intern") && !text.contains('\r'));
        let copied = run(
            &ctx,
            vec![press(Key::A, Modifiers::COMMAND), Event::Copy],
            &mut text,
            "",
        );
        assert_eq!(copied.as_deref(), Some(text.as_str()));
        // Ctrl+C / Ctrl+X arrive as plain key events (the window has no clipboard shortcuts).
        let copied = run(&ctx, vec![press(Key::C, Modifiers::COMMAND)], &mut text, "");
        assert_eq!(copied.as_deref(), Some(text.as_str()));
        let before = text.clone();
        let cut = run(&ctx, vec![press(Key::X, Modifiers::COMMAND)], &mut text, "");
        assert_eq!(cut.as_deref(), Some(before.as_str()));
        assert_eq!(text, "");
    }

    #[test]
    fn combo_id_is_the_one_egui_uses() {
        let ctx = egui::Context::default();
        let mut ids = (Id::NULL, Id::NULL);
        frame(&ctx, vec![], |ui| {
            let mine = combo_id(ui, ("t-combo", 3));
            let r = tangram_i18n_egui::combo_selected_text(
                egui::ComboBox::from_id_salt(("t-combo", 3)),
                Text::data("x"),
            )
            .show_ui(ui, |_| {});
            ids = (mine, r.response.id);
        });
        assert_eq!(ids.0, ids.1);
    }

    #[test]
    fn focused_combo_reads_the_keyboard() {
        let ctx = egui::Context::default();
        let labels = ["Erster", "Zweiter", "Dritter"];
        let mut sel = 0;
        let mut id = Id::NULL;
        let show = |ui: &mut Ui, sel: &mut usize, id: &mut Id| {
            *id = combo(ui, "kbd", 120.0, sel, &labels).id;
        };
        frame(&ctx, vec![], |ui| show(ui, &mut sel, &mut id));
        ctx.memory_mut(|m| m.request_focus(id));
        frame(&ctx, vec![], |ui| show(ui, &mut sel, &mut id));
        frame(&ctx, vec![press(Key::ArrowDown, Modifiers::NONE)], |ui| {
            show(ui, &mut sel, &mut id);
        });
        assert_eq!(sel, 1);
        assert!(!egui::Popup::is_id_open(&ctx, id.with("popup")));
        // Enter does not open the list.
        frame(&ctx, vec![press(Key::Enter, Modifiers::NONE)], |ui| {
            show(ui, &mut sel, &mut id);
        });
        assert!(!egui::Popup::is_id_open(&ctx, id.with("popup")));
        // Alt+↓ opens, ↓ moves, Esc closes and restores.
        frame(&ctx, vec![press(Key::ArrowDown, Modifiers::ALT)], |ui| {
            show(ui, &mut sel, &mut id);
        });
        assert!(egui::Popup::is_id_open(&ctx, id.with("popup")));
        frame(&ctx, vec![press(Key::ArrowDown, Modifiers::NONE)], |ui| {
            show(ui, &mut sel, &mut id);
        });
        assert_eq!(sel, 2);
        frame(&ctx, vec![press(Key::Escape, Modifiers::NONE)], |ui| {
            show(ui, &mut sel, &mut id);
        });
        assert_eq!(sel, 1);
        assert!(!egui::Popup::is_id_open(&ctx, id.with("popup")));
        // The combo keeps the keyboard after Esc.
        frame(&ctx, vec![], |ui| show(ui, &mut sel, &mut id));
        assert!(ctx.memory(|m| m.has_focus(id)));
        // F4 opens, a letter jumps, Enter takes it.
        frame(&ctx, vec![press(Key::F4, Modifiers::NONE)], |ui| {
            show(ui, &mut sel, &mut id);
        });
        frame(&ctx, vec![Event::Text("d".into())], |ui| {
            show(ui, &mut sel, &mut id);
        });
        assert_eq!(sel, 2);
        frame(&ctx, vec![press(Key::Enter, Modifiers::NONE)], |ui| {
            show(ui, &mut sel, &mut id);
        });
        assert_eq!(sel, 2);
        assert!(!egui::Popup::is_id_open(&ctx, id.with("popup")));
    }
}
