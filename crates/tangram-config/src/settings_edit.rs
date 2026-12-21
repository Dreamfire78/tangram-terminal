//! Changing `settings.toml` from the program: single settings, key bindings, shell profiles.
//!
//! Everything the user wrote (comments, order, unknown lines) stays as it is. If the file still
//! contains the commented template of the example file (`# key = value`), setting a value turns
//! exactly that line into the active one; resetting turns it back.

use std::path::Path;

use tangram_i18n::t::config_issue as m;
use toml_edit::{Array, InlineTable, Item, Table, Value};

use crate::edit::{
    KeySpec, append_array_table, clear_key, parse_doc, same_eol, save_error, set_field, set_key,
    write_atomic,
};
use crate::error::{ConfigIssue, read_error};
use crate::keymap::{RdpRoute, action_defs};
use crate::keys::Chord;
use crate::paths::Paths;
use crate::schema::{Kind, SettingDef, find_setting};
use crate::settings::{Settings, ShellProfileDef, allowed_markers, check_value, strip_bom};

/// A value for [`set_setting`].
#[derive(Debug, Clone, PartialEq)]
pub enum SettingValue {
    /// A truth value.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A number.
    Float(f64),
    /// A text.
    Text(String),
}

impl From<bool> for SettingValue {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}
impl From<i64> for SettingValue {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}
impl From<i32> for SettingValue {
    fn from(v: i32) -> Self {
        Self::Int(v.into())
    }
}
impl From<u32> for SettingValue {
    fn from(v: u32) -> Self {
        Self::Int(v.into())
    }
}
impl From<f64> for SettingValue {
    fn from(v: f64) -> Self {
        Self::Float(v)
    }
}
impl From<f32> for SettingValue {
    fn from(v: f32) -> Self {
        // Via the shortest decimal text, so that 1.1f32 is written as 1.1 and not 1.100000023.
        Self::Float(v.to_string().parse().unwrap_or(f64::from(v)))
    }
}
impl From<&str> for SettingValue {
    fn from(v: &str) -> Self {
        Self::Text(v.to_string())
    }
}
impl From<String> for SettingValue {
    fn from(v: String) -> Self {
        Self::Text(v)
    }
}

impl From<crate::schema::DefaultValue> for SettingValue {
    fn from(v: crate::schema::DefaultValue) -> Self {
        use crate::schema::DefaultValue as D;
        match v {
            D::Bool(b) => Self::Bool(b),
            D::Int(i) => Self::Int(i),
            D::Float(f) => Self::Float(f),
            D::Text(s) => Self::Text(s.to_string()),
        }
    }
}

impl SettingValue {
    /// Text for display and edit fields: numbers as written in the file (`14.0`, `1.1`),
    /// texts without quotes.
    pub fn display(&self) -> String {
        match self {
            Self::Bool(b) => b.to_string(),
            Self::Int(i) => i.to_string(),
            Self::Float(f) => format!("{f:?}"),
            Self::Text(s) => s.clone(),
        }
    }

    /// Equal values; numbers compare across `Int`/`Float` and with a small tolerance (the
    /// typed settings hold `f32`).
    pub fn same_as(&self, other: &SettingValue) -> bool {
        let num = |v: &SettingValue| match v {
            Self::Int(i) => Some(*i as f64),
            Self::Float(f) => Some(*f),
            _ => None,
        };
        match (num(self), num(other)) {
            (Some(a), Some(b)) => (a - b).abs() <= 1e-6 * a.abs().max(b.abs()).max(1.0),
            _ => self == other,
        }
    }

    fn to_toml_value(&self) -> toml::Value {
        match self {
            Self::Bool(b) => toml::Value::Boolean(*b),
            Self::Int(i) => toml::Value::Integer(*i),
            Self::Float(f) => toml::Value::Float(*f),
            Self::Text(s) => toml::Value::String(s.clone()),
        }
    }

