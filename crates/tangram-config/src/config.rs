//! The complete, resolved configuration.

use tangram_i18n::t::config_issue as m;

use crate::app_theme::{AppPalette, AppTheme, AppThemeSet, accent_override, default_app_theme};
use crate::error::{ConfigIssue, read_file};
use crate::keymap::Keymap;
use crate::logview::{LogViewConfig, load_log_view};
use crate::paths::Paths;
use crate::resolve::Connections;
use crate::settings::Settings;
use crate::shell::{ShellProfile, detect_builtin_profiles, merge_profiles};
use crate::ssh_config::SshLocations;
use crate::theme::{Theme, ThemeSet, builtin_themes};
use crate::widgets::{WidgetDef, default_widgets, load_widgets};

/// Everything the app needs from the configuration folder, validated and merged with defaults.
#[derive(Debug, Clone)]
pub struct Config {
    /// Folders this configuration was loaded from.
    pub paths: Paths,
    /// Values of `settings.toml` (defaults for everything not set).
    pub settings: Settings,
    /// All colour schemes (built-in and user files).
    pub themes: ThemeSet,
    /// The colour scheme selected by `terminal.theme` (falls back to Campbell).
    pub theme: Theme,
    /// All app designs (built-in and user files in `app-themes/`).
    pub app_themes: AppThemeSet,
    /// The app design selected by `window.app_theme` (falls back to "Tangram Dark").
    pub app_theme: AppTheme,
    /// Key bindings: defaults plus `[keybindings]` overrides.
    pub keymap: Keymap,
    /// Built-in and user shell profiles.
    pub shells: Vec<ShellProfile>,
    /// SSH hosts of `~/.ssh/config`, own connections of `connections.toml`.
    pub connections: Connections,
    /// Sidebar widgets (`widgets.toml`; the default widgets if the file does not exist).
    pub widgets: Vec<WidgetDef>,
    /// Log view: file patterns and highlighting rules (`logview.toml`; factory defaults if the
    /// file does not exist).
    pub log_view: LogViewConfig,
    /// Non-fatal findings (unknown keys, unknown theme, key conflicts, ...).
    pub warnings: Vec<ConfigIssue>,
}

impl Config {
    /// The colour scheme for a terminal block of a connection that names `name`.
    /// No name, an empty one or a scheme that does not exist (deleted, renamed) gives the
    /// global scheme [`Config::theme`], without an error.
    pub fn theme_for(&self, name: Option<&str>) -> &Theme {
        name.map(str::trim)
            .filter(|n| !n.is_empty())
            .and_then(|n| self.themes.get(n))
            .unwrap_or(&self.theme)
    }

    /// Loads the configuration from `paths`.
    ///
    /// A missing `settings.toml` or `themes/` is fine (defaults). An invalid file is an error
    /// with file, line and a message; callers that reload keep their previous `Config`.
    pub fn load(paths: &Paths) -> Result<Self, ConfigIssue> {
        Self::load_with(paths, detect_builtin_profiles(), &SshLocations::detect())
    }

    /// Like [`Config::load`] with a given list of built-in shell profiles (for tests). The
    /// `ssh_config` files are **not** read (use [`Config::load_with`]).
    pub fn load_with_shells(
        paths: &Paths,
        builtin_shells: Vec<ShellProfile>,
    ) -> Result<Self, ConfigIssue> {
        Self::load_with(paths, builtin_shells, &SshLocations::none())
    }

