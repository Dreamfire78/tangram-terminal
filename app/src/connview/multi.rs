//! Several connections at once in "Verwalten": the selection (Ctrl/Shift like the Explorer), the form that
//! changes the chosen fields of all of them, and the question before deleting them.
//!
//! The selection is kept per connection ([`SelKey`]), not per row: a connection under two tags counts once and
//! is marked at both places. What the search hides drops out of it, so nothing hidden is ever changed or deleted.
//!
//! Every field of the form starts "unverändert"; only the fields switched to "für alle überschreiben" are
//! written. The values are checked per connection with the checks of the form of one connection, and the result
//! is one write of `connections.toml` (all or nothing).

use std::collections::BTreeSet;

use tangram_config::{BatchOp, ConnectionKind, ConnectionSource, OwnRdp, OwnSsh};
use tangram_i18n::{Text, t};

use super::{
    Btn, BtnAct, Confirm, ConfirmKind, ConnCmd, ConnView, EditForm, FieldChoice, FieldId,
    FormField, FormGroup, ListCtx, MRow, ManageItem, open_in_tab_of,
};

// ----- the selection ----------------------------------------------------------------------------

/// A connection of the list, independent of the row it is shown in (kind and id, ignoring case).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct SelKey {
    kind: u8,
    id: String,
}

/// The key of a connection of the list.
pub(crate) fn sel_key(e: &tangram_config::ConnectionEntry) -> SelKey {
    SelKey {
        kind: match e.kind {
            ConnectionKind::Local => 0,
            ConnectionKind::Wsl => 1,
            ConnectionKind::Ssh => 2,
            ConnectionKind::Rdp => 3,
        },
        id: e.id.to_ascii_lowercase(),
    }
}

/// Names are listed up to this many; the rest is counted ("und 3 weitere").
const NAMES_SHOWN: usize = 10;

