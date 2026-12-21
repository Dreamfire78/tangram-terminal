//! Static description of all scalar settings (type, default, range, label and description).
//!
//! Defaults, validation and the commented example `settings.toml` are all derived from this list,
//! and the settings UI uses it as well. Structured settings (`shell.profiles`,
//! `keybindings`) are not part of the list; they are described in the example file by hand.
//! Labels and descriptions come from the catalog `i18n/*/config_schema.txt`.

use tangram_i18n::Text;
use tangram_i18n::t::config_schema as s;

/// Type and allowed values of a setting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// `true` / `false`.
    Bool,
    /// Integer in `min..=max`.
    Int {
        /// Smallest allowed value.
        min: i64,
        /// Largest allowed value.
        max: i64,
    },
    /// Number in `min..=max` (integers are accepted too).
    Float {
        /// Smallest allowed value.
        min: f64,
        /// Largest allowed value.
        max: f64,
    },
    /// Free text.
    Text,
    /// One of the listed strings.
    Choice(&'static [&'static str]),
    /// A colour as text `#rrggbb` (or `#rgb`).
    Color,
}

/// Default value of a setting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DefaultValue {
    /// A truth value.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A number.
    Float(f64),
    /// A text.
    Text(&'static str),
}

impl DefaultValue {
    /// TOML text of the value, e.g. `14.0` or `"Cascadia Mono"`.
    pub fn to_toml(self) -> String {
        match self {
            Self::Bool(b) => b.to_string(),
            Self::Int(i) => i.to_string(),
            Self::Float(f) => format!("{f:?}"),
            Self::Text(s) => format!("{s:?}"),
        }
    }
}

/// Description of one setting.
///
/// Label and description are catalog texts (`i18n/*/config_schema.txt`), made when asked for
/// ([`SettingDef::label`], [`SettingDef::description`]), so they follow the language of the UI.
#[derive(Debug, Clone, Copy)]
pub struct SettingDef {
    /// Full key, `section.name`, e.g. `terminal.font_size`.
    pub key: &'static str,
    /// Short label for settings dialogs.
    label: fn() -> Text,
    /// Type and allowed values.
    pub kind: Kind,
    /// Value used when the file does not set the key.
    pub default: DefaultValue,
    /// Short description for users (also the comment in the example file).
    description: fn() -> Text,
}

/// Settings are equal if their keys are (the keys are unique).
impl PartialEq for SettingDef {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

/// One section of the settings (`terminal`, ...), as shown in a settings dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SectionDef {
    /// Section name in `settings.toml`.
    pub id: &'static str,
}

impl SectionDef {
    /// Title of the section.
    pub fn title(&self) -> Text {
        section_title(self.id)
    }
}

/// Title of a settings section; unknown names are shown as they are.
pub fn section_title(section: &str) -> Text {
    match section {
        "terminal" => s::section_terminal(),
        "shell" => s::section_shell(),
        "window" => s::section_window(),
        "sidebar" => s::section_sidebar(),
        "system" => s::section_system(),
        "keybindings" => s::section_keybindings(),
        "rdp_shortcuts" => s::section_rdp_shortcuts(),
        other => Text::data(other),
    }
}

impl SettingDef {
    /// Short label for settings dialogs (`Font size`).
    pub fn label(&self) -> Text {
        (self.label)()
    }

    /// Description for users (also the comment of the setting in the example file).
    pub fn description(&self) -> Text {
        (self.description)()
    }

    /// Title of this setting's section.
    pub fn section_title(&self) -> Text {
        section_title(self.section())
    }

    /// Section name (`terminal`).
    pub fn section(&self) -> &'static str {
        self.key.split_once('.').map_or("", |(s, _)| s)
    }

    /// Name within the section (`font_size`).
    pub fn name(&self) -> &'static str {
        self.key.split_once('.').map_or(self.key, |(_, n)| n)
    }

    /// Human-readable description of the allowed values (`integer from 0 to 100`).
    pub fn allowed_text(&self) -> Text {
        match self.kind {
            Kind::Bool => s::allowed_bool(),
            Kind::Int { min, max } => s::allowed_int(max, min),
            Kind::Float { min, max } => s::allowed_float(max, min),
            Kind::Text => s::allowed_text(),
            Kind::Choice(c) => s::allowed_choice(c.join(", ")),
            Kind::Color => s::allowed_color(),
        }
    }
}

