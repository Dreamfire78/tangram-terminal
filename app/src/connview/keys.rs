//! The keyboard state machine of the connections block.

use super::{Btn, BtnAct, Confirm, ConnCmd, ConnView, Focus, ListCtx, Section};
use crate::tabchoice::ChoiceKey;
use eframe::egui;
use std::ops::ControlFlow;

impl ConnView {
    /// Moves the keyboard to the next (previous) enabled button; after the last one back to
    /// the list.
    fn step_focus(&mut self, forward: bool, cx: &ListCtx) {
        let buttons = self.buttons(cx);
        let inline = self.inline_buttons.min(buttons.len());
        let mut enabled: Vec<usize> = (0..inline).filter(|&i| buttons[i].enabled).collect();
        // The "⋯" button stands for the buttons that did not fit; it comes after the last one shown.
        if buttons[inline..].iter().any(|b| b.enabled) {
            enabled.push(inline);
        }
        let current = match self.focus {
            Focus::Buttons(c) => Some(c.min(inline)),
            Focus::List => None,
        };
        self.focus = match (current, forward) {
            (None, true) => enabled.first().map_or(Focus::List, |&i| Focus::Buttons(i)),
            (None, false) => enabled.last().map_or(Focus::List, |&i| Focus::Buttons(i)),
            (Some(c), true) => enabled
                .iter()
                .find(|&&i| i > c)
                .map_or(Focus::List, |&i| Focus::Buttons(i)),
            (Some(c), false) => enabled
                .iter()
                .rev()
                .find(|&&i| i < c)
                .map_or(Focus::List, |&i| Focus::Buttons(i)),
        };
    }

    /// A key press in the block.
    pub fn key(&mut self, key: egui::Key, mods: egui::Modifiers, cx: &ListCtx) -> Option<ConnCmd> {
        if let ControlFlow::Break(cmd) = self.key_in_layer(key, mods, cx) {
            return cmd;
        }
        self.clamp(cx);
        self.reveal = true;
        let n = self.len(cx);
        let buttons = self.buttons(cx);
        match key {
            egui::Key::Tab => self.step_focus(!mods.shift, cx),
            egui::Key::ArrowLeft | egui::Key::ArrowRight => {
                let forward = key == egui::Key::ArrowRight;
                match self.focus {
                    Focus::Buttons(_) => self.step_focus(forward, cx),
                    Focus::List => {
                        let to = self.section.neighbour(forward, !self.no_secrets_tab);
                        return self.set_section(to);
                    }
                }
            }
            egui::Key::ArrowUp
            | egui::Key::ArrowDown
            | egui::Key::Home
            | egui::Key::End
            | egui::Key::PageUp
            | egui::Key::PageDown => self.move_selection(key, mods, n, cx),
            egui::Key::Space if mods.ctrl && self.section == Section::Manage => {
                self.focus = Focus::List;
                self.toggle_cursor(cx);
            }
            // With text in the search, the field has the keyboard: Ctrl+A and Delete are for its text.
            egui::Key::A | egui::Key::Delete if self.search_has_keys() => {}
            egui::Key::A if mods.ctrl && self.section == Section::Manage => {
                self.focus = Focus::List;
                self.select_all(cx);
            }
            egui::Key::Enter if self.multi_shown() && self.focus == Focus::List => {}
            egui::Key::Delete if self.multi_shown() => {
                let enabled = buttons
                    .iter()
                    .any(|b| b.act == BtnAct::DeleteMany && b.enabled);
                if enabled {
                    return self.activate(BtnAct::DeleteMany, cx);
                }
            }
            egui::Key::Escape if self.section == Section::Manage && !self.picked.is_empty() => {
                self.clear_picked()
            }
            egui::Key::Enter => return self.enter_key(&buttons, cx),
            egui::Key::Delete => return self.delete_key(&buttons, cx),
            egui::Key::Backspace if self.section == Section::Manage => {
                if mods.ctrl {
                    self.search.clear();
                } else {
                    self.search.pop();
                }
                self.manage_sel = 0;
            }
            egui::Key::Escape => {
                if self.focus != Focus::List {
                    self.focus = Focus::List;
                } else if !self.search.is_empty() {
                    self.search.clear();
                    self.manage_sel = 0;
                } else {
                    self.info = None;
                }
            }
            _ => {}
        }
        None
    }

