//! The keyboard layout an RDP session gets for `keyboard_layout = "auto"` on Linux: the desktop's XKB layout as
//! a Windows keyboard layout id (KLID), the server then translates the scancodes with the same layout.
//!
//! Sources, first hit wins (no external programs):
//! 1. `XKB_DEFAULT_LAYOUT` / `XKB_DEFAULT_VARIANT` (what xkbcommon itself uses when set);
//! 2. on X11 the root window property `_XKB_RULES_NAMES` (the layout of the running X server; with several
//!    layouts the active group);
//! 3. the system setting `localectl` writes: `/etc/default/keyboard` (Debian, Ubuntu),
//!    `/etc/X11/xorg.conf.d/00-keyboard.conf`, `/etc/vconsole.conf` (`XKBLAYOUT=`);
//! 4. the locale (`LC_ALL`, `LC_CTYPE`, `LANG`: `de_DE.UTF-8` → German).
//!
//! Nothing found: 0, the server chooses. A Wayland desktop keeps the user's layout in its own settings (GNOME,
//! KDE); there the system setting and the locale stand in for it.

// Only the Linux connect path uses this; elsewhere only the tests do.
#![cfg_attr(not(unix), allow(dead_code))]

/// An XKB layout with its variant (empty: none).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Xkb {
    pub layout: String,
    pub variant: String,
}

impl Xkb {
    /// Layout `group` (0-based) of comma-separated lists ("de,us" with variants ",intl"); the first if the
    /// group does not exist. `None` without a layout.
    pub fn of_lists(layouts: &str, variants: &str, group: usize) -> Option<Self> {
        let list: Vec<&str> = layouts.split(',').map(str::trim).collect();
        let i = if group < list.len() { group } else { 0 };
        let layout = list.get(i).copied().unwrap_or("").to_owned();
        if layout.is_empty() {
            return None;
        }
        let variant = variants
            .split(',')
            .nth(i)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        Some(Self { layout, variant })
    }
}

/// Everything the lookup reads, gathered by the caller (so that the rules can be tested).
#[derive(Debug, Default)]
pub(crate) struct Sources {
    /// `XKB_DEFAULT_LAYOUT`, `XKB_DEFAULT_VARIANT`.
    pub env_layout: Option<String>,
    pub env_variant: Option<String>,
    /// From `_XKB_RULES_NAMES` (X11 only).
    pub x11: Option<Xkb>,
    /// Contents of `/etc/default/keyboard`, `/etc/X11/xorg.conf.d/00-keyboard.conf`, `/etc/vconsole.conf`.
    pub default_keyboard: Option<String>,
    pub xorg_conf: Option<String>,
    pub vconsole: Option<String>,
    /// The locale (`LC_ALL`, else `LC_CTYPE`, else `LANG`).
    pub locale: Option<String>,
}

/// The layout id for the session (0: none found, the server chooses).
pub(crate) fn layout_id(s: &Sources) -> u32 {
    let env = s
        .env_layout
        .as_deref()
        .and_then(|l| Xkb::of_lists(l, s.env_variant.as_deref().unwrap_or(""), 0));
    let xkb = env
        .or_else(|| s.x11.clone())
        .or_else(|| s.default_keyboard.as_deref().and_then(shell_vars_layout))
        .or_else(|| s.xorg_conf.as_deref().and_then(xorg_conf_layout))
        .or_else(|| s.vconsole.as_deref().and_then(shell_vars_layout));
    xkb.and_then(|x| klid_of_xkb(&x.layout, &x.variant))
        .or_else(|| s.locale.as_deref().and_then(klid_of_locale))
        .unwrap_or(0)
}

/// The value of `_XKB_RULES_NAMES`: rules, model, layouts, variants, options, each ending in NUL.
pub(crate) fn rules_names(value: &[u8], group: usize) -> Option<Xkb> {
    let mut parts = value.split(|b| *b == 0).map(String::from_utf8_lossy);
    let _rules = parts.next()?;
    let _model = parts.next()?;
    let layouts = parts.next()?;
    let variants = parts.next().unwrap_or_default();
    Xkb::of_lists(&layouts, &variants, group)
}

/// `XKBLAYOUT="de"` / `XKBVARIANT="nodeadkeys"` of a shell variable file (`/etc/default/keyboard`,
/// `/etc/vconsole.conf`).
pub(crate) fn shell_vars_layout(text: &str) -> Option<Xkb> {
    let value = |name: &str| {
        text.lines()
            .map(str::trim)
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.split_once('='))
            .filter(|(k, _)| k.trim().trim_start_matches("export ").trim() == name)
            .map(|(_, v)| v.trim().trim_matches(['"', '\'']).to_owned())
            .next_back()
    };
    Xkb::of_lists(
        &value("XKBLAYOUT")?,
        &value("XKBVARIANT").unwrap_or_default(),
        0,
    )
}

