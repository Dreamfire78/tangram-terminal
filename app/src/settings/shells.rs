//! Section "Shells": the default shell and the shell profiles (create, edit, delete; built-in
//! profiles can be adjusted, which writes a profile with the same ID).

use std::collections::BTreeMap;

use eframe::egui;
use tangram_config::{
    Config, SettingDef, SettingValue, ShellProfile, ShellProfileDef, find_setting,
    remove_shell_profile, upsert_shell_profile,
};

use tangram_i18n::{Text, t};
use tangram_i18n_egui::{ResponseText, UiText, rich};

use super::{Cx, SearchItem, SectionId, widgets};

use crate::style::{self, Tone};
use crate::view::ui::DIM;

/// Row id of the profile list (errors of deleting).
const LIST_ROW: &str = "shell.profiles";

#[derive(Default)]
pub(crate) struct State {
    form: Option<ProfileForm>,
    /// Profile asked about ("Really delete?").
    confirm_delete: Option<String>,
}

/// The edit form of a profile.
#[derive(Debug, Clone, Default)]
pub(crate) struct ProfileForm {
    /// A new profile (the ID can be typed) or an existing one of the settings file.
    pub new: bool,
    /// The ID is given (existing profile, or adjusting a built-in one).
    pub id_fixed: bool,
    pub id: String,
    pub name: String,
    pub program: String,
    /// One argument per line.
    pub args: String,
    pub cwd: String,
    /// `NAME=value`, one per line.
    pub env: String,
    /// Always as administrator (Windows).
    pub admin: bool,
    pub error: Option<Text>,
    /// Give the first field the keyboard focus.
    focus: bool,
}

impl ProfileForm {
    /// An empty form for a new profile.
    pub fn blank() -> Self {
        Self {
            new: true,
            focus: true,
            ..Self::default()
        }
    }

    /// A form with the values of a profile. `own`: the profile is in the settings file.
    pub fn of(p: &ShellProfile, own: bool) -> Self {
        Self {
            new: !own,
            id_fixed: true,
            id: p.id.clone(),
            // The name in the current language (built-in profiles with a generic name follow it).
            name: if p.name == p.id {
                String::new()
            } else {
                p.title().resolve()
            },
            program: p.program.clone(),
            args: p.args.join("\n"),
            cwd: p
                .cwd
                .as_ref()
                .map(|c| c.display().to_string())
                .unwrap_or_default(),
            env: p
                .env
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("\n"),
            admin: p.admin,
            error: None,
            focus: true,
        }
    }

    /// The profile to write, or a message what is wrong. `own_ids`: IDs of the profiles
    /// in the settings file (a new profile must not reuse one).
    pub fn to_def(&self, own_ids: &[String]) -> Result<ShellProfileDef, Text> {
        let id = self.id.trim();
        if id.is_empty() {
            return Err(t::settings_shells::id_missing());
        }
        if id
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '"')
        {
            return Err(t::settings_shells::id_bad_chars());
        }
        if self.new && !self.id_fixed && own_ids.iter().any(|o| o == id) {
            return Err(t::settings_shells::id_taken(Text::data(id)));
        }
        let program = self.program.trim();
        if program.is_empty() {
            return Err(t::settings_shells::program_missing());
        }
        let args = self
            .args
            .lines()
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(str::to_owned)
            .collect();
        let mut env = BTreeMap::new();
        for (n, line) in self.env.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            match line.split_once('=') {
                Some((k, v)) if !k.trim().is_empty() => {
                    env.insert(k.trim().to_owned(), v.to_owned());
                }
                _ => {
                    return Err(t::settings_shells::env_line(n + 1));
                }
            }
        }
        let name = self.name.trim();
        let cwd = self.cwd.trim();
        Ok(ShellProfileDef {
            id: id.to_owned(),
            name: (!name.is_empty()).then(|| name.to_owned()),
            program: program.to_owned(),
            args,
            cwd: (!cwd.is_empty()).then(|| cwd.to_owned()),
            env,
            admin: self.admin,
        })
    }
}

fn own_ids(config: &Config) -> Vec<String> {
    config
        .settings
        .shell
        .profiles
        .iter()
        .map(|p| p.id.clone())
        .collect()
}

fn default_def() -> Option<&'static SettingDef> {
    find_setting("shell.default")
}