/// The names of `names` for a message: at most [`NAMES_SHOWN`], then how many more.
pub(crate) fn names_text(names: &[String]) -> Text {
    let list = names
        .iter()
        .take(NAMES_SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    match names.len().saturating_sub(NAMES_SHOWN) {
        0 => Text::data(list),
        more => t::connmulti::and_more(more, Text::data(list)),
    }
}

/// Like [`names_text`], each name in quotation marks (names of connection files).
pub(crate) fn names_quoted(names: &[String]) -> Text {
    let list = names
        .iter()
        .take(NAMES_SHOWN)
        .map(|n| t::teamwrite::quoted_name(Text::data(n.clone())))
        .reduce(|a, b| t::conn::concat(a, t::conn::concat(Text::data(", "), b)))
        .unwrap_or_else(|| Text::data(String::new()));
    match names.len().saturating_sub(NAMES_SHOWN) {
        0 => list,
        more => t::connmulti::and_more(more, list),
    }
}

impl ConnView {
    /// Several connections are chosen (check boxes, buttons with a count).
    pub fn is_multi(&self) -> bool {
        self.picked.len() >= 2
    }

    /// Several connections are chosen and "Verwalten" is shown: only then do the keys act on the selection
    /// (it stays while another section is shown).
    pub fn multi_shown(&self) -> bool {
        self.section == super::Section::Manage && self.is_multi()
    }

    /// The connection of row `row` of "Verwalten" (`None`: a tag row or no row).
    fn row_sel(rows: &[MRow], row: usize, cx: &ListCtx) -> Option<SelKey> {
        match rows.get(row)? {
            MRow::Entry { idx, .. } => cx.manage.get(*idx).map(|i| sel_key(&i.entry)),
            MRow::Tag { .. } | MRow::File { .. } => None,
        }
    }

    /// Whether row `row` is chosen: one of the chosen connections, or (nothing chosen) the row with the keyboard
    /// position.
    pub fn row_picked(&self, rows: &[MRow], row: usize, cx: &ListCtx) -> bool {
        if self.picked.is_empty() {
            return row == self.manage_sel;
        }
        Self::row_sel(rows, row, cx).is_some_and(|k| self.picked.contains(&k))
    }

    /// The chosen connections in list order (only those the search shows).
    pub fn picked_items<'a>(&self, cx: &ListCtx<'a>) -> Vec<&'a ManageItem> {
        cx.visible
            .iter()
            .filter_map(|&i| cx.manage.get(i))
            .filter(|it| self.picked.contains(&sel_key(&it.entry)))
            .collect()
    }

    /// How many of the connections with `tag` (in the block of linked file `file`, that the search shows) are
    /// chosen.
    pub fn tag_picked(&self, tag: &str, file: Option<&str>, cx: &ListCtx) -> usize {
        if self.picked.is_empty() {
            return 0;
        }
        self.tag_members(tag, file, cx)
            .iter()
            .filter(|k| self.picked.contains(k))
            .count()
    }

    /// How many of the connections of the block of linked file `file` (that the search shows) are chosen.
    pub fn file_picked(&self, file: &str, cx: &ListCtx) -> usize {
        if self.picked.is_empty() {
            return 0;
        }
        self.file_members(file, cx)
            .iter()
            .filter(|k| self.picked.contains(k))
            .count()
    }

    fn tag_members(&self, tag: &str, file: Option<&str>, cx: &ListCtx) -> Vec<SelKey> {
        let heads = self.heads(cx);
        cx.visible
            .iter()
            .filter_map(|&i| cx.manage.get(i))
            .filter(|it| {
                it.entry.tags.iter().any(|t| t.eq_ignore_ascii_case(tag))
                    && super::tags::file_of(it, &heads).map(|h| h.id.as_str()) == file
            })
            .map(|it| sel_key(&it.entry))
            .collect()
    }

    fn file_members(&self, file: &str, cx: &ListCtx) -> Vec<SelKey> {
        let heads = self.heads(cx);
        cx.visible
            .iter()
            .filter_map(|&i| cx.manage.get(i))
            .filter(|it| super::tags::file_of(it, &heads).is_some_and(|h| h.id == file))
            .map(|it| sel_key(&it.entry))
            .collect()
    }

    /// Before Ctrl adds to the selection: the connection with the keyboard position is the one chosen so far.
    fn seed_picked(&mut self, rows: &[MRow], cx: &ListCtx) {
        if self.picked.is_empty()
            && let Some(k) = Self::row_sel(rows, self.manage_sel, cx)
        {
            self.picked.insert(k);
        }
    }

    /// A selection of one connection is the plain selection: the keyboard position goes to its row.
    fn collapse_single(&mut self, cx: &ListCtx) {
        if self.picked.len() != 1 {
            return;
        }
        let rows = self.manage_rows(cx);
        let Some(key) = self.picked.iter().next().cloned() else {
            return;
        };
        if let Some(row) =
            (0..rows.len()).find(|&r| Self::row_sel(&rows, r, cx).as_ref() == Some(&key))
        {
            self.manage_sel = row;
            self.picked.clear();
        }
    }

    /// Adds all connections of `tag` (or, if all are chosen already, takes them out).
    fn toggle_tag_members(&mut self, tag: &str, file: Option<&str>, cx: &ListCtx) {
        let members = self.tag_members(tag, file, cx);
        self.toggle_members(members);
    }

    /// Adds all `members` (or, if all are chosen already, takes them out).
    fn toggle_members(&mut self, members: Vec<SelKey>) {
        if members.iter().all(|k| self.picked.contains(k)) {
            for k in &members {
                self.picked.remove(k);
            }
        } else {
            self.picked.extend(members);
        }
    }

    /// A click on row `row` of "Verwalten": alone it chooses the row (as before), Ctrl adds or takes out the
    /// connection (on a tag row: all of the tag), Shift chooses the range from the connection chosen last
    /// (tag rows do not count), Ctrl+Shift adds the range.
    pub fn click_manage(&mut self, row: usize, ctrl: bool, shift: bool, cx: &ListCtx) {
        let rows = self.manage_rows(cx);
        if row >= rows.len() {
            return;
        }
        let key = Self::row_sel(&rows, row, cx);
        if shift {
            let anchor = self.pick_anchor.as_ref().and_then(|a| {
                (0..rows.len()).find(|&r| Self::row_sel(&rows, r, cx).as_ref() == Some(a))
            });
            let from = anchor.unwrap_or(self.manage_sel);
            if ctrl {
                self.seed_picked(&rows, cx);
            } else {
                self.picked.clear();
            }
            if anchor.is_none() {
                self.pick_anchor = Self::row_sel(&rows, from, cx);
            }
            for r in from.min(row)..=from.max(row) {
                if let Some(k) = Self::row_sel(&rows, r, cx) {
                    self.picked.insert(k);
                }
            }
            self.manage_sel = row;
            self.collapse_single(cx);
            return;
        }
        if ctrl {
            self.seed_picked(&rows, cx);
            match (&rows[row], key) {
                (MRow::Tag { name, file, .. }, _) => {
                    let (name, file) = (name.clone(), file.clone());
                    self.toggle_tag_members(&name, file.as_deref(), cx);
                }
                (MRow::File { id, .. }, _) => {
                    let members = self.file_members(id, cx);
                    self.toggle_members(members);
                }
                (MRow::Entry { .. }, Some(k)) => {
                    if !self.picked.remove(&k) {
                        self.picked.insert(k.clone());
                    }
                    self.pick_anchor = Some(k);
                }
                (MRow::Entry { .. }, None) => {}
            }
            self.manage_sel = row;
            self.collapse_single(cx);
            return;
        }
        self.picked.clear();
        self.manage_sel = row;
        self.pick_anchor = key;
    }

    /// A click on the check box of row `row`: only this connection goes in or out.
    pub fn click_check(&mut self, row: usize, cx: &ListCtx) {
        let rows = self.manage_rows(cx);
        let Some(k) = Self::row_sel(&rows, row, cx) else {
            return;
        };
        self.seed_picked(&rows, cx);
        if !self.picked.remove(&k) {
            self.picked.insert(k.clone());
        }
        self.pick_anchor = Some(k);
        self.manage_sel = row;
        self.collapse_single(cx);
    }

    /// A right click on row `row`: a row that is not chosen becomes the only chosen one; on a chosen row the
    /// selection stays (its menu acts on all of them).
    pub fn right_click_manage(&mut self, row: usize, cx: &ListCtx) {
        let rows = self.manage_rows(cx);
        let chosen = Self::row_sel(&rows, row, cx).is_some_and(|k| self.picked.contains(&k));
        if !chosen {
            self.picked.clear();
            self.pick_anchor = Self::row_sel(&rows, row, cx);
        }
        self.manage_sel = row;
    }

    /// The keyboard goes to row `to`: alone it chooses the row, Shift extends the selection from the
    /// connection chosen last, Ctrl moves only the keyboard position (the selection stays).
    pub fn move_manage(&mut self, to: usize, shift: bool, ctrl: bool, cx: &ListCtx) {
        if shift {
            self.click_manage(to, false, true, cx);
        } else if ctrl {
            let rows = self.manage_rows(cx);
            self.seed_picked(&rows, cx);
            self.manage_sel = to;
        } else {
            let rows = self.manage_rows(cx);
            self.picked.clear();
            self.manage_sel = to;
            self.pick_anchor = Self::row_sel(&rows, to, cx);
        }
    }

    /// Ctrl+Space: the connection with the keyboard position goes in or out of the selection (on a tag row:
    /// all of the tag). Without a selection of several the row is chosen anyway: nothing changes.
    pub fn toggle_cursor(&mut self, cx: &ListCtx) {
        if self.picked.is_empty() {
            return;
        }
        let row = self.manage_sel;
        self.click_manage(row, true, false, cx);
    }

    /// Ctrl+A: all connections the search shows.
    pub fn select_all(&mut self, cx: &ListCtx) {
        self.picked = cx
            .visible
            .iter()
            .filter_map(|&i| cx.manage.get(i))
            .map(|it| sel_key(&it.entry))
            .collect();
        self.collapse_single(cx);
    }

    /// "Auswahl aufheben": only the row with the keyboard position stays chosen.
    pub fn clear_picked(&mut self) {
        self.picked.clear();
    }

    /// What the search no longer shows (or what is gone) drops out of the selection.
    pub(super) fn keep_picked(&mut self, cx: &ListCtx) {
        if self.picked.is_empty() && self.pick_anchor.is_none() {
            return;
        }
        let shown: BTreeSet<SelKey> = cx
            .visible
            .iter()
            .filter_map(|&i| cx.manage.get(i))
            .map(|it| sel_key(&it.entry))
            .collect();
        self.picked.retain(|k| shown.contains(k));
        if self
            .pick_anchor
            .as_ref()
            .is_some_and(|a| !shown.contains(a))
        {
            self.pick_anchor = None;
        }
    }

    /// The buttons of "Verwalten" while several connections are chosen: those that are about the selection
    /// name how many; those that only work on one connection are left out.
    pub(super) fn multi_buttons(&self, cx: &ListCtx) -> Vec<Btn> {
        let items = self.picked_items(cx);
        let n = items.len();
        let btn = |label: Text, act, enabled: bool, tip: Option<Text>| Btn {
            label,
            act,
            enabled,
            danger: false,
            tip: (!enabled).then_some(tip).flatten(),
        };
        let editable = items.iter().any(|it| editable(it));
        let deletable = DeleteMany::plan_in(&items, cx.connections).0.any();
        let copyable = items.iter().any(|it| {
            it.entry.source == ConnectionSource::Own
                && matches!(it.entry.kind, ConnectionKind::Ssh | ConnectionKind::Rdp)
        });
        vec![
            btn(t::conn::btn_new_ssh(), BtnAct::New, true, None),
            btn(t::conn::btn_new_rdp(), BtnAct::NewRdp, true, None),
            btn(
                t::connmulti::btn_edit(n),
                BtnAct::EditMany,
                editable,
                Some(t::connmulti::tip_nothing_editable()),
            ),
            Btn {
                danger: true,
                ..btn(
                    t::connmulti::btn_delete(n),
                    BtnAct::DeleteMany,
                    deletable,
                    Some(t::connmulti::tip_nothing_deletable()),
                )
            },
            btn(
                t::teamwrite::btn_copy(),
                BtnAct::CopyToFile,
                copyable,
                Some(t::teamwrite::err_nothing_to_copy()),
            ),
            btn(
                t::connmulti::btn_clear(),
                BtnAct::ClearSelection,
                true,
                None,
            ),
            btn(t::import::btn_import(), BtnAct::Import, true, None),
        ]
    }

    /// "n bearbeiten …": the form of the chosen connections that can be changed here.
    pub(super) fn edit_many(&mut self, cx: &ListCtx) {
        let items = self.picked_items(cx);
        let (targets, skipped): (Vec<&ManageItem>, Vec<&ManageItem>) =
            items.into_iter().partition(|it| editable(it));
        if targets.is_empty() {
            self.info = Some((t::connmulti::tip_nothing_editable(), true));
            return;
        }
        let skipped = skipped.iter().map(|it| it.entry.name.clone()).collect();
        let mut form = EditForm::multi(&targets, skipped, cx);
        let rows = self.manage_rows(cx);
        if let (Some(m), Some(MRow::Entry { idx, .. })) =
            (form.multi.as_mut(), rows.get(self.manage_sel))
        {
            m.cursor = cx.manage.get(*idx).map(|it| it.entry.id.clone());
        }
        self.form = Some(form);
    }

    /// "n löschen …": the question that names what goes.
    pub(super) fn ask_delete_many(&mut self, cx: &ListCtx) {
        let items = self.picked_items(cx);
        let (plan, remembered) = DeleteMany::plan_in(&items, cx.connections);
        if plan.any() {
            self.confirm = Some(Confirm::delete_many(plan, remembered));
        }
    }
}