/// `Option "XkbLayout" "de"` / `Option "XkbVariant" "..."` of an xorg.conf section (`localectl` writes them).
pub(crate) fn xorg_conf_layout(text: &str) -> Option<Xkb> {
    let value = |name: &str| {
        text.lines()
            .map(str::trim)
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| {
                let mut q = l.split('"');
                let head = q.next()?.trim();
                let key = q.next()?;
                let _ = q.next()?;
                let val = q.next()?;
                (head.eq_ignore_ascii_case("Option") && key.eq_ignore_ascii_case(name))
                    .then(|| val.to_owned())
            })
            .next()
    };
    Xkb::of_lists(
        &value("XkbLayout")?,
        &value("XkbVariant").unwrap_or_default(),
        0,
    )
}

/// The Windows layout id of an XKB layout and variant (`None`: unknown).
pub(crate) fn klid_of_xkb(layout: &str, variant: &str) -> Option<u32> {
    let id = match (layout, variant) {
        ("us", "intl" | "alt-intl") => 0x0002_0409,
        ("us", "dvorak") => 0x0001_0409,
        ("us", _) => 0x0409,
        ("gb", _) => 0x0809,
        ("ie", _) => 0x1809,
        // Austria uses the German layout.
        ("de" | "at", _) => 0x0407,
        ("ch", "fr" | "fr_nodeadkeys") => 0x100C,
        ("ch", _) => 0x0807,
        ("fr", _) => 0x040C,
        ("be", _) => 0x080C,
        ("ca", _) => 0x1009,
        ("es", _) => 0x040A,
        ("latam", _) => 0x080A,
        ("pt", _) => 0x0816,
        ("br", _) => 0x0416,
        ("it", _) => 0x0410,
        ("nl", _) => 0x0413,
        ("dk", _) => 0x0406,
        ("no", _) => 0x0414,
        ("se", _) => 0x041D,
        ("fi", _) => 0x040B,
        ("is", _) => 0x040F,
        ("pl", _) => 0x0415,
        ("cz", _) => 0x0405,
        ("sk", _) => 0x041B,
        ("hu", _) => 0x040E,
        ("si", _) => 0x0424,
        ("hr", _) => 0x041A,
        ("ro", _) => 0x0418,
        ("bg", _) => 0x0402,
        ("gr", _) => 0x0408,
        ("tr", _) => 0x041F,
        ("ru", _) => 0x0419,
        ("ua", _) => 0x0422,
        ("by", _) => 0x0423,
        ("ee", _) => 0x0425,
        ("lv", _) => 0x0426,
        ("lt", _) => 0x0427,
        ("il", _) => 0x040D,
        ("jp", _) => 0x0411,
        ("kr", _) => 0x0412,
        ("cn", _) => 0x0804,
        ("tw", _) => 0x0404,
        ("th", _) => 0x041E,
        _ => return None,
    };
    Some(id)
}

/// The layout id of a locale (`de_DE.UTF-8`, `fr_CH`): the locale list of `keyboard_layout`, else the country
/// or language as an XKB layout. `C`/`POSIX`: `None`.
pub(crate) fn klid_of_locale(locale: &str) -> Option<u32> {
    let name = locale.split(['.', '@']).next().unwrap_or("").trim();
    let (lang, country) = name.split_once('_').unwrap_or((name, ""));
    if lang.is_empty() || lang == "C" || lang == "POSIX" {
        return None;
    }
    if !country.is_empty()
        && let Ok(tangram_config::RdpKeyboardLayout::Id(id)) =
            tangram_config::RdpKeyboardLayout::parse(&format!("{lang}-{country}"))
    {
        // The locale list holds language ids; the layouts of de-AT and the like are those of their XKB country.
        return klid_of_xkb(&country.to_ascii_lowercase(), "").or(Some(id));
    }
    klid_of_xkb(&country.to_ascii_lowercase(), "").or_else(|| klid_of_xkb(lang, ""))
}

