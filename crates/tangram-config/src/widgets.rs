//! `widgets.toml`: the widgets of the sidebar, in display order.
//!
//! ```toml
//! [[widget]]
//! kind = "terminal"          # terminal | command | directory | system | processes |
//!                            # connections | rdp | multiexec | settings
//! label = "Terminal"
//! icon = "terminal"          # Font Awesome name: "house", "brands@github", ...
//! profile = "pwsh"           # optional: local shell profile
//! connection = "build"       # optional: connection name (empty = local)
//! target = "local"           # directory/system/processes: local | active | connection
//! command = "htop"           # only for kind = "command"
//! cwd = "C:\\work"           # optional: start folder (directory: a fixed folder)
//! ```
//!
//! A missing file gives the default widgets. Entries with an unknown kind or unusable content are
//! skipped with a warning; the rest still loads.

use std::path::Path;

use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, Value};

use tangram_i18n::t::config_widgets as m;
use tangram_i18n::{Lang, Text};

use crate::edit::{save_error, write_atomic};
use crate::error::{ConfigIssue, find_key_line, line_col, read_file};
use crate::paths::Paths;
use crate::settings::push_comment;

/// The icon names of the first Tangram version; all are still valid (they are Font Awesome names
/// or are mapped to one by the app). Any other name is passed on to the app, which looks it up
/// among the Font Awesome icons and draws a replacement symbol for unknown names.
pub const WIDGET_ICONS: &[&str] = &[
    "terminal", "server", "command", "gear", "plug", "folder", "chart", "list", "star", "bolt",
    "globe", "code",
];

/// What a widget does when clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetKind {
    /// Opens a terminal (local shell profile, or a connection).
    Terminal,
    /// Opens a terminal that runs one command.
    Command,
    /// Opens a directory block: `cwd` if given, else the folder of the active local
    /// terminal, else the home folder.
    Directory,
    /// Opens the "System" block (graphs).
    System,
    /// Opens the "Processes" block.
    Processes,
    /// Opens the connections block.
    Connections,
    /// Opens the connection list with the RDP targets only.
    Rdp,
    /// Turns Multiexec of the active tab on or off; highlighted while it is on.
    Multiexec,
    /// Opens the settings.
    Settings,
}

impl WidgetKind {
    /// All kinds known so far.
    pub const ALL: &'static [WidgetKind] = &[
        Self::Terminal,
        Self::Command,
        Self::Directory,
        Self::System,
        Self::Processes,
        Self::Connections,
        Self::Rdp,
        Self::Multiexec,
        Self::Settings,
    ];

    /// Name in `widgets.toml`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Command => "command",
            Self::Directory => "directory",
            Self::System => "system",
            Self::Processes => "processes",
            Self::Connections => "connections",
            Self::Rdp => "rdp",
            Self::Multiexec => "multiexec",
            Self::Settings => "settings",
        }
    }

    /// Parses the name used in `widgets.toml`.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|k| k.as_str() == s)
    }

    /// Name shown to the user (a text that follows the language); also the label of a widget that has none.
    pub fn title(self) -> Text {
        match self {
            Self::Terminal => m::kind_terminal(),
            Self::Command => m::kind_command(),
            Self::Directory => m::kind_directory(),
            Self::System => m::kind_system(),
            Self::Processes => m::kind_processes(),
            Self::Connections => m::kind_connections(),
            Self::Rdp => m::kind_rdp(),
            Self::Multiexec => m::kind_multiexec(),
            Self::Settings => m::kind_settings(),
        }
    }

    /// Is `label` the default name of this kind in any language? (The default names of earlier versions were
    /// saved in `widgets.toml`; they are recognized when loading and replaced by "no label".)
    fn is_default_label(self, label: &str) -> bool {
        [Lang::En, Lang::De]
            .into_iter()
            .any(|l| self.title().resolve_in(l) == label)
    }

    /// Icon used if a widget does not name one.
    pub fn default_icon(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Command => "command",
            Self::Directory => "folder-open",
            Self::System => "chart-line",
            Self::Processes => "list",
            Self::Connections => "plug",
            Self::Rdp => "desktop",
            Self::Multiexec => "code-fork",
            Self::Settings => "gear",
        }
    }
}

