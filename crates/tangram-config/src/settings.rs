//! `settings.toml`: typed settings, validation against the schema, example file generation.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use tangram_i18n::t::{config_example as x, config_issue as m};
use tangram_i18n::{Lang, Text};

use crate::error::{ConfigIssue, find_key_line, line_col, syntax_error};
use crate::keymap::{RdpRoute, action_defs};
use crate::schema::{self, Kind, settings_schema};

/// Shape of the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CursorShape {
    /// A filled block.
    #[default]
    Block,
    /// A line under the character.
    Underline,
    /// A thin vertical line.
    Beam,
}

/// `[terminal]`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalSettings {
    /// Name of the font family.
    pub font_family: String,
    /// Font size in points.
    pub font_size: f32,
    /// Line height as a factor of the font size.
    pub line_height: f32,
    /// Number of lines that can be scrolled back to.
    pub scrollback_lines: u32,
    /// Copy the selection to the clipboard as soon as it is made.
    pub copy_on_select: bool,
    /// Ctrl+C copies the selection (and clears it); without a selection it goes to the shell.
    pub ctrl_c_copies: bool,
    /// Name of the colour scheme.
    pub theme: String,
    /// Shape of the cursor.
    pub cursor_shape: CursorShape,
    /// Whether the cursor blinks.
    pub cursor_blink: bool,
    /// Shell integration: report the working directory (OSC 7) from the prompt.
    pub shell_integration: bool,
    /// Prompt marks (OSC 133) for the detection of running commands.
    pub prompt_marks: bool,
    /// Paste protection: ask before pasting text with line breaks or control characters.
    pub paste_protection: bool,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            font_family: schema::DEFAULT_FONT_FAMILY.to_string(),
            font_size: schema::DEFAULT_FONT_SIZE,
            line_height: schema::DEFAULT_LINE_HEIGHT,
            scrollback_lines: schema::DEFAULT_SCROLLBACK,
            copy_on_select: false,
            ctrl_c_copies: true,
            theme: schema::DEFAULT_THEME.to_string(),
            cursor_shape: CursorShape::Block,
            cursor_blink: true,
            shell_integration: true,
            prompt_marks: true,
            paste_protection: true,
        }
    }
}

/// A shell profile as written in `[[shell.profiles]]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellProfileDef {
    /// Unique ID; an ID of a built-in profile overrides it.
    pub id: String,
    /// Display name (default: the ID).
    #[serde(default)]
    pub name: Option<String>,
    /// Program to start (name in PATH or full path).
    pub program: String,
    /// Arguments of the program.
    #[serde(default)]
    pub args: Vec<String>,
    /// Start folder (default: user's home).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Additional environment variables.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Always start this profile as administrator (Windows). Written only when set.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub admin: bool,
}

/// `[shell]`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellSettings {
    /// ID of the default profile.
    pub default: String,
    /// The profiles of the user; same ID as a detected profile overrides it.
    pub profiles: Vec<ShellProfileDef>,
}

impl Default for ShellSettings {
    fn default() -> Self {
        Self {
            default: schema::DEFAULT_SHELL.to_string(),
            profiles: Vec::new(),
        }
    }
}

/// `[window]`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSettings {
    /// Language of the UI.
    pub language: UiLanguage,
    /// Global zoom factor.
    pub zoom: f32,
    /// Initial window size in pixels.
    pub width: u32,
    /// Initial window height in pixels at 100 % scaling.
    pub height: u32,
    /// When closing a terminal block (also with its tab or window) asks first.
    pub confirm_close_terminal: CloseTerminalGuard,
    /// Restore windows, tabs, blocks and terminal text from the last run at start.
    pub restore_session: bool,
    /// Restored SSH and RDP blocks connect by themselves at start (without asking); off: they wait for a
    /// click or Enter, and nothing connects before.
    pub connect_on_start: bool,
    /// Name of the app design (colours of the UI): built in or `app-themes/<Name>.toml`.
    pub app_theme: String,
    /// Accent colour of the UI, `#rrggbb`, overriding the accent of the app design; empty (the
    /// default) or the old default `#f58a2a`: the design's accent.
    pub accent_color: String,
    /// Share of the block area a magnified block takes (0.5..=1.0; `f64` so the default
    /// is written exactly).
    pub magnified_block_size: f64,
    /// Blur radius of the other blocks behind a magnified block, in points.
    pub magnified_block_blur: u32,
    /// Opacity of the background of a magnified terminal (0.0..=1.0).
    pub magnified_block_opacity: f64,
    /// Width of the edge strip of a block (percent of its width/height, 10..=40) where a
    /// dragged block docks; the middle is a small swap square and a dead zone.
    pub dock_edge_percent: u32,
    /// Translucent windows allowed (default off: opaque windows, no composition swap
    /// chain). Read once at program start; opacity and blur only work while it was on then.
    pub transparent: bool,
    /// Opacity of the window and terminal backgrounds in percent (0..=100; 100 = opaque).
    pub background_opacity: u32,
    /// Blurred desktop behind a translucent window (Windows Acrylic, Windows 11 22H2+).
    pub background_blur: bool,
    /// What starting the program does while it already runs.
    pub second_start: SecondStart,
    /// New blocks open in the tab of their connection instead of next to the active block
    /// On by default; a connection can override this (`open_in_tab` of `connections.toml`).
    pub new_blocks_in_tabs: bool,
    /// Opening, editing and "Als Log öffnen" in a directory block put the file into a file block of
    /// the connection (as a tab) instead of on top of the directory in the same block.
    pub files_in_new_block: bool,
    /// Files opened from now on start with line wrapping in the editor and the text views (the log
    /// and stream views); a file whose state is remembered keeps its own choice.
    pub wrap_by_default: bool,
    /// The list of "Verwalten" in the connections block is one flat list (a connection with several tags once, the
    /// tags as chips) instead of sections per tag. The toggle of the block writes it.
    pub connections_flat: bool,
    /// Sessions of PuTTY and SuperPuTTY appear in the connection lists (read only, read in the background).
    pub putty_sessions: bool,
    /// Folder of SuperPuTTY's `Sessions.XML` (or the file itself); empty: found by itself (SuperPuTTY's own
    /// setting, else `Documents\SuperPuTTY`). Only a folder set here may be on another computer.
    pub superputty_folder: String,
}

