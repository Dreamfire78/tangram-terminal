//! Language of the UI and the command line: from `window.language`, `auto` = the Windows
//! display language. Texts are resolved when they are drawn, so a switch takes effect with the next frame in
//! every window (all windows are immediate viewports of the root, `app.rs`).

use tangram_config::{Config, UiLanguage};
use tangram_i18n::LangPref;

/// The `tangram-i18n` preference of the setting.
pub(crate) fn pref(l: UiLanguage) -> LangPref {
    match l {
        UiLanguage::Auto => LangPref::Auto,
        UiLanguage::De => LangPref::De,
        UiLanguage::En => LangPref::En,
    }
}

/// Sets the language of this process from the (re)loaded configuration. `true`: it changed (the caller
/// repaints).
pub(crate) fn apply(config: &Config) -> bool {
    tangram_i18n::set_language(tangram_i18n::resolve(pref(config.settings.window.language)))
}

/// Sets the language for the command line (`tangram view …`), before any window or configuration exists:
/// `window.language` from `settings.toml` without creating anything; a missing or broken file is `auto`.
pub(crate) fn init_command_line() {
    tangram_i18n::set_language(tangram_i18n::resolve(pref(configured())));
}

fn configured() -> UiLanguage {
    let Ok(paths) = tangram_config::Paths::detect() else {
        return UiLanguage::default();
    };
    let file = paths.settings_file();
    let Ok(src) = std::fs::read_to_string(&file) else {
        return UiLanguage::default();
    };
    tangram_config::Settings::parse(&src, &file)
        .map(|(s, _)| s.window.language)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_i18n::Lang;

    #[test]
    fn fixed_settings_win_over_the_system_language() {
        let sys = || Lang::De;
        assert_eq!(
            tangram_i18n::resolve_with(pref(UiLanguage::En), None, sys),
            Lang::En
        );
        assert_eq!(
            tangram_i18n::resolve_with(pref(UiLanguage::Auto), None, sys),
            Lang::De
        );
        assert_eq!(
            tangram_i18n::resolve_with(pref(UiLanguage::De), None, || Lang::En),
            Lang::De
        );
    }
}
