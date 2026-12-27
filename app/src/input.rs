//! Keyboard and mouse routing: shortcuts and chords, keys and text to the focused terminal,
//! mouse selection, mouse reporting and the wheel (raw egui events, own capture logic).

use crate::blockstate::ConnHost;
use std::time::Instant;

use eframe::egui::{self, Event, MouseWheelUnit, PointerButton, Pos2, Rect};
use tangram_layout::BlockId;
use tangram_term::{CellPos, MouseButton, SelectionKind, Side};

use crate::actions::{Action, KeyOutcome};
use crate::app::{MULTI_CLICK, TangramApp, WHEEL_LINES};
use crate::block::BlockView;
use crate::picker::PickerOutcome;
use crate::render::Metrics;
use crate::search::BarKey;
use crate::tiles::BlockGeom;
use crate::{keys, zoom};

/// What the mouse is doing since a button press in a terminal body.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Capture {
    /// Selecting text; `moved` once the pointer left the press cell.
    Select {
        block: BlockId,
        start: (CellPos, Side),
        moved: bool,
        clicks: u8,
    },
    /// The application gets mouse reports; `cell` is the last cell reported.
    Report {
        block: BlockId,
        button: MouseButton,
        cell: CellPos,
    },
}

/// Whether a press at `pos` belongs to the terminal of a block with these header and body rects.
/// Header and body share an edge and `Rect::contains` includes it on both sides; a press on that
/// edge also starts dragging the header (egui hits the header rect), so it is the header's.
pub(crate) fn press_in_body(header: Rect, body: Rect, pos: Pos2) -> bool {
    body.contains(pos) && !header.contains(pos)
}

/// Who has the keyboard in a frame of a window, for [`egui_navigation`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct KeyboardOwner {
    /// A question, menu, popup or rename field of the app is open (it reads the keys itself).
    pub overlay: bool,
    /// The settings page is shown and its egui widgets take the keys.
    pub egui_page: bool,
    /// An egui widget (text field, editor text) has the keyboard focus.
    pub egui_focus: bool,
    /// The focused block is a view block (editor, directory, ...), not a terminal.
    pub view_block: bool,
}

/// Whether egui's own keyboard navigation may run in this frame: Tab / Shift+Tab and the arrow
/// keys move the egui focus between widgets, and Space / Enter then press the focused one.
///
/// Terminals and most views are not egui widgets: they get the keys from [`TangramApp`] while egui
/// has no focus at all. egui then hands Tab to the first focusable widget of the window (the
/// caption buttons), and a later Space presses it (bug found in the M4 acceptance: Tab, Tab, Tab,
/// Space in a shell maximized the window). So navigation only runs on egui pages (settings) and
/// from an egui widget that has the focus inside a view block (editor and its find bar).
pub(crate) fn egui_navigation(o: KeyboardOwner) -> bool {
    !o.overlay && (o.egui_page || (o.egui_focus && o.view_block))
}

/// Cancels egui's keyboard navigation of this frame (call before any widget is created).
pub(crate) fn block_egui_navigation(ctx: &egui::Context) {
    ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
}

impl TangramApp {
    /// Who has the keyboard in the window being drawn ([`egui_navigation`]).
    pub(crate) fn keyboard_owner(&self, ctx: &egui::Context) -> KeyboardOwner {
        let w = &self.win;
        let overlay = w.status_popup
            || w.menu.is_some()
            || w.rename.is_some()
            || w.icon_pick.is_some()
            || w.confirm.is_some()
            || w.disconnect.is_some()
            || w.durable_toggle.is_some()
            || w.about;
        let egui_page = self.settings_tab_active()
            && !crate::settings::keybindings::capture_active()
            && !self.settings_connections_keys(ctx);
        KeyboardOwner {
            overlay,
            egui_page,
            egui_focus: ctx.memory(|m| m.focused()).is_some(),
            // The connections view keeps its own Tab order over its egui fields.
            view_block: self.focused().is_some_and(|b| {
                self.is_view_block(b) && !self.blocks.has_conn(ConnHost::Block(b))
            }),
        }
    }

    /// Keeps egui from moving its focus with Tab and the arrow keys while the keyboard belongs
    /// to a terminal, a view or a question of the app ([`egui_navigation`]). Call once per
    /// window frame, after the keys were routed and before the first widget.
    pub(crate) fn guard_egui_navigation(&self, ctx: &egui::Context) {
        if !egui_navigation(self.keyboard_owner(ctx)) {
            block_egui_navigation(ctx);
        }
    }
}

impl TangramApp {
    // ----- keyboard --------------------------------------------------------------------------

    /// A key press while the app menu is open: it takes the whole keyboard.
    fn menu_key(&mut self, key: egui::Key, area: Rect, m: &Metrics, ppp: f32) {
        let rows = if self.win.menu_block.is_some() {
            self.win.menu_rows.clone()
        } else {
            self.app_menu_rows_in(self.win.menu.as_ref().and_then(crate::menu::Menu::sub))
        };
        let Some(menu) = self.win.menu.as_mut() else {
            return;
        };
        match menu.key(key, &rows) {
            crate::menu::MenuOutcome::None => {}
            crate::menu::MenuOutcome::Close => {
                self.win.menu = None;
                self.win.menu_block = None;
            }
            crate::menu::MenuOutcome::Choose(cmd) => {
                if !cmd.keeps_menu_open() {
                    self.win.menu = None;
                    self.win.menu_block = None;
                }
                self.run_menu(cmd, area, m, ppp);
            }
        }
    }

    /// A key press while the connections popup is open. Esc closes it unless the view uses
    /// the key itself (form, question, search, focused button).
    #[allow(clippy::too_many_arguments)]
    fn status_popup_key(
        &mut self,
        key: egui::Key,
        physical: Option<egui::Key>,
        mods: egui::Modifiers,
        area: Rect,
        m: &Metrics,
        ppp: f32,
        now: Instant,
    ) {
        let field = self.win.field_focus;
        let idle = self.blocks.conn(ConnHost::Popup).is_none_or(|v| {
            // A field of the tab "Geheimnisse" has the keyboard: Esc is for it.
            !(field && v.section == crate::connview::Section::Secrets)
                && v.form.is_none()
                && v.confirm.is_none()
                && v.sessions.is_none()
                && v.search.is_empty()
                && v.focus == crate::connview::Focus::List
        });
        if key == egui::Key::Escape && idle && !self.win.popup_open {
            self.close_status_popup();
            return;
        }
        self.conn_key(ConnHost::Popup, key, physical, mods, area, m, ppp, now);
    }

