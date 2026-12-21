//! Changing or removing several entries of `connections.toml` in one write (the multi-selection of the
//! connections block): all or nothing.
//!
//! An entry is changed key by key: only the keys whose value differs between `old` and `new` are written, every
//! other key (also unknown ones and comments) stays exactly as it is in the file.

use std::collections::BTreeSet;

use toml_edit::{DocumentMut, Item, Table, Value};

use super::{Change, ConfigIssue, OpenInTab, OwnRdp, OwnSsh, Paths, edit, fill_rdp, fill_ssh, m};
use super::{name_of, remove_entries, tags_item};
use crate::edit::{set_field, value_text};

/// One change of a batch.
#[derive(Debug, Clone, PartialEq)]
pub enum BatchOp {
    /// The SSH entry `old.name` changes from `old` to `new` (the name stays). `from_ssh_config`: a host of
    /// `~/.ssh/config`; its entry holds the deviations and is added when the file has none yet, and removed when
    /// `new` only repeats `~/.ssh/config`. An own entry that is no longer in the file is left out (`missing`).
    Ssh {
        /// The entry as it was read.
        old: Box<OwnSsh>,
        /// The entry as it is to be written.
        new: Box<OwnSsh>,
        /// Whether the connection is a host of `~/.ssh/config`.
        from_ssh_config: bool,
    },
    /// The RDP entry `old.name` changes from `old` to `new` (left out when it is no longer in the file).
    Rdp {
        /// The entry as it was read.
        old: Box<OwnRdp>,
        /// The entry as it is to be written.
        new: Box<OwnRdp>,
    },
    /// The overrides of RDP connection `old.name` of a linked file change from `old` to `new`: added when the file
    /// has none yet, removed when `new` sets nothing.
    RdpOverride {
        /// The overrides as they were read.
        old: Box<OwnRdp>,
        /// The overrides as they are to be written.
        new: Box<OwnRdp>,
    },
    /// The tags and `open_in_tab` of WSL distribution `name` change from `old` to `new`. The entry is added when
    /// needed and removed when it holds nothing any more (like [`super::set_wsl_options`]).
    Wsl {
        /// Name of the distribution.
        name: String,
        /// Tags and `open_in_tab` as they were read.
        old: (Vec<String>, Option<OpenInTab>),
        /// Tags and `open_in_tab` as they are to be written.
        new: (Vec<String>, Option<OpenInTab>),
    },
    /// Remove the SSH entry of this name (an own connection, or the deviations of a host of `~/.ssh/config`).
    RemoveSsh(String),
    /// Remove the RDP entry of this name.
    RemoveRdp(String),
}

/// What a batch did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchOutcome {
    /// Whether the file was written.
    pub written: bool,
    /// Names of the entries a change or removal was for that the file does not hold (nothing done for them).
    pub missing: Vec<String>,
}

fn ssh_table(e: &OwnSsh) -> Table {
    let mut t = Table::new();
    fill_ssh(&mut t, e);
    t
}

fn rdp_table(e: &OwnRdp) -> Table {
    let mut t = Table::new();
    fill_rdp(&mut t, e);
    t
}

fn wsl_table(name: &str, (tags, open): &(Vec<String>, Option<OpenInTab>)) -> Table {
    let mut t = Table::new();
    set_field(&mut t, "name", Some(Value::from(name)));
    set_field(&mut t, "tags", tags_item(tags));
    set_field(&mut t, "open_in_tab", open.map(|o| Value::from(o.as_str())));
    t
}

/// Writes into `t` the keys whose value differs between `old` and `new` (removing those `new` has not). Returns
/// whether a key was written.
fn write_diff(t: &mut Table, old: &Table, new: &Table) -> bool {
    let keys: BTreeSet<String> = old
        .iter()
        .chain(new.iter())
        .map(|(k, _)| k.to_owned())
        .collect();
    let mut changed = false;
    for k in keys {
        let text = |t: &Table| t.get(&k).and_then(Item::as_value).map(value_text);
        if text(old) != text(new) {
            set_field(t, &k, new.get(&k).and_then(Item::as_value).cloned());
            changed = true;
        }
    }
    changed
}

/// The entry `name` of the array `key`, if the file has it.
fn entry_mut<'a>(doc: &'a mut DocumentMut, key: &str, name: &str) -> Option<&'a mut Table> {
    let list = doc.get_mut(key).and_then(Item::as_array_of_tables_mut)?;
    let i = list
        .iter()
        .position(|t| name_of(t).eq_ignore_ascii_case(name))?;
    list.get_mut(i)
}