pub(crate) fn ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State) {
    if let Some(def) = default_def() {
        widgets::setting_row(ui, cx, def);
    }
    widgets::sub_title(ui, &t::settings_shells::profiles());
    let own = own_ids(cx.config);
    let default_id = default_def().map(|d| cx.value(d).display());

    // A form for a new profile is shown above the list.
    if state.form.as_ref().is_some_and(|f| f.new && !f.id_fixed) {
        form_ui(ui, cx, state, &own);
    } else if ui
        .add(widgets::icon_button(
            ui,
            "plus",
            &t::settings_shells::new_profile(),
        ))
        .clicked()
    {
        state.form = Some(ProfileForm::blank());
        state.confirm_delete = None;
    }
    ui.add_space(6.0);
    if let Some(e) = cx.error(LIST_ROW) {
        widgets::error_line(ui, e);
    }

    let shells: Vec<ShellProfile> = cx.config.shells.clone();
    for p in &shells {
        let is_own = own.contains(&p.id);
        let editing = state
            .form
            .as_ref()
            .is_some_and(|f| f.id_fixed && f.id == p.id);
        if editing {
            form_ui(ui, cx, state, &own);
            continue;
        }
        widgets::row_frame(ui, |ui| {
            widgets::split_row(
                ui,
                560.0,
                |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label_rich(widgets::item_title(&p.title()));
                        let chip = match (p.builtin, is_own) {
                            (true, _) => t::settings_shells::chip_builtin(),
                            (false, true) if is_builtin_id(&p.id) => {
                                t::settings_shells::chip_customized()
                            }
                            _ => t::settings_shells::chip_own(),
                        };
                        style::chip(
                            ui,
                            &chip,
                            if p.builtin { Tone::Neutral } else { Tone::Info },
                        );
                        if default_id.as_deref() == Some(p.id.as_str()) {
                            style::chip(ui, &t::settings_shells::chip_default(), Tone::Ok);
                        }
                        // The same red chip as on the block header.
                        if p.admin && crate::admin::supported() {
                            let (text, tone) = crate::admin::chip();
                            style::chip(ui, &text, tone);
                        }
                    });
                },
                |ui| profile_buttons(ui, cx, state, p, is_own, default_id.as_deref()),
            );
            let mut cmd = p.program.clone();
            for a in &p.args {
                cmd.push(' ');
                cmd.push_str(a);
            }
            // The command line is data.
            widgets::description(ui, &Text::data(cmd));
            let mut detail = t::settings_shells::detail_id(Text::data(p.id.as_str()));
            if let Some(c) = &p.cwd {
                detail = t::settings::dot_join(
                    detail,
                    t::settings_shells::detail_folder(Text::data(c.display().to_string())),
                );
            }
            if !p.env.is_empty() {
                detail = t::settings::dot_join(detail, t::settings_shells::detail_env(p.env.len()));
            }
            widgets::detail(ui, &detail);
        });
    }
}

/// IDs the program uses for its built-in profiles (`tangram_config::detect_builtin_profiles`).
const BUILTIN_IDS: &[&str] = &["powershell", "pwsh", "cmd", "git-bash", "login"];

/// The ID is one of a built-in profile (an own profile with it replaces that one).
fn is_builtin_id(id: &str) -> bool {
    BUILTIN_IDS.contains(&id) || installed_ids().iter().any(|i| i == id)
}

/// IDs of the installed shells (Linux: `/etc/shells`), detected once per process.
#[cfg(unix)]
fn installed_ids() -> &'static [String] {
    static IDS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    IDS.get_or_init(|| {
        tangram_config::detect_builtin_profiles()
            .into_iter()
            .map(|p| p.id)
            .collect()
    })
}

#[cfg(not(unix))]
fn installed_ids() -> &'static [String] {
    &[]
}

fn profile_buttons(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    state: &mut State,
    p: &ShellProfile,
    is_own: bool,
    default_id: Option<&str>,
) {
    if state.confirm_delete.as_deref() == Some(p.id.as_str()) {
        if ui.button_t(t::settings::no()).clicked() {
            state.confirm_delete = None;
        }
        if ui
            .add(tangram_i18n_egui::button_styled(
                t::settings::yes_delete(),
                |r| r.color(crate::view::ui::ERROR),
            ))
            .clicked()
        {
            let id = p.id.clone();
            cx.write(LIST_ROW, |paths| {
                remove_shell_profile(paths, &id).map(|_| ())
            });
            state.confirm_delete = None;
        }
        let text = if p.builtin || is_builtin_id(&p.id) {
            t::settings_shells::confirm_delete_customization()
        } else {
            t::settings::confirm_delete()
        };
        ui.label_rich(rich(text).color(crate::view::ui::WARN));
        return;
    }
    if is_own {
        if ui
            .add(widgets::icon_button(ui, "trash", &t::settings::delete()))
            .clicked()
        {
            state.confirm_delete = Some(p.id.clone());
        }
        if ui
            .add(widgets::icon_button(ui, "pen", &t::settings::edit()))
            .clicked()
        {
            state.form = Some(ProfileForm::of(p, true));
            state.confirm_delete = None;
        }
    } else if ui
        .button_t(t::settings_shells::customize())
        .on_hover_t(t::settings_shells::customize_tip())
        .clicked()
    {
        state.form = Some(ProfileForm::of(p, false));
        state.confirm_delete = None;
    }
    if default_id != Some(p.id.as_str())
        && ui.button_t(t::settings_shells::make_default()).clicked()
        && let Some(def) = default_def()
    {
        cx.set(def, SettingValue::Text(p.id.clone()));
    }
}