/// Which machine the widgets `directory`, `system` and `processes` open their block for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WidgetTarget {
    /// This machine, whatever block is active.
    #[default]
    Local,
    /// The machine of the active block (an SSH block hands on its connection).
    Active,
    /// A fixed connection, named in [`WidgetDef::connection`].
    Connection,
}

impl WidgetTarget {
    /// All targets, in the order of the settings list.
    pub const ALL: [WidgetTarget; 3] = [Self::Local, Self::Active, Self::Connection];

    /// Name in `widgets.toml`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Active => "active",
            Self::Connection => "connection",
        }
    }

    /// Parses the name used in `widgets.toml`.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == s)
    }
}

impl WidgetKind {
    /// Whether the widget has a [`WidgetTarget`] (the kinds that open a view of one machine).
    pub fn has_target(self) -> bool {
        matches!(self, Self::Directory | Self::System | Self::Processes)
    }
}

/// One widget of the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetDef {
    /// What the widget does.
    pub kind: WidgetKind,
    /// Text shown next to / below the icon. Empty: the default name of the kind ([`WidgetDef::display_label`]),
    /// in the language of the user.
    pub label: String,
    /// Font Awesome icon name (`house`, `solid@house`, `brands@github`; see `WIDGET_ICONS` for the
    /// names of the first version).
    pub icon: String,
    /// Local shell profile (`terminal`, `command`); `None` = default shell.
    pub profile: Option<String>,
    /// Connection name (`terminal`, `command`); `None` = local. For the kinds with a target
    /// ([`WidgetKind::has_target`]) it is only used with [`WidgetTarget::Connection`].
    pub connection: Option<String>,
    /// Machine of `directory`, `system` and `processes` (missing in the file: [`WidgetTarget::Local`]).
    pub target: WidgetTarget,
    /// Command line (`command` only).
    pub command: Option<String>,
    /// Start folder.
    pub cwd: Option<String>,
    /// `terminal` only: a click shows the connection list (like Alt+G) and the choice opens a new
    /// block; the connection and profile above are then not used (default `true`).
    pub pick_connection: bool,
}

impl WidgetDef {
    /// A widget of this kind with default label (none) and icon.
    pub fn new(kind: WidgetKind) -> Self {
        Self {
            kind,
            label: String::new(),
            icon: kind.default_icon().to_string(),
            profile: None,
            connection: None,
            target: WidgetTarget::Local,
            command: None,
            cwd: None,
            pick_connection: true,
        }
    }

    /// The text to draw: the label, or the default name of the kind if there is none.
    pub fn display_label(&self) -> Text {
        if self.label.trim().is_empty() {
            self.kind.title()
        } else {
            Text::data(self.label.clone())
        }
    }
}

/// The widgets used if `widgets.toml` does not exist: Terminal, Directory,
/// Connections, System, Processes, Multiexec, Settings. A saved `widgets.toml` is not
/// changed by these defaults; only kinds introduced later are appended once ([`add_later_widgets`]).
pub fn default_widgets() -> Vec<WidgetDef> {
    default_widgets_for(false)
}

/// The default widgets; with `has_rdp` (at least one `[[rdp]]` entry exists) the widget "RDP" follows
/// "Connections". Without any RDP target it would only show an empty list, so it is not part of
/// the plain default (like the other optional widgets, e.g. "Command").
pub fn default_widgets_for(has_rdp: bool) -> Vec<WidgetDef> {
    [
        Some(WidgetKind::Terminal),
        Some(WidgetKind::Directory),
        Some(WidgetKind::Connections),
        has_rdp.then_some(WidgetKind::Rdp),
        Some(WidgetKind::System),
        Some(WidgetKind::Processes),
        Some(WidgetKind::Multiexec),
        Some(WidgetKind::Settings),
    ]
    .into_iter()
    .flatten()
    .map(WidgetDef::new)
    .collect()
}