// Defaults shared with the typed `Settings` structs (a test checks both stay in sync).
/// The font bundled with the program; the app falls back to Consolas without it.
pub(crate) const DEFAULT_FONT_FAMILY: &str = "Hack Nerd Font Mono";
pub(crate) const DEFAULT_FONT_SIZE: f32 = 14.0;
pub(crate) const DEFAULT_LINE_HEIGHT: f32 = 1.0;
pub(crate) const DEFAULT_SCROLLBACK: u32 = 10_000;
pub(crate) const DEFAULT_THEME: &str = "Campbell";
pub(crate) const DEFAULT_SHELL: &str = if cfg!(windows) { "powershell" } else { "login" };
pub(crate) const DEFAULT_ZOOM: f32 = 1.0;
pub(crate) const DEFAULT_WIDTH: u32 = 1100;
pub(crate) const DEFAULT_HEIGHT: u32 = 700;
pub(crate) const DEFAULT_MAGNIFIED_SIZE: f64 = 0.95;
pub(crate) const DEFAULT_MAGNIFIED_BLUR: u32 = 10;
pub(crate) const DEFAULT_MAGNIFIED_OPACITY: f64 = 0.6;
/// Edge strip of a block where a dragged block docks, in percent per side.
pub(crate) const DEFAULT_DOCK_EDGE_PERCENT: u32 = 20;
/// Opacity of the window background in percent (100 = opaque, as in older versions).
pub(crate) const DEFAULT_BACKGROUND_OPACITY: u32 = 100;

/// Fill levels (percent) from which the disk list shows warning and error colours.
pub(crate) const DEFAULT_DISK_WARN: u32 = 80;
pub(crate) const DEFAULT_DISK_CRIT: u32 = 90;

/// Allowed cursor shapes.
pub const CURSOR_SHAPES: &[&str] = &["block", "underline", "beam"];

/// Allowed sides of the sidebar.
pub const SIDEBAR_SIDES: &[&str] = &["right", "left"];

/// Allowed values of `window.second_start`.
pub const SECOND_START_CHOICES: &[&str] = &["focus", "new-window", "read-only"];

/// Allowed values of `window.language`.
pub const LANGUAGE_CHOICES: &[&str] = &["auto", "de", "en"];

/// Allowed values of `window.confirm_close_terminal`.
pub const CLOSE_TERMINAL_CHOICES: &[&str] = &["never", "running", "always"];