/// `window.language`: language of the UI, error messages and command line output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum UiLanguage {
    /// The language of the system (Windows display language): German → German, else English.
    #[default]
    Auto,
    /// German.
    De,
    /// English.
    En,
}

/// `window.second_start`: what a start of the program (start menu, double click, without
/// arguments) does while an instance of the same configuration runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SecondStart {
    /// The last active main window of the running instance comes to the front.
    #[default]
    Focus,
    /// The running instance opens a new window (saved with its session).
    NewWindow,
    /// A second instance that does not save its state (as in older versions).
    ReadOnly,
}

/// `window.confirm_close_terminal`: when closing a terminal
/// block asks first. A terminal whose shell has ended never asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum CloseTerminalGuard {
    /// Never ask (unsaved files and detached windows are still asked for).
    Never,
    /// Ask if a program runs in the shell (its input line is not free).
    #[default]
    Running,
    /// Ask for every terminal whose shell still runs.
    Always,
}

/// The old switch `window.confirm_close_running` (bool, used by older versions). Still read so that an
/// old file loads without a warning: `false` means [`CloseTerminalGuard::Never`] as long as
/// the new key is not set; `true` was the default and changes nothing.
pub(crate) const LEGACY_CONFIRM_CLOSE: &str = "confirm_close_running";

impl Default for WindowSettings {
    fn default() -> Self {
        Self {
            language: UiLanguage::Auto,
            zoom: schema::DEFAULT_ZOOM,
            width: schema::DEFAULT_WIDTH,
            height: schema::DEFAULT_HEIGHT,
            confirm_close_terminal: CloseTerminalGuard::Running,
            restore_session: true,
            connect_on_start: true,
            app_theme: crate::app_theme::DEFAULT_APP_THEME.to_owned(),
            accent_color: String::new(),
            magnified_block_size: schema::DEFAULT_MAGNIFIED_SIZE,
            magnified_block_blur: schema::DEFAULT_MAGNIFIED_BLUR,
            magnified_block_opacity: schema::DEFAULT_MAGNIFIED_OPACITY,
            dock_edge_percent: schema::DEFAULT_DOCK_EDGE_PERCENT,
            transparent: false,
            background_opacity: schema::DEFAULT_BACKGROUND_OPACITY,
            background_blur: false,
            second_start: SecondStart::Focus,
            new_blocks_in_tabs: true,
            files_in_new_block: true,
            wrap_by_default: true,
            connections_flat: false,
            putty_sessions: true,
            superputty_folder: String::new(),
        }
    }
}

/// Side of the window the sidebar is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SidebarSide {
    /// On the left edge.
    Left,
    /// On the right edge.
    #[default]
    Right,
}

/// `[sidebar]`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarSettings {
    /// Show the sidebar.
    pub visible: bool,
    /// Which edge the sidebar is on.
    pub side: SidebarSide,
    /// Icon and label (`true`) or icon only (`false`).
    pub labels: bool,
}

impl Default for SidebarSettings {
    fn default() -> Self {
        Self {
            visible: true,
            side: SidebarSide::Right,
            labels: true,
        }
    }
}

/// `[system]`: the disk panels of the "System" block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemSettings {
    /// Show network file systems in the disk list.
    pub show_network_fs: bool,
    /// Mount points that are not listed: patterns separated by `;` (`*` any text, `?` one character).
    pub disk_hide: String,
    /// From this fill level (percent) a disk is shown in the warning colour.
    pub disk_warn: u32,
    /// From this fill level (percent) a disk is shown in the error colour.
    pub disk_crit: u32,
}

impl Default for SystemSettings {
    fn default() -> Self {
        Self {
            show_network_fs: true,
            disk_hide: String::new(),
            disk_warn: schema::DEFAULT_DISK_WARN,
            disk_crit: schema::DEFAULT_DISK_CRIT,
        }
    }
}

