//! Which keys the connections view handles itself and how a key reaches its form or its list.

use super::*;

/// Keys the connections view handles itself rather than as typed text or shortcuts. `modal`: the edit form or
/// the delete question is open; then Space belongs to it (switches a choice field, answers the question, types a
/// space in a text field). In the list Space stays text (the search of "Verwalten").
pub(crate) fn conn_handles_key(key: egui::Key, mods: egui::Modifiers, modal: bool) -> bool {
    use egui::Key as K;
    // The keys bound to the block navigation (factory: Ctrl+Shift+Arrow) are never the view's, so
    // the keyboard cannot get stuck in the block.
    let block_nav = crate::keys::is_nav_key(key, None, mods);
    !mods.alt
        && !block_nav
        && (matches!(
            key,
            K::Escape
                | K::Tab
                | K::Enter
                | K::Backspace
                | K::Delete
                | K::ArrowLeft
                | K::ArrowRight
                | K::ArrowUp
                | K::ArrowDown
                | K::Home
                | K::End
                | K::PageUp
                | K::PageDown
        ) || (modal && key == K::Space)
            // The selection of several connections: Ctrl+Space switches one, Ctrl+A chooses all shown.
            || (mods.ctrl && !mods.shift && (key == K::Space || (!modal && key == K::A))))
}

/// Keys of the tab "Geheimnisse" that the view takes: the arrows switch the tabs while no field has the
/// keyboard. Tab, Enter, Space and the rest belong to egui's widgets there; Ctrl+Shift+Arrow
/// stays block navigation.
pub(crate) fn secrets_tab_key(key: egui::Key, mods: egui::Modifiers) -> bool {
    !mods.any() && matches!(key, egui::Key::ArrowLeft | egui::Key::ArrowRight)
}

/// Id of the search field of "Verwalten" in connections view `view`.
pub(super) fn search_id(view: ConnHost) -> Id {
    Id::unique(("conn-search-field", view))
}

/// Whether a text field or drop-down of connections view `view` has egui's keyboard focus.
pub(super) fn owns_focus(ctx: &egui::Context, view: ConnHost) -> bool {
    inputs::form_has_focus(ctx, Id::unique(("conn-form", view)))
        || inputs::form_has_focus(ctx, Id::unique(("conn-search", view)))
}

/// Which form of a connections view is open (for the keys of its fields).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Form {
    /// None: the search field of "Verwalten".
    None,
    /// The form of one connection.
    One,
    /// The form of several connections.
    Multi,
}

/// Keys for a connections view whose text field or drop-down has the keyboard: egui
/// edits the text and works the drop-down itself; the view only gets the keys that move
/// between fields or end the form (and, from the search field, move in the list). Returns
/// whether the key goes to the view. `form`: the edit form is open; `popup`: an egui list or
/// menu is open (Enter and Esc are for it).
pub(super) fn field_key_to_view(
    key: egui::Key,
    mods: egui::Modifiers,
    form: Form,
    popup: bool,
) -> bool {
    use egui::Key as K;
    if popup || mods.alt {
        return false;
    }
    if mods.ctrl {
        // The selection of several connections: Ctrl+Space switches (in the form of several connections: "für
        // alle überschreiben" of the field), Ctrl+Arrow moves only the keyboard position.
        return !mods.shift
            && match form {
                Form::None => matches!(
                    key,
                    K::Space | K::ArrowUp | K::ArrowDown | K::PageUp | K::PageDown
                ),
                Form::Multi => key == K::Space,
                Form::One => false,
            };
    }
    let form = form != Form::None;
    match key {
        K::Tab | K::Enter | K::Escape => true,
        K::ArrowUp | K::ArrowDown | K::PageUp | K::PageDown => !form,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Space reaches the form and the question, in the list it stays text; function
    /// keys and Ctrl/Alt combos go to the shortcuts.
    #[test]
    fn space_reaches_the_form_and_function_keys_the_shortcuts() {
        let none = egui::Modifiers::NONE;
        assert!(conn_handles_key(egui::Key::Space, none, true));
        assert!(!conn_handles_key(egui::Key::Space, none, false));
        assert!(conn_handles_key(egui::Key::Enter, none, false));
        assert!(!conn_handles_key(
            egui::Key::Enter,
            egui::Modifiers::ALT,
            false
        ));
        assert!(!conn_handles_key(egui::Key::A, none, true));
        assert!(!conn_handles_key(egui::Key::F7, none, true));
        // The tab "Geheimnisse" takes only the arrows without modifiers.
        assert!(secrets_tab_key(egui::Key::ArrowLeft, none));
        assert!(!secrets_tab_key(egui::Key::Enter, none));
        assert!(!secrets_tab_key(egui::Key::Tab, none));
        assert!(!secrets_tab_key(
            egui::Key::ArrowLeft,
            egui::Modifiers::CTRL | egui::Modifiers::SHIFT
        ));
        // Ctrl+Shift+Arrow stays block navigation; plain arrows switch the tabs.
        let cs = egui::Modifiers::CTRL | egui::Modifiers::SHIFT;
        for k in [
            egui::Key::ArrowLeft,
            egui::Key::ArrowRight,
            egui::Key::ArrowUp,
            egui::Key::ArrowDown,
        ] {
            assert!(!conn_handles_key(k, cs, false));
            assert!(!conn_handles_key(k, cs, true));
            assert!(crate::keys::view_passes_to_shortcuts(k, cs));
            assert!(conn_handles_key(k, none, false));
        }
        assert!(crate::keys::view_passes_to_shortcuts(egui::Key::F7, none));
        // Space on a choice field switches it (it was unreachable before).
        let mut f = crate::connview::EditForm::new_entry();
        let values = |f: &crate::connview::EditForm| -> Vec<String> {
            f.fields.iter().map(|x| x.value.clone()).collect()
        };
        let before = values(&f);
        let choice = (0..f.fields.len()).find(|&i| {
            f.cursor = i;
            f.key(egui::Key::Space, none);
            values(&f) != before
        });
        assert!(choice.is_some(), "a choice field changes with Space");
    }
}