    /// Runs a shortcut for a key that an overlay did not use.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn overlay_shortcut(
        &mut self,
        key: egui::Key,
        physical: Option<egui::Key>,
        mods: egui::Modifiers,
        area: Rect,
        m: &Metrics,
        ppp: f32,
        now: Instant,
    ) {
        if let Some(combo) = keys::combo(key, physical, mods) {
            match self.win.chord.press(&self.config.keymap, combo, now) {
                KeyOutcome::Action(id) => {
                    self.win.suppress_text = true;
                    if let Some(a) = Action::from_id(&id) {
                        self.run_action(a, area, m, ppp);
                    }
                }
                KeyOutcome::Pending | KeyOutcome::Cancelled => {
                    self.win.suppress_text = true;
                }
                KeyOutcome::PassThrough => {}
            }
        }
    }

    /// A key for the connection dialog over the focused block (it takes the keyboard of that
    /// block; shortcuts with Ctrl/Alt still work).
    #[allow(clippy::too_many_arguments)]
    fn dialog_key(
        &mut self,
        idx: usize,
        key: egui::Key,
        physical: Option<egui::Key>,
        mods: egui::Modifiers,
        area: Rect,
        m: &Metrics,
        ppp: f32,
        now: Instant,
    ) {
        let timing = self.win.key_timing;
        if self.win.field_focus {
            // A text field of the dialog has the keyboard: egui edits it; the dialog
            // gets the keys that move between fields, answer or scroll.
            let altgr =
                mods.ctrl && mods.alt && keys::ctrl_alt_char(physical, mods.shift).is_some();
            if altgr || crate::inputs::field_uses(key, mods) {
                return;
            }
            let form_key = !mods.ctrl
                && !mods.alt
                && !self.win.popup_open
                && matches!(
                    key,
                    egui::Key::Escape
                        | egui::Key::Tab
                        | egui::Key::Enter
                        | egui::Key::PageUp
                        | egui::Key::PageDown
                );
            if form_key {
                self.win.suppress_text = true;
                let action = self
                    .dialogs
                    .get_mut(idx)
                    .and_then(|d| d.form.key_at(key, mods, timing, now));
                if let Some(a) = action {
                    self.dialog_action(idx, a, area, m, ppp);
                }
            } else if mods.ctrl || mods.alt {
                self.overlay_shortcut(key, physical, mods, area, m, ppp, now);
            }
            return;
        }
        if mods.ctrl
            && mods.alt
            && let Some(c) = keys::ctrl_alt_char(physical, mods.shift)
        {
            // AltGr character (e.g. the at sign on German keyboards).
            if let Some(d) = self.dialogs.get_mut(idx) {
                d.form.text(&c.to_string());
            }
            self.win.suppress_text = true;
            return;
        }
        let paste = (mods.ctrl && !mods.alt && key == egui::Key::V)
            || (mods.shift && key == egui::Key::Insert);
        if paste {
            self.win.suppress_text = true;
            let text = self.clipboard.as_mut().and_then(|cb| cb.get_text().ok());
            if let (Some(text), Some(d)) = (text, self.dialogs.get_mut(idx)) {
                d.form.text(&text);
            }
            return;
        }
        // The keys bound to the block navigation are not the form's.
        let block_nav = keys::is_nav_key(key, physical, mods);
        let form_key = !block_nav
            && matches!(
                key,
                egui::Key::Escape
                    | egui::Key::Tab
                    | egui::Key::Enter
                    | egui::Key::Space
                    | egui::Key::Backspace
                    | egui::Key::ArrowLeft
                    | egui::Key::ArrowRight
                    | egui::Key::ArrowUp
                    | egui::Key::ArrowDown
                    // A long question scrolls (the hint "PgDn: more" under it).
                    | egui::Key::PageUp
                    | egui::Key::PageDown
            );
        if form_key {
            // The space key also arrives as text: the form handles the key, not the text.
            self.win.suppress_text = true;
            let action = self
                .dialogs
                .get_mut(idx)
                .and_then(|d| d.form.key_at(key, mods, timing, now));
            if let Some(a) = action {
                self.dialog_action(idx, a, area, m, ppp);
            }
        } else if mods.ctrl || mods.alt {
            self.overlay_shortcut(key, physical, mods, area, m, ppp, now);
        }
    }

    /// Esc closed the connection list: the field it took the keyboard from gets it back (in
    /// [`Self::paint_picker`], once the views are drawn).
    fn close_picker_by_key(&mut self) {
        self.win.picker_focus_return = self.win.picker.take().and_then(|p| p.taken_from());
    }

    /// Keys for the shell picker and the search bar of this window. Returns `true` if the key
    /// is used up (it then never reaches the terminal).
    #[allow(clippy::too_many_arguments)]
    fn overlay_key(
        &mut self,
        key: egui::Key,
        physical: Option<egui::Key>,
        mods: egui::Modifiers,
        area: Rect,
        m: &Metrics,
        ppp: f32,
        now: Instant,
    ) -> bool {
        let altgr = if mods.ctrl && mods.alt {
            keys::ctrl_alt_char(physical, mods.shift)
        } else {
            None
        };
        // The connection list (Alt+G) is modal whatever block is focused.
        let new_pick = self.win.picker.is_some();
        if !new_pick && let Some(idx) = self.focused().and_then(|b| self.dialog_of(b)) {
            self.dialog_key(idx, key, physical, mods, area, m, ppp, now);
            return true;
        }
        if !new_pick && let Some(id) = self.focused().filter(|b| self.is_view_block(*b)) {
            // A view block (connections, directory, ...) takes the keyboard; shortcuts with
            // Ctrl/Alt and function keys it does not use still work.
            self.view_key(id, key, physical, mods, area, m, ppp, now);
            return true;
        }
        if self.win.field_focus
            && let Some(picker) = &mut self.win.picker
        {
            // The filter field has the keyboard: egui edits it; the picker gets the
            // keys that move in the list, choose or close. It stays modal.
            let list_key = !mods.ctrl
                && !mods.alt
                && !self.win.popup_open
                && matches!(
                    key,
                    egui::Key::Escape
                        | egui::Key::Enter
                        | egui::Key::Tab
                        | egui::Key::ArrowUp
                        | egui::Key::ArrowDown
                );
            if list_key {
                self.win.suppress_text = true;
                match picker.key(key, mods) {
                    PickerOutcome::Choose(choice) => {
                        let target = picker.target.clone();
                        self.win.picker = None;
                        self.picker_choose(target, &choice, area, m, ppp);
                    }
                    PickerOutcome::Close => self.close_picker_by_key(),
                    PickerOutcome::Fold { id, folded } => self.fold_linked_file(&id, folded),
                    PickerOutcome::None => {}
                }
            }
            return true;
        }
        if let Some(picker) = &mut self.win.picker {
            // Modal: everything goes to the picker; printable keys arrive as text events.
            if let Some(c) = altgr {
                picker.text(&c.to_string());
                self.win.suppress_text = true;
                return true;
            }
            match picker.key(key, mods) {
                PickerOutcome::Choose(choice) => {
                    let target = picker.target.clone();
                    self.win.picker = None;
                    self.win.suppress_text = true;
                    self.picker_choose(target, &choice, area, m, ppp);
                }
                PickerOutcome::Close => {
                    self.close_picker_by_key();
                    self.win.suppress_text = true;
                }
                PickerOutcome::Fold { id, folded } => self.fold_linked_file(&id, folded),
                PickerOutcome::None => {}
            }
            return true;
        }
        let focused = self.focused();
        let Some(bar) = self
            .win
            .search
            .as_mut()
            .filter(|b| Some(b.block) == focused)
        else {
            return false;
        };
        if !bar.focused {
            // F3 still steps through the matches while the terminal has the keyboard.
            if key == egui::Key::F3 && !mods.ctrl && !mods.alt {
                bar.step(!mods.shift);
                self.win.suppress_text = true;
                return true;
            }
            return false;
        }
        if let Some(c) = altgr {
            bar.text(&c.to_string());
            self.win.suppress_text = true;
            return true;
        }
        // The text field of the bar has the keyboard: egui edits it; the bar only gets
        // Enter, F3, Esc and Alt+C / Alt+R.
        if self.win.field_focus && crate::inputs::field_uses(key, mods) {
            return true;
        }
        match bar.key(key, mods) {
            BarKey::Handled => self.win.suppress_text = true,
            BarKey::Close => {
                self.win.search = None;
                self.win.suppress_text = true;
            }
            BarKey::Ignored => {
                // Shortcuts still work; printable keys come as text events for the bar.
                self.overlay_shortcut(key, physical, mods, area, m, ppp, now);
            }
        }
        true
    }

    /// Whether an Esc in an input field may only leave the field: not while a menu, a question,
    /// the rename field or a shortcut recording owns Esc itself.
    fn esc_may_leave_field(&self) -> bool {
        self.win.menu.is_none()
            && self.win.rename.is_none()
            && self.win.icon_pick.is_none()
            && self.win.confirm.is_none()
            && self.win.disconnect.is_none()
            && self.win.durable_toggle.is_none()
            && !self.win.about
            && !self.win.saved.is_open()
            && !self.paste_ask_open()
            && !(self.settings_tab_active() && crate::settings::keybindings::capture_active())
            && !self.esc_cancels_form()
    }

    /// Whether a form or dialog with a "Cancel" button owns the keyboard: the SSH/RDP form and
    /// the questions over the focused block, the shell picker, the search bar, a form or
    /// question of a connections view and the connections popup. Esc then acts as "Cancel" at
    /// once, also from a text field; only the fields of the settings pages and of
    /// views keep "Esc leaves the field first".
    fn esc_cancels_form(&self) -> bool {
        let focused = self.focused();
        if self.win.picker.is_some() || self.win.status_popup {
            return true;
        }
        if focused.is_some_and(|b| self.dialog_of(b).is_some()) {
            return true;
        }
        if self
            .win
            .search
            .as_ref()
            .is_some_and(|b| b.focused && Some(b.block) == focused)
        {
            return true;
        }
        let in_form = |id: ConnHost| {
            self.blocks
                .conn(id)
                .is_some_and(|v| v.form.is_some() || v.is_modal())
        };
        focused.map(ConnHost::Block).is_some_and(in_form)
            || (self.settings_tab_active() && in_form(ConnHost::Settings))
    }

    pub(crate) fn handle_keyboard(
        &mut self,
        ctx: &egui::Context,
        area: Rect,
        m: &Metrics,
        now: Instant,
    ) {
        // The views and fields decide by the keys bound now which keys they leave to the block
        // navigation (no factory binding assumed).
        keys::set_nav_keymap(&self.config.keymap);
        // Multiexec: keys typed in a captured RDP block, for the terminals of its tab.
        self.spread_rdp_keys();
        let events = keys::mark_bare_text(ctx.input(|i| i.events.clone()));
        // Alt shortcuts write no text into widgets (editor, fields); the loop below works on the
        // copy, the shell still gets Alt+x.
        ctx.input_mut(|i| keys::drop_alt_text(&mut i.events));
        if crate::rdptrace::on() {
            let kinds: Vec<&str> = events
                .iter()
                .filter_map(|(e, _)| match e {
                    Event::Key { pressed: true, .. } => Some("key"),
                    Event::Text(_) => Some("text"),
                    Event::PointerButton { pressed: true, .. } => Some("press"),
                    _ => None,
                })
                .collect();
            if !kinds.is_empty() {
                crate::rdptrace::rdp_trace!(
                    "frame keyboard: focused={:?} events={kinds:?}",
                    self.focused()
                );
            }
        }
        let ppp = ctx.pixels_per_point();
        let cb = &mut self.clipboard;
        crate::inputs::clipboard_in(ctx, || cb.as_mut().and_then(|c| c.get_text().ok()));
        if self.win.about {
            // Selected text of the About dialog (labels, no text field).
            crate::inputs::copy_keys_to_event(ctx);
        }
        self.win.field_focus = crate::inputs::field_focus(ctx);
        self.win.popup_open = crate::inputs::popup_open(ctx);
        if ctx.input(|i| i.pointer.any_pressed()) {
            crate::inputs::reclaim_fields(ctx);
        }
        for (ev, bare_text) in events {
            if let Event::Key {
                pressed: true,
                repeat,
                ..
            } = &ev
            {
                self.win.key_timing = self.win.key_clock.press(now, *repeat);
            }
            if bare_text {
                // Text without a key press in front (VK_PACKET): an earlier handled key must not
                // suppress it.
                self.win.suppress_text = false;
                // Nor must the Alt of that earlier key: it would turn the text into an Alt chord
                // (ESC prefix) in the shell.
                self.win.text_alt = keys::text_alt(true, self.win.text_alt);
                // Nor the Multiexec targets of that key: this text goes to all of them.
                self.win.text_targets = None;
            }
            // The paste question takes the keyboard of every window: nothing reaches a
            // block, also not the events after the key that opened it in this frame.
            if self.paste_ask_open() {
                if let Event::WindowFocused(f) = ev {
                    self.win.focused = f;
                }
                continue;
            }
            if let Event::Key {
                key: egui::Key::Escape,
                pressed: true,
                ..
            } = ev
                && self.drag.is_some()
            {
                // Esc cancels a drag & drop.
                self.cancel_drag();
                continue;
            }
            if let Event::Key {
                key: egui::Key::Escape | egui::Key::Enter,
                pressed: true,
                modifiers,
                ..
            } = ev
                && self.win.popup_open
                && !modifiers.any()
            {
                // An open egui list or menu (drop-down, edit menu) takes Esc and Enter itself;
                // the form, dialog or terminal around it must not act on them too.
                self.win.suppress_text = true;
                continue;
            }
            // Esc in an input field only leaves the field; a further Esc acts as before.
            // Not while a question or the rename field owns Esc.
            if let Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = ev
            {
                if crate::inputs::esc_leaves_field(
                    key,
                    modifiers,
                    self.win.field_prev,
                    self.win.field_focus,
                    self.win.popup_open,
                ) && self.esc_may_leave_field()
                {
                    crate::inputs::release_fields(ctx);
                    self.win.field_prev = false;
                    self.win.suppress_text = true;
                    (self.waker)();
                    continue;
                }
                if crate::inputs::key_reclaims_fields(key, modifiers) {
                    crate::inputs::reclaim_fields(ctx);
                } else if key == egui::Key::Escape {
                    // The field is already left: this Esc does what it does without a field.
                    crate::inputs::reclaim_fields(ctx);
                }
            }
            if matches!(ev, Event::Text(_)) {
                crate::inputs::reclaim_fields(ctx);
            }
            if self.win.status_popup {
                // The connections popup takes the whole keyboard (like the block).
                match ev {
                    Event::Key {
                        key,
                        physical_key,
                        pressed: true,
                        modifiers,
                        ..
                    } => {
                        self.win.suppress_text = false;
                        self.win.text_alt = modifiers.alt;
                        self.status_popup_key(key, physical_key, modifiers, area, m, ppp, now);
                    }
                    Event::Text(text) => {
                        if !std::mem::take(&mut self.win.suppress_text)
                            && !self.win.field_focus
                            && (bare_text || !self.win.text_alt)
                            && let Some(v) = self.blocks.conn_mut(ConnHost::Popup)
                        {
                            v.text(&text);
                        }
                    }
                    Event::WindowFocused(f) => self.win.focused = f,
                    _ => {}
                }
                continue;
            }
            if self.win.menu.is_some() {
                match ev {
                    Event::Key {
                        key, pressed: true, ..
                    } => self.menu_key(key, area, m, ppp),
                    Event::WindowFocused(f) => self.win.focused = f,
                    _ => {}
                }
                continue;
            }
            // The rename field and the close question take the keyboard (they read the events
            // themselves).
            if self.win.rename.is_some()
                || self.win.icon_pick.is_some()
                || self.win.confirm.is_some()
                || self.win.disconnect.is_some()
                || self.win.durable_toggle.is_some()
                || self.win.about
                || self.win.saved.is_open()
            {
                if let Event::WindowFocused(f) = ev {
                    self.win.focused = f;
                }
                continue;
            }
            // A running shortcut recording (settings tab) takes every key before shortcuts or
            // the terminal see it.
            if self.settings_tab_active() && crate::settings::keybindings::capture_active() {
                match ev {
                    Event::Key {
                        key,
                        physical_key,
                        pressed: true,
                        modifiers,
                        ..
                    } => {
                        crate::settings::keybindings::capture(key, physical_key, modifiers);
                    }
                    Event::WindowFocused(f) => self.win.focused = f,
                    _ => {}
                }
                continue;
            }
            // The connections section of the settings tab (same view as the block).
            if self.settings_connections_keys(ctx) {
                match ev {
                    Event::Key {
                        key,
                        physical_key,
                        pressed: true,
                        modifiers,
                        ..
                    } => {
                        self.win.suppress_text = false;
                        self.win.text_alt = modifiers.alt;
                        self.conn_key(
                            ConnHost::Settings,
                            key,
                            physical_key,
                            modifiers,
                            area,
                            m,
                            ppp,
                            now,
                        );
                    }
                    Event::Text(text) => {
                        if !std::mem::take(&mut self.win.suppress_text)
                            && !self.win.field_focus
                            && (bare_text || !self.win.text_alt)
                            && let Some(v) = self.blocks.conn_mut(ConnHost::Settings)
                        {
                            v.text(&text);
                        }
                    }
                    Event::WindowFocused(f) => self.win.focused = f,
                    _ => {}
                }
                continue;
            }
            match ev {
                Event::Key {
                    key,
                    physical_key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    self.win.suppress_text = false;
                    self.win.text_targets = None;
                    self.win.text_alt = modifiers.alt;
                    self.blink_start = now;
                    if self.rdp.software {
                        // Only where every picture is rastered on the CPU (`cursor_hold.rs`).
                        self.cursor_hold.key(now);
                    }
                    self.key_press(key, physical_key, modifiers, area, m, ppp, now);
                }
                Event::Text(text) => {
                    // Multiexec: the terminals that did not take the key as a key of their
                    // own get its text (their key modes differ from the focused one's).
                    let text_targets = self.win.text_targets.take();
                    if std::mem::take(&mut self.win.suppress_text) {
                        if let Some(rest) = text_targets {
                            self.send_text_to(&rest, &text, self.win.text_alt);
                        }
                        continue;
                    }
                    // An egui text field of a dialog, the picker or a connections view takes the
                    // text itself.
                    let field = self.win.field_focus;
                    let new_pick = self.win.picker.is_some();
                    // Text of an Alt chord (Alt+M): only a shell gets it (as Alt+x, ESC prefix);
                    // forms, views, the picker and the search bar must not type it.
                    let alt_text = !bare_text && self.win.text_alt;
                    if !new_pick && let Some(idx) = self.focused().and_then(|b| self.dialog_of(b)) {
                        if !field
                            && !alt_text
                            && let Some(d) = self.dialogs.get_mut(idx)
                        {
                            d.form.text(&text);
                        }
                        continue;
                    }
                    if !new_pick && let Some(id) = self.focused().filter(|b| self.is_view_block(*b))
                    {
                        // A captured RDP block gets its typed keys from the window messages; text after a key
                        // press belongs to a key that stayed local (a shortcut), never to the session.
                        if !alt_text
                            && crate::keys::text_reaches_view(
                                bare_text,
                                crate::rdpkeys::capturing(id),
                            )
                        {
                            self.view_text(id, &text);
                            // Multiexec: also into the other receivers of the tab.
                            self.spread_rdp_text(id, &text);
                        }
                        continue;
                    }
                    if let Some(p) = &mut self.win.picker {
                        if !field && !alt_text {
                            p.text(&text);
                        }
                        continue;
                    }
                    let focused = self.focused();
                    if let Some(bar) = self
                        .win
                        .search
                        .as_mut()
                        .filter(|b| b.focused && Some(b.block) == focused)
                    {
                        if !field && !alt_text {
                            bar.text(&text);
                        }
                        continue;
                    }
                    if let Some(id) = focused
                        && self.blocks.term(&id).is_some_and(BlockView::is_running)
                    {
                        // Multiexec: also into the other receivers of the tab.
                        let targets = text_targets.unwrap_or_else(|| self.multiexec_targets(id));
                        self.send_text_to(&targets, &text, self.win.text_alt);
                    }
                }
                Event::WindowFocused(f) => self.win.focused = f,
                _ => {}
            }
        }
        // egui widgets must not see the recorded keys either (Enter/Space would press buttons).
        if self.settings_tab_active() && crate::settings::keybindings::capture_active() {
            ctx.input_mut(|i| {
                i.events
                    .retain(|e| !matches!(e, Event::Key { .. } | Event::Text(_)));
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn key_press(
        &mut self,
        key: egui::Key,
        physical: Option<egui::Key>,
        mods: egui::Modifiers,
        area: Rect,
        m: &Metrics,
        ppp: f32,
        now: Instant,
    ) {
        if self.overlay_key(key, physical, mods, area, m, ppp, now) {
            return;
        }
        // AltGr (= Ctrl+Alt on Windows): the character from the keyboard layout is text.
        if mods.ctrl
            && mods.alt
            && let Some(c) = keys::ctrl_alt_char(physical, mods.shift)
        {
            self.win.suppress_text = true;
            if self.win.chord.pending().is_some() {
                self.win.chord.cancel();
                return;
            }
            if let Some(id) = self.focused()
                && self.blocks.term(&id).is_some_and(BlockView::is_running)
            {
                // Multiexec: also into the other receivers of the tab.
                let targets = self.multiexec_targets(id);
                self.send_text_to(&targets, &c.to_string(), false);
            }
            return;
        }

        if let Some(combo) = keys::combo(key, physical, mods) {
            match self.win.chord.press(&self.config.keymap, combo, now) {
                KeyOutcome::Action(id) => {
                    self.win.suppress_text = true;
                    if let Some(a) = Action::from_id(&id) {
                        self.run_action(a, area, m, ppp);
                    }
                    return;
                }
                KeyOutcome::Pending | KeyOutcome::Cancelled => {
                    self.win.suppress_text = true;
                    return;
                }
                KeyOutcome::PassThrough => {}
            }
        }

        let Some(id) = self.focused() else {
            return;
        };
        // The question "Dauerhafte Sitzung verwenden?": its keys only.
        if self.durable_ask_key(id, key, mods) {
            self.win.suppress_text = true;
            return;
        }
        // The list of durable sessions to take up: its keys only.
        if self.durable_pick_key(id, key, mods) {
            self.win.suppress_text = true;
            return;
        }
        // The question before a shell starts in a network folder: its keys only.
        if let Some(ask) = self.blocks.term_mut(&id).and_then(|b| b.net_ask.as_mut()) {
            self.win.suppress_text = true;
            if !mods.any()
                && let Some(choice) = ask.key(key)
            {
                self.answer_net_start(id, choice, m, ppp, area);
            }
            return;
        }
        let running = self.blocks.term(&id).is_some_and(BlockView::is_running);
        if !running {
            // Ended or failed to start: Enter starts the program again, other keys do nothing.
            self.win.suppress_text = true;
            if key == egui::Key::Enter && !mods.any() {
                self.restart_block(id, m, ppp, area);
            }
            return;
        }
        // Ctrl+C with a selection copies (and clears it) instead of interrupting; only this block,
        // nothing goes to the other receivers of a multiexec tab.
        if ctrl_c_copies(
            key,
            mods,
            self.config.settings.terminal.ctrl_c_copies,
            self.blocks
                .term(&id)
                .and_then(|b| b.term.as_ref())
                .is_some_and(|t| t.selected_text().is_some()),
        ) {
            self.win.suppress_text = true;
            self.copy(Some(id));
            if let Some(t) = self.blocks.term(&id).and_then(|b| b.term.as_ref()) {
                t.clear_selection();
            }
            return;
        }
        if let Some(k) = keys::term_key(key, physical)
            && self.blocks.term(&id).is_some_and(|b| b.term.is_some())
        {
            // Multiexec: the other receivers of the tab get the key too, each terminal encoded
            // with its own key modes, each RDP block as scancodes (`mxkeys.rs`); those without an
            // own encoding get the text that follows.
            let targets = self.multiexec_targets(id);
            let enter = key == egui::Key::Enter;
            let rdp = (targets.len() > 1)
                .then(|| crate::mxkeys::rdp_key_events(key, physical, mods))
                .flatten();
            let (took, rest) =
                self.send_key_to(&targets, k, keys::term_mods(mods), enter, rdp.as_deref());
            if targets.len() > 1 {
                self.win.text_targets = Some(rest);
            }
            if took {
                self.win.suppress_text = true;
                if enter {
                    (self.waker)(); // the next frame schedules the lookup (block title)
                }
            }
        }
    }

    // ----- mouse -----------------------------------------------------------------------------

    pub(crate) fn cell_of(&self, g: &BlockGeom, pos: Pos2) -> (CellPos, Side) {
        let (rows, cols) = self
            .blocks
            .term(&g.id)
            .and_then(|b| b.term.as_ref())
            .map_or((1, 2), |t| {
                let s = t.size();
                (usize::from(s.rows), usize::from(s.cols))
            });
        g.m.cell_at(g.origin, pos, cols, rows)
    }

    pub(crate) fn handle_mouse(
        &mut self,
        ctx: &egui::Context,
        geoms: &[BlockGeom],
        m: &Metrics,
        now: Instant,
    ) {
        let events = ctx.input(|i| i.events.clone());
        // Open lists and menus of input fields may reach over other blocks.
        self.win.overlays.extend(crate::inputs::popup_rects(ctx));
        // Menus and popups of any kind over a block take the press and the wheel.
        self.win
            .overlays
            .extend(crate::inputs::foreground_layer_rects(ctx));
        let mut wheel = 0.0f32;
        let mut wheel_mods = egui::Modifiers::NONE;
        for ev in events {
            // Wayland: a block released outside another window may have been dropped here.
            if self.drag.as_ref().is_some_and(|d| d.source != self.win.id) {
                match ev {
                    Event::PointerMoved(pos) => self.drag_pointer_entered(pos),
                    Event::PointerGone => self.drag_pointer_left(),
                    _ => {}
                }
            }
            // A drag & drop in progress (started in this window) gets the pointer.
            if self.drag.as_ref().is_some_and(|d| d.source == self.win.id) {
                match ev {
                    Event::PointerMoved(pos) => self.drag_pointer(pos, false),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: false,
                        ..
                    } => self.drag_pointer(pos, true),
                    Event::PointerGone => self.drag_pointer_gone(),
                    _ => {}
                }
                continue;
            }
            match ev {
                Event::PointerMoved(pos) => {
                    self.win.pointer = Some(pos);
                    self.pointer_moved(geoms, pos, ctx.input(|i| i.modifiers));
                }
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                } => {
                    self.win.pointer = Some(pos);
                    if pressed {
                        self.pointer_pressed(geoms, pos, button, modifiers, now);
                    } else {
                        self.pointer_released(geoms, pos, button, modifiers);
                    }
                }
                Event::PointerGone => self.win.pointer = None,
                Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                    ..
                } if modifiers.ctrl && !modifiers.alt => {
                    // Ctrl+wheel: zoom of the block under the pointer.
                    self.win.zoom_wheel += match unit {
                        MouseWheelUnit::Line => delta.y,
                        MouseWheelUnit::Point => delta.y / zoom::POINTS_PER_NOTCH,
                        MouseWheelUnit::Page => delta.y * 3.0,
                    };
                }
                Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                    ..
                } => {
                    wheel += match unit {
                        MouseWheelUnit::Line => delta.y * WHEEL_LINES,
                        MouseWheelUnit::Point => delta.y / m.cell_h,
                        MouseWheelUnit::Page => delta.y * 20.0,
                    };
                    wheel_mods = modifiers;
                }
                _ => {}
            }
        }
        let notches = self.win.zoom_wheel.trunc();
        if notches != 0.0 {
            self.win.zoom_wheel -= notches;
            match self
                .win
                .pointer
                // Not under a menu, picker or popup (as with the wheel below).
                .filter(|pos| !self.win.overlays.iter().any(|r| r.contains(*pos)))
                .and_then(|pos| geoms.iter().find(|g| g.rect.contains(pos)))
            {
                Some(g) => {
                    let id = g.id;
                    self.set_block_zoom(id, |p| zoom::step_by(p, notches as i32));
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                }
                None => self.win.zoom_wheel = 0.0,
            }
        }
        if wheel != 0.0
            && let Some(pos) = self.win.pointer
            // Over a picker/dialog/bar the wheel scrolls that, not the terminal below.
            && !self.win.overlays.iter().any(|r| r.contains(pos))
            && let Some(g) = geoms.iter().find(|g| g.body.contains(pos))
        {
            let (cell, _) = self.cell_of(g, pos);
            if let Some(b) = self.blocks.term_mut(&g.id) {
                b.wheel_accum += wheel;
                let whole = b.wheel_accum.trunc();
                b.wheel_accum -= whole;
                if whole != 0.0
                    && let Some(t) = &b.term
                {
                    t.scroll_wheel(whole as i32, cell, keys::term_mods(wheel_mods));
                }
            }
        }
    }

    pub(crate) fn pointer_pressed(
        &mut self,
        geoms: &[BlockGeom],
        pos: Pos2,
        button: PointerButton,
        mods: egui::Modifiers,
        now: Instant,
    ) {
        if self.win.overlays.iter().any(|r| r.contains(pos)) {
            return;
        }
        let Some(g) = geoms.iter().find(|g| g.rect.contains(pos)).copied() else {
            return;
        };
        // Any press inside a block focuses it.
        crate::rdptrace::rdp_trace!("pointer press focuses {:?}", g.id);
        if let Some(t) = self.tab_mut() {
            let _ = t.focus(g.id);
        }
        self.win.chord.cancel();
        if !press_in_body(g.header, g.body, pos) {
            return;
        }
        let (cell, side) = self.cell_of(&g, pos);
        let Some(term) = self.blocks.term(&g.id).and_then(|b| b.term.as_ref()) else {
            return;
        };
        let tbutton = match button {
            PointerButton::Primary => MouseButton::Left,
            PointerButton::Secondary => MouseButton::Right,
            PointerButton::Middle => MouseButton::Middle,
            _ => return,
        };
        // Applications with mouse support get the click, unless Shift is held.
        if !mods.shift && term.mouse_press(tbutton, cell, keys::term_mods(mods)) {
            self.win.capture = Some(Capture::Report {
                block: g.id,
                button: tbutton,
                cell,
            });
            return;
        }
        match tbutton {
            MouseButton::Left => {
                let clicks = match self.win.last_click {
                    Some((t, b, c, n))
                        if b == g.id && c == cell && now.duration_since(t) < MULTI_CLICK =>
                    {
                        n % 3 + 1
                    }
                    _ => 1,
                };
                self.win.last_click = Some((now, g.id, cell, clicks));
                let kind = match clicks {
                    1 if mods.alt => SelectionKind::Block,
                    1 => SelectionKind::Simple,
                    2 => SelectionKind::Word,
                    _ => SelectionKind::Line,
                };
                term.start_selection(cell, side, kind);
                self.win.capture = Some(Capture::Select {
                    block: g.id,
                    start: (cell, side),
                    moved: false,
                    clicks,
                });
            }
            MouseButton::Right => self.paste(Some(g.id)),
            MouseButton::Middle => {}
        }
    }

    pub(crate) fn pointer_moved(&mut self, geoms: &[BlockGeom], pos: Pos2, mods: egui::Modifiers) {
        match self.win.capture {
            Some(Capture::Select {
                block,
                start,
                moved,
                clicks,
            }) => {
                let Some(g) = geoms.iter().find(|g| g.id == block) else {
                    return;
                };
                let (cell, side) = self.cell_of(g, pos);
                let moved = moved || (cell, side) != start;
                if moved && let Some(t) = self.blocks.term(&block).and_then(|b| b.term.as_ref()) {
                    t.update_selection(cell, side);
                }
                self.win.capture = Some(Capture::Select {
                    block,
                    start,
                    moved,
                    clicks,
                });
            }
            Some(Capture::Report { block, button, .. }) => {
                if let Some(g) = geoms.iter().find(|g| g.id == block) {
                    let (cell, _) = self.cell_of(g, pos);
                    if let Some(t) = self.blocks.term(&block).and_then(|b| b.term.as_ref()) {
                        t.mouse_move(cell, keys::term_mods(mods));
                    }
                    self.win.capture = Some(Capture::Report {
                        block,
                        button,
                        cell,
                    });
                }
            }
            None => {
                // Motion without a button (mode 1003) goes to the block under the pointer.
                if let Some(g) = geoms.iter().find(|g| g.body.contains(pos)) {
                    let (cell, _) = self.cell_of(g, pos);
                    if let Some(t) = self.blocks.term(&g.id).and_then(|b| b.term.as_ref())
                        && t.mouse_reporting()
                    {
                        t.mouse_move(cell, keys::term_mods(mods));
                    }
                }
            }
        }
    }

    pub(crate) fn pointer_released(
        &mut self,
        geoms: &[BlockGeom],
        pos: Pos2,
        button: PointerButton,
        mods: egui::Modifiers,
    ) {
        match self.win.capture.take() {
            Some(Capture::Select {
                block,
                moved,
                clicks,
                ..
            }) => {
                if !moved && clicks == 1 {
                    if let Some(t) = self.blocks.term(&block).and_then(|b| b.term.as_ref()) {
                        t.clear_selection();
                    }
                } else if self.config.settings.terminal.copy_on_select {
                    // `terminal.copy_on_select`: the finished selection goes to the clipboard.
                    self.copy(Some(block));
                }
            }
            Some(Capture::Report {
                block,
                button: b,
                cell,
            }) => {
                let pressed = match button {
                    PointerButton::Primary => MouseButton::Left,
                    PointerButton::Secondary => MouseButton::Right,
                    PointerButton::Middle => MouseButton::Middle,
                    _ => b,
                };
                if pressed != b {
                    // Another button was released; keep the capture.
                    self.win.capture = Some(Capture::Report {
                        block,
                        button: b,
                        cell,
                    });
                    return;
                }
                if let Some(g) = geoms.iter().find(|g| g.id == block) {
                    let (cell, _) = self.cell_of(g, pos);
                    if let Some(t) = self.blocks.term(&block).and_then(|b| b.term.as_ref()) {
                        t.mouse_release(b, cell, keys::term_mods(mods));
                    }
                }
            }
            None => {}
        }
    }

    /// Ends a terminal capture of the current window without a release event: a drag of a
    /// block or tab swallows the release of its press, and a capture left open would make the
    /// selection follow the pointer after the drop. A selection that never left its press cell
    /// is removed, an application with mouse reporting gets the release.
    pub(crate) fn end_capture(&mut self) {
        match self.win.capture.take() {
            Some(Capture::Select { block, moved, .. }) => {
                if !moved && let Some(t) = self.blocks.term(&block).and_then(|b| b.term.as_ref()) {
                    t.clear_selection();
                }
            }
            Some(Capture::Report {
                block,
                button,
                cell,
            }) => {
                if let Some(t) = self.blocks.term(&block).and_then(|b| b.term.as_ref()) {
                    t.mouse_release(button, cell, tangram_term::Modifiers::NONE);
                }
            }
            None => {}
        }
    }
}