/// The complete content of `settings.toml`; missing values are the defaults.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// `[terminal]`.
    pub terminal: TerminalSettings,
    /// `[shell]`.
    pub shell: ShellSettings,
    /// `[window]`.
    pub window: WindowSettings,
    /// `[sidebar]`.
    pub sidebar: SidebarSettings,
    /// `[system]`.
    pub system: SystemSettings,
    /// User key bindings: action ID to list of shortcut texts (empty list disables the action).
    pub keybindings: BTreeMap<String, Vec<String>>,
    /// Where shortcuts go while an RDP block has the focus: action ID to route; actions
    /// not listed use [`RdpRoute::default_for`].
    pub rdp_shortcuts: BTreeMap<String, RdpRoute>,
}

/// The text without a leading UTF-8 byte order mark.
pub(crate) fn strip_bom(src: &str) -> &str {
    src.strip_prefix('\u{feff}').unwrap_or(src)
}

fn type_name(v: &toml::Value) -> Text {
    match v {
        toml::Value::String(_) => m::type_text(),
        toml::Value::Integer(_) | toml::Value::Float(_) => m::type_number(),
        toml::Value::Boolean(_) => m::type_bool(),
        toml::Value::Datetime(_) => m::type_date(),
        toml::Value::Array(_) => m::type_list(),
        toml::Value::Table(_) => m::type_table(),
    }
}

/// A found value for a message: scalars as written, other values by their type.
fn value_text(v: &toml::Value) -> Text {
    match v {
        toml::Value::String(s) => Text::data(format!("\"{s}\"")),
        toml::Value::Integer(i) => Text::data(i.to_string()),
        toml::Value::Float(f) => Text::data(f.to_string()),
        toml::Value::Boolean(b) => Text::data(b.to_string()),
        other => type_name(other),
    }
}

/// Checks one value against its definition; returns the complaint.
pub(crate) fn check_value(def: &schema::SettingDef, v: &toml::Value) -> Option<Text> {
    let bad = |expected: Text| Some(m::must_be(expected, value_text(v), def.key));
    match (def.kind, v) {
        (Kind::Bool, toml::Value::Boolean(_)) | (Kind::Text, toml::Value::String(_)) => None,
        (Kind::Bool, _) => bad(m::expect_bool()),
        (Kind::Text, _) => bad(m::expect_text()),
        (Kind::Int { min, max }, toml::Value::Integer(i)) => {
            (!(min..=max).contains(i)).then(|| m::must_be(m::expect_int(max, min), i, def.key))
        }
        (Kind::Int { min, max }, _) => bad(m::expect_int(max, min)),
        (Kind::Float { min, max }, toml::Value::Float(_) | toml::Value::Integer(_)) => {
            let f = match v {
                toml::Value::Float(f) => *f,
                toml::Value::Integer(i) => *i as f64,
                _ => return None,
            };
            (!(f >= min && f <= max)).then(|| m::must_be(m::expect_float(max, min), f, def.key))
        }
        (Kind::Float { min, max }, _) => bad(m::expect_float(max, min)),
        (Kind::Choice(c), toml::Value::String(s)) if c.contains(&s.as_str()) => None,
        (Kind::Choice(c), _) => bad(m::expect_choice(c.join(", "))),
        // Empty: not set (for `window.accent_color`: the accent of the app design).
        (Kind::Color, toml::Value::String(s)) if s.trim().is_empty() => None,
        (Kind::Color, toml::Value::String(s)) if crate::theme::Rgb::from_hex(s).is_some() => None,
        (Kind::Color, _) => bad(m::expect_color()),
    }
}

const SECTIONS: &[&str] = &[
    "terminal",
    "shell",
    "window",
    "sidebar",
    "system",
    "keybindings",
    RDP_SHORTCUTS,
];

/// Section of the shortcut routes for RDP blocks.
pub(crate) const RDP_SHORTCUTS: &str = "rdp_shortcuts";

