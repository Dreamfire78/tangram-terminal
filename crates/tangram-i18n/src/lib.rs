//! Language catalogs of Tangram (guide: `docs/i18n.md`).
//!
//! - Every visible text is a [`Text`]. It is made only here: by the generated accessors in [`t`] (one function
//!   per catalog key, e.g. `t::statusbar::connections(n)`), by [`Text::data`] for data that is shown as it is
//!   (host names, paths, command lines), or by [`Text::decimal`] for a number.
//! - A `Text` is resolved when it is drawn ([`Text::resolve`]), so stored texts follow a language switch.
//!   It deliberately has no `Display`: turning it into a `String` is always an explicit `resolve`.
//! - The catalogs (`i18n/<lang>/<area>.txt`) are compiled in by `build.rs`, which checks that `en` and `de` have
//!   the same keys and placeholders. English is the base.
//! - The language of the UI is process-wide ([`set_language`]); tests set theirs per thread
//!   ([`with_language`]) and never touch the process-wide one.

#![warn(missing_docs)]

mod detect;

#[cfg(test)]
mod catalog;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::fmt;
use std::sync::atomic::{AtomicU8, Ordering};

pub use detect::{lang_from_env, lang_from_langid, lang_from_locale, system_language};

/// Generated accessors, one module per catalog area and one function per key.
pub mod t {
    include!(concat!(env!("OUT_DIR"), "/catalog.rs"));
}

/// A language of the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    /// English.
    En = 0,
    /// German.
    De = 1,
    /// Hidden test language: every catalog text in `[[` `]]`, so text that does not come from the catalogs
    /// stands out on a screenshot.
    Pseudo = 2,
}

impl Lang {
    /// Short code: `en`, `de`, `pseudo`.
    pub fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::De => "de",
            Self::Pseudo => "pseudo",
        }
    }

    /// The language of a code (`en`, `de`, `pseudo`; case-insensitive).
    pub fn from_code(code: &str) -> Option<Self> {
        [Self::En, Self::De, Self::Pseudo]
            .into_iter()
            .find(|l| l.code().eq_ignore_ascii_case(code.trim()))
    }

    fn from_index(i: u8) -> Self {
        match i {
            1 => Self::De,
            2 => Self::Pseudo,
            _ => Self::En,
        }
    }
}

/// The language setting (`window.language`): automatic (system language) or fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LangPref {
    /// The language of the system (`auto`).
    #[default]
    Auto,
    /// Always German.
    De,
    /// Always English.
    En,
}

/// Environment variable that overrides the language setting (`de`, `en`, `pseudo`): for tests and the pseudo
/// language, not offered in the UI.
pub const LANG_ENV: &str = "TANGRAM_LANG";

/// The language to use for a setting: the override from [`LANG_ENV`] if set, otherwise the setting, with
/// `Auto` = [`system_language`]. Used by the UI and by the command line (before any window exists).
pub fn resolve(pref: LangPref) -> Lang {
    resolve_with(
        pref,
        std::env::var(LANG_ENV).ok().as_deref(),
        system_language,
    )
}

/// [`resolve`] with the override and the system language given (testable without the environment).
pub fn resolve_with(
    pref: LangPref,
    env_override: Option<&str>,
    system: impl FnOnce() -> Lang,
) -> Lang {
    if let Some(l) = env_override.and_then(Lang::from_code) {
        return l;
    }
    match pref {
        LangPref::Auto => system(),
        LangPref::De => Lang::De,
        LangPref::En => Lang::En,
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(Lang::En as u8);

thread_local! {
    static OVERRIDE: Cell<Option<Lang>> = const { Cell::new(None) };
}

/// The language texts are resolved in: the one of [`with_language`] on this thread, otherwise the
/// process-wide one.
pub fn current() -> Lang {
    OVERRIDE
        .with(Cell::get)
        .unwrap_or_else(|| Lang::from_index(CURRENT.load(Ordering::Relaxed)))
}

/// Sets the process-wide language (the UI calls this at start and when the setting changes). Returns whether
/// it changed (then the UI repaints). Tests use [`with_language`] instead.
pub fn set_language(lang: Lang) -> bool {
    CURRENT.swap(lang as u8, Ordering::Relaxed) != lang as u8
}

/// Runs `f` with `lang` as the language of this thread (for tests: no shared state, parallel tests do not
/// interfere). Nested calls restore the outer language, also when `f` panics.
pub fn with_language<R>(lang: Lang, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Lang>);
    impl Drop for Restore {
        fn drop(&mut self) {
            OVERRIDE.with(|o| o.set(self.0));
        }
    }
    let _restore = Restore(OVERRIDE.with(|o| o.replace(Some(lang))));
    f()
}

/// Plural form for a count: 0 = one, 1 = other (`n == 1` is singular in de and en).
fn plural_form(_lang: Lang, n: u64) -> usize {
    usize::from(n != 1)
}

/// Piece of a compiled message (generated code).
pub(crate) enum Seg {
    L(&'static str),
    A(usize),
}

/// A compiled message: per form (one; or one and other for plurals) the pieces in en, de, pseudo.
pub(crate) struct Msg {
    pub(crate) forms: &'static [[&'static [Seg]; 3]],
}

