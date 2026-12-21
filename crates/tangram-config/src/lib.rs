//! Configuration for tangram: folders, settings (`settings.toml`), colour schemes, key bindings
//! and live reload. No UI dependencies; the app translates the plain types in here.
//!
//! Typical use:
//!
//! ```no_run
//! use tangram_config::{Config, ConfigWatcher, Paths, ensure_settings_file, DEFAULT_POLL_INTERVAL};
//!
//! let paths = Paths::detect()?;
//! ensure_settings_file(&paths)?; // first start: creates the commented settings.toml
//! let config = Config::load(&paths).unwrap_or_else(|_| Config::defaults(&paths));
//! println!("font size: {}", config.settings.terminal.font_size);
//! let watcher = ConfigWatcher::start(paths, DEFAULT_POLL_INTERVAL, || {})?;
//! // in the UI loop:
//! while let Some(event) = watcher.try_recv() {
//!     // ReloadEvent::Loaded(new_config) -> apply; ReloadEvent::Failed(issue) -> show message
//!     let _ = event;
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![warn(missing_docs)]

mod app_theme;
mod config;
mod edit;
mod error;
mod key_paths;
mod keymap;
mod keys;
mod linked;
mod linked_set;
mod linked_team;
mod linked_watch;
mod linked_write;
mod logview;
pub mod mobaxterm;
mod own;
mod paths;
pub mod putty;
#[cfg(windows)]
mod registry;
mod resolve;
mod schema;
mod settings;
mod settings_edit;
mod shell;
mod ssh_config;
mod tags;
mod theme;
mod watch;
mod widgets;
mod wsl;

pub use app_theme::{
    AppColor, AppColorGroup, AppPalette, AppTheme, AppThemeSet, DEFAULT_APP_THEME, LIGHT_APP_THEME,
    MIN_TEXT_CONTRAST, Rgba, accent_override, app_theme_title, builtin_app_themes,
    canonical_app_theme_name, default_app_theme, delete_app_theme, is_builtin_app_theme,
    rename_app_theme, save_app_theme, validate_app_theme_name,
};
pub use config::{Config, ensure_settings_file};
pub use error::ConfigIssue;
pub use key_paths::{KeyPaths, approve_key_path, record_imported_key_paths};
pub use keymap::{
    ActionDef, Conflict, ConflictKind, Keymap, KeymapError, Lookup, RdpRoute, action_defs,
    is_navigation, rdp_route, rdp_route_for,
};
pub use keys::{CHORD_TIMEOUT, Chord, Key, KeyCombo, KeyParseError, Modifiers};
pub use linked::{
    LINKED_PREFIX, LinkedFile, LinkedFiles, PasswordBinding, add_linked_file, bind_password,
    is_linked_id, linked_display_name, linked_id, move_linked_file, rdp_binding_target,
    rdp_secret_name, remove_linked_file, rename_linked_file, resolve_linked_path,
    set_linked_file_allow_changes, set_linked_file_folded, set_linked_file_path, split_linked_id,
    ssh_binding_target,
};
pub use linked_set::LinkedSet;
pub use linked_team::{
    MAX_TEAM_FILE_SIZE, TeamFile, TeamIssue, TeamKind, TeamSyntax, parse_team_file,
};
pub use linked_watch::{
    FileStamp, FsAccess, LINKED_HANG_AFTER, LINKED_POLL_INTERVAL, LinkedAccess, LinkedProblem,
    LinkedState, LinkedStatus, LinkedWatcher, probe_team_file,
};
pub use linked_write::{
    TeamChange, TeamEntry, TeamRefusal, TeamWriteError, TeamWriteReport, create_team_file,
    team_copy_of_rdp, team_copy_of_ssh, write_team_file,
};
pub use logview::{
    BUILTIN_LEVELS, LOG_COLORS, LOG_REGEX_SIZE_LIMIT, LogLevelDef, LogOpenPattern, LogRule,
    LogViewConfig, MAX_CUSTOM_LEVELS, NO_LEVEL_ID, build_regex, default_log_levels,
    default_log_patterns, default_log_rules, glob_match, insert_level_rule, is_valid_color,
    level_words_rule, load_log_view, log_color_label, log_view_to_toml, new_level_id,
    parse_hex_color, parse_log_view, save_log_view,
};
pub use own::{
    BatchOp, BatchOutcome, ConnectionFieldDef, DurableOrphan, HelperUpdate, OpenInTab,
    OwnConnections, OwnRdp, OwnSsh, OwnWsl, RdpKeyboardLayout, apply_batch, connection_fields,
    ensure_connections_file, example_connections_file, import_entries, rdp_keyboard_locales,
    remember_rdp, remember_target, remove_rdp, remove_ssh, set_ssh_durable, set_ssh_helper,
    set_wsl_options, upsert_rdp, upsert_ssh,
};
pub use paths::{APP_NAME, HOME_ENV, PORTABLE_MARKER, PRODUCT_NAME, PathMode, Paths, PathsError};
pub use resolve::{
    ConnectionEntry, ConnectionKind, ConnectionSource, Connections, ForeignKeyFile, ForeignList,
    HostAppSettings, KeyOrigin, LinkedRef, RdpTarget, ResolveError, ResolvedHost,
    StrictHostKeyChecking, Target, all_connections, is_own_connection, parse_rdp_target,
    parse_target,
};
pub use schema::{
    DefaultValue, Kind, SectionDef, SettingDef, find_setting, section_title, sections,
    settings_in_section, settings_schema,
};
pub use settings::{
    CloseTerminalGuard, CursorShape, SecondStart, Settings, ShellProfileDef, ShellSettings,
    SidebarSettings, SidebarSide, SystemSettings, TerminalSettings, UiLanguage, WindowSettings,
};
pub use settings_edit::{
    SettingValue, remove_shell_profile, reset_keybinding, reset_rdp_route, reset_setting,
    set_default_shell, set_keybinding, set_rdp_route, set_setting, upsert_shell_profile,
    validate_setting,
};
pub use shell::{ShellProfile, detect_builtin_profiles, merge_profiles};
pub use ssh_config::{Lookup as SshLookup, SshConfig, SshLocations};
pub use tags::{
    TagQuery, complete_tag, known_tags, normalize_tags, tag_suggestions, tags_by_use, tags_text,
};
pub use theme::{
    Rgb, Theme, ThemeSet, builtin_themes, delete_theme, is_builtin_theme, rename_theme, save_theme,
    validate_theme_name,
};
pub use watch::{ConfigWatcher, DEFAULT_POLL_INTERVAL, ReloadEvent};
pub use widgets::{
    LATER_WIDGETS, WIDGET_ICONS, WidgetDef, WidgetKind, WidgetTarget, add_later_widgets,
    default_widgets, default_widgets_for, fix_multiexec_icon, load_widgets, parse_widgets,
    save_widgets, widgets_to_toml,
};
pub use wsl::{WslDistribution, list_wsl_distributions};