impl Settings {
    /// Parses and validates the text of a `settings.toml`.
    ///
    /// Returns the settings plus warnings (unknown keys). Any invalid value is an error with
    /// file, line and a message.
    pub fn parse(src: &str, file: &Path) -> Result<(Self, Vec<ConfigIssue>), ConfigIssue> {
        // Editors (and PowerShell 5.1 `Set-Content -Encoding UTF8`) may write a UTF-8 BOM; it
        // would hide the first section header from the line lookup.
        let src = strip_bom(src);
        let table: toml::Table = src.parse().map_err(|e: toml::de::Error| {
            syntax_error(file, src, e.span().map(|s| s.start), e.message())
        })?;

        // Range and type checks with our own messages.
        for def in settings_schema() {
            let Some(v) = table
                .get(def.section())
                .and_then(toml::Value::as_table)
                .and_then(|t| t.get(def.name()))
            else {
                continue;
            };
            if let Some(msg) = check_value(def, v) {
                return Err(ConfigIssue::at_line(
                    file,
                    find_key_line(src, &[def.section(), def.name()]),
                    msg,
                ));
            }
        }

        // Routes of shortcuts for RDP blocks: our own message instead of serde's.
        if let Some(routes) = table.get(RDP_SHORTCUTS).and_then(toml::Value::as_table) {
            for (action, v) in routes {
                if v.as_str().and_then(RdpRoute::parse).is_none() {
                    return Err(ConfigIssue::at_line(
                        file,
                        find_key_line(src, &[RDP_SHORTCUTS, action]),
                        m::bad_rdp_route(value_text(v), format!("{RDP_SHORTCUTS}.\"{action}\"")),
                    ));
                }
            }
        }

        // Structure (profiles, keybindings, tables as tables) with the typed deserializer.
        let mut settings: Self = toml::from_str(src).map_err(|e| {
            let (line, column) = e.span().map_or((None, None), |s| {
                let (l, c) = line_col(src, s.start);
                (Some(l), Some(c))
            });
            ConfigIssue {
                file: file.to_path_buf(),
                line,
                column,
                message: m::invalid_value(e.message()),
            }
        })?;

        settings.validate_profiles(src, file)?;
        settings.apply_legacy(&table);

        let mut warnings = Vec::new();
        settings.collect_unknown_keys(&table, src, file, &mut warnings);
        Ok((settings, warnings))
    }

    fn validate_profiles(&self, src: &str, file: &Path) -> Result<(), ConfigIssue> {
        let mut seen: Vec<&str> = Vec::new();
        for p in &self.shell.profiles {
            let line = find_key_line(src, &["shell", "profiles", "id"]);
            if p.id.trim().is_empty() || p.program.trim().is_empty() {
                return Err(ConfigIssue::at_line(file, line, m::profile_incomplete()));
            }
            if seen.contains(&p.id.as_str()) {
                return Err(ConfigIssue::at_line(file, line, m::profile_twice(&p.id)));
            }
            seen.push(&p.id);
        }
        Ok(())
    }

    /// Old keys that are still understood (see [`LEGACY_CONFIRM_CLOSE`]).
    fn apply_legacy(&mut self, table: &toml::Table) {
        let window = table.get("window").and_then(toml::Value::as_table);
        let new_key_set = window.is_some_and(|w| w.contains_key("confirm_close_terminal"));
        let old = window
            .and_then(|w| w.get(LEGACY_CONFIRM_CLOSE))
            .and_then(toml::Value::as_bool);
        if old == Some(false) && !new_key_set {
            self.window.confirm_close_terminal = CloseTerminalGuard::Never;
        }
    }

    fn collect_unknown_keys(
        &self,
        table: &toml::Table,
        src: &str,
        file: &Path,
        out: &mut Vec<ConfigIssue>,
    ) {
        let mut warn = |path: &[&str], what: Text| {
            out.push(ConfigIssue::at_line(file, find_key_line(src, path), what));
        };
        for (section, value) in table {
            if !SECTIONS.contains(&section.as_str()) {
                warn(&[section], m::unknown_section(section));
                continue;
            }
            let Some(inner) = value.as_table() else {
                continue;
            };
            if section == "keybindings" {
                continue; // action IDs are checked by the key map
            }
            if section == RDP_SHORTCUTS {
                let defs = action_defs();
                for action in inner.keys() {
                    if !defs.iter().any(|d| &d.id == action) {
                        warn(
                            &[section, action],
                            m::unknown_action_in(action, RDP_SHORTCUTS),
                        );
                    }
                }
                continue;
            }
            for key in inner.keys() {
                // The old bool is read as long as it is a bool (`apply_legacy`).
                let legacy = section == "window"
                    && key == LEGACY_CONFIRM_CLOSE
                    && inner.get(key).is_some_and(toml::Value::is_bool);
                let known = legacy
                    || (section == "shell" && key == "profiles")
                    || settings_schema()
                        .iter()
                        .any(|d| d.section() == section && d.name() == key);
                if !known {
                    warn(
                        &[section, key],
                        m::unknown_setting(format!("{section}.{key}")),
                    );
                }
            }
        }
    }

    /// Generates the commented example `settings.toml` in the current language: every setting with
    /// description, allowed values and default as comment. Only values the user sets (uncomments) take
    /// effect. Keys and values stay the same in every language.
    pub fn example_file() -> String {
        let mut s = String::new();
        push_comment(&mut s, &x::settings_header());
        let mut section = "";
        for def in settings_schema() {
            if def.section() != section {
                section = def.section();
                s.push_str(&format!("\n[{section}]\n"));
            }
            s.push('\n');
            push_comment(&mut s, &def.description());
            push_comment(&mut s, &x::allowed(def.allowed_text()));
            s.push_str(&format!("# {} = {}\n", def.name(), def.default.to_toml()));
            if def.key == "shell.default" {
                s.push('\n');
                push_comment(&mut s, &x::shell_profiles());
            }
        }
        s.push_str("\n[keybindings]\n");
        push_comment(&mut s, &x::keybindings_intro());
        for a in action_defs() {
            let list: Vec<String> = a.defaults.iter().map(|d| format!("{d:?}")).collect();
            s.push_str(&format!(
                "\n# {}\n# \"{}\" = [{}]\n",
                a.description().resolve(),
                a.id,
                list.join(", ")
            ));
        }
        s.push_str(&format!("\n[{RDP_SHORTCUTS}]\n"));
        push_comment(&mut s, &x::rdp_shortcuts_intro());
        s
    }
}