/// A visible text. Made only by the catalog accessors ([`t`]), [`Text::data`] and [`Text::decimal`]; resolved
/// in the current language when it is drawn.
#[derive(Clone)]
pub struct Text(Repr);

#[derive(Clone)]
enum Repr {
    Msg {
        msg: &'static Msg,
        n: u64,
        args: Box<[Arg]>,
    },
    Data(String),
    Decimal(f64, usize),
    /// The inner text without a final full stop (and trailing white space).
    NoFinalStop(Box<Text>),
}

impl Text {
    pub(crate) fn msg(msg: &'static Msg, n: u64, args: Vec<Arg>) -> Self {
        Self(Repr::Msg {
            msg,
            n,
            args: args.into_boxed_slice(),
        })
    }

    /// **The** way out for data shown as it is (host names, paths, file contents, command lines, numbers):
    /// never for words of the UI. A string literal or `format!` with words as argument fails the i18n check.
    pub fn data(text: impl Into<String>) -> Self {
        Self(Repr::Data(text.into()))
    }

    /// A number with `decimals` digits after the decimal separator of the language (comma in German, point in
    /// English); formatted when the text is resolved, so it follows a language switch. Also usable as a
    /// placeholder value of a catalog text (a `Text` is an argument like any other).
    pub fn decimal(value: f64, decimals: usize) -> Self {
        Self(Repr::Decimal(value, decimals))
    }

    /// The text without a final full stop, for a sentence that is put into another one ("... ({reason})",
    /// "{reason}. Enter: ..."). Follows the language like the text itself.
    #[must_use]
    pub fn without_final_stop(self) -> Self {
        Self(Repr::NoFinalStop(Box::new(self)))
    }

    /// The text in the current language ([`current`]).
    pub fn resolve(&self) -> String {
        self.resolve_in(current())
    }

    /// The text in `lang`.
    pub fn resolve_in(&self, lang: Lang) -> String {
        let mut out = String::new();
        self.write_to(lang, &mut out);
        out
    }

    fn write_to(&self, lang: Lang, out: &mut String) {
        match &self.0 {
            Repr::Data(s) => out.push_str(s),
            Repr::Decimal(v, d) => out.push_str(&format_decimal(*v, *d, lang)),
            Repr::NoFinalStop(inner) => {
                let s = inner.resolve_in(lang);
                out.push_str(s.trim_end().trim_end_matches('.').trim_end());
            }
            Repr::Msg { msg, n, args } => {
                let form = plural_form(lang, *n).min(msg.forms.len().saturating_sub(1));
                let Some(langs) = msg.forms.get(form) else {
                    return;
                };
                for seg in langs[lang as usize] {
                    match seg {
                        Seg::L(s) => out.push_str(s),
                        Seg::A(i) => match args.get(*i).map(|a| &a.0) {
                            Some(ArgRepr::Str(s)) => out.push_str(s),
                            Some(ArgRepr::Text(t)) => t.write_to(lang, out),
                            None => {}
                        },
                    }
                }
            }
        }
    }
}

impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Text")
            .field(&self.resolve_in(Lang::En))
            .finish()
    }
}

impl AsRef<Text> for Text {
    fn as_ref(&self) -> &Text {
        self
    }
}

/// A placeholder value: any `Display` value (formatted when the text is made) or another [`Text`] (resolved
/// together with the outer text, so it follows the language too).
#[derive(Clone)]
pub struct Arg(ArgRepr);

#[derive(Clone)]
enum ArgRepr {
    Str(String),
    Text(Text),
}

/// `value` with `decimals` digits after the decimal separator of `lang`: comma in German, point in English
/// (and in the pseudo language, which only marks texts).
pub fn format_decimal(value: f64, decimals: usize, lang: Lang) -> String {
    let s = format!("{value:.decimals$}");
    if lang == Lang::De {
        s.replace('.', ",")
    } else {
        s
    }
}

impl<T: fmt::Display> From<T> for Arg {
    fn from(v: T) -> Self {
        Self(ArgRepr::Str(v.to_string()))
    }
}

impl From<Text> for Arg {
    fn from(t: Text) -> Self {
        Self(ArgRepr::Text(t))
    }
}

impl From<&Text> for Arg {
    fn from(t: &Text) -> Self {
        Self(ArgRepr::Text(t.clone()))
    }
}