    /// The value as the schema wants it (integers are accepted for numbers with a fraction).
    fn to_edit_value(&self, def: &SettingDef) -> Value {
        match (self, def.kind) {
            (Self::Int(i), Kind::Float { .. }) => Value::from(*i as f64),
            (Self::Bool(b), _) => Value::from(*b),
            (Self::Int(i), _) => Value::from(*i),
            (Self::Float(f), _) => Value::from(*f),
            (Self::Text(s), _) => Value::from(s.as_str()),
        }
    }
}

/// What a file edit works on: the text without BOM, whether there was a BOM, and the file.
struct Source {
    text: String,
    bom: bool,
    existed: bool,
}

impl Source {
    /// Reads `settings.toml`; a missing file starts from the commented example file.
    fn load(paths: &Paths) -> Result<Self, ConfigIssue> {
        let file = paths.settings_file();
        if !file.is_file() {
            return Ok(Self {
                text: Settings::example_file(),
                bom: false,
                existed: false,
            });
        }
        let raw = std::fs::read_to_string(&file).map_err(|e| read_error(&file, &e))?;
        let text = strip_bom(&raw).to_string();
        Ok(Self {
            bom: text.len() != raw.len(),
            text,
            existed: true,
        })
    }
}

/// Applies `f` to the text of `settings.toml` and writes the result atomically.
///
/// The existing file must be valid and the result is validated again; on any error nothing is
/// written. `f` returns `None` for "nothing to change". Returns whether the file was written.
fn edit_settings(
    paths: &Paths,
    f: impl FnOnce(&str) -> Result<Option<String>, ConfigIssue>,
) -> Result<bool, ConfigIssue> {
    let file = paths.settings_file();
    let src = Source::load(paths)?;
    if src.existed {
        // refuse to touch a file that is broken already (the user has to fix it first)
        Settings::parse(&src.text, &file)?;
    }
    let with_file = |mut e: ConfigIssue| {
        e.file = file.clone();
        e
    };
    let Some(new) = f(&src.text).map_err(with_file)? else {
        return Ok(false);
    };
    if src.existed && new == src.text {
        return Ok(false);
    }
    Settings::parse(&new, &file)?;
    let out = if src.bom {
        format!("\u{feff}{new}")
    } else {
        new
    };
    write_atomic(&file, &out).map_err(|e| save_error(&file, m::what_settings(), &e))?;
    Ok(true)
}

fn def_for(table: &str, key: &str) -> Result<&'static SettingDef, ConfigIssue> {
    find_setting(&format!("{table}.{key}"))
        .ok_or_else(|| ConfigIssue::new("", m::cannot_change_setting(format!("{table}.{key}"))))
}

impl Settings {
    /// Current value of a schema setting (`terminal.font_size`); `None` for unknown keys.
    ///
    /// Read from the typed settings, so it is the effective value (defaults included).
    pub fn value(&self, key: &str) -> Option<SettingValue> {
        let def = find_setting(key)?;
        let table = toml::Value::try_from(self).ok()?;
        let v = table.get(def.section())?.get(def.name())?;
        Some(match (v, def.kind) {
            // The typed settings hold f32: back to the shortest decimal text (1.1, not 1.100000023).
            (toml::Value::Float(f), _) => SettingValue::from(*f as f32),
            (toml::Value::Integer(i), Kind::Float { .. }) => SettingValue::Float(*i as f64),
            (toml::Value::Integer(i), _) => SettingValue::Int(*i),
            (toml::Value::Boolean(b), _) => SettingValue::Bool(*b),
            (toml::Value::String(s), _) => SettingValue::Text(s.clone()),
            _ => return None,
        })
    }
}

/// Checks `value` against the schema (type, range, choice); the complaint on failure.
pub fn validate_setting(table: &str, key: &str, value: &SettingValue) -> Result<(), ConfigIssue> {
    let def = def_for(table, key)?;
    match check_value(def, &value.to_toml_value()) {
        None => Ok(()),
        Some(msg) => Err(ConfigIssue::new("", msg)),
    }
}

fn setting_spec<'a>(table: &'a str, key: &'a str) -> KeySpec<'a> {
    KeySpec {
        table,
        name: key,
        repr: key.to_string(),
    }
}