/// Whether the form of several connections can change `it`: SSH and RDP connections (not those of PuTTY or
/// SuperPuTTY) and WSL distributions.
fn editable(it: &ManageItem) -> bool {
    !it.entry.source.is_foreign()
        && matches!(
            it.entry.kind,
            ConnectionKind::Ssh | ConnectionKind::Rdp | ConnectionKind::Wsl
        )
}

// ----- deleting -------------------------------------------------------------------------------------

/// What "n löschen …" does.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct DeleteMany {
    /// Own SSH connections (removed from `connections.toml`).
    pub ssh: Vec<String>,
    /// Hosts of `~/.ssh/config` whose deviations are removed (`~/.ssh/config` stays).
    pub overrides: Vec<String>,
    /// SSH connections of linked files whose own overrides are removed (the file stays).
    pub team_ssh: Vec<String>,
    /// RDP connections of linked files whose own overrides are removed.
    pub team_rdp: Vec<String>,
    /// Own RDP connections (their remembered passwords go too).
    pub rdp: Vec<String>,
    /// Chosen, but nothing to delete here (local shells, WSL, PuTTY, hosts of `~/.ssh/config` without
    /// deviations).
    pub skipped: Vec<String>,
    /// Connections of linked files that may be changed: deleted from their file (id) for everyone, each as it
    /// was read (a colleague's change meanwhile keeps it).
    pub team_file: Vec<(String, tangram_config::TeamEntry)>,
}