const WIDGET_KEYS: &[&str] = &[
    "kind",
    "label",
    "icon",
    "profile",
    "connection",
    "target",
    "command",
    "cwd",
    "pick_connection",
];

/// Parses the text of a `widgets.toml`. A syntax error rejects the file; bad entries are skipped
/// and reported as warnings.
pub fn parse_widgets(
    src: &str,
    file: &Path,
) -> Result<(Vec<WidgetDef>, Vec<ConfigIssue>), ConfigIssue> {
    let src = crate::settings::strip_bom(src);
    let table: toml::Table = src.parse().map_err(|e: toml::de::Error| {
        let (line, column) = e.span().map_or((None, None), |s| {
            let (l, c) = line_col(src, s.start);
            (Some(l), Some(c))
        });
        ConfigIssue {
            file: file.to_path_buf(),
            line,
            column,
            message: tangram_i18n::t::config_issue::syntax_error(e.message()),
        }
    })?;
    let mut warnings = Vec::new();
    let mut warn = |line: Option<usize>, msg: Text| {
        warnings.push(ConfigIssue::at_line(file, line, msg));
    };
    for key in table.keys().filter(|k| k.as_str() != "widget") {
        warn(find_key_line(src, &[key]), m::unknown_entry(key));
    }
    let mut widgets = Vec::new();
    let entries: &[toml::Value] = match table.get("widget") {
        None => &[],
        Some(toml::Value::Array(a)) => a,
        Some(_) => {
            warn(find_key_line(src, &["widget"]), m::list_expected());
            &[]
        }
    };
    let header_lines = widget_header_lines(src);
    for (i, entry) in entries.iter().enumerate() {
        let line = header_lines.get(i).copied();
        let n = i + 1;
        let Some(t) = entry.as_table() else {
            warn(line, m::not_a_block(n));
            continue;
        };
        for key in t.keys().filter(|k| !WIDGET_KEYS.contains(&k.as_str())) {
            warn(line, m::unknown_field(key, n));
        }
        let text = |key: &str| -> Result<Option<String>, Text> {
            match t.get(key) {
                None => Ok(None),
                Some(toml::Value::String(s)) => {
                    let s = s.trim();
                    Ok((!s.is_empty()).then(|| s.to_string()))
                }
                Some(_) => Err(m::must_be_text(key, n)),
            }
        };
        let built = (|| -> Result<WidgetDef, Text> {
            let kind_text = text("kind")?.ok_or_else(|| m::kind_missing(n))?;
            let kind = WidgetKind::parse(&kind_text).ok_or_else(|| {
                let known: Vec<&str> = WidgetKind::ALL.iter().map(|k| k.as_str()).collect();
                m::unknown_kind(&kind_text, known.join(", "), n)
            })?;
            let mut w = WidgetDef::new(kind);
            if let Some(l) = text("label")? {
                // The default name of earlier versions (in any language) means "no label".
                if !kind.is_default_label(&l) {
                    w.label = l;
                }
            } else if kind == WidgetKind::Command
                && let Some(c) = text("command")?
            {
                w.label = c;
            }
            if let Some(icon) = text("icon")?
                && !icon.trim().is_empty()
            {
                w.icon = icon.trim().to_owned();
            }
            w.profile = text("profile")?;
            w.connection = text("connection")?;
            if kind.has_target() {
                if let Some(name) = text("target")? {
                    w.target = WidgetTarget::parse(&name).ok_or_else(|| {
                        let known: Vec<&str> =
                            WidgetTarget::ALL.iter().map(|t| t.as_str()).collect();
                        m::unknown_target(&name, known.join(", "), n)
                    })?;
                }
                if w.target == WidgetTarget::Connection {
                    if w.connection.is_none() {
                        return Err(m::target_needs_connection(n));
                    }
                } else {
                    w.connection = None;
                }
                // The icons that earlier versions saved as defaults become the current defaults;
                // the file cannot tell them from a deliberate choice of the same symbol.
                if let Some(new) = legacy_default_icon(kind, &w.icon) {
                    w.icon = new.to_owned();
                }
            }
            w.command = text("command")?;
            w.cwd = text("cwd")?;
            match t.get("pick_connection") {
                None => {}
                Some(toml::Value::Boolean(b)) => w.pick_connection = *b,
                Some(_) => {
                    return Err(m::must_be_bool(n));
                }
            }
            if kind == WidgetKind::Command && w.command.is_none() {
                return Err(m::command_needed(n));
            }
            Ok(w)
        })();
        match built {
            Ok(w) => widgets.push(w),
            Err(msg) => warn(line, m::skipped(msg)),
        }
    }
    Ok((widgets, warnings))
}

