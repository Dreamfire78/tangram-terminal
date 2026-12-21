//! The question before a new terminal starts in a network folder: a split, a new
//! terminal next to a shell that reported `\\server\share\…` (OSC 7), or a restored block.
//! Windows connects to the server as soon as a process starts there, so nothing starts and
//! nothing touches the path before the answer. Same rule and wording as the question before a
//! directory block opens such a path (`view/netask.rs`); the default is the safe one.

use eframe::egui::{self, Id, Painter, Rect, Ui};
use tangram_i18n::{Text, t};
use tangram_layout::BlockId;

use crate::block::StartChoice;
use crate::view::ui;

/// State of the question in a block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetStartAsk {
    pub path: String,
    /// Keyboard position: `true` = "Dort starten", `false` = "Im Home-Ordner starten" (default).
    on_there: bool,
    /// Answered by a click, not yet applied by the app.
    answer: Option<StartChoice>,
}

impl NetStartAsk {
    pub fn new(path: String) -> Self {
        Self {
            path,
            on_there: false,
            answer: None,
        }
    }

    /// The text of the question.
    pub fn text(&self) -> Text {
        let target = match crate::ipc::server_of(&self.path) {
            Some(s) => t::netstart::target_server(s),
            None => t::netstart::target_drive(),
        };
        // The path is data.
        t::netstart::question(Text::data(self.path.clone()), target)
    }

    /// A key while the question has the keyboard; `Some` once it is answered. Enter takes the
    /// selected button (default "Im Home-Ordner starten"), Esc the safe one.
    pub fn key(&mut self, key: egui::Key) -> Option<StartChoice> {
        use crate::dialog_keys::{TwoKey, two_key};
        // The table of the questions with two buttons: "Dort starten" is the action, "Im Home-Ordner
        // starten" the one that keeps things as they are (Esc).
        match two_key(key, self.focus())? {
            TwoKey::Switch => {
                self.on_there = !self.on_there;
                None
            }
            TwoKey::Answer(there) => Some(if there {
                StartChoice::There
            } else {
                StartChoice::Home
            }),
        }
    }

    /// The button with the keyboard as [`two_key`](crate::dialog_keys::two_key) counts them: 0 = "Dort
    /// starten", 1 = "Im Home-Ordner starten".
    fn focus(&self) -> usize {
        usize::from(!self.on_there)
    }

    /// The hints under the question (as [`ui::two_button_question`] shows them), from the table
    /// [`Self::key`] reads.
    #[cfg(test)]
    fn key_hints(&self) -> Vec<crate::dialog_keys::KeyHint> {
        crate::dialog_keys::two_hints(
            &t::netstart::button_there(),
            &t::netstart::button_home(),
            self.focus(),
        )
    }

    /// The answer given with the mouse, if any (taken once).
    pub fn take_answer(&mut self) -> Option<StartChoice> {
        self.answer.take()
    }

    /// Draws the question and the two buttons into `body`; a click is kept for
    /// [`Self::take_answer`].
    pub fn paint(&mut self, ui: &Ui, p: &Painter, body: Rect, block: BlockId, active: bool) {
        // Like the question of the directory block (`view/netask.rs`): no own block zoom (the terminal's
        // font zoom is not one), the global zoom only.
        let _z = crate::view::zscale::Scope::global();
        let labels = [t::netstart::button_there(), t::netstart::button_home()];
        if let Some(i) = ui::two_button_question(
            ui,
            p,
            body,
            &self.text(),
            &labels,
            self.focus(),
            active,
            |i| Id::unique(("netstart", block, i)),
        ) {
            self.answer = Some(if i == 0 {
                StartChoice::There
            } else {
                StartChoice::Home
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Key;
    #[cfg(windows)]
    use tangram_i18n::Lang;

    #[test]
    fn default_is_the_home_folder() {
        let mut a = NetStartAsk::new(r"\\srv\share\x".into());
        assert_eq!(a.key(Key::Enter), Some(StartChoice::Home));
        assert_eq!(a.key(Key::Escape), Some(StartChoice::Home));
        assert_eq!(a.key(Key::A), None);
    }

    #[test]
    fn the_hints_name_what_enter_and_esc_do() {
        use tangram_i18n::Lang;
        let line = |a: &NetStartAsk| {
            crate::dialog_keys::line(&a.key_hints())
                .unwrap()
                .resolve_in(Lang::En)
        };
        let mut a = NetStartAsk::new(r"\\srv\share\x".into());
        // The default is the safe button; Esc is that one too.
        assert_eq!(
            line(&a),
            "Enter: Start in the home folder · Esc: Start in the home folder · Tab: next"
        );
        assert_eq!(a.key(Key::Enter), Some(StartChoice::Home));
        a.key(Key::Tab);
        assert_eq!(
            line(&a),
            "Enter: Start there · Esc: Start in the home folder · Tab: next"
        );
        assert_eq!(a.key(Key::Enter), Some(StartChoice::There));
        assert_eq!(a.key(Key::Escape), Some(StartChoice::Home));
    }

    #[test]
    fn tab_and_arrows_move_between_the_buttons() {
        let mut a = NetStartAsk::new(r"\\srv\share\x".into());
        assert_eq!(a.key(Key::Tab), None);
        assert_eq!(a.key(Key::Enter), Some(StartChoice::There));
        assert_eq!(a.key(Key::ArrowLeft), None);
        assert_eq!(a.key(Key::Enter), Some(StartChoice::Home));
        a.key(Key::ArrowRight);
        assert_eq!(a.key(Key::Escape), Some(StartChoice::Home));
    }

    // UNC paths and drive letters are Windows network paths; elsewhere they are plain names.
    #[cfg(windows)]
    #[test]
    fn text_names_the_path_and_the_server() {
        let t = NetStartAsk::new(r"\\srv\share\x".into())
            .text()
            .resolve_in(Lang::De);
        assert!(t.contains(r"\\srv\share\x"));
        assert!(t.contains("dem Server „srv“"), "{t}");
        let t = NetStartAsk::new(r"Z:\work".into())
            .text()
            .resolve_in(Lang::De);
        assert!(t.contains("Netzlaufwerks"), "{t}");
        let t = NetStartAsk::new(r"\\srv\share\x".into())
            .text()
            .resolve_in(Lang::En);
        assert!(t.contains("the server “srv”"), "{t}");
    }

    #[test]
    fn mouse_answer_is_taken_once() {
        let mut a = NetStartAsk::new("x".into());
        assert_eq!(a.take_answer(), None);
        a.answer = Some(StartChoice::There);
        assert_eq!(a.take_answer(), Some(StartChoice::There));
        assert_eq!(a.take_answer(), None);
    }
}
