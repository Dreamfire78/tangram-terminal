//! The button row of "Verwalten": the same buttons in the same order whatever is chosen (one connection of any
//! kind, a tag, a file, several connections, nothing). A button that does not apply to the choice stays and is
//! disabled; only what belongs to the choice alone (fold, the files, forget the password, take back the
//! choice) comes after the fixed ones.
//!
//! The order is also the order of importance: where the row is too narrow, the buttons from the end move into
//! the "⋯" menu (see `connui`), the first one ("Verbinden", the main button) never does.

use tangram_config::{ConnectionKind, ConnectionSource};
use tangram_i18n::{Text, t};

use crate::sesslast::name_key;

use super::multi::{DeleteMany, editable};
use super::{Btn, BtnAct, ConnView, ListCtx, MRow, team_file};

impl ConnView {
    /// The buttons below the list "Verwalten".
    pub(super) fn manage_buttons(&self, cx: &ListCtx) -> Vec<Btn> {
        let btn = |label: Text, act, enabled| Btn {
            label,
            act,
            enabled,
            danger: false,
            primary: false,
            tip: None,
        };
        let multi = self.is_multi();
        let items = if multi {
            self.picked_items(cx)
        } else {
            Vec::new()
        };
        let n = items.len();
        let row = if multi {
            None
        } else {
            self.manage_rows(cx).get(self.manage_sel).cloned()
        };
        let tag = match &row {
            Some(MRow::Tag { folded, count, .. }) => Some((*folded, *count)),
            _ => None,
        };
        let file = match &row {
            Some(MRow::File { folded, .. }) => Some(*folded),
            _ => None,
        };
        let item = if multi || tag.is_some() || file.is_some() {
            None
        } else {
            self.selected_manage(cx)
        };
        let ssh = item.is_some_and(|i| i.entry.kind == ConnectionKind::Ssh);
        let rdp = item.is_some_and(|i| i.entry.kind == ConnectionKind::Rdp);
        let source = item.map(|i| i.entry.source);
        let own = (ssh || rdp) && source == Some(ConnectionSource::Own);

        // 1. The main button: connect, or open all of the tag.
        let main = match tag {
            Some((_, count)) => btn(t::conn::btn_open_all(), BtnAct::OpenAll, count > 0),
            None => btn(
                t::conn::btn_connect(),
                BtnAct::Connect,
                item.is_some_and(|i| i.target().is_some()),
            ),
        };
        let main = Btn {
            primary: true,
            ..main
        };

        // 2. Edit.
        let edit = if multi {
            Btn {
                tip: items
                    .iter()
                    .all(|it| !editable(it))
                    .then(t::connmulti::tip_nothing_editable),
                ..btn(
                    t::connmulti::btn_edit(n),
                    BtnAct::EditMany,
                    items.iter().any(|it| editable(it)),
                )
            }
        } else if source.is_some_and(ConnectionSource::is_foreign) {
            btn(t::putty::adopt(), BtnAct::Adopt, true)
        } else {
            btn(
                t::conn::btn_edit(),
                BtnAct::Edit,
                ssh || rdp || item.is_some_and(|i| i.entry.kind == ConnectionKind::Wsl),
            )
        };

        // 3. Delete (for a connection of a file: its own overrides).
        let team_writable = item.and_then(|i| team_file::writable_team_entry(i, cx.connections));
        let mut delete = Btn {
            danger: true,
            ..btn(t::conn::btn_delete(), BtnAct::Delete, own)
        };
        if multi {
            let deletable = DeleteMany::plan_in(&items, cx.connections).0.any();
            delete = Btn {
                danger: true,
                tip: (!deletable).then(t::connmulti::tip_nothing_deletable),
                ..btn(t::connmulti::btn_delete(n), BtnAct::DeleteMany, deletable)
            };
        } else if team_writable.is_some() {
            delete.enabled = true;
        } else if (ssh && source == Some(ConnectionSource::SshConfigWithOverrides))
            || source == Some(ConnectionSource::Linked)
        {
            // Of a connection of a linked file only the own overrides can be deleted.
            let linked = source == Some(ConnectionSource::Linked);
            let overridden = !linked || item.is_some_and(|i| i.overridden);
            // The file is write-protected although changes are allowed: say why nothing can be deleted.
            let protected = item
                .and_then(|i| i.entry.file.as_ref())
                .is_some_and(|f| team_file::file_write_protected(cx.connections, &f.id));
            delete = Btn {
                label: t::conn::btn_remove_overrides(),
                act: BtnAct::RemoveOverrides,
                enabled: overridden,
                danger: true,
                primary: false,
                tip: (!overridden).then(if protected {
                    t::linked::tip_no_overrides_protected
                } else {
                    t::linked::tip_no_overrides
                }),
            };
        }

        // 6. Copy into a connection file.
        let copy = if multi {
            let copyable = items.iter().any(|it| {
                it.entry.source == ConnectionSource::Own
                    && matches!(it.entry.kind, ConnectionKind::Ssh | ConnectionKind::Rdp)
            });
            Btn {
                tip: (!copyable).then(t::teamwrite::err_nothing_to_copy),
                ..btn(t::teamwrite::btn_copy(), BtnAct::CopyToFile, copyable)
            }
        } else {
            btn(t::teamwrite::btn_copy(), BtnAct::CopyToFile, own)
        };

        let mut v = vec![
            main,
            edit,
            delete,
            btn(t::conn::btn_new_ssh(), BtnAct::New, true),
            btn(t::conn::btn_new_rdp(), BtnAct::NewRdp, true),
            copy,
            btn(t::import::btn_import(), BtnAct::Import, true),
            btn(t::linked::btn_link(), BtnAct::LinkFile, true),
        ];
        // After the fixed ones: what belongs to the choice alone.
        let fold = |folded: bool| {
            if folded {
                t::conn::menu_unfold()
            } else {
                t::conn::menu_fold()
            }
        };
        if let Some((folded, _)) = tag {
            v.push(btn(fold(folded), BtnAct::ToggleTag, true));
        }
        if let Some(folded) = file {
            v.push(btn(fold(folded), BtnAct::ToggleFile, true));
            v.push(btn(
                t::linked::btn_manage_files(),
                BtnAct::ManageFiles,
                true,
            ));
        }
        if team_writable.is_some() && item.is_some_and(|i| i.overridden) {
            v.push(Btn {
                danger: true,
                ..btn(
                    t::conn::btn_remove_overrides(),
                    BtnAct::RemoveOverrides,
                    true,
                )
            });
        }
        // To the durable sessions last seen on a connection that is not up.
        if ssh && item.is_some_and(|i| cx.last.contains_key(&name_key(&i.entry.id))) {
            v.push(btn(t::sesswatch::connect_show(), BtnAct::ConnectShow, true));
        }
        if (ssh || rdp) && item.is_some_and(|i| i.remembered) {
            v.push(btn(t::conn::btn_forget(), BtnAct::ForgetPassword, true));
        }
        if multi {
            v.push(btn(t::connmulti::btn_clear(), BtnAct::ClearSelection, true));
        }
        v
    }
}