static SCHEMA: &[SettingDef] = &[
    SettingDef {
        key: "terminal.font_family",
        label: s::terminal_font_family,
        kind: Kind::Text,
        default: DefaultValue::Text(DEFAULT_FONT_FAMILY),
        description: s::terminal_font_family_desc,
    },
    SettingDef {
        key: "terminal.font_size",
        label: s::terminal_font_size,
        kind: Kind::Float {
            min: 6.0,
            max: 72.0,
        },
        default: DefaultValue::Float(DEFAULT_FONT_SIZE as f64),
        description: s::terminal_font_size_desc,
    },
    SettingDef {
        key: "terminal.line_height",
        label: s::terminal_line_height,
        kind: Kind::Float { min: 0.8, max: 2.0 },
        default: DefaultValue::Float(DEFAULT_LINE_HEIGHT as f64),
        description: s::terminal_line_height_desc,
    },
    SettingDef {
        key: "terminal.scrollback_lines",
        label: s::terminal_scrollback_lines,
        kind: Kind::Int {
            min: 0,
            max: 1_000_000,
        },
        default: DefaultValue::Int(DEFAULT_SCROLLBACK as i64),
        description: s::terminal_scrollback_lines_desc,
    },
    SettingDef {
        key: "terminal.copy_on_select",
        label: s::terminal_copy_on_select,
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        description: s::terminal_copy_on_select_desc,
    },
    SettingDef {
        key: "terminal.ctrl_c_copies",
        label: s::terminal_ctrl_c_copies,
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        description: s::terminal_ctrl_c_copies_desc,
    },
    SettingDef {
        key: "terminal.theme",
        label: s::terminal_theme,
        kind: Kind::Text,
        default: DefaultValue::Text(DEFAULT_THEME),
        description: s::terminal_theme_desc,
    },
    SettingDef {
        key: "terminal.cursor_shape",
        label: s::terminal_cursor_shape,
        kind: Kind::Choice(CURSOR_SHAPES),
        default: DefaultValue::Text("block"),
        description: s::terminal_cursor_shape_desc,
    },
    SettingDef {
        key: "terminal.cursor_blink",
        label: s::terminal_cursor_blink,
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        description: s::terminal_cursor_blink_desc,
    },
    SettingDef {
        key: "terminal.shell_integration",
        label: s::terminal_shell_integration,
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        description: s::terminal_shell_integration_desc,
    },
    SettingDef {
        key: "terminal.prompt_marks",
        label: s::terminal_prompt_marks,
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        description: s::terminal_prompt_marks_desc,
    },
    SettingDef {
        key: "terminal.paste_protection",
        label: s::terminal_paste_protection,
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        description: s::terminal_paste_protection_desc,
    },
    SettingDef {
        key: "shell.default",
        label: s::shell_default,
        kind: Kind::Text,
        default: DefaultValue::Text(DEFAULT_SHELL),
        description: s::shell_default_desc,
    },
    SettingDef {
        key: "window.language",
        label: s::window_language,
        kind: Kind::Choice(LANGUAGE_CHOICES),
        default: DefaultValue::Text("auto"),
        description: s::window_language_desc,
    },
    SettingDef {
        key: "window.zoom",
        label: s::window_zoom,
        kind: Kind::Float { min: 0.5, max: 3.0 },
        default: DefaultValue::Float(DEFAULT_ZOOM as f64),
        description: s::window_zoom_desc,
    },
    SettingDef {
        key: "window.width",
        label: s::window_width,
        kind: Kind::Int {
            min: 400,
            max: 10_000,
        },
        default: DefaultValue::Int(DEFAULT_WIDTH as i64),
        description: s::window_width_desc,
    },
    SettingDef {
        key: "window.height",
        label: s::window_height,
        kind: Kind::Int {
            min: 300,
            max: 10_000,
        },
        default: DefaultValue::Int(DEFAULT_HEIGHT as i64),
        description: s::window_height_desc,
    },
    SettingDef {
        key: "window.confirm_close_terminal",
        label: s::window_confirm_close_terminal,
        kind: Kind::Choice(CLOSE_TERMINAL_CHOICES),
        default: DefaultValue::Text("running"),
        description: s::window_confirm_close_terminal_desc,
    },
    SettingDef {
        key: "window.restore_session",
        label: s::window_restore_session,
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        description: s::window_restore_session_desc,
    },
    SettingDef {
        key: "window.connect_on_start",
        label: s::window_connect_on_start,
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        description: s::window_connect_on_start_desc,
    },
    SettingDef {
        key: "window.second_start",
        label: s::window_second_start,
        kind: Kind::Choice(SECOND_START_CHOICES),
        default: DefaultValue::Text("focus"),
        description: s::window_second_start_desc,
    },
    SettingDef {
        key: "window.new_blocks_in_tabs",
        label: s::window_new_blocks_in_tabs,
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        description: s::window_new_blocks_in_tabs_desc,
    },
    SettingDef {
        key: "window.files_in_new_block",
        label: s::window_files_in_new_block,
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        description: s::window_files_in_new_block_desc,
    },
    SettingDef {
        key: "window.wrap_by_default",
        label: s::window_wrap_by_default,
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        description: s::window_wrap_by_default_desc,
    },
    SettingDef {
        key: "window.connections_flat",
        label: s::window_connections_flat,
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        description: s::window_connections_flat_desc,
    },
    SettingDef {
        key: "window.putty_sessions",
        label: s::window_putty_sessions,
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        description: s::window_putty_sessions_desc,
    },
    SettingDef {
        key: "window.superputty_folder",
        label: s::window_superputty_folder,
        kind: Kind::Text,
        default: DefaultValue::Text(""),
        description: s::window_superputty_folder_desc,
    },
    SettingDef {
        key: "window.app_theme",
        label: s::window_app_theme,
        kind: Kind::Text,
        default: DefaultValue::Text(crate::app_theme::DEFAULT_APP_THEME),
        description: s::window_app_theme_desc,
    },
    SettingDef {
        key: "window.accent_color",
        label: s::window_accent_color,
        kind: Kind::Color,
        default: DefaultValue::Text(""),
        description: s::window_accent_color_desc,
    },
    SettingDef {
        key: "window.transparent",
        label: s::window_transparent,
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        description: s::window_transparent_desc,
    },
    SettingDef {
        key: "window.background_opacity",
        label: s::window_background_opacity,
        kind: Kind::Int { min: 0, max: 100 },
        default: DefaultValue::Int(DEFAULT_BACKGROUND_OPACITY as i64),
        description: s::window_background_opacity_desc,
    },
    SettingDef {
        key: "window.background_blur",
        label: s::window_background_blur,
        kind: Kind::Bool,
        default: DefaultValue::Bool(false),
        description: s::window_background_blur_desc,
    },
    SettingDef {
        key: "window.magnified_block_size",
        label: s::window_magnified_block_size,
        kind: Kind::Float { min: 0.5, max: 1.0 },
        default: DefaultValue::Float(DEFAULT_MAGNIFIED_SIZE),
        description: s::window_magnified_block_size_desc,
    },
    SettingDef {
        key: "window.magnified_block_blur",
        label: s::window_magnified_block_blur,
        kind: Kind::Int { min: 0, max: 40 },
        default: DefaultValue::Int(DEFAULT_MAGNIFIED_BLUR as i64),
        description: s::window_magnified_block_blur_desc,
    },
    SettingDef {
        key: "window.magnified_block_opacity",
        label: s::window_magnified_block_opacity,
        kind: Kind::Float { min: 0.0, max: 1.0 },
        default: DefaultValue::Float(DEFAULT_MAGNIFIED_OPACITY),
        description: s::window_magnified_block_opacity_desc,
    },
    SettingDef {
        key: "window.dock_edge_percent",
        label: s::window_dock_edge_percent,
        kind: Kind::Int { min: 10, max: 40 },
        default: DefaultValue::Int(DEFAULT_DOCK_EDGE_PERCENT as i64),
        description: s::window_dock_edge_percent_desc,
    },
    SettingDef {
        key: "sidebar.visible",
        label: s::sidebar_visible,
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        description: s::sidebar_visible_desc,
    },
    SettingDef {
        key: "sidebar.side",
        label: s::sidebar_side,
        kind: Kind::Choice(SIDEBAR_SIDES),
        default: DefaultValue::Text("right"),
        description: s::sidebar_side_desc,
    },
    SettingDef {
        key: "sidebar.labels",
        label: s::sidebar_labels,
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        description: s::sidebar_labels_desc,
    },
    SettingDef {
        key: "system.show_network_fs",
        label: s::system_show_network_fs,
        kind: Kind::Bool,
        default: DefaultValue::Bool(true),
        description: s::system_show_network_fs_desc,
    },
    SettingDef {
        key: "system.disk_hide",
        label: s::system_disk_hide,
        kind: Kind::Text,
        default: DefaultValue::Text(""),
        description: s::system_disk_hide_desc,
    },
    SettingDef {
        key: "system.disk_warn",
        label: s::system_disk_warn,
        kind: Kind::Int { min: 1, max: 100 },
        default: DefaultValue::Int(DEFAULT_DISK_WARN as i64),
        description: s::system_disk_warn_desc,
    },
    SettingDef {
        key: "system.disk_crit",
        label: s::system_disk_crit,
        kind: Kind::Int { min: 1, max: 100 },
        default: DefaultValue::Int(DEFAULT_DISK_CRIT as i64),
        description: s::system_disk_crit_desc,
    },
];

