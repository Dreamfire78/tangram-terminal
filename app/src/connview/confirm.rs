//! The questions of the connections block (deleting, ending sessions, discarding a form, ...).

use super::{Target, multi};
use crate::dialog_keys::{KeyHint, TwoKey};
use crate::sessmanage::Purpose;
use eframe::egui;
use tangram_config::TeamKind;
use tangram_i18n::{Text, t};
use tangram_ssh::ConnectionKey;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ConfirmKind {
    /// Delete the own entry of this name.
    Delete(String),
    /// Remove the deviations stored for this host of `~/.ssh/config`.
    RemoveOverrides(String),
    /// Remove the own overrides of a connection of a linked file.
    RemoveTeamOverrides { kind: TeamKind, id: String },
    /// Delete the own RDP entry of this name.
    DeleteRdp(String),
    /// End a durable session.
    EndSession {
        name: String,
        key: ConnectionKey,
        id: String,
    },
    /// Remove the helper from a target.
    RemoveHelper {
        name: String,
        key: ConnectionKey,
        mode: RemoveMode,
    },
    /// End all durable sessions on a target.
    EndAll { name: String, key: ConnectionKey },
    /// Update the helper of a target (another version is installed), then do `purpose`.
    UpdateHelper {
        name: String,
        key: ConnectionKey,
        purpose: Purpose,
    },
    /// Open all connections of a big tag.
    OpenAll { targets: Vec<Target> },
    /// Delete the selected connections (one write), then the remembered passwords of the RDP ones.
    DeleteMany(multi::DeleteMany),
    /// Close the open form and drop what was entered.
    DiscardForm,
    /// Delete connection entry (as read) from linked file `file`, for everyone.
    DeleteTeam {
        file: String,
        entry: Box<tangram_config::TeamEntry>,
    },
}

/// How the helper is removed after the question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemoveMode {
    /// No durable session runs: removed only if that is still so (asked again on the target).
    IfIdle,
    /// Sessions run: all of them are ended first.
    EndAll,
    /// Whether sessions run is not known (the helper does not start): sessions that run end with it.
    Force,
}

/// A question in the block (buttons: the action, "Abbrechen"; "Abbrechen" is the default).
#[derive(Debug, Clone)]
pub(crate) struct Confirm {
    pub kind: ConfirmKind,
    pub text: Text,
    pub ok_label: Text,
    /// 0 = the action, 1 = "Abbrechen".
    pub cursor: usize,
}

impl Confirm {
    pub fn delete(name: &str) -> Self {
        Self {
            kind: ConfirmKind::Delete(name.to_owned()),
            text: t::conn::confirm_delete(t::conn::btn_cancel(), Text::data(name.to_owned())),
            ok_label: t::conn::btn_delete(),
            cursor: 1,
        }
    }

    pub fn delete_rdp(name: &str, remembered: bool) -> Self {
        let name_text = Text::data(name.to_owned());
        Self {
            kind: ConfirmKind::DeleteRdp(name.to_owned()),
            text: if remembered {
                t::conn::confirm_delete_rdp_remembered(t::conn::btn_cancel(), name_text)
            } else {
                t::conn::confirm_delete_rdp(t::conn::btn_cancel(), name_text)
            },
            ok_label: t::conn::btn_delete(),
            cursor: 1,
        }
    }

    pub fn remove_overrides(name: &str) -> Self {
        Self {
            kind: ConfirmKind::RemoveOverrides(name.to_owned()),
            text: t::conn::confirm_remove_overrides(
                t::conn::btn_cancel(),
                Text::data(name.to_owned()),
            ),
            ok_label: t::conn::btn_remove_overrides(),
            cursor: 1,
        }
    }

    /// The question before deleting connection `entry` from linked file `file` (named `file_name`) for everyone.
    pub fn delete_team(file: &str, file_name: &str, entry: tangram_config::TeamEntry) -> Self {
        Self {
            text: t::teamwrite::confirm_delete(
                t::conn::btn_cancel(),
                Text::data(file_name.to_owned()),
                Text::data(entry.name().to_owned()),
            ),
            kind: ConfirmKind::DeleteTeam {
                file: file.to_owned(),
                entry: Box::new(entry),
            },
            ok_label: t::conn::btn_delete(),
            cursor: 1,
        }
    }

    /// The question before removing the own overrides of connection `id` of a linked file.
    pub fn remove_team_overrides(kind: TeamKind, id: &str) -> Self {
        Self {
            kind: ConfirmKind::RemoveTeamOverrides {
                kind,
                id: id.to_owned(),
            },
            text: t::linked::confirm_remove_overrides(
                t::conn::btn_cancel(),
                Text::data(tangram_config::linked_display_name(id).to_owned()),
            ),
            ok_label: t::conn::btn_remove_overrides(),
            cursor: 1,
        }
    }