impl DeleteMany {
    /// The plan for `items`, and whether one of the RDP connections has a remembered password.
    pub fn plan(items: &[&ManageItem]) -> (Self, bool) {
        let mut plan = Self::default();
        let mut remembered = false;
        for it in items {
            let id = it.entry.id.clone();
            match (it.entry.kind, it.entry.source) {
                (ConnectionKind::Ssh, ConnectionSource::Own) => plan.ssh.push(id),
                (ConnectionKind::Ssh, ConnectionSource::SshConfigWithOverrides) => {
                    plan.overrides.push(id);
                }
                (ConnectionKind::Rdp, ConnectionSource::Own) => {
                    remembered |= it.remembered;
                    plan.rdp.push(id);
                }
                // Of a connection of a linked file only the own overrides go (the file stays).
                (ConnectionKind::Ssh, ConnectionSource::Linked) if it.overridden => {
                    plan.team_ssh.push(id);
                }
                (ConnectionKind::Rdp, ConnectionSource::Linked) if it.overridden => {
                    plan.team_rdp.push(id);
                }
                _ => plan.skipped.push(it.entry.name.clone()),
            }
        }
        (plan, remembered)
    }

    /// [`Self::plan`] where connections of linked files that may be changed are deleted from their file.
    pub fn plan_in(
        items: &[&ManageItem],
        connections: &tangram_config::Connections,
    ) -> (Self, bool) {
        let (mut plan, remembered) = Self::plan(items);
        for it in items {
            let Some((file, entry)) = super::team_file::writable_team_entry(it, connections) else {
                continue;
            };
            let list = match it.entry.kind {
                ConnectionKind::Rdp => &mut plan.team_rdp,
                _ => &mut plan.team_ssh,
            };
            if let Some(i) = list.iter().position(|n| *n == it.entry.id) {
                list.remove(i);
            } else if let Some(i) = plan.skipped.iter().position(|n| *n == it.entry.name) {
                plan.skipped.remove(i);
            }
            plan.team_file.push((file, entry));
        }
        (plan, remembered)
    }

    /// Whether anything is deleted.
    pub fn any(&self) -> bool {
        !self.team_file.is_empty() || self.any_own()
    }

    /// Whether anything of `connections.toml` is deleted.
    pub fn any_own(&self) -> bool {
        !(self.ssh.is_empty()
            && self.overrides.is_empty()
            && self.rdp.is_empty()
            && self.team_ssh.is_empty()
            && self.team_rdp.is_empty())
    }

    /// The changes of `connections.toml` (one write).
    pub fn ops(&self) -> Vec<BatchOp> {
        self.ssh
            .iter()
            .chain(&self.overrides)
            .chain(&self.team_ssh)
            .map(|n| BatchOp::RemoveSsh(n.clone()))
            .chain(
                self.rdp
                    .iter()
                    .chain(&self.team_rdp)
                    .map(|n| BatchOp::RemoveRdp(n.clone())),
            )
            .collect()
    }

    /// The own connections that are deleted (SSH, then RDP).
    pub fn deleted(&self) -> Vec<String> {
        self.ssh.iter().chain(&self.rdp).cloned().collect()
    }
}

impl Confirm {
    /// The question before deleting several connections: what is deleted, where only the deviations go, what
    /// is skipped, and that remembered RDP passwords go too.
    pub fn delete_many(plan: DeleteMany, remembered: bool) -> Self {
        let deleted = plan.deleted();
        let mut parts: Vec<Text> = Vec::new();
        if !deleted.is_empty() {
            parts.push(t::connmulti::confirm_delete(
                deleted.len(),
                names_text(&deleted),
            ));
        }
        if !plan.overrides.is_empty() {
            parts.push(t::connmulti::confirm_overrides(
                plan.overrides.len(),
                names_text(&plan.overrides),
            ));
        }
        if !plan.team_ssh.is_empty() || !plan.team_rdp.is_empty() {
            // The names as shown (a connection of a linked file by its name, never its id).
            let names: Vec<String> = plan
                .team_ssh
                .iter()
                .chain(&plan.team_rdp)
                .map(|n| tangram_config::linked_display_name(n).to_owned())
                .collect();
            parts.push(t::connmulti::confirm_team_overrides(
                names.len(),
                names_text(&names),
            ));
        }
        if !plan.team_file.is_empty() {
            let names: Vec<String> = plan
                .team_file
                .iter()
                .map(|(_, e)| e.name().to_owned())
                .collect();
            parts.push(t::teamwrite::confirm_delete_many(
                names.len(),
                names_text(&names),
            ));
        }
        if remembered {
            parts.push(t::connmulti::confirm_passwords());
        }
        if !plan.skipped.is_empty() {
            parts.push(t::connmulti::confirm_skipped(
                plan.skipped.len(),
                names_text(&plan.skipped),
            ));
        }
        parts.push(t::connmulti::confirm_tail(t::conn::btn_cancel()));
        let text = parts
            .into_iter()
            .reduce(t::conn::lines)
            .unwrap_or_else(|| Text::data(String::new()));
        Self {
            kind: ConfirmKind::DeleteMany(plan),
            text,
            ok_label: t::conn::btn_delete(),
            cursor: 1,
        }
    }
}

// ----- the form of several connections ------------------------------------------------------------

/// What the field "Tags" does with what is typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TagMode {
    /// The typed tags are added (those already there stay).
    Add,
    /// The typed tags are taken away (ignoring case).
    Remove,
    /// The tags become exactly the typed ones.
    Replace,
}

const MODE_ADD: &str = "add";
const MODE_REMOVE: &str = "remove";
const MODE_REPLACE: &str = "replace";

impl TagMode {
    fn of(value: &str) -> Self {
        match value {
            MODE_REMOVE => Self::Remove,
            MODE_REPLACE => Self::Replace,
            _ => Self::Add,
        }
    }

