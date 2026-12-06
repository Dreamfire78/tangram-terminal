//! Section "System": the `[system]` settings (disk panels of the System block) and, on Linux, the
//! menu entry of the desktop (created only on a click).

use eframe::egui;
use tangram_config::{Config, settings_in_section};

use super::{Cx, SearchItem, SectionId, widgets};

#[derive(Default)]
pub(crate) struct State {
    #[cfg(target_os = "linux")]
    menu: menu::Page,
}

pub(crate) fn ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State) {
    for def in settings_in_section("system") {
        widgets::setting_row(ui, cx, def);
    }
    #[cfg(target_os = "linux")]
    menu::ui(ui, cx, &mut state.menu);
    #[cfg(not(target_os = "linux"))]
    let _ = state;
}

pub(crate) fn search_items(_config: &Config) -> Vec<SearchItem> {
    settings_in_section("system")
        .map(|d| SearchItem::setting(SectionId::System, d))
        .collect()
}

/// The menu entry of the desktop (Linux).
#[cfg(target_os = "linux")]
mod menu {
    use std::time::{Duration, Instant};

    use eframe::egui;
    use tangram_config::PathMode;
    use tangram_i18n::{Text, t};
    use tangram_i18n_egui::UiText;

    use super::{Cx, widgets};
    use crate::menuentry::{self, Status};

    /// How long a look at the files is reused (they change only by this page, but another
    /// program or a moved image may change them too).
    const RECHECK: Duration = Duration::from_secs(2);

    #[derive(Default)]
    pub(super) struct Page {
        status: Option<(Instant, Result<Status, Text>)>,
        /// The result of the last click: the message and whether it is an error.
        message: Option<(Text, bool)>,
    }

    pub(super) fn ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, page: &mut Page) {
        ui.add_space(12.0);
        widgets::sub_title(ui, &t::menuentry::title());
        widgets::description(ui, &t::menuentry::intro());
        if cx.paths().mode == PathMode::Portable {
            widgets::detail(ui, &t::menuentry::portable_note());
        }
        ui.add_space(4.0);

        let program = std::env::current_exe().ok();
        let data_home = menuentry::data_home();
        let (Some(program), Some(data_home)) = (program.clone(), data_home) else {
            let why = if program.is_none() {
                t::ipc::own_path_unknown()
            } else {
                t::menuentry::no_data_home()
            };
            widgets::error_line(ui, &why);
            return;
        };

        let stale = page
            .status
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() > RECHECK);
        if stale {
            let result = menuentry::status(&data_home, &program).map_err(|e| e.text());
            page.status = Some((Instant::now(), result));
        }
        let status = page.status.as_ref().map(|(_, s)| s.clone());
        let mut present = false;
        let mut outdated = false;
        match &status {
            Some(Ok(Status::Missing)) | None => ui.label_t(t::menuentry::state_missing()),
            Some(Ok(Status::Current)) => {
                present = true;
                ui.label_t(t::menuentry::state_current())
            }
            Some(Ok(Status::Outdated { exec })) => {
                present = true;
                outdated = true;
                let exec = exec.clone().unwrap_or_default();
                ui.label_t(t::menuentry::state_outdated(Text::data(exec)))
            }
            Some(Err(e)) => ui.label_t(t::menuentry::state_unreadable(e.clone())),
        };

        let mut action = None;
        ui.horizontal(|ui| {
            let create = if outdated {
                t::menuentry::update()
            } else {
                t::menuentry::create()
            };
            if (!present || outdated) && ui.button_t(create).clicked() {
                action = Some(true);
            }
            if present && ui.button_t(t::menuentry::remove()).clicked() {
                action = Some(false);
            }
        });
        if let Some(install) = action {
            let result = if install {
                menuentry::install(&data_home, &program)
            } else {
                menuentry::remove(&data_home)
            };
            page.message = Some(match result {
                Ok(()) => {
                    menuentry::refresh_database(&data_home);
                    let done = match (install, outdated) {
                        (false, _) => t::menuentry::removed(),
                        (true, true) => t::menuentry::updated(),
                        (true, false) => t::menuentry::created(),
                    };
                    (done, false)
                }
                Err(e) => (e.text(), true),
            });
            page.status = None;
            ui.ctx().request_repaint();
        }
        match &page.message {
            Some((text, true)) => widgets::error_line(ui, text),
            Some((text, false)) => widgets::detail(ui, text),
            None => {}
        }
    }
}
