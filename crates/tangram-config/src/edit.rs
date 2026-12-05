//! Helpers for changing configuration files without destroying what the user wrote: lossless
//! `toml_edit` documents, line-based handling of the commented templates (`# key = value`) of the
//! example file, and atomic writing.

use std::path::Path;

use tangram_i18n::{Text, t};
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, Value};

use crate::error::{ConfigIssue, syntax_error};

/// Writes `text` atomically: temporary file in the same folder, then rename.
pub(crate) fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp_name);
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Maps an I/O error while saving to an issue; `what` names the content (`Settings`, `Connections`, …).
pub(crate) fn save_error(file: &Path, what: Text, e: &std::io::Error) -> ConfigIssue {
    ConfigIssue::new(file, t::config_issue::cannot_save(e, what))
}

/// Parses a TOML text (without BOM) into a lossless document; errors carry line and column.
pub(crate) fn parse_doc(src: &str, file: &Path) -> Result<DocumentMut, ConfigIssue> {
    src.parse::<DocumentMut>()
        .map_err(|e| syntax_error(file, src, e.span().map(|s| s.start), e.message()))
}

/// Replaces the value of `item`, keeping the surrounding whitespace and the trailing comment.
pub(crate) fn replace_value(item: &mut Item, mut new: Value) {
    if let Some(old) = item.as_value() {
        *new.decor_mut() = old.decor().clone();
    }
    *item = Item::Value(new);
}

/// Sets (`Some`) or removes (`None`) `key` in a table; an existing value keeps its comment.
pub(crate) fn set_field(table: &mut Table, key: &str, value: Option<Value>) {
    match value {
        Some(v) => match table.get_mut(key) {
            Some(item) => replace_value(item, v),
            None => {
                table.insert(key, Item::Value(v));
            }
        },
        None => {
            table.remove(key);
        }
    }
}

/// TOML text of a single value (`"text"`, `14.0`, `["a", "b"]`).
pub(crate) fn value_text(v: &Value) -> String {
    v.to_string().trim().to_string()
}

/// Gives `new` the line endings of `src`: the editor writes `\n`; if the original file used
/// `\r\n` throughout, so does the result.
pub(crate) fn same_eol(src: &str, new: String) -> String {
    let crlf = src.matches("\r\n").count();
    if crlf > 0 && crlf == src.matches('\n').count() {
        new.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        new
    }
}

/// `src` with a new `[[path]]` block (e.g. `["shell", "profiles"]`) appended at the end.
///
/// Used instead of inserting into the lossless document, which would place the block before the
/// comments at the end of the file or split the comments of a section.
pub(crate) fn append_array_table(src: &str, path: &[&str], entry: Table) -> String {
    let Some((last, parents)) = path.split_last() else {
        return src.to_string();
    };
    let mut list = ArrayOfTables::new();
    list.push(entry);
    let mut item = Item::ArrayOfTables(list);
    let mut key = *last;
    for parent in parents.iter().rev() {
        let mut t = Table::new();
        t.set_implicit(true);
        t.insert(key, item);
        item = Item::Table(t);
        key = parent;
    }
    let mut block = DocumentMut::new();
    block.insert(key, item);
    let mut out = src.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if !out.trim().is_empty() {
        out.push('\n');
    }
    out.push_str(&block.to_string());
    same_eol(src, out)
}

/// Makes sure `doc[name]` is a regular table (creating it, separated by a blank line); returns
/// `None` if the name is used by something that is not a table.
pub(crate) fn ensure_table<'a>(doc: &'a mut DocumentMut, name: &str) -> Option<&'a mut Table> {
    if doc.get(name).is_none() {
        let mut t = Table::new();
        if !doc.to_string().trim().is_empty() {
            t.decor_mut().set_prefix("\n");
        }
        doc.insert(name, Item::Table(t));
    }
    doc.get_mut(name)?.as_table_mut()
}

/// Line-based view of a file for the commented templates.
pub(crate) struct Lines<'a> {
    lines: Vec<&'a str>,
}

fn is_header(line: &str) -> bool {
    line.trim_start().starts_with('[')
}

fn header_name(line: &str) -> Option<&str> {
    let t = line.trim();
    if t.starts_with("[[") {
        return None;
    }
    Some(t.strip_prefix('[')?.split(']').next()?.trim())
}

fn content(line: &str) -> &str {
    line.trim_end_matches(['\n', '\r'])
}

fn ending(line: &str) -> &str {
    &line[content(line).len()..]
}

impl<'a> Lines<'a> {
    pub(crate) fn new(src: &'a str) -> Self {
        Self {
            lines: src.split_inclusive('\n').collect(),
        }
    }

    /// Line indexes (header excluded) of the body of section `[table]`.
    pub(crate) fn section(&self, table: &str) -> Option<std::ops::Range<usize>> {
        let start = self
            .lines
            .iter()
            .position(|l| header_name(l) == Some(table))?
            + 1;
        let end = self.lines[start..]
            .iter()
            .position(|l| is_header(l))
            .map_or(self.lines.len(), |p| start + p);
        Some(start..end)
    }

    /// The active line `key = ...` in the range.
    pub(crate) fn find_active(&self, range: &std::ops::Range<usize>, key: &str) -> Option<usize> {
        range.clone().find(|&i| {
            let t = self.lines[i].trim_start();
            !t.starts_with('#')
                && t.split_once('=')
                    .is_some_and(|(k, _)| k.trim().trim_matches('"').trim_matches('\'') == key)
        })
    }