    /// The tags of a connection with `current` tags after `typed`.
    pub fn apply(self, current: &[String], typed: &str) -> Vec<String> {
        let typed = tangram_config::normalize_tags(typed);
        match self {
            Self::Add => tangram_config::normalize_tags(&format!(
                "{} {}",
                tangram_config::tags_text(current),
                tangram_config::tags_text(&typed)
            )),
            Self::Remove => current
                .iter()
                .filter(|c| !typed.iter().any(|x| x.eq_ignore_ascii_case(c)))
                .cloned()
                .collect(),
            Self::Replace => typed,
        }
    }
}

/// The state of one field of the form of several connections.
#[derive(Debug, Clone)]
pub(crate) struct MultiField {
    pub id: FieldId,
    /// "für alle überschreiben": the field is written for all connections.
    pub on: bool,
    /// The value all connections have (`None`: they differ).
    pub common: Option<String>,
    /// The connections have the same value here (typically none), but what applies to them differs: the form
    /// of a connection of a linked file shows the file's value as its placeholder.
    pub shown_differs: bool,
    /// The placeholder of the field of one connection.
    base_placeholder: Text,
}

/// The form of several connections (inside `EditForm::multi`).
#[derive(Debug, Clone)]
pub(crate) struct MultiForm {
    /// The connections that are changed.
    pub targets: Vec<ManageItem>,
    /// Chosen ones that cannot be changed here (named in the form).
    pub skipped: Vec<String>,
    /// The fields that can be written for all (in the order of the form).
    pub fields: Vec<MultiField>,
    pub tag_mode: TagMode,
    /// Connections of different kinds are chosen: only their common fields are shown.
    pub mixed_kinds: bool,
    /// The connection with the keyboard position when the form opened: it keeps it after saving, wherever the
    /// changed list shows it.
    pub cursor: Option<String>,
    /// All chosen connections come from linked files that may be changed: the names of these files ("Gilt für"
    /// offers to change them for everyone). Empty otherwise.
    pub files: Vec<String>,
    /// Only some of the chosen connections come from such files: they are changed only for the user.
    pub mixed_files: bool,
    /// The writes into the files run: the form waits.
    pub busy: bool,
}

impl MultiForm {
    fn field(&self, id: FieldId) -> Option<&MultiField> {
        self.fields.iter().find(|f| f.id == id)
    }

    /// The value a field shows while it is not switched on.
    fn initial(&self, f: &MultiField) -> String {
        if f.id == FieldId::Tags && self.tag_mode != TagMode::Replace {
            // Adding or removing starts from nothing typed.
            return String::new();
        }
        f.common.clone().unwrap_or_default()
    }
}

/// The fields the form offers for a kind of connection (name, host, the RDP password with "merken" and "forget
/// the certificate" belong to one connection each and are not offered).
fn kind_fields(kind: ConnectionKind) -> &'static [FieldId] {
    use FieldId as F;
    match kind {
        ConnectionKind::Ssh => &[
            F::User,
            F::Port,
            F::Tags,
            F::Identity,
            F::PasswordSecret,
            F::PassphraseSecret,
            F::ProxyJump,
            F::Shell,
            F::Font,
            F::FontSize,
            F::Theme,
            F::Helper,
            F::HelperUpdate,
            F::Durable,
            F::DurableOrphan,
            F::OpenInTab,
        ],
        ConnectionKind::Rdp => &[
            F::User,
            F::Port,
            F::Tags,
            F::Domain,
            F::PasswordSecret,
            F::Keyboard,
            F::Clipboard,
            F::NavKeys,
            F::LegacySecurity,
            F::SendUserName,
            F::OpenInTab,
        ],
        ConnectionKind::Wsl => &[F::Tags, F::OpenInTab],
        ConnectionKind::Local => &[],
    }
}

/// The fields every one of `kinds` has, in the order of the first.
pub(crate) fn common_fields(kinds: &[ConnectionKind]) -> Vec<FieldId> {
    let Some(first) = kinds.first() else {
        return Vec::new();
    };
    kind_fields(*first)
        .iter()
        .copied()
        .filter(|id| kinds.iter().all(|k| kind_fields(*k).contains(id)))
        .collect()
}

/// The form of one connection, as "Bearbeiten" opens it (without the pinned certificate, which is not offered).
fn target_form(item: &ManageItem, cx: &ListCtx) -> Option<EditForm> {
    if item.entry.source == ConnectionSource::Linked {
        // The form of its own overrides (saved under its id, the file's values apply where it is empty).
        return match item.entry.kind {
            ConnectionKind::Ssh => Some(
                EditForm::edit_team_ssh(&item.entry, cx.connections)
                    .with_secrets(cx.secret_names)
                    .with_themes(&cx.validate.themes),
            ),
            ConnectionKind::Rdp => Some(
                EditForm::edit_team_rdp(&item.entry, cx.connections, item.remembered, None)
                    .with_secrets(cx.secret_names),
            ),
            ConnectionKind::Wsl | ConnectionKind::Local => None,
        };
    }
    match item.entry.kind {
        ConnectionKind::Ssh => Some(
            EditForm::edit(&item.entry, cx.connections)
                .with_secrets(cx.secret_names)
                .with_themes(&cx.validate.themes),
        ),
        ConnectionKind::Rdp => Some(
            EditForm::edit_rdp(&item.entry, cx.connections, item.remembered, None)
                .with_secrets(cx.secret_names),
        ),
        ConnectionKind::Wsl => Some(EditForm::edit_wsl(
            &item.entry,
            cx.connections.wsl_open_in_tab(&item.entry.id),
        )),
        ConnectionKind::Local => None,
    }
}