fn form_ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State, own: &[String]) {
    let Some(form) = state.form.as_mut() else {
        return;
    };
    let mut close = false;
    widgets::row_frame(ui, |ui| {
        let id = Text::data(form.id.as_str());
        let title = match (form.new, form.id_fixed) {
            (true, false) => t::settings_shells::new_profile(),
            (true, true) => t::settings_shells::form_customize(id),
            (false, _) => t::settings_shells::form_edit(id),
        };
        ui.label_rich(widgets::item_title(&title));
        ui.add_space(4.0);
        let focus = std::mem::take(&mut form.focus);
        egui::Grid::new(("settings-shell-form", form.id_fixed))
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label_t(t::settings_shells::field_id());
                if form.id_fixed {
                    ui.label_rich(rich(Text::data(form.id.as_str())).color(DIM));
                } else {
                    let r = ui.add(crate::inputs::Field::auto(tangram_i18n_egui::hint_text(
                        egui::TextEdit::singleline(&mut form.id)
                            .desired_width(widgets::fit(ui, widgets::WIDE_W)),
                        t::settings_shells::hint_id(),
                    )));
                    if focus {
                        r.request_focus();
                    }
                }
                ui.end_row();
                ui.label_t(t::settings_shells::field_name());
                let r = ui.add(crate::inputs::Field::auto(tangram_i18n_egui::hint_text(
                    egui::TextEdit::singleline(&mut form.name)
                        .desired_width(widgets::fit(ui, widgets::WIDE_W)),
                    t::settings_shells::hint_name(),
                )));
                if focus && form.id_fixed {
                    r.request_focus();
                }
                ui.end_row();
                ui.label_t(t::settings_shells::field_program());
                ui.add(crate::inputs::Field::auto(tangram_i18n_egui::hint_text(
                    egui::TextEdit::singleline(&mut form.program)
                        .desired_width(widgets::fit(ui, widgets::WIDE_W * 1.6)),
                    t::settings_shells::hint_program(),
                )));
                ui.end_row();
                ui.label_t(t::settings_shells::field_args());
                ui.add(crate::inputs::Field::auto(tangram_i18n_egui::hint_text(
                    egui::TextEdit::multiline(&mut form.args)
                        .desired_rows(2)
                        .desired_width(widgets::fit(ui, widgets::WIDE_W * 1.6)),
                    t::settings_shells::hint_args(),
                )));
                ui.end_row();
                ui.label_t(t::settings_shells::field_folder());
                ui.add(crate::inputs::Field::auto(tangram_i18n_egui::hint_text(
                    egui::TextEdit::singleline(&mut form.cwd)
                        .desired_width(widgets::fit(ui, widgets::WIDE_W * 1.6)),
                    t::settings_shells::hint_folder(),
                )));
                ui.end_row();
                ui.label_t(t::settings_shells::field_env());
                ui.add(crate::inputs::Field::auto(tangram_i18n_egui::hint_text(
                    egui::TextEdit::multiline(&mut form.env)
                        .desired_rows(2)
                        .desired_width(widgets::fit(ui, widgets::WIDE_W * 1.6)),
                    t::settings_shells::hint_env(),
                )));
                ui.end_row();
                // Only where admin shells exist (Windows); elsewhere the value in the file stays as it is.
                if crate::admin::supported() {
                    ui.label_t(t::admin::field_admin());
                    ui.checkbox_t(&mut form.admin, t::admin::hint_admin());
                    ui.end_row();
                }
            });
        if let Some(e) = &form.error {
            widgets::error_line(ui, e);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button_t(t::settings::save()).clicked() {
                match form.to_def(own) {
                    Err(e) => form.error = Some(e),
                    Ok(def) => {
                        let row = format!("shell.form.{}", def.id);
                        if cx.write(&row, |paths| upsert_shell_profile(paths, &def)) {
                            close = true;
                        } else {
                            form.error = cx.error(&row).cloned();
                            cx.clear_error(&row);
                        }
                    }
                }
            }
            if ui.button_t(t::settings::cancel()).clicked() {
                close = true;
            }
        });
    });
    if close {
        state.form = None;
    }
}