    /// The question when a form with changes is closed by Esc ("Abbrechen" keeps the form open).
    pub fn discard_form() -> Self {
        Self {
            kind: ConfirmKind::DiscardForm,
            text: t::conn::confirm_discard(t::conn::btn_cancel()),
            ok_label: t::conn::btn_discard(),
            cursor: 1,
        }
    }

    /// The question before ending the durable session `id` (shown as `title`) on `name`.
    pub fn end_session(name: &str, key: &ConnectionKey, id: &str, title: Text) -> Self {
        Self {
            kind: ConfirmKind::EndSession {
                name: name.to_owned(),
                key: key.clone(),
                id: id.to_owned(),
            },
            text: t::conn::confirm_end_session(
                t::conn::btn_cancel(),
                Text::data(name.to_owned()),
                title,
            ),
            ok_label: t::conn::btn_end(),
            cursor: 1,
        }
    }

    /// The question before removing the helper from `name`; `sessions`: the titles of the running durable
    /// sessions (`None`: not known). The helper is only removed while no session runs: with sessions the
    /// question offers to end them all first.
    pub fn remove_helper(
        name: &str,
        key: &ConnectionKey,
        dir: &str,
        sessions: Option<&[String]>,
    ) -> Self {
        let (running, mode) = match sessions {
            Some([]) => (t::conn::running_none(), RemoveMode::IfIdle),
            Some(titles) => {
                return Self {
                    kind: ConfirmKind::RemoveHelper {
                        name: name.to_owned(),
                        key: key.clone(),
                        mode: RemoveMode::EndAll,
                    },
                    text: t::conn::confirm_remove_busy(
                        titles.len(),
                        t::conn::btn_cancel(),
                        Text::data(dir.to_owned()),
                        Text::data(name.to_owned()),
                        Text::data(titles.join(", ")),
                    ),
                    ok_label: t::conn::btn_end_all_remove(),
                    cursor: 1,
                };
            }
            None => (t::conn::running_unknown(), RemoveMode::Force),
        };
        Self {
            kind: ConfirmKind::RemoveHelper {
                name: name.to_owned(),
                key: key.clone(),
                mode,
            },
            text: t::conn::confirm_remove_helper(
                Text::data(dir.to_owned()),
                Text::data(name.to_owned()),
                running,
            ),
            ok_label: t::conn::btn_remove(),
            cursor: 1,
        }
    }

    /// The question before ending all `n` durable sessions on `name`.
    pub fn end_all(name: &str, key: &ConnectionKey, n: usize) -> Self {
        Self {
            kind: ConfirmKind::EndAll {
                name: name.to_owned(),
                key: key.clone(),
            },
            text: t::conn::confirm_end_all(n, t::conn::btn_cancel(), Text::data(name.to_owned())),
            ok_label: t::conn::btn_end_all(),
            cursor: 1,
        }
    }

    /// Another version of the helper is installed on `name`: update it (then `purpose` goes on)?
    pub fn update_helper(name: &str, key: &ConnectionKey, purpose: Purpose) -> Self {
        Self {
            kind: ConfirmKind::UpdateHelper {
                name: name.to_owned(),
                key: key.clone(),
                purpose,
            },
            text: t::conn::confirm_update_helper(
                t::conn::btn_cancel(),
                Text::data(name.to_owned()),
            ),
            ok_label: t::conn::btn_update(),
            cursor: 1,
        }
    }

    /// The question before opening `targets` (many) with `tag` at once.
    pub fn open_tag(tag: &str, targets: Vec<Target>) -> Self {
        Self {
            text: t::conn::confirm_open_tag(
                targets.len(),
                t::conn::btn_cancel(),
                Text::data(tag.to_owned()),
            ),
            kind: ConfirmKind::OpenAll { targets },
            ok_label: t::conn::btn_open_all(),
            cursor: 1,
        }
    }

    /// `Some(true)`: do it, `Some(false)`: cancel.
    pub fn key(&mut self, key: egui::Key) -> Option<bool> {
        match crate::dialog_keys::two_key(key, self.cursor)? {
            TwoKey::Answer(yes) => Some(yes),
            TwoKey::Switch => {
                self.cursor = 1 - self.cursor;
                None
            }
        }
    }

    /// The hints under the question, from the table [`Confirm::key`] reads.
    pub fn key_hints(&self) -> Vec<KeyHint> {
        crate::dialog_keys::two_hints(&self.ok_label, &t::conn::btn_cancel(), self.cursor)
    }
}

#[cfg(test)]
#[path = "confirm_tests.rs"]
mod tests;