/// Appends `text` (current language) as comment lines: `# ` before every line, `#` for an empty one.
pub(crate) fn push_comment(out: &mut String, text: &Text) {
    for line in text.resolve().lines() {
        if line.is_empty() {
            out.push_str("#\n");
        } else {
            out.push_str("# ");
            out.push_str(line);
            out.push('\n');
        }
    }
}

/// The comment line `# Allowed: …` above the template of a setting, in every language an example file may
/// have been created in (for finding the template again, `reset_setting`).
pub(crate) fn allowed_markers(def: &schema::SettingDef) -> Vec<String> {
    [Lang::En, Lang::De]
        .into_iter()
        .map(|l| format!("# {}", x::allowed(def.allowed_text()).resolve_in(l)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::DefaultValue;

    fn parse(src: &str) -> Result<(Settings, Vec<ConfigIssue>), ConfigIssue> {
        Settings::parse(src, Path::new("settings.toml"))
    }

    fn value_at<'a>(t: &'a toml::Table, key: &str) -> &'a toml::Value {
        let (s, n) = key.split_once('.').unwrap();
        &t[s].as_table().unwrap()[n]
    }

    #[test]
    fn schema_defaults_match_typed_defaults() {
        let t = toml::Table::try_from(Settings::default()).unwrap();
        for def in settings_schema() {
            let v = value_at(&t, def.key);
            match (def.default, v) {
                (DefaultValue::Bool(a), toml::Value::Boolean(b)) => {
                    assert_eq!(a, *b, "{}", def.key)
                }
                (DefaultValue::Int(a), toml::Value::Integer(b)) => assert_eq!(a, *b, "{}", def.key),
                (DefaultValue::Float(a), toml::Value::Float(b)) => assert_eq!(a, *b, "{}", def.key),
                (DefaultValue::Text(a), toml::Value::String(b)) => assert_eq!(a, b, "{}", def.key),
                (d, v) => panic!("{}: {d:?} vs {v:?}", def.key),
            }
        }
    }

    #[test]
    fn language_is_read_with_its_default() {
        let (s, _) = parse(
            "[window]
zoom = 1.0
",
        )
        .unwrap();
        assert_eq!(s.window.language, UiLanguage::Auto);
        for (text, want) in [
            ("auto", UiLanguage::Auto),
            ("de", UiLanguage::De),
            ("en", UiLanguage::En),
        ] {
            let (s, _) = parse(&format!(
                "[window]
language = \"{text}\"
"
            ))
            .unwrap();
            assert_eq!(s.window.language, want, "{text}");
            assert_eq!(
                s.value("window.language"),
                Some(crate::SettingValue::Text(text.to_owned()))
            );
        }
        let e = parse(
            "[window]
language = \"fr\"
",
        )
        .unwrap_err();
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("auto, de, en"),
            "{}",
            e.message.resolve_in(tangram_i18n::Lang::De)
        );
    }

    #[test]
    fn second_start_is_read_with_its_default() {
        // Old files without the key: the running window comes to the front.
        let (s, _) = parse("[window]\nzoom = 1.0\n").unwrap();
        assert_eq!(s.window.second_start, SecondStart::Focus);
        for (text, want) in [
            ("focus", SecondStart::Focus),
            ("new-window", SecondStart::NewWindow),
            ("read-only", SecondStart::ReadOnly),
        ] {
            let (s, _) = parse(&format!("[window]\nsecond_start = \"{text}\"\n")).unwrap();
            assert_eq!(s.window.second_start, want, "{text}");
            assert_eq!(
                s.value("window.second_start"),
                Some(crate::SettingValue::Text(text.to_owned()))
            );
        }
        let e = parse("[window]\nsecond_start = \"zweite\"\n").unwrap_err();
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("focus, new-window, read-only"),
            "{}",
            e.message.resolve_in(tangram_i18n::Lang::De)
        );
    }

    #[test]
    fn close_terminal_guard_is_read_with_its_default() {
        let (s, w) = parse("[window]\nzoom = 1.0\n").unwrap();
        assert_eq!(s.window.confirm_close_terminal, CloseTerminalGuard::Running);
        assert!(w.is_empty());
        for (text, want) in [
            ("never", CloseTerminalGuard::Never),
            ("running", CloseTerminalGuard::Running),
            ("always", CloseTerminalGuard::Always),
        ] {
            let src = format!("[window]\nconfirm_close_terminal = \"{text}\"\n");
            let (s, _) = parse(&src).unwrap();
            assert_eq!(s.window.confirm_close_terminal, want, "{text}");
            assert_eq!(
                s.value("window.confirm_close_terminal"),
                Some(crate::SettingValue::Text(text.to_owned()))
            );
        }
        let e = parse("[window]\nconfirm_close_terminal = \"oft\"\n").unwrap_err();
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("never, running, always"),
            "{}",
            e.message.resolve_in(tangram_i18n::Lang::De)
        );
    }

    #[test]
    fn old_confirm_switch_is_still_understood() {
        // Files from an older version: `false` keeps not asking, `true` is the default.
        let (s, w) = parse("[window]\nconfirm_close_running = false\n").unwrap();
        assert_eq!(s.window.confirm_close_terminal, CloseTerminalGuard::Never);
        assert!(w.is_empty(), "no warning for the old key: {w:?}");
        let (s, w) = parse("[window]\nconfirm_close_running = true\n").unwrap();
        assert_eq!(s.window.confirm_close_terminal, CloseTerminalGuard::Running);
        assert!(w.is_empty());
        // The new key wins.
        let src = "[window]\nconfirm_close_running = false\nconfirm_close_terminal = \"always\"\n";
        let (s, _) = parse(src).unwrap();
        assert_eq!(s.window.confirm_close_terminal, CloseTerminalGuard::Always);
        // Not a bool: ignored with a warning.
        let (s, w) = parse("[window]\nconfirm_close_running = 1\n").unwrap();
        assert_eq!(s.window.confirm_close_terminal, CloseTerminalGuard::Running);
        assert_eq!(w.len(), 1);
    }

    #[test]
    fn empty_file_gives_defaults() {
        let (s, w) = parse("").unwrap();
        assert_eq!(s, Settings::default());
        assert!(w.is_empty());
    }

    #[test]
    fn values_override_defaults() {
        let (s, _) = parse(
            r#"
            [terminal]
            font_size = 16
            theme = "Nord"
            cursor_shape = "beam"
            [window]
            zoom = 1.25
            restore_session = false
            connect_on_start = false
            [keybindings]
            "tab:new" = ["Ctrl+T"]
            "#,
        )
        .unwrap();
        assert_eq!(s.terminal.font_size, 16.0);
        assert_eq!(s.terminal.theme, "Nord");
        assert_eq!(s.terminal.cursor_shape, CursorShape::Beam);
        assert_eq!(s.terminal.scrollback_lines, 10_000);
        assert_eq!(s.window.zoom, 1.25);
        assert!(!s.window.restore_session);
        assert!(!s.window.connect_on_start);
        assert_eq!(s.keybindings["tab:new"], vec!["Ctrl+T"]);
    }

    #[test]
    fn profiles_are_read() {
        let (s, _) = parse(
            r#"
            [shell]
            default = "wsl"
            [[shell.profiles]]
            id = "wsl"
            program = "wsl.exe"
            args = ["-d", "Ubuntu"]
            env = { A = "b" }
            "#,
        )
        .unwrap();
        assert_eq!(s.shell.default, "wsl");
        assert_eq!(s.shell.profiles.len(), 1);
        assert_eq!(s.shell.profiles[0].args, vec!["-d", "Ubuntu"]);
        assert_eq!(s.shell.profiles[0].env["A"], "b");
    }

    #[test]
    fn syntax_error_has_line_and_column() {
        let e = parse("[terminal]\nfont_size = = 3\n").unwrap_err();
        assert_eq!(e.line, Some(2));
        assert!(e.column.is_some());
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("Syntaxfehler")
        );
        assert!(e.to_string().contains("line 2"));
        assert!(
            e.text()
                .resolve_in(tangram_i18n::Lang::De)
                .contains("Zeile 2, Spalte ")
        );
    }

    #[test]
    fn wrong_type_and_range_name_key_and_line() {
        let e = parse("[terminal]\n\nfont_size = \"groß\"\n").unwrap_err();
        assert_eq!(e.line, Some(3));
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("terminal.font_size"),
            "{}",
            e.message.resolve_in(tangram_i18n::Lang::De)
        );

        let e = parse("[terminal]\nfont_size = 500\n").unwrap_err();
        assert_eq!(e.line, Some(2));
        assert!(
            e.message.resolve_in(tangram_i18n::Lang::De).contains("6")
                && e.message.resolve_in(tangram_i18n::Lang::De).contains("72")
        );

        let e = parse("[terminal]\ncursor_shape = \"dreieck\"\n").unwrap_err();
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("block")
        );

        let e = parse("[window]\nconfirm_close_terminal = true\n").unwrap_err();
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("never, running, always"),
            "{}",
            e.message.resolve_in(tangram_i18n::Lang::De)
        );

        let e = parse("[terminal]\nscrollback_lines = 1.5\n").unwrap_err();
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("ganze Zahl")
        );

        let e = parse("[window]\naccent_color = \"orange\"\n").unwrap_err();
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("#rrggbb"),
            "{}",
            e.message.resolve_in(tangram_i18n::Lang::De)
        );
        let e = parse("[window]\naccent_color = 5\n").unwrap_err();
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("#rrggbb"),
            "{}",
            e.message.resolve_in(tangram_i18n::Lang::De)
        );
        let (s, _) = parse("[window]\naccent_color = \"#00ff00\"\n").unwrap();
        assert_eq!(s.window.accent_color, "#00ff00");
        // empty: the accent of the app design
        let (s, w) = parse("[window]\naccent_color = \"\"\n").unwrap();
        assert!(s.window.accent_color.is_empty() && w.is_empty());
    }

    #[test]
    fn window_background_defaults_and_bounds() {
        // Defaults: opaque, no blur (looks as in older versions).
        let w = Settings::default().window;
        assert_eq!(w.background_opacity, 100);
        assert!(!w.background_blur);
        // Opaque windows unless switched on; an old file with an opacity below 100 but
        // without the switch stays opaque.
        assert!(!w.transparent);
        let (s, w) = parse(
            "[window]
background_opacity = 40
",
        )
        .unwrap();
        assert!(!s.window.transparent && w.is_empty());
        let (s, _) = parse(
            "[window]
transparent = true
",
        )
        .unwrap();
        assert!(s.window.transparent);
        // Both ends of the range are allowed.
        for v in [0, 55, 100] {
            let (s, w) = parse(&format!("[window]\nbackground_opacity = {v}\n")).unwrap();
            assert_eq!(s.window.background_opacity, v);
            assert!(w.is_empty());
        }
        let (s, _) = parse("[window]\nbackground_blur = true\n").unwrap();
        assert!(s.window.background_blur);
        // Outside the range, fractions and wrong types are errors with the allowed range.
        for bad in ["101", "-1", "50.5", "\"50 %\""] {
            let e = parse(&format!("[window]\nbackground_opacity = {bad}\n")).unwrap_err();
            let m = &e.message.resolve_in(tangram_i18n::Lang::De);
            assert!(m.contains("window.background_opacity"), "{m}");
            assert!(m.contains("100"), "{bad}: {m}");
        }
        let e = parse("[window]\nbackground_blur = 1\n").unwrap_err();
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("true oder false"),
            "{}",
            e.message.resolve_in(tangram_i18n::Lang::De)
        );
    }

    #[test]
    fn bom_is_ignored() {
        let e = parse("\u{feff}[terminal]\n\nfont_size = \"groß\"\n").unwrap_err();
        assert_eq!(e.line, Some(3));
        let (s, w) = parse("\u{feff}[terminal]\nshell_integration = false\n").unwrap();
        assert!(!s.terminal.shell_integration);
        assert!(w.is_empty(), "{w:?}");
        assert!(Settings::default().terminal.shell_integration);
    }

    #[test]
    fn prompt_marks_default_on_and_old_files_keep_it() {
        assert!(Settings::default().terminal.prompt_marks);
        // A file from an older version has no such key.
        let (s, w) = parse("[terminal]\nshell_integration = true\n").unwrap();
        assert!(s.terminal.prompt_marks);
        assert!(w.is_empty(), "{w:?}");
        let (s, w) = parse("[terminal]\nprompt_marks = false\n").unwrap();
        assert!(!s.terminal.prompt_marks);
        assert!(w.is_empty(), "{w:?}");
        assert!(parse("[terminal]\nprompt_marks = 1\n").is_err());
    }

    #[test]
    fn paste_protection_default_on_and_old_files_keep_it() {
        assert!(Settings::default().terminal.paste_protection);
        // A file from an older version has no such key.
        let (s, w) = parse("[terminal]\nprompt_marks = true\n").unwrap();
        assert!(s.terminal.paste_protection);
        assert!(w.is_empty(), "{w:?}");
        let (s, w) = parse("[terminal]\npaste_protection = false\n").unwrap();
        assert!(!s.terminal.paste_protection);
        assert!(w.is_empty(), "{w:?}");
        assert!(parse("[terminal]\npaste_protection = \"yes\"\n").is_err());
    }

    #[test]
    fn broken_structure_is_error_with_line() {
        let e = parse("[keybindings]\n\"tab:new\" = \"Alt+T\"\n").unwrap_err();
        assert_eq!(e.line, Some(2));
        let e = parse("[[shell.profiles]]\nid = \"x\"\nprogram = \"\"\n").unwrap_err();
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("program")
        );
        let e = parse(
            "[[shell.profiles]]\nid = \"x\"\nprogram = \"a\"\n[[shell.profiles]]\nid = \"x\"\nprogram = \"b\"\n",
        )
        .unwrap_err();
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("mehrfach")
        );
    }

    #[test]
    fn unknown_keys_warn_but_load() {
        let (s, w) = parse("[terminal]\nfont_size = 15\nbogus = 1\n[extra]\nx = 1\n").unwrap();
        assert_eq!(s.terminal.font_size, 15.0);
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].line, Some(4)); // [extra] (tables are walked in key order)
        assert!(w.iter().any(|x| {
            x.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("terminal.bogus")
                && x.line == Some(3)
        }));
    }

    #[test]
    fn example_file_loads_as_defaults() {
        for lang in [Lang::De, Lang::En, Lang::Pseudo] {
            let src = tangram_i18n::with_language(lang, Settings::example_file);
            let (s, w) = parse(&src).unwrap();
            assert_eq!(s, Settings::default());
            assert!(w.is_empty());
        }
    }

    #[test]
    fn uncommented_example_is_valid_and_equals_defaults() {
        for lang in [Lang::De, Lang::En] {
            uncommented_example_is_valid_in(lang);
        }
    }

    fn uncommented_example_is_valid_in(lang: Lang) {
        let src = tangram_i18n::with_language(lang, Settings::example_file);
        let mut out = String::new();
        for line in src.lines() {
            // "# key = value" and "# \"action\" = [..]" become active; descriptions stay comments
            let active = line.strip_prefix("# ").filter(|r| {
                let first = r.chars().next().unwrap_or(' ');
                (first.is_ascii_lowercase() || first == '"')
                    && r.split(" = ").count() == 2
                    && r.split(" = ").next().is_some_and(|k| !k.contains(' '))
            });
            out.push_str(active.unwrap_or(line));
            out.push('\n');
        }
        let (s, w) = parse(&out).unwrap();
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(s.terminal, TerminalSettings::default());
        assert_eq!(s.window, WindowSettings::default());
        assert_eq!(s.sidebar, SidebarSettings::default());
        assert_eq!(s.shell, ShellSettings::default());
        assert_eq!(s.keybindings.len(), action_defs().len());
        // and they really are the defaults
        let (map, _) = crate::keymap::Keymap::with_overrides(&s.keybindings).unwrap();
        assert_eq!(map, crate::keymap::Keymap::defaults());
    }

    #[test]
    fn example_file_is_complete_in_the_language_at_creation() {
        for (lang, allowed) in [(Lang::De, "# Erlaubt: "), (Lang::En, "# Allowed: ")] {
            let src = tangram_i18n::with_language(lang, Settings::example_file);
            for def in settings_schema() {
                assert!(src.contains(&format!("# {} = ", def.name())), "{}", def.key);
                let desc = format!("# {}\n", def.description().resolve_in(lang));
                assert!(src.contains(&desc), "{lang:?} {}", def.key);
                let allow = format!("{allowed}{}\n", def.allowed_text().resolve_in(lang));
                assert!(src.contains(&allow), "{lang:?} {}", def.key);
            }
            assert!(src.contains("#   [[shell.profiles]]\n"));
            assert!(src.contains("\n[keybindings]\n# "));
            assert!(src.contains("\n[rdp_shortcuts]\n# "));
            assert!(src.contains("#   \"tab:new\" = \"local\"\n"));
        }
        let de = tangram_i18n::with_language(Lang::De, Settings::example_file);
        assert!(de.starts_with("# Einstellungen für Tangram Terminal\n#\n# Alle Einstellungen"));
        assert!(de.contains("#   cwd = \"C:\\\\Users\\\\ich\"\n"));
        assert!(de.contains("#   env = { MEINE_VARIABLE = \"wert\" }\n"));
        // English up to the key bindings (their descriptions come from keymap.rs): no German.
        let en = tangram_i18n::with_language(Lang::En, Settings::example_file);
        assert!(en.starts_with("# Settings of Tangram Terminal\n#\n# All settings"));
        let head = en.split("\n[keybindings]").next().unwrap_or_default();
        assert!(!head.contains(['ä', 'ö', 'ü', 'ß', '„']), "{head}");
        assert!(!head.contains("Erlaubt"));
    }

    #[test]
    fn messages_follow_the_language() {
        let e = parse("[terminal]\nfont_size = 99\n").unwrap_err();
        assert_eq!(
            e.message.resolve_in(Lang::De),
            "`terminal.font_size` muss eine Zahl von 6 bis 72 sein (gefunden: 99)"
        );
        assert_eq!(
            e.message.resolve_in(Lang::En),
            "`terminal.font_size` must be a number from 6 to 72 (found: 99)"
        );
        assert_eq!(
            e.text().resolve_in(Lang::En),
            "settings.toml, line 2: `terminal.font_size` must be a number from 6 to 72 (found: 99)"
        );
        // Display is English (for logs).
        assert_eq!(e.to_string(), e.text().resolve_in(Lang::En));
        let e = parse("[window]\ncursor = [1]\nzoom = \"x\"\n").unwrap_err();
        assert_eq!(
            e.message.resolve_in(Lang::De),
            "`window.zoom` muss eine Zahl von 0.5 bis 3 sein (gefunden: \"x\")"
        );
        let e = parse("[sidebar]\nside = [1]\n").unwrap_err();
        assert_eq!(
            e.message.resolve_in(Lang::En),
            "`sidebar.side` must be one of right, left (found: list)"
        );
        let e = parse("[terminal\n").unwrap_err();
        assert!(e.message.resolve_in(Lang::En).starts_with("Syntax error: "));
        assert!(e.message.resolve_in(Lang::De).starts_with("Syntaxfehler: "));
        assert_eq!(e.line, Some(1));
        let (_, w) = parse("[bogus]\nx = 1\n[window]\nfoo = 1\n").unwrap();
        let en: Vec<String> = w.iter().map(|w| w.message.resolve_in(Lang::En)).collect();
        assert_eq!(
            en,
            [
                "Unknown section `[bogus]` (ignored)",
                "Unknown setting `window.foo` (ignored)"
            ]
        );
    }
}