    /// Like [`Config::load`] with given built-in shell profiles and `ssh_config` locations.
    pub fn load_with(
        paths: &Paths,
        builtin_shells: Vec<ShellProfile>,
        ssh: &SshLocations,
    ) -> Result<Self, ConfigIssue> {
        let file = paths.settings_file();
        let mut warnings = Vec::new();

        let settings = if file.is_file() {
            let src = read_file(&file)?;
            let (settings, w) = Settings::parse(&src, &file)?;
            warnings.extend(w);
            settings
        } else {
            Settings::default()
        };

        let themes = ThemeSet::load_dir(&paths.themes_dir(), &mut warnings)?;

        let (keymap, key_warnings) =
            Keymap::with_overrides(&settings.keybindings).map_err(|e| {
                let src = read_file(&file).unwrap_or_default();
                ConfigIssue::at_line(
                    &file,
                    crate::error::find_key_line(&src, &["keybindings", &e.action]),
                    e.text(),
                )
            })?;
        let src = read_file(&file).unwrap_or_default();
        for w in key_warnings {
            let line = crate::error::find_key_line(&src, &["keybindings", &w.action]);
            warnings.push(ConfigIssue::at_line(&file, line, w.text()));
        }
        for c in keymap.conflicts() {
            warnings.push(ConfigIssue::new(&file, c.text()));
        }

        let theme = match themes.get(&settings.terminal.theme) {
            Some(t) => t.clone(),
            None => {
                warnings.push(ConfigIssue::at_line(
                    &file,
                    crate::error::find_key_line(&src, &["terminal", "theme"]),
                    m::theme_not_found(
                        themes.names().join(", "),
                        crate::schema::DEFAULT_THEME,
                        &settings.terminal.theme,
                    ),
                ));
                themes
                    .get(crate::schema::DEFAULT_THEME)
                    .cloned()
                    .or_else(|| builtin_themes().into_iter().next())
                    .unwrap_or_else(|| builtin_themes().swap_remove(0))
            }
        };

        // The old German names of the built-in designs are read as the canonical ones, so
        // the settings page sees the same value in every language.
        let mut settings = settings;
        settings.window.app_theme =
            crate::app_theme::canonical_app_theme_name(&settings.window.app_theme).to_owned();
        let app_themes = AppThemeSet::load_dir(&paths.app_themes_dir(), &mut warnings)?;
        let app_theme = match app_themes.get(&settings.window.app_theme) {
            Some(t) => t.clone(),
            None => {
                warnings.push(ConfigIssue::at_line(
                    &file,
                    crate::error::find_key_line(&src, &["window", "app_theme"]),
                    m::app_theme_not_found(
                        app_themes.names().join(", "),
                        crate::app_theme::DEFAULT_APP_THEME,
                        &settings.window.app_theme,
                    ),
                ));
                default_app_theme()
            }
        };

        let shells = merge_profiles(builtin_shells, &settings.shell.profiles);
        if !shells.iter().any(|s| s.id == settings.shell.default) {
            warnings.push(ConfigIssue::at_line(
                &file,
                crate::error::find_key_line(&src, &["shell", "default"]),
                m::shell_not_found(
                    shells
                        .iter()
                        .map(|s| s.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    &settings.shell.default,
                ),
            ));
        }

        let connections = Connections::load(paths, ssh);
        warnings.extend(connections.warnings.iter().cloned());

        if let Err(e) = crate::widgets::add_later_widgets(paths) {
            warnings.push(e);
        }
        if let Err(e) = crate::widgets::fix_multiexec_icon(paths) {
            warnings.push(e);
        }
        let (widgets, w) = load_widgets(paths, !connections.rdp().is_empty())?;
        warnings.extend(w);

        let (log_view, w) = load_log_view(paths)?;
        warnings.extend(w);

        Ok(Self {
            paths: paths.clone(),
            settings,
            themes,
            theme,
            app_themes,
            app_theme,
            keymap,
            shells,
            connections,
            widgets,
            log_view,
            warnings,
        })
    }

    /// Pure defaults (no files read), with the detected shells. Useful if the very first load
    /// fails and the app still has to start.
    pub fn defaults(paths: &Paths) -> Self {
        let settings = Settings::default();
        let themes = ThemeSet::builtin();
        let theme = themes
            .get(&settings.terminal.theme)
            .cloned()
            .unwrap_or_else(|| builtin_themes().swap_remove(0));
        Self {
            paths: paths.clone(),
            shells: merge_profiles(detect_builtin_profiles(), &[]),
            settings,
            themes,
            theme,
            app_themes: AppThemeSet::builtin(),
            app_theme: default_app_theme(),
            keymap: Keymap::defaults(),
            connections: Connections::empty_for(paths),
            widgets: default_widgets(),
            log_view: LogViewConfig::default(),
            warnings: Vec::new(),
        }
    }

    /// The resolved colours of the UI: the selected app design with the accent override of
    /// `window.accent_color`.
    pub fn app_palette(&self) -> AppPalette {
        self.app_theme
            .resolve(accent_override(&self.settings.window.accent_color))
    }

    /// The shell profile with this ID.
    pub fn shell(&self, id: &str) -> Option<&ShellProfile> {
        self.shells.iter().find(|s| s.id == id)
    }

    /// The profile selected by `shell.default`, or the first available one.
    pub fn default_shell(&self) -> Option<&ShellProfile> {
        self.shell(&self.settings.shell.default)
            .or_else(|| self.shells.first())
    }
}

/// Creates the folders and, if missing, the commented example `settings.toml`.
///
/// Returns `true` if the file was created. An existing file is never touched.
pub fn ensure_settings_file(paths: &Paths) -> std::io::Result<bool> {
    paths.ensure_dirs()?;
    let file = paths.settings_file();
    if file.exists() {
        return Ok(false);
    }
    crate::edit::write_atomic(&file, &Settings::example_file())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::testutil::TempDir;
    use crate::widgets::WidgetKind;
    use std::collections::BTreeMap;

    /// The Windows profiles; elsewhere also the default profile of that system (last, so the first-profile
    /// fallback stays the same everywhere).
    fn shells() -> Vec<ShellProfile> {
        let ids: &[&str] = if cfg!(windows) {
            &["powershell", "cmd"]
        } else {
            &["powershell", "cmd", crate::schema::DEFAULT_SHELL]
        };
        ids.iter()
            .map(|id| ShellProfile {
                id: id.to_string(),
                name: id.to_string(),
                program: format!("{id}.exe"),
                args: vec![],
                cwd: None,
                env: BTreeMap::new(),
                builtin: true,
                admin: false,
            })
            .collect()
    }

    fn load(paths: &Paths) -> Result<Config, ConfigIssue> {
        Config::load_with_shells(paths, shells())
    }

    fn write_settings(paths: &Paths, text: &str) {
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(paths.settings_file(), text).unwrap();
    }

    #[test]
    fn empty_folder_gives_defaults() {
        let dir = TempDir::new("cfg-empty");
        let paths = Paths::in_home(&dir.0);
        let c = load(&paths).unwrap();
        assert_eq!(c.settings, Settings::default());
        assert_eq!(c.theme.name, "Campbell");
        assert_eq!(c.keymap, Keymap::defaults());
        assert!(c.warnings.is_empty());
    }

    #[test]
    fn loading_appends_a_later_widget_once() {
        let dir = TempDir::new("cfg-later-widget");
        let paths = Paths::in_home(&dir.0);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(
            paths.widgets_file(),
            "[[widget]]\nkind = \"terminal\"\nicon = \"terminal\"\n",
        )
        .unwrap();
        let kinds = |c: &Config| c.widgets.iter().map(|w| w.kind).collect::<Vec<_>>();
        let c = load(&paths).unwrap();
        assert!(c.warnings.is_empty(), "{:?}", c.warnings);
        assert_eq!(
            kinds(&c),
            [
                WidgetKind::Terminal,
                WidgetKind::Multiexec,
                WidgetKind::Processes
            ]
        );
        // Removed by the user: it stays away.
        std::fs::write(
            paths.widgets_file(),
            "[[widget]]\nkind = \"terminal\"\nicon = \"terminal\"\n",
        )
        .unwrap();
        assert_eq!(kinds(&load(&paths).unwrap()), [WidgetKind::Terminal]);
    }

    #[test]
    fn first_start_creates_example_which_loads() {
        let dir = TempDir::new("cfg-first");
        let paths = Paths::in_home(&dir.0);
        assert!(ensure_settings_file(&paths).unwrap());
        assert!(paths.settings_file().is_file());
        assert!(paths.themes_dir().is_dir());
        assert!(paths.state_dir.is_dir());
        let c = load(&paths).unwrap();
        assert_eq!(c.settings, Settings::default());
        assert!(c.warnings.is_empty(), "{:?}", c.warnings);
        // second call keeps user edits
        std::fs::write(paths.settings_file(), "[terminal]\nfont_size = 20\n").unwrap();
        assert!(!ensure_settings_file(&paths).unwrap());
        assert_eq!(load(&paths).unwrap().settings.terminal.font_size, 20.0);
    }

    #[test]
    fn settings_theme_keymap_and_shell_are_resolved() {
        let dir = TempDir::new("cfg-full");
        let paths = Paths::in_home(&dir.0);
        write_settings(
            &paths,
            r#"
            [terminal]
            theme = "nord"
            [shell]
            default = "cmd"
            [[shell.profiles]]
            id = "wsl"
            program = "wsl.exe"
            [keybindings]
            "tab:new" = ["Ctrl+T"]
            "#,
        );
        let c = load(&paths).unwrap();
        assert_eq!(c.theme.name, "Nord");
        assert_eq!(c.default_shell().map(|s| s.id.as_str()), Some("cmd"));
        assert!(c.shell("wsl").is_some());
        assert_eq!(c.keymap.bindings_for("tab:new").len(), 1);
        assert!(c.warnings.is_empty(), "{:?}", c.warnings);
    }

    #[test]
    fn unknown_theme_and_shell_warn_and_fall_back() {
        let dir = TempDir::new("cfg-fallback");
        let paths = Paths::in_home(&dir.0);
        write_settings(
            &paths,
            "[terminal]\ntheme = \"Gibtsnicht\"\n[shell]\ndefault = \"zsh\"\n",
        );
        let c = load(&paths).unwrap();
        assert_eq!(c.theme.name, "Campbell");
        assert_eq!(c.default_shell().map(|s| s.id.as_str()), Some("powershell"));
        assert_eq!(c.warnings.len(), 2);
        assert_eq!(c.warnings[0].line, Some(2));
    }

    #[test]
    fn connection_theme_falls_back_to_the_global_scheme() {
        let dir = TempDir::new("cfg-conn-theme");
        let paths = Paths::in_home(&dir.0);
        write_settings(
            &paths,
            "[terminal]
theme = \"nord\"
",
        );
        let c = load(&paths).unwrap();
        assert_eq!(c.theme_for(None).name, "Nord");
        assert_eq!(c.theme_for(Some("")).name, "Nord");
        assert_eq!(c.theme_for(Some("  ")).name, "Nord");
        assert_eq!(c.theme_for(Some("Campbell")).name, "Campbell");
        assert_eq!(c.theme_for(Some("campbell")).name, "Campbell");
        // Deleted or renamed: the global scheme, no panic.
        assert_eq!(c.theme_for(Some("Gibtsnicht")).name, "Nord");
    }

    #[test]
    fn errors_name_file_and_line() {
        let dir = TempDir::new("cfg-err");
        let paths = Paths::in_home(&dir.0);
        write_settings(&paths, "[terminal]\nfont_size = 1000\n");
        let e = load(&paths).unwrap_err();
        assert_eq!(e.file, paths.settings_file());
        assert_eq!(e.line, Some(2));

        write_settings(&paths, "[keybindings]\n\"tab:new\" = [\"Ctrl+Quatsch\"]\n");
        let e = load(&paths).unwrap_err();
        assert_eq!(e.line, Some(2));
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("Quatsch")
        );
    }