/// Whether Ctrl+C copies the selection (`terminal.ctrl_c_copies`) instead of going to the shell
/// as an interrupt: only the plain key, only with a selection, only if the setting is on.
fn ctrl_c_copies(
    key: egui::Key,
    mods: egui::Modifiers,
    enabled: bool,
    has_selection: bool,
) -> bool {
    enabled && has_selection && key == egui::Key::C && mods.ctrl && !mods.shift && !mods.alt
}

#[cfg(test)]
mod tests {
    #[test]
    fn ctrl_c_copies_only_with_selection_and_setting() {
        use egui::{Key, Modifiers};
        let ctrl = Modifiers::CTRL;
        assert!(ctrl_c_copies(Key::C, ctrl, true, true));
        assert!(
            !ctrl_c_copies(Key::C, ctrl, true, false),
            "no selection: interrupt"
        );
        assert!(
            !ctrl_c_copies(Key::C, ctrl, false, true),
            "setting off: interrupt"
        );
        assert!(!ctrl_c_copies(Key::V, ctrl, true, true));
        assert!(!ctrl_c_copies(Key::C, Modifiers::NONE, true, true));
        let shifted = Modifiers {
            shift: true,
            ..ctrl
        };
        assert!(
            !ctrl_c_copies(Key::C, shifted, true, true),
            "Ctrl+Shift+C is the keymap's"
        );
        let alt = Modifiers { alt: true, ..ctrl };
        assert!(!ctrl_c_copies(Key::C, alt, true, true));
    }