/// Sets `table.key` in `settings.toml` (e.g. `"terminal"`, `"font_size"`).
///
/// The value is checked against the schema first. Comments and order of the file stay; the
/// commented template of the example file is replaced in place; a missing file is created from
/// the example file. Fails (and writes nothing) if the existing file is invalid.
pub fn set_setting(
    paths: &Paths,
    table: &str,
    key: &str,
    value: impl Into<SettingValue>,
) -> Result<(), ConfigIssue> {
    let value = value.into();
    let def = def_for(table, key)?;
    validate_setting(table, key, &value).map_err(|mut e| {
        e.file = paths.settings_file();
        e
    })?;
    let v = value.to_edit_value(def);
    edit_settings(paths, |src| {
        set_key(src, &setting_spec(table, key), v).map(Some)
    })
    .map(|_| ())
}

/// Resets `table.key` to its default: the active line becomes the commented template with the
/// default value again (or is removed if the file has no template for it). `true` if the file
/// changed.
pub fn reset_setting(paths: &Paths, table: &str, key: &str) -> Result<bool, ConfigIssue> {
    let def = def_for(table, key)?;
    if !paths.settings_file().is_file() {
        return Ok(false);
    }
    let template = format!("# {} = {}", def.name(), def.default.to_toml());
    // The comment above the template, in the language the file was created in.
    let markers = allowed_markers(def);
    edit_settings(paths, |src| {
        clear_key(src, &setting_spec(table, key), &markers, &template)
    })
}

fn keybinding_spec(action: &str) -> KeySpec<'_> {
    KeySpec {
        table: "keybindings",
        name: action,
        repr: format!("\"{action}\""),
    }
}

fn known_action(action: &str) -> Result<crate::keymap::ActionDef, ConfigIssue> {
    action_defs()
        .into_iter()
        .find(|a| a.id == action)
        .ok_or_else(|| ConfigIssue::new("", m::unknown_action_shortcut(action)))
}

/// Sets the key bindings of `action` (replacing the defaults). An empty list switches the action
/// off on purpose (written as `[]`, different from "not set = default").
pub fn set_keybinding(paths: &Paths, action: &str, chords: &[String]) -> Result<(), ConfigIssue> {
    known_action(action)?;
    for c in chords {
        c.parse::<Chord>()
            .map_err(|e| ConfigIssue::new(paths.settings_file(), m::bad_shortcut(e.text(), c)))?;
    }
    let array: Array = chords.iter().map(String::as_str).collect();
    let spec = keybinding_spec(action);
    edit_settings(paths, |src| {
        set_key(src, &spec, Value::Array(array)).map(Some)
    })
    .map(|_| ())
}

/// Removes the own binding of `action` (the default applies again). `true` if the file changed.
pub fn reset_keybinding(paths: &Paths, action: &str) -> Result<bool, ConfigIssue> {
    let def = known_action(action)?;
    if !paths.settings_file().is_file() {
        return Ok(false);
    }
    let list: Vec<String> = def.defaults.iter().map(|d| format!("{d:?}")).collect();
    let template = format!("# \"{}\" = [{}]", action, list.join(", "));
    // The description above the template, in the language the file was created in.
    let markers = def.description_markers();
    let spec = keybinding_spec(action);
    edit_settings(paths, |src| clear_key(src, &spec, &markers, &template))
}

fn rdp_route_spec(action: &str) -> KeySpec<'_> {
    KeySpec {
        table: crate::settings::RDP_SHORTCUTS,
        name: action,
        repr: format!("\"{action}\""),
    }
}

/// Sets where the shortcuts of `action` go while an RDP block has the focus (`[rdp_shortcuts]`).
/// Comments and order of the file stay.
pub fn set_rdp_route(paths: &Paths, action: &str, route: RdpRoute) -> Result<(), ConfigIssue> {
    known_action(action)?;
    let spec = rdp_route_spec(action);
    edit_settings(paths, |src| {
        set_key(src, &spec, Value::from(route.as_str())).map(Some)
    })
    .map(|_| ())
}