/// The default icon of `kind` if `icon` is one that earlier versions used as the default.
fn legacy_default_icon(kind: WidgetKind, icon: &str) -> Option<&'static str> {
    match (kind, icon) {
        (WidgetKind::Directory, "folder") | (WidgetKind::System, "chart") => {
            Some(kind.default_icon())
        }
        _ => None,
    }
}

/// 1-based lines of the `[[widget]]` headers, in order.
fn widget_header_lines(src: &str) -> Vec<usize> {
    src.lines()
        .enumerate()
        .filter(|(_, l)| {
            let t = l.trim();
            t.starts_with("[[") && t.trim_start_matches('[').trim_end().starts_with("widget]]")
        })
        .map(|(i, _)| i + 1)
        .collect()
}

/// Loads `widgets.toml`; a missing file gives [`default_widgets_for`] (`has_rdp`: an `[[rdp]]` entry exists).
pub fn load_widgets(
    paths: &Paths,
    has_rdp: bool,
) -> Result<(Vec<WidgetDef>, Vec<ConfigIssue>), ConfigIssue> {
    let file = paths.widgets_file();
    if !file.is_file() {
        return Ok((default_widgets_for(has_rdp), Vec::new()));
    }
    parse_widgets(&read_file(&file)?, &file)
}

/// Widget kinds introduced after the first version. Each one is appended once to an existing `widgets.toml`
/// that lacks it ([`add_later_widgets`]); if the user removes it afterwards, it stays away.
pub const LATER_WIDGETS: &[WidgetKind] = &[WidgetKind::Multiexec, WidgetKind::Processes];

/// The kind a later widget is placed after (its block follows the block of that kind); `None`: at the end.
fn placed_after(kind: WidgetKind) -> Option<WidgetKind> {
    match kind {
        WidgetKind::Processes => Some(WidgetKind::System),
        _ => None,
    }
}

/// Inserts the block of a widget of `kind` into `text` (a `widgets.toml` that parses): after the block of
/// the kind it is placed after, if there is one, else at the end. Everything else stays byte for byte.
fn insert_widget_block(text: &str, kind: WidgetKind, nl: &str, file: &Path) -> String {
    let block = format!(
        "[[widget]]{nl}kind = \"{}\"{nl}icon = \"{}\"{nl}",
        kind.as_str(),
        kind.default_icon()
    );
    let append = |text: &str| {
        let mut out = text.to_owned();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push_str(nl);
        }
        format!("{out}{nl}{block}")
    };
    let Some(anchor) = placed_after(kind) else {
        return append(text);
    };
    let Ok((list, _)) = parse_widgets(text, file) else {
        return append(text);
    };
    let headers = widget_header_lines(text);
    let Some(pos) = list.iter().position(|w| w.kind == anchor) else {
        return append(text);
    };
    // Only when each `[[widget]]` header is one entry (not an inline array).
    if headers.len() != list.len() {
        return append(text);
    }
    let Some(next) = headers.get(pos + 1) else {
        return append(text);
    };
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    // Comments directly above the next header belong to it.
    let mut at = next - 1;
    while at > 0 && lines[at - 1].trim_start().starts_with('#') {
        at -= 1;
    }
    let mut out = String::with_capacity(text.len() + block.len() + 2);
    out.extend(lines[..at].iter().copied());
    out.push_str(&block);
    out.push_str(nl);
    out.extend(lines[at..].iter().copied());
    out
}