/// The default shell row: choice of the profiles; unknown IDs are shown with a warning.
pub(crate) fn default_shell_control(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    def: &'static SettingDef,
) -> Option<Text> {
    let current = cx.value(def).display();
    let shells = &cx.config.shells;
    let known = shells.iter().find(|p| p.id == current);
    let text = known.map_or_else(
        || t::settings_shells::unknown_id(Text::data(current.as_str())),
        ShellProfile::title,
    );
    let options: Vec<(String, Text)> = shells
        .iter()
        .map(|p| {
            let label = if p.name == p.id {
                p.title()
            } else {
                t::settings_shells::option(Text::data(p.id.as_str()), p.title())
            };
            (p.id.clone(), label)
        })
        .collect();
    let mut value = current.clone();
    let width = widgets::fit(ui, widgets::WIDE_W - 40.0);
    let changed = crate::inputs::select(
        ui,
        ("settings-shell", def.key),
        Some(width),
        &mut value,
        &options,
        Some(text),
    )
    .changed();
    let unknown = known.is_none();
    if changed {
        cx.set(def, SettingValue::Text(value));
    }
    unknown.then(|| t::settings_shells::unknown_profile(Text::data(current.as_str())))
}

pub(crate) fn search_items(config: &Config) -> Vec<SearchItem> {
    let mut items = Vec::new();
    if let Some(def) = default_def() {
        items.push(SearchItem::setting(SectionId::Shells, def));
    }
    for p in &config.shells {
        items.push(SearchItem::link(
            SectionId::Shells,
            t::settings_shells::search_profile(p.title()),
            t::settings_shells::search_program(Text::data(p.program.as_str())),
            &p.id,
        ));
    }
    items.push(SearchItem::link(
        SectionId::Shells,
        t::settings_shells::search_new(),
        t::settings_shells::search_new_description(),
        "shell.profiles",
    ));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(id: &str, program: &str) -> ProfileForm {
        ProfileForm {
            id: id.into(),
            program: program.into(),
            ..ProfileForm::blank()
        }
    }

    #[test]
    fn form_builds_the_profile() {
        let mut f = form(" bash2 ", " C:/msys/bash.exe ");
        f.name = "Bash 2".into();
        f.args = "--login\n\n -i \n".into();
        f.cwd = "  ".into();
        f.env = "A=1\n\nB = x=y\n".into();
        let d = f.to_def(&[]).unwrap();
        assert_eq!(d.id, "bash2");
        assert_eq!(d.name.as_deref(), Some("Bash 2"));
        assert_eq!(d.program, "C:/msys/bash.exe");
        assert_eq!(d.args, ["--login", "-i"]);
        assert_eq!(d.cwd, None);
        assert_eq!(d.env.get("A").map(String::as_str), Some("1"));
        assert_eq!(d.env.get("B").map(String::as_str), Some(" x=y"));
    }

    #[test]
    fn form_rejects_bad_input() {
        assert!(form("", "x").to_def(&[]).is_err());
        assert!(form("a b", "x").to_def(&[]).is_err());
        assert!(form("a", " ").to_def(&[]).is_err());
        let mut f = form("a", "x");
        f.env = "OK=1\nkaputt".into();
        let err = f.to_def(&[]).unwrap_err();
        assert!(err.resolve_in(tangram_i18n::Lang::De).contains("Zeile 2"));
        assert!(err.resolve_in(tangram_i18n::Lang::En).contains("line 2"));
        // a new profile must not reuse the ID of an own one
        assert!(form("a", "x").to_def(&["a".into()]).is_err());
        // editing that profile is fine
        let mut f = form("a", "x");
        f.new = false;
        f.id_fixed = true;
        assert!(f.to_def(&["a".into()]).is_ok());
    }

    #[test]
    fn form_round_trips_a_profile() {
        let p = ShellProfile {
            id: "x".into(),
            name: "X Shell".into(),
            program: "x.exe".into(),
            args: vec!["-a".into(), "b c".into()],
            cwd: Some("C:/w".into()),
            env: [("K".to_owned(), "v".to_owned())].into_iter().collect(),
            builtin: false,
            admin: false,
        };
        let f = ProfileForm::of(&p, true);
        assert!(!f.new && f.id_fixed);
        let d = f.to_def(&["x".into()]).unwrap();
        assert_eq!(d.args, ["-a", "b c"]);
        assert_eq!(d.cwd.as_deref(), Some("C:/w"));
        assert_eq!(d.name.as_deref(), Some("X Shell"));
        assert_eq!(d.env.len(), 1);
    }
}