    use super::*;
    use eframe::egui::{Id, RawInput, Sense, pos2, vec2};

    fn key(key: egui::Key, pressed: bool) -> Event {
        Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// Runs the frames `keys` (one key press and release per frame) over three buttons in a row
    /// (like minimize, maximize, close) and returns which buttons were pressed.
    fn run(keys: &[egui::Key], sense: Sense, guard: bool) -> Vec<usize> {
        let ctx = egui::Context::default();
        let mut pressed = Vec::new();
        let mut frame = |events: Vec<Event>| {
            let raw = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                if guard {
                    block_egui_navigation(ui.ctx());
                }
                for i in 0..3 {
                    let r = Rect::from_min_size(pos2(40.0 * i as f32, 0.0), vec2(40.0, 30.0));
                    if ui.interact(r, Id::unique(("btn", i)), sense).clicked() {
                        pressed.push(i);
                    }
                }
            });
            out.textures_delta.clear();
        };
        frame(Vec::new());
        for k in keys {
            frame(vec![key(*k, true), key(*k, false)]);
        }
        frame(Vec::new());
        pressed
    }

    const TAB_TAB_TAB_SPACE: [egui::Key; 4] = [
        egui::Key::Tab,
        egui::Key::Tab,
        egui::Key::Tab,
        egui::Key::Space,
    ];

    #[test]
    fn tab_and_space_press_a_focusable_button_without_the_guard() {
        // The cause of the bug: egui moves its focus to the third button and Space presses it.
        assert_eq!(run(&TAB_TAB_TAB_SPACE, Sense::click(), false), vec![2]);
    }

    #[test]
    fn the_guard_keeps_tab_from_reaching_any_button() {
        assert!(run(&TAB_TAB_TAB_SPACE, Sense::click(), true).is_empty());
        let others = [egui::Key::Tab, egui::Key::Enter, egui::Key::ArrowRight];
        assert!(run(&others, Sense::click(), true).is_empty());
    }

    #[test]
    fn window_buttons_are_not_in_the_focus_chain() {
        // Caption, tab and window buttons sense clicks without being focusable.
        assert!(run(&TAB_TAB_TAB_SPACE, Sense::CLICK, false).is_empty());
        assert!(run(&TAB_TAB_TAB_SPACE, Sense::CLICK | Sense::DRAG, false).is_empty());
    }

    #[test]
    fn the_edge_between_header_and_body_belongs_to_the_header() {
        // As in `block_geom`: the body starts where the header ends.
        let header = Rect::from_min_max(pos2(10.0, 45.6), pos2(400.0, 69.6));
        let body = Rect::from_min_max(pos2(10.0, header.max.y), pos2(400.0, 300.0));
        // A press on the shared edge starts a header drag; the terminal must not select too.
        assert!(!press_in_body(header, body, pos2(100.0, 69.6)));
        assert!(!press_in_body(header, body, pos2(100.0, 50.0)));
        // Just below the edge it is the terminal's (no dead rows at the top of the body).
        assert!(press_in_body(header, body, pos2(100.0, 69.7)));
        assert!(press_in_body(header, body, pos2(100.0, 71.2)));
        assert!(!press_in_body(header, body, pos2(100.0, 301.0)));
    }

    #[test]
    fn egui_navigation_only_on_egui_pages_and_from_egui_widgets_in_views() {
        let terminal = KeyboardOwner::default();
        assert!(!egui_navigation(terminal));
        // A terminal keeps Tab even when an egui widget elsewhere still has the focus.
        assert!(!egui_navigation(KeyboardOwner {
            egui_focus: true,
            ..terminal
        }));
        // A view without an egui widget in focus (directory, processes, log, table).
        assert!(!egui_navigation(KeyboardOwner {
            view_block: true,
            ..terminal
        }));
        // The editor or its find bar.
        let editor = KeyboardOwner {
            view_block: true,
            egui_focus: true,
            ..terminal
        };
        assert!(egui_navigation(editor));
        let settings = KeyboardOwner {
            egui_page: true,
            ..terminal
        };
        assert!(egui_navigation(settings));
        // Questions, menus and rename fields read the keys themselves.
        for o in [editor, settings] {
            assert!(!egui_navigation(KeyboardOwner { overlay: true, ..o }));
        }
    }
}
