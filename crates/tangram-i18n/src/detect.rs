//! Language of the system: the Windows display language, under Unix `LC_ALL` /
//! `LC_MESSAGES` / `LANG`. German → `de`, everything else → `en`.

use crate::Lang;

/// Primary language id of German in a Windows `LANGID` (`LANG_GERMAN`).
const LANG_GERMAN: u16 = 0x07;

/// Language of a Windows `LANGID` (e.g. from `GetUserDefaultUILanguage`): any German variant
/// (de-DE 0x0407, de-CH 0x0807, de-AT 0x0C07, …) → `De`, everything else → `En`.
pub fn lang_from_langid(langid: u16) -> Lang {
    if langid & 0x3ff == LANG_GERMAN {
        Lang::De
    } else {
        Lang::En
    }
}

/// Language of a POSIX locale name (`de_DE.UTF-8`, `de`, `de_AT@euro`, `en_US`, `C`): `de…` → `De`,
/// everything else → `En`.
pub fn lang_from_locale(locale: &str) -> Lang {
    let code = locale
        .split(['_', '.', '@', '-'])
        .next()
        .unwrap_or_default();
    if code.eq_ignore_ascii_case("de") {
        Lang::De
    } else {
        Lang::En
    }
}

/// Language from the POSIX locale variables, in their order of precedence (`LC_ALL`, `LC_MESSAGES`,
/// `LANG`; the first one that is set and not empty decides). `var` reads a variable.
pub fn lang_from_env(var: impl Fn(&str) -> Option<String>) -> Lang {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(|name| var(name).filter(|v| !v.is_empty()))
        .map_or(Lang::En, |v| lang_from_locale(&v))
}

/// The language of the system: the Windows display language of the user.
#[cfg(windows)]
pub fn system_language() -> Lang {
    // SAFETY: no arguments, no pointers; the function only reads the user's language setting.
    let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    lang_from_langid(id)
}

/// The language of the system: from the POSIX locale variables.
#[cfg(unix)]
pub fn system_language() -> Lang {
    lang_from_env(|name| std::env::var(name).ok())
}

/// The language of the system: English on other platforms.
#[cfg(not(any(windows, unix)))]
pub fn system_language() -> Lang {
    Lang::En
}