/// Reads the sources of this system and returns the layout id (Linux and other Unix systems).
#[cfg(unix)]
pub(crate) fn system_layout() -> u32 {
    let env = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let read = |path: &str| std::fs::read_to_string(path).ok();
    let s = Sources {
        env_layout: env("XKB_DEFAULT_LAYOUT"),
        env_variant: env("XKB_DEFAULT_VARIANT"),
        x11: if crate::rdpkeys::uses_x11() {
            crate::syskeys::x11_rules_names()
        } else {
            None
        },
        default_keyboard: read("/etc/default/keyboard"),
        xorg_conf: read("/etc/X11/xorg.conf.d/00-keyboard.conf"),
        vconsole: read("/etc/vconsole.conf"),
        locale: env("LC_ALL")
            .or_else(|| env("LC_CTYPE"))
            .or_else(|| env("LANG")),
    };
    layout_id(&s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xkb(layout: &str, variant: &str) -> Xkb {
        Xkb {
            layout: layout.into(),
            variant: variant.into(),
        }
    }

    #[test]
    fn xkb_layouts_become_windows_layout_ids() {
        assert_eq!(klid_of_xkb("de", ""), Some(0x0407));
        assert_eq!(klid_of_xkb("de", "nodeadkeys"), Some(0x0407));
        assert_eq!(klid_of_xkb("at", ""), Some(0x0407));
        assert_eq!(klid_of_xkb("ch", ""), Some(0x0807));
        assert_eq!(klid_of_xkb("ch", "fr"), Some(0x100C));
        assert_eq!(klid_of_xkb("us", ""), Some(0x0409));
        assert_eq!(klid_of_xkb("us", "intl"), Some(0x0002_0409));
        assert_eq!(klid_of_xkb("gb", ""), Some(0x0809));
        assert_eq!(klid_of_xkb("fr", "oss"), Some(0x040C));
        assert_eq!(klid_of_xkb("xx", ""), None);
    }

    #[test]
    fn rules_names_give_the_active_group() {
        let v = b"evdev\0pc105\0de,us\0nodeadkeys,\0grp:alt_shift_toggle\0";
        assert_eq!(rules_names(v, 0), Some(xkb("de", "nodeadkeys")));
        assert_eq!(rules_names(v, 1), Some(xkb("us", "")));
        assert_eq!(rules_names(v, 7), Some(xkb("de", "nodeadkeys")));
        assert_eq!(rules_names(b"evdev\0pc105\0us\0", 0), Some(xkb("us", "")));
        assert_eq!(rules_names(b"evdev\0pc105\0\0\0\0", 0), None);
        assert_eq!(rules_names(b"evdev", 0), None);
    }

    #[test]
    fn system_files_are_read_like_localectl_writes_them() {
        let debian = "# KEYBOARD CONFIGURATION FILE\nXKBMODEL=\"pc105\"\nXKBLAYOUT=\"ch\"\nXKBVARIANT=\"fr\"\nXKBOPTIONS=\"\"\n";
        assert_eq!(shell_vars_layout(debian), Some(xkb("ch", "fr")));
        let vconsole = "KEYMAP=de-latin1\nXKBLAYOUT=de\n";
        assert_eq!(shell_vars_layout(vconsole), Some(xkb("de", "")));
        assert_eq!(shell_vars_layout("KEYMAP=us\n"), None);
        let xorg = "Section \"InputClass\"\n        Identifier \"system-keyboard\"\n        MatchIsKeyboard \"on\"\n        Option \"XkbLayout\" \"de,us\"\n        Option \"XkbVariant\" \"nodeadkeys,\"\nEndSection\n";
        assert_eq!(xorg_conf_layout(xorg), Some(xkb("de", "nodeadkeys")));
        assert_eq!(
            xorg_conf_layout("Section \"InputClass\"\nEndSection\n"),
            None
        );
    }

    #[test]
    fn locales_stand_in_for_a_missing_layout() {
        assert_eq!(klid_of_locale("de_DE.UTF-8"), Some(0x0407));
        assert_eq!(klid_of_locale("de_AT.UTF-8"), Some(0x0407));
        assert_eq!(klid_of_locale("de_CH.UTF-8"), Some(0x0807));
        assert_eq!(klid_of_locale("en_US.UTF-8"), Some(0x0409));
        assert_eq!(klid_of_locale("en_GB"), Some(0x0809));
        assert_eq!(klid_of_locale("fr_FR@euro"), Some(0x040C));
        assert_eq!(klid_of_locale("sv_SE.UTF-8"), Some(0x041D));
        assert_eq!(klid_of_locale("C.UTF-8"), None);
        assert_eq!(klid_of_locale("POSIX"), None);
        assert_eq!(klid_of_locale(""), None);
    }

    #[test]
    fn the_first_source_with_a_layout_wins() {
        let mut s = Sources {
            env_layout: Some("fr".into()),
            x11: Some(xkb("ch", "")),
            default_keyboard: Some("XKBLAYOUT=\"de\"\n".into()),
            locale: Some("en_US.UTF-8".into()),
            ..Sources::default()
        };
        assert_eq!(layout_id(&s), 0x040C);
        s.env_layout = None;
        assert_eq!(layout_id(&s), 0x0807);
        s.x11 = None;
        assert_eq!(layout_id(&s), 0x0407);
        s.default_keyboard = None;
        s.vconsole = Some("XKBLAYOUT=gb\n".into());
        assert_eq!(layout_id(&s), 0x0809);
        s.vconsole = None;
        assert_eq!(layout_id(&s), 0x0409);
        s.locale = Some("C".into());
        assert_eq!(layout_id(&s), 0);
        // An unknown layout falls back to the locale.
        s.x11 = Some(xkb("zz", ""));
        s.locale = Some("de_DE.UTF-8".into());
        assert_eq!(layout_id(&s), 0x0407);
    }
}