/// All scalar settings, in the order they appear in the example file.
pub fn settings_schema() -> &'static [SettingDef] {
    SCHEMA
}

/// The sections with scalar settings, in file order.
pub fn sections() -> Vec<SectionDef> {
    let mut out: Vec<SectionDef> = Vec::new();
    for d in SCHEMA {
        if out.iter().all(|s| s.id != d.section()) {
            out.push(SectionDef { id: d.section() });
        }
    }
    out
}

/// The settings of one section, in file order.
pub fn settings_in_section(section: &str) -> impl Iterator<Item = &'static SettingDef> + '_ {
    SCHEMA.iter().filter(move |d| d.section() == section)
}

/// Looks up a setting by its full key.
pub fn find_setting(key: &str) -> Option<&'static SettingDef> {
    SCHEMA.iter().find(|d| d.key == key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_i18n::{Lang, with_language};

    #[test]
    fn default_font_is_the_bundled_one() {
        assert_eq!(DEFAULT_FONT_FAMILY, "Hack Nerd Font Mono");
        let def = SCHEMA.iter().find(|d| d.key == "terminal.font_family");
        assert!(matches!(
            def.map(|d| &d.default),
            Some(DefaultValue::Text("Hack Nerd Font Mono"))
        ));
    }

    #[test]
    fn keys_are_unique_and_sectioned() {
        for (i, d) in SCHEMA.iter().enumerate() {
            assert!(d.key.contains('.'), "{}", d.key);
            for lang in [Lang::En, Lang::De] {
                assert!(!d.description().resolve_in(lang).is_empty());
                assert!(!d.label().resolve_in(lang).is_empty(), "{}", d.key);
            }
            assert!(SCHEMA[i + 1..].iter().all(|o| o.key != d.key), "{}", d.key);
        }
    }

    #[test]
    fn texts_follow_the_language() {
        let size = find_setting("terminal.font_size").map(SettingDef::label);
        let size = size.as_ref().map(|t| t.resolve_in(Lang::De));
        assert_eq!(size.as_deref(), Some("Schriftgröße"));
        let def = find_setting("window.zoom").copied();
        let Some(def) = def else {
            panic!("window.zoom missing");
        };
        assert_eq!(def.label().resolve_in(Lang::En), "Zoom");
        assert_eq!(
            def.allowed_text().resolve_in(Lang::En),
            "number from 0.5 to 3"
        );
        assert_eq!(
            def.allowed_text().resolve_in(Lang::De),
            "Zahl von 0.5 bis 3"
        );
        assert_eq!(
            with_language(Lang::Pseudo, || def.section_title().resolve()),
            "[[Window]]"
        );
        // Unknown sections are data, shown as they are.
        assert_eq!(section_title("custom").resolve_in(Lang::De), "custom");
        let choice = find_setting("sidebar.side").map(SettingDef::allowed_text);
        assert_eq!(
            choice.map(|t| t.resolve_in(Lang::De)).as_deref(),
            Some("einer von: right, left")
        );
    }

    #[test]
    fn defaults_are_inside_their_range() {
        for d in SCHEMA {
            match (d.kind, d.default) {
                (Kind::Int { min, max }, DefaultValue::Int(v)) => assert!((min..=max).contains(&v)),
                (Kind::Float { min, max }, DefaultValue::Float(v)) => {
                    assert!(v >= min && v <= max)
                }
                (Kind::Choice(c), DefaultValue::Text(v)) => assert!(c.contains(&v)),
                (Kind::Bool, DefaultValue::Bool(_)) | (Kind::Text, DefaultValue::Text(_)) => {}
                (Kind::Color, DefaultValue::Text(v)) => {
                    assert!(
                        v.is_empty() || crate::theme::Rgb::from_hex(v).is_some(),
                        "{}",
                        d.key
                    )
                }
                _ => panic!("default type does not match kind for {}", d.key),
            }
        }
    }

    #[test]
    fn sections_group_the_settings() {
        let s = sections();
        let ids: Vec<_> = s.iter().map(|d| d.id).collect();
        assert_eq!(ids, ["terminal", "shell", "window", "sidebar", "system"]);
        assert_eq!(s[1].title().resolve_in(Lang::De), "Shells");
        assert_eq!(s[2].title().resolve_in(Lang::De), "Fenster");
        assert_eq!(settings_in_section("sidebar").count(), 3);
        assert_eq!(
            settings_in_section("window").map(|d| d.name()).next(),
            Some("language")
        );
        // Every setting has a known section: a catalog text, no fallback to the raw section name.
        for d in settings_schema() {
            let title = d.section_title().resolve_in(Lang::Pseudo);
            assert!(title.starts_with("[["), "{}", d.key);
        }
    }

    #[test]
    fn toml_rendering() {
        assert_eq!(DefaultValue::Float(14.0).to_toml(), "14.0");
        assert_eq!(DefaultValue::Text("a").to_toml(), "\"a\"");
        assert_eq!(find_setting("window.zoom").map(|d| d.name()), Some("zoom"));
    }
}
