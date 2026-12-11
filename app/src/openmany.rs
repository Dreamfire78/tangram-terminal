//! "Alle Treffer öffnen" of the connection picker (Alt+G): with a `#tag` filter typed, the first entry opens every
//! found connection at once.
//!
//! The way is the one of "Alle öffnen" in the connections block: above [`OPEN_ALL_ASK_ABOVE`] connections a
//! question with their number comes first, then the question in which tab they open (or "Neuer Tab"), then one
//! block per connection, arranged automatically (`TangramApp::open_group_in`).

use tangram_i18n::t;

use crate::app::{NoticeSource, TangramApp};
use crate::connview::{OPEN_ALL_ASK_ABOVE, Target};
use crate::opentabs::{Follow, OpenChoice};
use crate::picker::Choice;
use crate::tabchoice::{OpenWhat, TabChoice};

/// The target a block opens for a choice of the picker (`None`: nothing that opens by itself).
fn target_of(choice: &Choice) -> Option<Target> {
    Some(match choice {
        Choice::Ssh { name, .. } => Target::Ssh {
            name: name.clone(),
            key: None,
        },
        Choice::Wsl(d) => Target::Wsl(d.clone()),
        Choice::Local(id) => Target::Local(id.clone()),
        Choice::Rdp(name) => Target::Rdp(name.clone()),
        Choice::LocalAdmin(_) | Choice::RdpNew(_) | Choice::Many(_) => return None,
    })
}

impl TangramApp {
    /// The entry "Alle n Treffer öffnen" was chosen: a question first when there are many, then the tab.
    pub(crate) fn picker_open_many(&mut self, choices: &[Choice]) {
        let targets: Vec<Target> = choices.iter().filter_map(target_of).collect();
        if targets.is_empty() {
            return;
        }
        if targets.len() > OPEN_ALL_ASK_ABOVE {
            self.win.disconnect = Some(crate::window::DisconnectConfirm {
                text: t::conn::confirm_open_matches(targets.len(), t::window::cancel()),
                keys: Vec::new(),
                open_many: Some(targets),
                seen: false,
            });
        } else {
            self.ask_many_tab(targets);
        }
    }

    /// Asks in which tab of this window the blocks of `targets` go (or "Neuer Tab").
    pub(crate) fn ask_many_tab(&mut self, targets: Vec<Target>) {
        let win = self.win.id;
        // The slim window of a detached block has no tabs: the window worked in last takes them.
        let win = if self.window_is_detached(win) {
            self.recent_windows().first().copied().unwrap_or(win)
        } else {
            win
        };
        let tabs = crate::tabchoice::group_dests(&self.session, win);
        if tabs.is_empty() || self.win.open_choice.is_some() {
            self.notify(NoticeSource::Connection, true, t::conn::info_tab_gone());
            return;
        }
        self.win.open_choice = Some(OpenChoice {
            choice: TabChoice::new_group(OpenWhat::All { targets }, tabs),
            follow: Follow::default(),
            seen: false,
        });
        (self.waker)();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_become_targets_and_admin_shells_are_left_out() {
        assert_eq!(
            target_of(&Choice::Ssh {
                name: "web".into(),
                typed: false
            }),
            Some(Target::Ssh {
                name: "web".into(),
                key: None
            })
        );
        assert_eq!(
            target_of(&Choice::Rdp("pc".into())),
            Some(Target::Rdp("pc".into()))
        );
        assert_eq!(target_of(&Choice::LocalAdmin("cmd".into())), None);
        assert_eq!(target_of(&Choice::Many(Vec::new())), None);
    }
}