fn tag_mode_field() -> FormField {
    FormField {
        id: FieldId::TagMode,
        label: t::connmulti::label_tag_mode(),
        value: MODE_ADD.to_owned(),
        placeholder: Text::data(String::new()),
        error: None,
        choices: Some(vec![
            FieldChoice::keyed(MODE_ADD, t::connmulti::tag_mode_add()),
            FieldChoice::keyed(MODE_REMOVE, t::connmulti::tag_mode_remove()),
            FieldChoice::keyed(MODE_REPLACE, t::connmulti::tag_mode_replace()),
        ]),
        switch: None,
    }
}

/// The current tags of `item` (of its entry in `connections.toml`).
fn current_tags(item: &ManageItem) -> &[String] {
    &item.entry.tags
}

impl EditForm {
    /// The form of the connections `targets` ("n Verbindungen bearbeiten"); `skipped`: the chosen ones that
    /// cannot be changed here (named in the form).
    pub fn multi(targets: &[&ManageItem], skipped: Vec<String>, cx: &ListCtx) -> Self {
        let mut kinds: Vec<ConnectionKind> = Vec::new();
        for it in targets {
            if !kinds.contains(&it.entry.kind) {
                kinds.push(it.entry.kind);
            }
        }
        let ids = common_fields(&kinds);
        let forms: Vec<EditForm> = targets
            .iter()
            .filter_map(|it| target_form(it, cx))
            .collect();
        let mut fields: Vec<FormField> = Vec::new();
        let mut multi_fields: Vec<MultiField> = Vec::new();
        for id in ids {
            let mut template: Option<FormField> = None;
            let mut values: Vec<&str> = Vec::new();
            // What applies to each connection: its value, else what its placeholder says.
            let mut shown: Vec<String> = Vec::new();
            for f in &forms {
                let Some(field) = f.fields.iter().find(|x| x.id == id) else {
                    continue;
                };
                values.push(field.value.trim());
                shown.push(if field.value.trim().is_empty() {
                    field.placeholder.resolve()
                } else {
                    field.value.trim().to_owned()
                });
                match &mut template {
                    None => template = Some(field.clone()),
                    Some(tpl) => {
                        // A value one of them has (a keyboard layout given as an id) stays selectable.
                        if let (Some(all), Some(more)) = (&mut tpl.choices, &field.choices) {
                            for c in more {
                                if !all.iter().any(|a| a.value == c.value) {
                                    all.push(c.clone());
                                }
                            }
                        }
                    }
                }
            }
            let Some(mut field) = template else {
                continue;
            };
            let common = values
                .first()
                .filter(|first| values.iter().all(|v| v == *first))
                .map(|v| (*v).to_owned());
            let kind_default = kinds.len() > 1 && matches!(id, FieldId::Port | FieldId::User);
            let shown_differs = !kind_default && shown.iter().any(|s| Some(s) != shown.first());
            if kind_default {
                // Port and user default differently per kind.
                field.placeholder = t::connmulti::ph_kind_default();
            }
            field.error = None;
            multi_fields.push(MultiField {
                id,
                on: false,
                common,
                shown_differs,
                base_placeholder: field.placeholder.clone(),
            });
            fields.push(field);
            if id == FieldId::Tags {
                fields.push(tag_mode_field());
            }
        }
        let (files, mixed_files) = super::team_file::multi_files(targets, cx.connections);
        if !files.is_empty() {
            fields.push(super::team_file::multi_applies_field(&files));
        }
        let n = targets.len();
        let mut form = Self {
            title: t::connmulti::title(n),
            original: None,
            source: None,
            base: OwnSsh::default(),
            fields,
            cursor: 0,
            error: None,
            scroll_y: 0.0,
            scrolled_to: None,
            rdp: None,
            wsl: None,
            known_tags: cx.tags(),
            grouped: false,
            advanced_open: false,
            key_pick: None,
            multi: Some(Box::new(MultiForm {
                targets: targets.iter().map(|it| (*it).clone()).collect(),
                skipped,
                fields: multi_fields,
                tag_mode: TagMode::Add,
                mixed_kinds: kinds.len() > 1,
                cursor: None,
                files,
                mixed_files,
                busy: false,
            })),
            team: None,
            file: None,
        }
        .arrange();
        // Nothing is written until a field is switched on: "Erweitert" starts closed.
        form.advanced_open = false;
        form.reset_unswitched();
        form.sync_multi();
        form
    }

    /// The fields that are not switched on show the common value (or nothing).
    fn reset_unswitched(&mut self) {
        let Some(m) = self.multi.as_deref() else {
            return;
        };
        let values: Vec<(FieldId, String)> = m
            .fields
            .iter()
            .filter(|f| !f.on)
            .map(|f| (f.id, m.initial(f)))
            .collect();
        for (id, v) in values {
            if let Some(f) = self.fields.iter_mut().find(|f| f.id == id) {
                f.value = v;
            }
        }
    }

    /// Whether field `i` is switched to "für alle überschreiben" (`None`: not a field of the form of several
    /// connections).
    pub fn override_of(&self, i: usize) -> Option<bool> {
        let id = self.fields.get(i)?.id;
        self.multi.as_ref()?.field(id).map(|f| f.on)
    }

    /// A value was typed or chosen in field `i`: in the form of several connections it is now written for all.
    pub fn touch(&mut self, i: usize) {
        let Some(id) = self.fields.get(i).map(|f| f.id) else {
            return;
        };
        if let Some(f) = self
            .multi
            .as_mut()
            .and_then(|m| m.fields.iter_mut().find(|f| f.id == id))
        {
            f.on = true;
        }
    }