    /// The layers over the lists (the form, the choice of a tab, a question, the list of sessions, the import, the
    /// secrets tab) take the keys first: `Break` carries what the key did, `Continue` means no layer wanted it.
    fn key_in_layer(
        &mut self,
        key: egui::Key,
        mods: egui::Modifiers,
        cx: &ListCtx,
    ) -> ControlFlow<Option<ConnCmd>> {
        if self.form.is_some() {
            // The question "discard the changes?" over the form takes the keys.
            if let Some(c) = &mut self.confirm {
                return ControlFlow::Break(c.key(key).and_then(|yes| self.confirm_answer(yes)));
            }
            if let Some(f) = self.form.as_mut() {
                f.sync_multi();
                f.sync_file(cx.connections);
                f.ensure_baseline();
                // Esc is also how a list or the tag suggestions are closed: with changes it asks first.
                if key == egui::Key::Escape && f.changed() {
                    self.confirm = Some(Confirm::discard_form());
                    return ControlFlow::Break(None);
                }
            }
            let outcome = self.form.as_mut().and_then(|f| f.key(key, mods));
            let cmd = outcome.and_then(|o| self.form_outcome(o, cx));
            self.sync_applies(cx);
            return ControlFlow::Break(cmd);
        }
        if let Some(c) = &mut self.tab_choice {
            return ControlFlow::Break(match c.key(key, mods) {
                ChoiceKey::None => None,
                ChoiceKey::Cancel => {
                    self.tab_choice = None;
                    None
                }
                ChoiceKey::Chosen(dest) => self.tab_chosen(dest),
            });
        }
        if let Some(c) = &mut self.confirm {
            return ControlFlow::Break(match c.key(key) {
                Some(yes) => self.confirm_answer(yes),
                None => None,
            });
        }
        if let Some(p) = &mut self.sessions {
            return ControlFlow::Break(p.key(key).and_then(|a| self.panel_act(a)));
        }
        if self.import.is_some() {
            if let Some(act) = self.import_choice().and_then(|c| c.key(key)) {
                self.choice_act(act, cx.connections);
                return ControlFlow::Break(None);
            }
            // While the dialog is open or the file is read, the keys wait.
            let act = self.import_panel().and_then(|p| p.key(key, mods));
            return ControlFlow::Break(act.and_then(|a| self.import_act(a)));
        }
        if self.section == Section::Secrets {
            // The content belongs to egui's widgets; only the tab switch is ours.
            return ControlFlow::Break(match key {
                egui::Key::ArrowLeft => self.set_section(Section::Open),
                _ => None,
            });
        }
        ControlFlow::Continue(())
    }

    /// Arrows, Home, End and Page Up/Down: move the selection of the list (`n` rows).
    fn move_selection(&mut self, key: egui::Key, mods: egui::Modifiers, n: usize, cx: &ListCtx) {
        self.focus = Focus::List;
        let cur = self.selected();
        let next = match key {
            egui::Key::ArrowUp => cur.saturating_sub(1),
            egui::Key::ArrowDown => cur + 1,
            egui::Key::Home => 0,
            egui::Key::End => n.saturating_sub(1),
            egui::Key::PageUp => cur.saturating_sub(10),
            _ => cur + 10,
        };
        let next = next.min(n.saturating_sub(1));
        if self.section == Section::Manage {
            // Shift extends the selection, Ctrl moves only the keyboard position.
            self.move_manage(next, mods.shift, mods.ctrl, cx);
        } else {
            self.set_selected(next, cx);
        }
        self.info = None;
    }

    /// Enter: runs the button with the keyboard focus, or the main action of the selected row.
    fn enter_key(&mut self, buttons: &[Btn], cx: &ListCtx) -> Option<ConnCmd> {
        let act = match self.focus {
            // The "⋯" button: its menu opens.
            Focus::Buttons(i)
                if self.inline_buttons < buttons.len() && i >= self.inline_buttons =>
            {
                self.more_open = true;
                return None;
            }
            Focus::Buttons(i) => buttons.get(i).filter(|b| b.enabled).map(|b| b.act),
            Focus::List => match self.section {
                Section::Open if self.selected_session(cx).is_some() => Some(BtnAct::SessionOpen),
                Section::Open if cx.open.is_empty() => Some(BtnAct::GoManage),
                Section::Open => Some(BtnAct::OpenBlock),
                Section::Manage if self.selected_tag(cx).is_some() => Some(BtnAct::ToggleTag),
                Section::Manage if self.selected_file(cx).is_some() => Some(BtnAct::ToggleFile),
                Section::Manage => Some(BtnAct::Connect),
                Section::Secrets => None,
            },
        };
        act.and_then(|a| self.activate(a, cx))
    }

    /// Delete: the first of the removing buttons that is enabled.
    fn delete_key(&mut self, buttons: &[Btn], cx: &ListCtx) -> Option<ConnCmd> {
        let act = buttons
            .iter()
            .find(|b| {
                matches!(
                    b.act,
                    BtnAct::Delete
                        | BtnAct::RemoveOverrides
                        | BtnAct::Disconnect
                        | BtnAct::SessionEnd
                )
            })
            .filter(|b| b.enabled)
            .map(|b| b.act);
        act.and_then(|a| self.activate(a, cx))
    }
}