/// State file (not the user's `widgets.toml`) listing the kinds of [`LATER_WIDGETS`] already offered once,
/// one `kind` name per line.
const LATER_WIDGETS_FILE: &str = "widgets-added.txt";

/// UTF-8 byte order mark (some Windows editors write it).
const BOM: &str = "\u{feff}";

/// Appends each kind of [`LATER_WIDGETS`] that was never offered before to the end of an existing
/// `widgets.toml` (only if it is not already in the list) and remembers the offered kinds in the state folder.
/// The file is only written when something is appended; its text, comments, format and line endings stay as
/// they are. A missing `widgets.toml` (the defaults are used) only marks the kinds as offered; a file with
/// errors is left alone and tried again on the next load. Returns the appended kinds.
pub fn add_later_widgets(paths: &Paths) -> Result<Vec<WidgetKind>, ConfigIssue> {
    let marker = paths.state_file(LATER_WIDGETS_FILE);
    let known = std::fs::read_to_string(&marker).unwrap_or_default();
    let known: Vec<&str> = known.lines().map(str::trim).collect();
    let new: Vec<WidgetKind> = LATER_WIDGETS
        .iter()
        .copied()
        .filter(|k| !known.contains(&k.as_str()))
        .collect();
    if new.is_empty() {
        return Ok(Vec::new());
    }
    let file = paths.widgets_file();
    let mut added = Vec::new();
    if file.is_file() {
        let src = read_file(&file)?;
        // A broken file is reported by `load_widgets`; try again once it is fixed.
        let Ok((list, _)) = parse_widgets(&src, &file) else {
            return Ok(Vec::new());
        };
        let nl = if src.contains("\r\n") { "\r\n" } else { "\n" };
        let mut text = src.clone();
        for kind in &new {
            if list.iter().any(|w| w.kind == *kind) {
                continue;
            }
            text = insert_widget_block(&text, *kind, nl, &file);
            added.push(*kind);
        }
        if !added.is_empty() {
            // Only write what still loads (e.g. not after an inline `widget = [...]` array).
            if parse_widgets(&text, &file).is_err() {
                return Ok(Vec::new());
            }
            // `read_file` drops a byte order mark; the file keeps it.
            if std::fs::read(&file).is_ok_and(|b| b.starts_with(BOM.as_bytes())) {
                text.insert_str(0, BOM);
            }
            write_atomic(&file, &text).map_err(|e| save_error(&file, m::what(), &e))?;
        }
    }
    let mut lines: Vec<&str> = known.into_iter().filter(|l| !l.is_empty()).collect();
    lines.extend(new.iter().map(|k| k.as_str()));
    let mut out = lines.join("\n");
    out.push('\n');
    write_atomic(&marker, &out).map_err(|e| save_error(&marker, m::what(), &e))?;
    Ok(added)
}

/// State file: the one-time icon fix of [`fix_multiexec_icon`] was done (or is not needed).
const ICON_FIX_FILE: &str = "widgets-icon-fix.txt";

/// Icon the Multiexec widget had when it was first appended to existing files (the default is `code-fork` now).
const OLD_MULTIEXEC_ICON: &str = "tower-broadcast";