    /// Switches "für alle überschreiben" of field `i`; switched off, the field shows the common value again.
    pub fn toggle_override(&mut self, i: usize) {
        let Some(id) = self.fields.get(i).map(|f| f.id) else {
            return;
        };
        let Some(m) = self.multi.as_mut() else {
            return;
        };
        let Some(mf) = m.fields.iter_mut().find(|f| f.id == id) else {
            return;
        };
        mf.on = !mf.on;
        if !mf.on {
            let mf = mf.clone();
            let value = m.initial(&mf);
            if let Some(f) = self.fields.get_mut(i) {
                f.value = value;
                f.error = None;
            }
        }
        self.sync_multi();
    }

    /// Follows the choice of the tag mode and shows in every field what will happen: the common value,
    /// "Verschiedene Werte", or that an empty switched-on field removes the value from all.
    pub fn sync_multi(&mut self) {
        let Some(m) = self.multi.as_deref_mut() else {
            return;
        };
        let mode = TagMode::of(
            self.fields
                .iter()
                .find(|f| f.id == FieldId::TagMode)
                .map_or("", |f| f.value.as_str()),
        );
        if mode != m.tag_mode {
            m.tag_mode = mode;
            if let Some(tags) = m.field(FieldId::Tags).filter(|f| !f.on).cloned() {
                let v = m.initial(&tags);
                if let Some(f) = self.fields.iter_mut().find(|f| f.id == FieldId::Tags) {
                    f.value = v;
                }
            }
        }
        for mf in &m.fields {
            let Some(f) = self.fields.iter_mut().find(|f| f.id == mf.id) else {
                continue;
            };
            let empty = f.value.trim().is_empty();
            let tags_partial = mf.id == FieldId::Tags && m.tag_mode != TagMode::Replace;
            f.placeholder = match (mf.on, &mf.common) {
                (true, _) if empty && !tags_partial => {
                    t::connmulti::ph_removed(mf.base_placeholder.clone())
                }
                (true, _) => mf.base_placeholder.clone(),
                (false, None) => t::connmulti::ph_mixed(),
                (false, Some(_)) if mf.shown_differs => t::connmulti::ph_mixed(),
                (false, Some(c)) if tags_partial && !c.is_empty() => {
                    t::connmulti::ph_tags_now(Text::data(c.clone()))
                }
                (false, Some(_)) => mf.base_placeholder.clone(),
            };
        }
    }

    /// Checks the switched-on fields for every connection (with the checks of the form of one connection) and
    /// returns the changes to write in one go. An error at one connection writes nothing: the form names the
    /// connection and the field.
    pub fn save_multi(&mut self, cx: &ListCtx) -> Option<ConnCmd> {
        self.sync_multi();
        for f in &mut self.fields {
            f.error = None;
        }
        self.error = None;
        let m = self.multi.as_deref()?.clone();
        if m.busy {
            return None;
        }
        // Stored passwords are not offered while the form writes for everyone: a box left on there counts for nothing.
        let for_all = self.multi_for_all();
        let on: Vec<(FieldId, String)> = m
            .fields
            .iter()
            .filter(|f| f.on)
            .filter(|f| {
                !(for_all && matches!(f.id, FieldId::PasswordSecret | FieldId::PassphraseSecret))
            })
            .map(|f| {
                let v = self
                    .fields
                    .iter()
                    .find(|x| x.id == f.id)
                    .map(|x| x.value.clone())
                    .unwrap_or_default();
                (f.id, v)
            })
            .collect();
        if on.is_empty() {
            self.error = Some(t::connmulti::err_nothing_on());
            return None;
        }
        if !m.files.is_empty() && self.value(FieldId::AppliesTo) == super::team_file::ALL_FILES {
            let cmd = self.save_multi_files(&m.targets, &on, m.tag_mode, cx);
            if matches!(cmd, Some(ConnCmd::WriteTeamMany(_)))
                && let Some(m) = self.multi.as_deref_mut()
            {
                m.busy = true;
            }
            return cmd;
        }
        let ids: Vec<FieldId> = on.iter().map(|(id, _)| *id).collect();
        let mut ops = Vec::new();
        for item in &m.targets {
            // The tags of this connection after adding, removing or replacing.
            let mut values = on.clone();
            if let Some((_, v)) = values.iter_mut().find(|(id, _)| *id == FieldId::Tags) {
                *v = tangram_config::tags_text(&m.tag_mode.apply(current_tags(item), v));
            }
            match item.entry.kind {
                ConnectionKind::Ssh => {
                    let mut f = target_form(item, cx)?;
                    prepare(&mut f, &values);
                    let Some(v) = f.validate(cx.validate) else {
                        self.report(&f, item);
                        return None;
                    };
                    let old = cx
                        .connections
                        .own
                        .find_ssh(&item.entry.id)
                        .cloned()
                        .unwrap_or_else(|| OwnSsh {
                            name: item.entry.id.clone(),
                            ..OwnSsh::default()
                        });
                    let new = merge_ssh(&old, &v, &ids);
                    if new != old {
                        ops.push(BatchOp::Ssh {
                            old: Box::new(old),
                            new: Box::new(new),
                            from_ssh_config: item.entry.source != ConnectionSource::Own,
                        });
                    }
                }
                ConnectionKind::Rdp => {
                    let mut f = target_form(item, cx)?;
                    prepare(&mut f, &values);
                    let Some(v) = f.validate_rdp(cx.validate) else {
                        self.report(&f, item);
                        return None;
                    };
                    if item.entry.source == ConnectionSource::Linked {
                        // The overrides of a connection of a linked file: added when there are none yet.
                        let old = cx
                            .connections
                            .own
                            .rdp
                            .iter()
                            .find(|r| r.name.eq_ignore_ascii_case(&item.entry.id))
                            .cloned()
                            .unwrap_or_else(|| OwnRdp {
                                name: item.entry.id.clone(),
                                ..OwnRdp::default()
                            });
                        let new = merge_rdp(&old, &v.entry, &ids);
                        if new != old {
                            ops.push(BatchOp::RdpOverride {
                                old: Box::new(old),
                                new: Box::new(new),
                            });
                        }
                        continue;
                    }
                    let Some(old) = cx
                        .connections
                        .own
                        .rdp
                        .iter()
                        .find(|r| r.name.eq_ignore_ascii_case(&item.entry.id))
                        .cloned()
                    else {
                        continue;
                    };
                    let new = merge_rdp(&old, &v.entry, &ids);
                    if new != old {
                        ops.push(BatchOp::Rdp {
                            old: Box::new(old),
                            new: Box::new(new),
                        });
                    }
                }
                ConnectionKind::Wsl => {
                    let old = (
                        item.entry.tags.clone(),
                        cx.connections.wsl_open_in_tab(&item.entry.id),
                    );
                    let mut new = old.clone();
                    for (id, v) in &values {
                        match id {
                            FieldId::Tags => new.0 = tangram_config::normalize_tags(v),
                            FieldId::OpenInTab => new.1 = open_in_tab_of(v.trim()),
                            _ => {}
                        }
                    }
                    if new != old {
                        ops.push(BatchOp::Wsl {
                            name: item.entry.id.clone(),
                            old,
                            new,
                        });
                    }
                }
                ConnectionKind::Local => {}
            }
        }
        Some(ConnCmd::SaveMany {
            ops,
            skipped: m.skipped.len(),
        })
    }

