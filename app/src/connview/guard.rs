//! Two guards of the connection forms: a form with entries that were not saved asks before Esc drops them, and the
//! form of one connection of a file that may be changed offers "Gilt für" with both ways (only me, everyone using
//! the file), which are two different forms behind one choice.

use tangram_i18n::{Text, t};

use super::{ConnView, EditForm, FieldChoice, FieldId, ListCtx, ManageItem, team_file};

/// The values of a form when it opened (the typed password is not kept here: it only counts as changed).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Baseline {
    values: Vec<(FieldId, String)>,
    on: Vec<(FieldId, bool)>,
}

/// What the switch of "Gilt für" in the form of one connection of a file that may be changed needs to build the
/// other form.
#[derive(Debug, Clone)]
pub(crate) struct AppliesPair {
    /// The connection's row in "Verwalten".
    pub item: ManageItem,
    /// The file's id (the value of "Gilt für" that means "everyone using the file").
    pub file: String,
    /// The form shows the file's connection (for everyone), not the own overrides.
    pub in_file: bool,
}

impl EditForm {
    fn snapshot(&self) -> Baseline {
        Baseline {
            values: self
                .fields
                .iter()
                .filter(|f| f.id != FieldId::Preview)
                .map(|f| {
                    let v = if f.id == FieldId::Password {
                        String::new()
                    } else {
                        f.value.clone()
                    };
                    (f.id, v)
                })
                .collect(),
            on: self
                .multi
                .as_ref()
                .map(|m| m.fields.iter().map(|f| (f.id, f.on)).collect())
                .unwrap_or_default(),
        }
    }

    /// Remembers the values the form shows now as the unchanged state (once; a form that is already marked keeps
    /// its mark).
    pub(crate) fn ensure_baseline(&mut self) {
        if self.baseline.is_none() {
            self.baseline = Some(self.snapshot());
        }
    }

    /// Whether anything was entered or chosen since the form opened.
    pub(crate) fn changed(&self) -> bool {
        self.baseline
            .as_ref()
            .is_some_and(|b| *b != self.snapshot())
    }

    /// What was entered in the fields since the form opened, as far as another form can take it over: the filled
    /// fields that changed (an emptied field says "as the file has it" in one form and "no value" in the other,
    /// so it is not carried), without the choice "Gilt für" and the name.
    fn entered(&self) -> Vec<(FieldId, String)> {
        let Some(base) = self.baseline.as_ref() else {
            return Vec::new();
        };
        self.fields
            .iter()
            .filter(|f| {
                !matches!(
                    f.id,
                    FieldId::AppliesTo
                        | FieldId::Name
                        | FieldId::Advanced
                        | FieldId::Preview
                        | FieldId::Rebind
                        | FieldId::Password
                )
            })
            .filter(|f| !f.value.is_empty())
            .filter(|f| {
                base.values
                    .iter()
                    .find(|(id, _)| *id == f.id)
                    .map(|(_, v)| v)
                    != Some(&f.value)
            })
            .map(|f| (f.id, f.value.clone()))
            .collect()
    }

    /// Takes over `entered` values of the other form into the fields both forms have (a selection only with a
    /// choice it also offers; a switch only into a switch). The form counts them as changed.
    fn take_over(&mut self, entered: &[(FieldId, String)], from: &EditForm) {
        self.ensure_baseline();
        for (id, value) in entered {
            let Some(src) = from.fields.iter().find(|f| f.id == *id) else {
                continue;
            };
            let Some(dst) = self.fields.iter_mut().find(|f| f.id == *id) else {
                continue;
            };
            let same_kind = src.switch.is_some() == dst.switch.is_some()
                && src.choices.is_some() == dst.choices.is_some();
            let offered = dst
                .choices
                .as_ref()
                .is_none_or(|cs| cs.iter().any(|c| c.value == *value));
            if same_kind && offered {
                dst.value.clone_from(value);
            }
        }
    }

    /// For the form of one connection of the file `file` (`name`): the field "Gilt für" with both ways, set to the
    /// one the form is.
    pub(super) fn with_applies_pair(
        mut self,
        item: &ManageItem,
        file: &str,
        name: &str,
        in_file: bool,
    ) -> Self {
        self.fields.retain(|f| f.id != FieldId::AppliesTo);
        let choices = vec![
            FieldChoice::keyed("", t::teamwrite::applies_me_override()),
            FieldChoice::keyed(
                file,
                t::teamwrite::applies_file(Text::data(name.to_owned())),
            ),
        ];
        let value = if in_file { file } else { "" };
        self.fields.push(team_file::applies_field(choices, value));
        self.fields.sort_by_key(|f| f.id.slot());
        self.cursor = 0;
        self.pair = Some(Box::new(AppliesPair {
            item: item.clone(),
            file: file.to_owned(),
            in_file,
        }));
        self
    }
}

impl ConnView {
    /// The form of one connection of a file that may be changed with "Gilt für" on `in_file` (everyone using the
    /// file) or off (only me, the own overrides); `None`: the connection is not one of such a file.
    pub(super) fn applies_pair_form(
        &self,
        item: &ManageItem,
        cx: &ListCtx,
        in_file: bool,
    ) -> Option<EditForm> {
        let (file, base) = team_file::writable_team_entry(item, cx.connections)?;
        let name = team_file::file_name(cx.connections, &file);
        let form = if in_file {
            EditForm::edit_team_file(&file, &base, cx.connections)
                .with_tags(cx.tags())
                .with_themes(&cx.validate.themes)
        } else {
            self.team_form(item, cx)?
        };
        Some(form.with_applies_pair(item, &file, &name, in_file))
    }

    /// Follows the choice in "Gilt für": the other way is another form, built from the connection as it is now.
    /// What was entered in the fields both forms have is carried over (the other fields cannot be).
    pub(crate) fn sync_applies(&mut self, cx: &ListCtx) {
        let Some(form) = self.form.as_ref() else {
            return;
        };
        let Some(pair) = form.pair.as_deref() else {
            return;
        };
        let want_file = form.value(FieldId::AppliesTo) == pair.file;
        if want_file == pair.in_file || form.file.as_ref().is_some_and(|f| f.busy) {
            return;
        }
        let (item, file, in_file) = (pair.item.clone(), pair.file.clone(), pair.in_file);
        let entered = form.entered();
        match self.applies_pair_form(&item, cx, want_file) {
            Some(mut new) => {
                if let Some(old) = self.form.take() {
                    new.take_over(&entered, &old);
                }
                self.form = Some(new);
            }
            None => {
                // The file cannot be changed any more: back to what the form is.
                if let Some(f) = self.form.as_mut()
                    && let Some(a) = f.fields.iter_mut().find(|f| f.id == FieldId::AppliesTo)
                {
                    a.value = if in_file { file } else { String::new() };
                }
            }
        }
    }
}