/// Whether `e` only names a host (it would only repeat `~/.ssh/config`).
fn only_name(e: &OwnSsh) -> bool {
    *e == OwnSsh {
        name: e.name.clone(),
        ..OwnSsh::default()
    }
}

/// Applies all `ops` to `connections.toml` in one atomic write: either every change is in the file afterwards or
/// (on any error) none. Comments, unknown keys and the entries that are not named stay as they are.
pub fn apply_batch(paths: &Paths, ops: &[BatchOp]) -> Result<BatchOutcome, ConfigIssue> {
    let mut missing = Vec::new();
    let written = edit(paths, |doc| {
        for key in ["ssh", "rdp", "wsl"] {
            if doc
                .get(key)
                .is_some_and(|i| i.as_array_of_tables().is_none())
            {
                return Err(ConfigIssue::new("", m::unusual_form(key)));
            }
        }
        let mut changed = false;
        let mut append: Vec<(&'static str, Table)> = Vec::new();
        for op in ops {
            match op {
                BatchOp::Ssh {
                    old,
                    new,
                    from_ssh_config,
                } => {
                    let name = old.name.as_str();
                    if *from_ssh_config && only_name(new) {
                        // Nothing deviates any more: the entry goes (as when saving one host).
                        changed |= matches!(remove_entries(doc, "ssh", name), Change::Doc);
                        continue;
                    }
                    let (a, b) = (ssh_table(old), ssh_table(new));
                    if let Some(t) = entry_mut(doc, "ssh", name) {
                        changed |= write_diff(t, &a, &b);
                    } else if *from_ssh_config {
                        let mut t = Table::new();
                        set_field(&mut t, "name", Some(Value::from(name)));
                        write_diff(&mut t, &a, &b);
                        append.push(("ssh", t));
                    } else {
                        missing.push(name.to_owned());
                    }
                }
                BatchOp::Rdp { old, new } => {
                    let name = old.name.as_str();
                    let (a, b) = (rdp_table(old), rdp_table(new));
                    match entry_mut(doc, "rdp", name) {
                        Some(t) => changed |= write_diff(t, &a, &b),
                        None => missing.push(name.to_owned()),
                    }
                }
                BatchOp::RdpOverride { old, new } => {
                    let name = old.name.as_str();
                    if **new
                        == (OwnRdp {
                            name: new.name.clone(),
                            ..OwnRdp::default()
                        })
                    {
                        changed |= matches!(remove_entries(doc, "rdp", name), Change::Doc);
                        continue;
                    }
                    let (a, b) = (rdp_table(old), rdp_table(new));
                    if let Some(t) = entry_mut(doc, "rdp", name) {
                        changed |= write_diff(t, &a, &b);
                    } else {
                        let mut t = Table::new();
                        set_field(&mut t, "name", Some(Value::from(name)));
                        write_diff(&mut t, &a, &b);
                        append.push(("rdp", t));
                    }
                }
                BatchOp::Wsl { name, old, new } => {
                    let (a, b) = (wsl_table(name, old), wsl_table(name, new));
                    let legacy_group =
                        entry_mut(doc, "wsl", name).is_some_and(|t| t.contains_key("group"));
                    if new.0.is_empty() && new.1.is_none() && !legacy_group {
                        changed |= matches!(remove_entries(doc, "wsl", name), Change::Doc);
                    } else if let Some(t) = entry_mut(doc, "wsl", name) {
                        changed |= write_diff(t, &a, &b);
                    } else {
                        let mut t = Table::new();
                        set_field(&mut t, "name", Some(Value::from(name.as_str())));
                        write_diff(&mut t, &a, &b);
                        append.push(("wsl", t));
                    }
                }
                BatchOp::RemoveSsh(name) => match remove_entries(doc, "ssh", name) {
                    Change::Doc => changed = true,
                    _ => missing.push(name.clone()),
                },
                BatchOp::RemoveRdp(name) => match remove_entries(doc, "rdp", name) {
                    Change::Doc => changed = true,
                    _ => missing.push(name.clone()),
                },
            }
        }
        Ok(match (changed, append.is_empty()) {
            (false, true) => Change::None,
            (true, true) => Change::Doc,
            (_, false) => Change::DocAndAppend(append),
        })
    })?;
    Ok(BatchOutcome { written, missing })
}

#[cfg(test)]
#[path = "batch_tests.rs"]
mod tests;