    /// The commented template `# key = ...` (`key_repr` as written in the file) in the range.
    pub(crate) fn find_template(
        &self,
        range: &std::ops::Range<usize>,
        key_repr: &str,
    ) -> Option<usize> {
        range.clone().find(|&i| {
            let Some(rest) = self.lines[i].trim_start().strip_prefix('#') else {
                return false;
            };
            let rest = rest.strip_prefix(' ').unwrap_or(rest);
            rest.strip_prefix(key_repr)
                .is_some_and(|r| r.trim_start().starts_with('='))
        })
    }

    /// Is line `i` preceded by exactly the comment line `marker`?
    pub(crate) fn preceded_by(&self, i: usize, marker: &str) -> bool {
        i > 0 && content(self.lines[i - 1]).trim() == marker
    }

    /// The text with line `i` replaced by `new` (the line ending is kept) or removed.
    pub(crate) fn with_line(&self, i: usize, new: Option<&str>) -> String {
        let mut out = String::new();
        for (n, l) in self.lines.iter().enumerate() {
            if n != i {
                out.push_str(l);
            } else if let Some(new) = new {
                out.push_str(new);
                let end = ending(l);
                out.push_str(if end.is_empty() { "\n" } else { end });
            }
        }
        out
    }
}

/// Is this line an active `key = value` line (not blank, not a comment, not a header)?
fn is_key_line(line: &str) -> bool {
    let t = line.trim_start();
    !t.is_empty() && !t.starts_with('#') && !t.starts_with('[') && t.contains('=')
}

/// How a key is spelled in the commented template.
pub(crate) struct KeySpec<'a> {
    /// Section (`terminal`).
    pub table: &'a str,
    /// Key without quotes (`font_size`, `tab:new`).
    pub name: &'a str,
    /// Key as written in a file (`font_size`, `"tab:new"`).
    pub repr: String,
}

/// Sets `table.name` in `src` (no BOM): changes the active value in place, otherwise activates
/// the commented template, otherwise appends the key to its section.
pub(crate) fn set_key(src: &str, spec: &KeySpec, value: Value) -> Result<String, ConfigIssue> {
    let mut doc = parse_doc(src, Path::new(""))?;
    let existing = doc
        .get_mut(spec.table)
        .and_then(Item::as_table_like_mut)
        .and_then(|t| t.get_mut(spec.name));
    if let Some(item) = existing {
        replace_value(item, value);
        return Ok(same_eol(src, doc.to_string()));
    }
    let lines = Lines::new(src);
    if let Some(range) = lines.section(spec.table)
        && let Some(i) = lines.find_template(&range, &spec.repr)
    {
        let line = format!("{} = {}", spec.repr, value_text(&value));
        return Ok(lines.with_line(i, Some(&line)));
    }
    // An empty section followed by another table: toml_edit would put the key right below the header, above
    // the section's comment (which it treats as the prefix of the next header). Insert the line below the
    // last comment of the section instead.
    if let Some(range) = lines.section(spec.table)
        && doc.get(spec.table).is_some_and(Item::is_table)
        && range.end < lines.lines.len()
        && !range.clone().any(|i| is_key_line(lines.lines[i]))
    {
        let last = range
            .clone()
            .rev()
            .find(|&i| !content(lines.lines[i]).trim().is_empty())
            .unwrap_or(range.start.saturating_sub(1));
        let eol = same_eol(src, String::from('\n'));
        let mut out = String::new();
        for (n, l) in lines.lines.iter().enumerate() {
            out.push_str(l);
            if n == last {
                if ending(l).is_empty() {
                    out.push_str(&eol);
                }
                out.push_str(&format!("{} = {}{}", spec.repr, value_text(&value), eol));
            }
        }
        return Ok(out);
    }
    let Some(table) = ensure_table(&mut doc, spec.table) else {
        return Err(ConfigIssue::new(
            "",
            t::config_issue::not_a_table(spec.table),
        ));
    };
    table.insert(spec.name, Item::Value(value));
    Ok(same_eol(src, doc.to_string()))
}

/// Removes the active `table.name` from `src`: the line becomes the commented template again if
/// the line before it is one of `markers` (the description of the example file, in every language the file
/// may have been created in), otherwise it is removed. `None` if there is nothing to do.
pub(crate) fn clear_key(
    src: &str,
    spec: &KeySpec,
    markers: &[String],
    template_line: &str,
) -> Result<Option<String>, ConfigIssue> {
    let lines = Lines::new(src);
    let range = lines.section(spec.table);
    let active = range.as_ref().and_then(|r| lines.find_active(r, spec.name));
    let Some(i) = active else {
        let doc = parse_doc(src, Path::new(""))?;
        let in_doc = doc
            .get(spec.table)
            .and_then(Item::as_table_like)
            .is_some_and(|t| t.contains_key(spec.name));
        return if in_doc {
            Err(ConfigIssue::new(
                "",
                t::config_issue::not_own_line(format!("{}.{}", spec.table, spec.name)),
            ))
        } else {
            Ok(None)
        };
    };
    let range = range.unwrap_or(0..0);
    let has_template = lines.find_template(&range, &spec.repr).is_some();
    let new = if !has_template && markers.iter().any(|m| lines.preceded_by(i, m)) {
        Some(template_line)
    } else {
        None
    };
    Ok(Some(lines.with_line(i, new)))
}