    #[test]
    fn utf8_bom_keeps_lines_and_values() {
        // PowerShell 5.1 `Set-Content -Encoding UTF8` writes a BOM before the first header.
        let dir = TempDir::new("cfg-bom");
        let paths = Paths::in_home(&dir.0);
        write_settings(&paths, "\u{feff}[terminal]\nfont_size = 1000\n");
        let e = load(&paths).unwrap_err();
        assert_eq!(e.line, Some(2), "{e}");
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("terminal.font_size")
        );

        write_settings(
            &paths,
            "\u{feff}[terminal]\nfont_size = 18\ntheme = \"Gibtsnicht\"\n",
        );
        let c = load(&paths).unwrap();
        assert_eq!(c.settings.terminal.font_size, 18.0);
        let w = c
            .warnings
            .iter()
            .find(|w| {
                w.message
                    .resolve_in(tangram_i18n::Lang::De)
                    .contains("Gibtsnicht")
            })
            .unwrap();
        assert_eq!(w.line, Some(3));
    }

    #[test]
    fn key_conflicts_and_unknown_actions_are_warnings() {
        let dir = TempDir::new("cfg-conflict");
        let paths = Paths::in_home(&dir.0);
        write_settings(
            &paths,
            "[keybindings]\n\"tab:close\" = [\"Alt+T\"]\n\"foo:bar\" = [\"F5\"]\n",
        );
        let c = load(&paths).unwrap();
        assert_eq!(c.warnings.len(), 2);
        assert!(c.warnings.iter().any(|w| {
            w.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("doppelt")
        }));
        assert!(c.warnings.iter().any(|w| {
            w.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("foo:bar")
                && w.line == Some(3)
        }));
    }

    #[test]
    fn user_theme_file_is_used() {
        let dir = TempDir::new("cfg-theme");
        let paths = Paths::in_home(&dir.0);
        write_settings(&paths, "[terminal]\ntheme = \"Mein\"\n");
        std::fs::create_dir_all(paths.themes_dir()).unwrap();
        let mut t = builtin_themes().swap_remove(0);
        t.name = "Mein".into();
        std::fs::write(paths.themes_dir().join("Mein.toml"), t.to_toml()).unwrap();
        assert_eq!(load(&paths).unwrap().theme.name, "Mein");
        std::fs::write(paths.themes_dir().join("Mein.toml"), "kaputt =").unwrap();
        let e = load(&paths).unwrap_err();
        assert!(e.file.ends_with("Mein.toml"));
    }
}