/// One time: if the end of an existing `widgets.toml` is exactly the block that the first version of
/// [`add_later_widgets`] appended for Multiexec (with the old default icon), the icon is changed to the new
/// default. Icons the user chose, and everything else in the file, stay untouched. A file with errors is left
/// alone and tried again on the next load. Returns whether the file was changed.
pub fn fix_multiexec_icon(paths: &Paths) -> Result<bool, ConfigIssue> {
    let marker = paths.state_file(ICON_FIX_FILE);
    if marker.exists() {
        return Ok(false);
    }
    let file = paths.widgets_file();
    let mut changed = false;
    if file.is_file() {
        let src = read_file(&file)?;
        if parse_widgets(&src, &file).is_err() {
            return Ok(false);
        }
        for nl in ["\n", "\r\n"] {
            let old = format!(
                "{nl}[[widget]]{nl}kind = \"multiexec\"{nl}icon = \"{OLD_MULTIEXEC_ICON}\"{nl}"
            );
            let Some(head) = src.strip_suffix(&old) else {
                continue;
            };
            let new = old.replace(OLD_MULTIEXEC_ICON, WidgetKind::Multiexec.default_icon());
            let mut text = format!("{head}{new}");
            if parse_widgets(&text, &file).is_err() {
                break;
            }
            if std::fs::read(&file).is_ok_and(|b| b.starts_with(BOM.as_bytes())) {
                text.insert_str(0, BOM);
            }
            write_atomic(&file, &text).map_err(|e| save_error(&file, m::what(), &e))?;
            changed = true;
            break;
        }
    }
    write_atomic(&marker, "done\n").map_err(|e| save_error(&marker, m::what(), &e))?;
    Ok(changed)
}

/// TOML text of the whole list (header comment plus one `[[widget]]` per entry).
pub fn widgets_to_toml(widgets: &[WidgetDef]) -> String {
    let mut doc = DocumentMut::new();
    let mut list = ArrayOfTables::new();
    for w in widgets {
        let mut t = Table::new();
        t.insert("kind", Item::Value(Value::from(w.kind.as_str())));
        if !w.label.trim().is_empty() {
            t.insert("label", Item::Value(Value::from(w.label.as_str())));
        }
        t.insert("icon", Item::Value(Value::from(w.icon.as_str())));
        for (key, v) in [
            ("profile", &w.profile),
            (
                "connection",
                &w.connection
                    .clone()
                    .filter(|_| !w.kind.has_target() || w.target == WidgetTarget::Connection),
            ),
            ("command", &w.command),
            ("cwd", &w.cwd),
        ] {
            if let Some(v) = v {
                t.insert(key, Item::Value(Value::from(v.as_str())));
            }
        }
        if w.kind.has_target() && w.target != WidgetTarget::Local {
            t.insert("target", Item::Value(Value::from(w.target.as_str())));
        }
        if !w.pick_connection {
            t.insert("pick_connection", Item::Value(Value::from(false)));
        }
        list.push(t);
    }
    if !widgets.is_empty() {
        doc.insert("widget", Item::ArrayOfTables(list));
    }
    let mut out = String::new();
    push_comment(&mut out, &m::file_header());
    format!("{out}\n{doc}")
}

/// Saves the complete widget list atomically (the file's own comments are replaced by the
/// standard header).
pub fn save_widgets(paths: &Paths, widgets: &[WidgetDef]) -> Result<(), ConfigIssue> {
    let file = paths.widgets_file();
    for (i, w) in widgets.iter().enumerate() {
        if w.icon.trim().is_empty() {
            return Err(ConfigIssue::new(&file, m::save_no_icon(i + 1)));
        }
        if w.kind == WidgetKind::Command && w.command.as_deref().is_none_or(str::is_empty) {
            return Err(ConfigIssue::new(&file, m::save_no_command(i + 1)));
        }
    }
    write_atomic(&file, &widgets_to_toml(widgets)).map_err(|e| save_error(&file, m::what(), &e))
}

#[cfg(test)]
#[path = "widgets_tests.rs"]
mod tests;