    /// The first error of the form `f` of connection `item`, shown in this form: at the field if it has it, and
    /// above the buttons with the name of the connection.
    pub(super) fn report(&mut self, f: &EditForm, item: &ManageItem) {
        let Some(bad) = f.fields.iter().find(|x| x.error.is_some()) else {
            self.error = Some(t::connmulti::err_not_saved(
                Text::data(String::new()),
                Text::data(item.entry.name.clone()),
            ));
            return;
        };
        let error = bad
            .error
            .clone()
            .unwrap_or_else(|| Text::data(String::new()));
        let name = Text::data(item.entry.name.clone());
        self.error = Some(t::connmulti::err_not_saved(bad.label.clone(), name.clone()));
        if let Some(i) = self.fields.iter().position(|x| x.id == bad.id) {
            self.fields[i].error = Some(t::connmulti::err_at(error, name));
            self.cursor = i;
            if self.fields[i].id.group() == FormGroup::Advanced {
                self.advanced_open = true;
            }
        }
    }
}

/// The form of one connection with only the values to write: the switched-on fields get their value, every
/// other field is emptied (its value is not taken from the result) except what identifies the connection.
pub(super) fn prepare(f: &mut EditForm, values: &[(FieldId, String)]) {
    let rdp = f.rdp.is_some();
    for field in &mut f.fields {
        let keep = matches!(
            field.id,
            FieldId::Name
                | FieldId::Password
                | FieldId::Remember
                | FieldId::Fingerprint
                | FieldId::Advanced
        ) || (rdp && field.id == FieldId::Host);
        if keep {
            continue;
        }
        field.value = values
            .iter()
            .find(|(id, _)| *id == field.id)
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
    }
}

/// `old` with the switched-on fields (`ids`) taken from the checked entry `v`.
pub(super) fn merge_ssh(old: &OwnSsh, v: &OwnSsh, ids: &[FieldId]) -> OwnSsh {
    let mut n = old.clone();
    for id in ids {
        match id {
            FieldId::User => n.user.clone_from(&v.user),
            FieldId::Port => n.port = v.port,
            FieldId::Identity => n.identity_file.clone_from(&v.identity_file),
            FieldId::ProxyJump => n.proxy_jump.clone_from(&v.proxy_jump),
            FieldId::Shell => n.shell.clone_from(&v.shell),
            FieldId::Font => n.font_family.clone_from(&v.font_family),
            FieldId::FontSize => n.font_size = v.font_size,
            FieldId::Theme => n.theme.clone_from(&v.theme),
            FieldId::PasswordSecret => n.password_secret.clone_from(&v.password_secret),
            FieldId::PassphraseSecret => n.passphrase_secret.clone_from(&v.passphrase_secret),
            FieldId::Helper => n.helper = v.helper,
            FieldId::HelperUpdate => n.helper_update = v.helper_update,
            FieldId::Durable => n.durable = v.durable,
            FieldId::DurableOrphan => n.durable_orphan = v.durable_orphan,
            FieldId::OpenInTab => n.open_in_tab = v.open_in_tab,
            FieldId::Tags => n.tags.clone_from(&v.tags),
            _ => {}
        }
    }
    n
}

/// `old` with the switched-on fields (`ids`) taken from the checked entry `v`.
pub(super) fn merge_rdp(old: &OwnRdp, v: &OwnRdp, ids: &[FieldId]) -> OwnRdp {
    let mut n = old.clone();
    for id in ids {
        match id {
            FieldId::User => n.user.clone_from(&v.user),
            FieldId::Port => n.port = v.port,
            FieldId::Domain => n.domain.clone_from(&v.domain),
            FieldId::PasswordSecret => n.password_secret.clone_from(&v.password_secret),
            FieldId::Keyboard => n.keyboard_layout.clone_from(&v.keyboard_layout),
            FieldId::Clipboard => n.clipboard = v.clipboard,
            FieldId::NavKeys => n.send_navigation_keys = v.send_navigation_keys,
            FieldId::LegacySecurity => n.legacy_security = v.legacy_security,
            FieldId::SendUserName => n.send_user_name = v.send_user_name,
            FieldId::OpenInTab => n.open_in_tab = v.open_in_tab,
            FieldId::Tags => n.tags.clone_from(&v.tags),
            _ => {}
        }
    }
    n
}

#[cfg(test)]
#[path = "multi_tests.rs"]
mod tests;