/// Removes the own route of `action` (the default applies again). `true` if the file changed.
pub fn reset_rdp_route(paths: &Paths, action: &str) -> Result<bool, ConfigIssue> {
    known_action(action)?;
    if !paths.settings_file().is_file() {
        return Ok(false);
    }
    let spec = rdp_route_spec(action);
    // No template line per action in the example file: the line goes.
    edit_settings(paths, |src| clear_key(src, &spec, &[], ""))
}

fn string_array<'a>(items: impl IntoIterator<Item = &'a String>) -> Array {
    items.into_iter().map(String::as_str).collect()
}

fn fill_profile(t: &mut Table, p: &ShellProfileDef) {
    let text = |s: &Option<String>| s.as_deref().map(Value::from);
    set_field(t, "id", Some(Value::from(p.id.as_str())));
    set_field(t, "name", text(&p.name));
    set_field(t, "program", Some(Value::from(p.program.as_str())));
    set_field(
        t,
        "args",
        (!p.args.is_empty()).then(|| Value::Array(string_array(&p.args))),
    );
    set_field(t, "cwd", text(&p.cwd));
    let env = (!p.env.is_empty()).then(|| {
        let mut it = InlineTable::new();
        for (k, v) in &p.env {
            it.insert(k, Value::from(v.as_str()));
        }
        Value::InlineTable(it)
    });
    set_field(t, "env", env);
    set_field(t, "admin", p.admin.then(|| Value::from(true)));
}

/// Adds the shell profile or replaces the one with the same `id` (in place, keeping the comments
/// around it).
pub fn upsert_shell_profile(paths: &Paths, profile: &ShellProfileDef) -> Result<(), ConfigIssue> {
    if profile.id.trim().is_empty() || profile.program.trim().is_empty() {
        return Err(ConfigIssue::new(
            paths.settings_file(),
            m::profile_incomplete(),
        ));
    }
    edit_settings(paths, |src| {
        let mut doc = parse_doc(src, Path::new(""))?;
        let existing = doc
            .get_mut("shell")
            .and_then(Item::as_table_like_mut)
            .and_then(|t| t.get_mut("profiles"))
            .and_then(Item::as_array_of_tables_mut)
            .and_then(|list| {
                let i = list.iter().position(|t| {
                    t.get("id").and_then(Item::as_str) == Some(profile.id.as_str())
                })?;
                list.get_mut(i)
            });
        if let Some(t) = existing {
            fill_profile(t, profile);
            return Ok(Some(same_eol(src, doc.to_string())));
        }
        // New profile: append a `[[shell.profiles]]` block at the end of the file (a block
        // inserted by the editor right below `[shell]` would split that section's comments).
        let mut t = Table::new();
        fill_profile(&mut t, profile);
        let out = append_array_table(src, &["shell", "profiles"], t);
        Ok(Some(out))
    })
    .map(|_| ())
}

/// Removes the shell profile with this `id`; `true` if there was one.
pub fn remove_shell_profile(paths: &Paths, id: &str) -> Result<bool, ConfigIssue> {
    if !paths.settings_file().is_file() {
        return Ok(false);
    }
    edit_settings(paths, |src| {
        let mut doc = parse_doc(src, Path::new(""))?;
        let Some(shell) = doc.get_mut("shell").and_then(Item::as_table_like_mut) else {
            return Ok(None);
        };
        let Some(list) = shell
            .get_mut("profiles")
            .and_then(Item::as_array_of_tables_mut)
        else {
            return Ok(None);
        };
        let Some(i) = list
            .iter()
            .position(|t| t.get("id").and_then(Item::as_str) == Some(id))
        else {
            return Ok(None);
        };
        list.remove(i);
        if list.is_empty() {
            shell.remove("profiles");
        }
        Ok(Some(same_eol(src, doc.to_string())))
    })
}

/// Sets `shell.default` (the ID of the profile for new terminals).
pub fn set_default_shell(paths: &Paths, id: &str) -> Result<(), ConfigIssue> {
    if id.trim().is_empty() {
        return Err(ConfigIssue::new(
            paths.settings_file(),
            m::default_shell_needs_id(),
        ));
    }
    set_setting(paths, "shell", "default", id)
}

#[cfg(test)]
#[path = "settings_edit_tests.rs"]
mod tests;
