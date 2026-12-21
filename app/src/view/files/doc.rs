//! The rules of a text document in a file view, without drawing: questions before losing
//! unsaved changes, what an outside change means, saving results, and the mapping between the
//! text formats of `tangram-fs` and `tangram-editor`.

use std::time::SystemTime;

use eframe::egui;
use tangram_fs::{Cause, ErrorKind, FileInfo, FsError, TextFormat};
use tangram_i18n::{Text, t};

use crate::dialog_keys::KeyHint;

/// What runs after a question about unsaved changes (or right away without changes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Then {
    /// Back to the previous file or the view below (directory).
    Back,
    /// Another file in this block (link in a Markdown preview).
    Navigate(String),
    /// Read the file again (bar "The file was changed outside").
    Reload,
    /// Show the file in a view that drops the text ("Open as image").
    OpenAs(tangram_layout::FileView),
    /// Read the file again in this encoding ("Reopen with encoding").
    Reopen(tangram_editor::Encoding),
    /// Close this tab of a file block (its "×", middle click, context menu).
    CloseTab,
}

/// A question shown over the view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ask {
    /// "Save / Discard / Cancel" before `Then`.
    Unsaved(Then),
    /// Saving would overwrite an outside change: "Overwrite / Cancel".
    Conflict,
    /// The text file is larger than the direct limit: "Open anyway / Back".
    Large(u64),
    /// The text has a character the file's encoding cannot hold: "Save as UTF-8 / Cancel".
    Unencodable {
        ch: char,
        line: usize,
        encoding: tangram_editor::Encoding,
        /// Saving overwrites an outside change (the answer to [Ask::Conflict] came first).
        overwrite: bool,
    },
}

/// The buttons of a question (meaning per question: see [`Ask`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    /// Save / Overwrite / Open anyway / Save as UTF-8.
    Yes,
    /// Discard (only [`Ask::Unsaved`]).
    Discard,
    /// Open as log (only [`Ask::Large`]).
    Log,
    /// Cancel / Back.
    Cancel,
}

/// What an answer to [`Ask::Unsaved`] does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    /// Run it now (changes are dropped).
    Run(Then),
    /// Save first; run it when saving worked.
    SaveThen(Then),
    /// Nothing (cancelled).
    Stay,
}

/// Before `then`: with unsaved changes the question, otherwise `then` itself.
pub(crate) fn guard(modified: bool, then: Then) -> Result<Then, Ask> {
    if modified {
        Err(Ask::Unsaved(then))
    } else {
        Ok(then)
    }
}

pub(crate) fn answer_unsaved(a: Answer, then: Then) -> Step {
    match a {
        Answer::Yes => Step::SaveThen(then),
        Answer::Discard => Step::Run(then),
        Answer::Cancel | Answer::Log => Step::Stay,
    }
}

/// The keys of a question and the answer each gives: the one table of the key handling
/// ([`key_answer`]) and of the key hints under the question ([`key_hints`]).
const ASK_KEYS: [(egui::Key, Answer); 2] = [
    (egui::Key::Enter, Answer::Yes),
    (egui::Key::Escape, Answer::Cancel),
];

/// The answer a key gives, if it answers the question.
pub(crate) fn key_answer(key: egui::Key) -> Option<Answer> {
    ASK_KEYS.iter().find(|(k, _)| *k == key).map(|(_, a)| *a)
}

/// The key hints under a question: each key with the label of the button it presses.
pub(crate) fn key_hints(ask: &Ask) -> Vec<KeyHint> {
    let buttons = buttons(ask);
    ASK_KEYS
        .iter()
        .filter_map(|(key, answer)| {
            let (_, label) = buttons.iter().find(|(a, _)| a == answer)?;
            Some(KeyHint::new(*key, label.clone()))
        })
        .collect()
}

/// Labels of the buttons of a question, `Yes` first (`Discard` only for unsaved changes).
pub(crate) fn buttons(ask: &Ask) -> Vec<(Answer, Text)> {
    match ask {
        Ask::Unsaved(_) => vec![
            (Answer::Yes, t::files::ask_save()),
            (Answer::Discard, t::files::ask_discard()),
            (Answer::Cancel, t::files::ask_cancel()),
        ],
        Ask::Conflict => vec![
            (Answer::Yes, t::files::ask_overwrite()),
            (Answer::Cancel, t::files::ask_cancel()),
        ],
        Ask::Large(_) => vec![
            (Answer::Yes, t::files::ask_open_anyway()),
            (Answer::Log, t::files::ask_open_as_log()),
            (Answer::Cancel, t::files::ask_back()),
        ],
        Ask::Unencodable { .. } => vec![
            (Answer::Yes, t::files::ask_save_utf8()),
            (Answer::Cancel, t::files::ask_cancel()),
        ],
    }
}

/// The text of a question.
pub(crate) fn question(ask: &Ask, name: &str) -> Text {
    match ask {
        Ask::Unsaved(_) => t::files::ask_unsaved(name),
        Ask::Conflict => t::files::ask_conflict(name),
        Ask::Large(size) => t::files::ask_large(name, human_size(*size)),
        Ask::Unencodable {
            ch, line, encoding, ..
        } => t::files::ask_unencodable(shown_char(*ch), encoding.label(), line, name),
    }
}

/// Size as "1,5 GB" / "230 MB" (the decimal separator follows the language).
pub(crate) fn human_size(b: u64) -> Text {
    const MB: f64 = 1024.0 * 1024.0;
    let mb = b as f64 / MB;
    if mb >= 1024.0 {
        t::dir::size_unit("GB", Text::decimal(mb / 1024.0, 1))
    } else if mb >= 1.0 {
        t::dir::size_unit("MB", Text::decimal(mb, 0))
    } else {
        t::dir::size_unit("KB", b.div_ceil(1024))
    }
}

/// What is known about the file on disk (to tell outside changes from own saves).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub modified: Option<SystemTime>,
    pub size: u64,
}

impl From<&FileInfo> for Stamp {
    fn from(i: &FileInfo) -> Self {
        Self {
            modified: i.modified,
            size: i.size,
        }
    }
}

/// The bar above the view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outside {
    Same,
    Changed,
    Deleted,
}

/// The file now (`now`) compared with what was read or saved (`known`; `None`: the file did
/// not exist).
pub(crate) fn compare(known: Option<Stamp>, now: Result<Stamp, ErrorKind>) -> Outside {
    match (known, now) {
        (Some(_), Err(ErrorKind::NotFound)) => Outside::Deleted,
        (None, Err(_)) | (Some(_), Err(_)) => Outside::Same,
        (None, Ok(_)) => Outside::Changed,
        (Some(k), Ok(n)) if k != n => Outside::Changed,
        (Some(_), Ok(_)) => Outside::Same,
    }
}

/// Whether an outside change is taken over without asking: the mode is on, the file still exists and
/// the view has no unsaved changes of its own (those are never discarded automatically).
pub(crate) fn auto_reloads(o: Outside, auto: bool, modified: bool) -> bool {
    auto && !modified && o == Outside::Changed
}

/// Whether a text view starts with line wrapping: the choice remembered for the file (also "off")
/// wins over the setting `window.wrap_by_default`, which applies to files without a choice yet.
pub(crate) fn start_wrap(saved: Option<bool>, setting: bool) -> bool {
    saved.unwrap_or(setting)
}

/// Text of the outside bar and of its "reload" button (none for a deleted file).
pub(crate) fn outside_text(o: Outside, modified: bool) -> Option<(Text, Option<Text>)> {
    match o {
        Outside::Same => None,
        Outside::Changed => Some((
            t::files::outside_changed(),
            Some(if modified {
                t::files::outside_reload_discard()
            } else {
                t::files::outside_reload()
            }),
        )),
        Outside::Deleted => Some((t::files::outside_deleted(), None)),
    }
}

/// What saving gave.
#[derive(Debug, Clone)]
pub(crate) enum Saved {
    Ok(FileInfo),
    /// Changed outside since reading: ask before overwriting.
    Conflict,
    /// The message for the user; the text stays in the editor.
    Failed(Text),
}

pub(crate) fn save_outcome(r: Result<FileInfo, FsError>) -> Saved {
    match r {
        Ok(info) => Saved::Ok(info),
        Err(e) if e.kind() == ErrorKind::Conflict => Saved::Conflict,
        Err(e) if is_helper_without_encodings(&e) => Saved::Failed(t::files::helper_old_encoding()),
        Err(e) => Saved::Failed(crate::view::dir::format::error_text(
            t::files::what_save(),
            &e,
        )),
    }
}

/// Whether two paths name the same file (Windows: without case; both separators).
pub(crate) fn same_path(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        let s = s.replace('\\', "/");
        let s = s.trim_end_matches('/').to_owned();
        if cfg!(windows) { s.to_lowercase() } else { s }
    };
    norm(a) == norm(b)
}

/// An older remote helper that knows no single-byte encodings (`fs.encodings`).
pub(crate) fn is_helper_without_encodings(e: &FsError) -> bool {
    matches!(
        e.cause(),
        Some(Cause::HelperTooOld {
            capability: "fs.encodings"
        })
    )
}

/// A character for a message: control and invisible characters as their code (`U+0080`), others as they are.
fn shown_char(ch: char) -> Text {
    if ch.is_control() || ch.is_whitespace() {
        Text::data(format!("U+{:04X}", u32::from(ch)))
    } else {
        Text::data(ch.to_string())
    }
}

/// The first character of the editor text that its encoding cannot hold (single-byte encodings only; `raw`: a file
/// opened anyway, whose NUL/CR symbols are written as bytes).
pub(crate) fn unencodable(
    snap: &tangram_editor::TextSnapshot,
    raw: bool,
) -> Option<tangram_fs::Unencodable> {
    let enc = enc_to_fs(snap.encoding());
    if !enc.is_single_byte() {
        return None;
    }
    tangram_fs::first_unencodable(snap.rope().chars(), enc, raw)
}

/// How many NUL/CR symbols (`tangram_fs::RAW_NUL`/`RAW_CR`) a text has. In a file opened anyway they are written
/// as NUL/CR bytes. A symbol is not marked as read or typed, so saving refuses when the text has more of them than
/// the file had bytes: a typed or pasted one would otherwise become a NUL/CR byte without anyone noticing. (Deleting
/// one and typing one elsewhere keeps the count; that writes the byte the user sees moved, which is what the symbol
/// means in this mode.)
pub(crate) fn raw_marks(chars: impl Iterator<Item = char>) -> usize {
    chars
        .filter(|c| matches!(*c, tangram_fs::RAW_NUL | tangram_fs::RAW_CR))
        .count()
}

/// The message after "Reopen with encoding" failed (the file was read with the detected encoding instead).
pub(crate) fn reopen_failed(enc: tangram_editor::Encoding, e: &FsError) -> Text {
    if is_helper_without_encodings(e) {
        t::files::helper_old_encoding()
    } else if e.kind() == ErrorKind::NotText {
        t::files::reopen_invalid(enc.label())
    } else {
        t::files::reopen_failed(enc.label(), crate::view::dir::format::why_text(e))
    }
}

/// Encoding and line ending for the editor from what `tangram-fs` read.
pub(crate) fn to_editor(f: TextFormat) -> (tangram_editor::Encoding, tangram_editor::LineEnding) {
    let enc = match f.encoding {
        tangram_fs::Encoding::Utf8 => tangram_editor::Encoding::Utf8,
        tangram_fs::Encoding::Utf8Bom => tangram_editor::Encoding::Utf8Bom,
        tangram_fs::Encoding::Utf16Le => tangram_editor::Encoding::Utf16Le,
        tangram_fs::Encoding::Utf16Be => tangram_editor::Encoding::Utf16Be,
        tangram_fs::Encoding::Utf16LeNoBom => tangram_editor::Encoding::Utf16LeNoBom,
        tangram_fs::Encoding::Utf16BeNoBom => tangram_editor::Encoding::Utf16BeNoBom,
        tangram_fs::Encoding::Windows1252 => tangram_editor::Encoding::Windows1252,
        tangram_fs::Encoding::Iso8859_1 => tangram_editor::Encoding::Iso8859_1,
        tangram_fs::Encoding::Iso8859_15 => tangram_editor::Encoding::Iso8859_15,
    };
    let le = if f.save_crlf {
        tangram_editor::LineEnding::CrLf
    } else {
        tangram_editor::LineEnding::Lf
    };
    (enc, le)
}

/// The format to write with, from the editor's (possibly changed) encoding and line ending.
pub(crate) fn to_fs(enc: tangram_editor::Encoding, le: tangram_editor::LineEnding) -> TextFormat {
    let encoding = enc_to_fs(enc);
    let crlf = le == tangram_editor::LineEnding::CrLf;
    TextFormat {
        encoding,
        line_ending: if crlf {
            tangram_fs::LineEnding::Crlf
        } else {
            tangram_fs::LineEnding::Lf
        },
        save_crlf: crlf,
        raw: false,
    }
}

/// The encoding of `tangram-fs` for one of the editor.
pub(crate) fn enc_to_fs(enc: tangram_editor::Encoding) -> tangram_fs::Encoding {
    match enc {
        tangram_editor::Encoding::Utf8 => tangram_fs::Encoding::Utf8,
        tangram_editor::Encoding::Utf8Bom => tangram_fs::Encoding::Utf8Bom,
        tangram_editor::Encoding::Utf16Le => tangram_fs::Encoding::Utf16Le,
        tangram_editor::Encoding::Utf16Be => tangram_fs::Encoding::Utf16Be,
        tangram_editor::Encoding::Utf16LeNoBom => tangram_fs::Encoding::Utf16LeNoBom,
        tangram_editor::Encoding::Utf16BeNoBom => tangram_fs::Encoding::Utf16BeNoBom,
        tangram_editor::Encoding::Windows1252 => tangram_fs::Encoding::Windows1252,
        tangram_editor::Encoding::Iso8859_1 => tangram_fs::Encoding::Iso8859_1,
        tangram_editor::Encoding::Iso8859_15 => tangram_fs::Encoding::Iso8859_15,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tangram_i18n::Lang;

    fn stamp(secs: u64, size: u64) -> Stamp {
        Stamp {
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)),
            size,
        }
    }

    #[test]
    fn question_hints_name_the_buttons_the_keys_press() {
        let line = |ask: &Ask, lang| {
            crate::dialog_keys::line(&key_hints(ask))
                .expect("hints")
                .resolve_in(lang)
        };
        let unsaved = Ask::Unsaved(Then::Back);
        assert_eq!(line(&unsaved, Lang::En), "Enter: Save · Esc: Cancel");
        assert_eq!(
            line(&unsaved, Lang::De),
            "Eingabe: Speichern · Esc: Abbrechen"
        );
        assert_eq!(
            line(&Ask::Large(1), Lang::En),
            "Enter: Open anyway · Esc: Back"
        );
        // The keys do what the hints say: Enter is the first button, Esc the one that cancels.
        for ask in [Ask::Unsaved(Then::Back), Ask::Conflict, Ask::Large(1)] {
            let buttons = buttons(&ask);
            let label_of = |a| {
                buttons
                    .iter()
                    .find(|(b, _)| *b == a)
                    .map(|(_, l)| l.clone())
            };
            let hints = key_hints(&ask);
            assert_eq!(hints.len(), 2);
            assert_eq!(key_answer(egui::Key::Enter), Some(Answer::Yes));
            assert_eq!(buttons[0].0, Answer::Yes);
            assert_eq!(key_answer(egui::Key::Escape), Some(Answer::Cancel));
            assert!(label_of(Answer::Cancel).is_some());
        }
        assert_eq!(key_answer(egui::Key::Tab), None);
    }

    #[test]
    fn unsaved_changes_ask_before_leaving() {
        assert_eq!(guard(false, Then::Back), Ok(Then::Back));
        assert_eq!(guard(true, Then::Back), Err(Ask::Unsaved(Then::Back)));
        let nav = Then::Navigate("C:/x/b.md".into());
        assert_eq!(
            answer_unsaved(Answer::Yes, nav.clone()),
            Step::SaveThen(nav.clone())
        );
        assert_eq!(
            answer_unsaved(Answer::Discard, nav.clone()),
            Step::Run(nav.clone())
        );
        assert_eq!(answer_unsaved(Answer::Cancel, nav), Step::Stay);
        let labels = |ask: &Ask, lang: Lang| -> Vec<String> {
            buttons(ask).iter().map(|b| b.1.resolve_in(lang)).collect()
        };
        let unsaved = Ask::Unsaved(Then::Reload);
        assert_eq!(
            labels(&unsaved, Lang::De),
            ["Speichern", "Verwerfen", "Abbrechen"]
        );
        assert_eq!(labels(&unsaved, Lang::En), ["Save", "Discard", "Cancel"]);
        assert_eq!(buttons(&Ask::Conflict).len(), 2);
        assert_eq!(
            labels(&Ask::Large(1), Lang::De),
            ["Trotzdem öffnen", "Als Log öffnen", "Zurück"]
        );
        assert_eq!(
            labels(&Ask::Large(1), Lang::En),
            ["Open anyway", "Open as log", "Back"]
        );
        assert_eq!(
            question(&unsaved, "a.txt").resolve_in(Lang::En),
            "“a.txt” has unsaved changes."
        );
    }

    #[test]
    fn outside_changes_are_told_from_own_saves() {
        let s = stamp(10, 5);
        assert_eq!(compare(Some(s), Ok(s)), Outside::Same, "own save");
        assert_eq!(compare(Some(s), Ok(stamp(11, 5))), Outside::Changed);
        assert_eq!(compare(Some(s), Ok(stamp(10, 6))), Outside::Changed);
        assert_eq!(compare(Some(s), Err(ErrorKind::NotFound)), Outside::Deleted);
        assert_eq!(
            compare(Some(s), Err(ErrorKind::PermissionDenied)),
            Outside::Same,
            "cannot tell"
        );
        // Deleted, then created again.
        assert_eq!(compare(None, Ok(s)), Outside::Changed);
        assert_eq!(compare(None, Err(ErrorKind::NotFound)), Outside::Same);
    }

    #[test]
    fn bar_texts_name_what_reload_drops() {
        let button = |o, modified, lang: Lang| {
            outside_text(o, modified)
                .and_then(|t| t.1)
                .map(|b| b.resolve_in(lang))
        };
        assert!(outside_text(Outside::Same, true).is_none());
        assert_eq!(
            button(Outside::Changed, false, Lang::De).as_deref(),
            Some("Neu laden")
        );
        assert_eq!(
            button(Outside::Changed, true, Lang::De).as_deref(),
            Some("Neu laden (eigene verwerfen)")
        );
        assert_eq!(
            button(Outside::Changed, true, Lang::En).as_deref(),
            Some("Reload (discard own changes)")
        );
        assert!(auto_reloads(Outside::Changed, true, false));
        assert!(
            !auto_reloads(Outside::Changed, true, true),
            "own changes stay"
        );
        assert!(!auto_reloads(Outside::Changed, false, false));
        assert!(!auto_reloads(Outside::Deleted, true, false));
        assert!(outside_text(Outside::Deleted, false).is_some_and(|t| t.1.is_none()));
    }

    #[test]
    fn remembered_wrap_wins_over_the_setting() {
        // A file just opened follows the setting.
        assert!(start_wrap(None, true));
        assert!(!start_wrap(None, false));
        // A remembered choice, also "off", wins in both directions.
        assert!(!start_wrap(Some(false), true));
        assert!(start_wrap(Some(true), false));
    }

    #[test]
    fn save_results() {
        let info = FileInfo {
            size: 3,
            modified: None,
            read_only: false,
        };
        assert!(matches!(save_outcome(Ok(info.clone())), Saved::Ok(i) if i == info));
        assert!(matches!(
            save_outcome(Err(FsError::new(ErrorKind::Conflict, "x", ""))),
            Saved::Conflict
        ));
        let Saved::Failed(msg) = save_outcome(Err(FsError::new(ErrorKind::ReadOnly, "x", "")))
        else {
            panic!("read-only must fail");
        };
        assert!(msg.resolve_in(Lang::De).contains("schreibgeschützt"));
        assert!(msg.resolve_in(Lang::En).contains("read-only"));
    }

    #[test]
    fn formats_roundtrip_between_crates() {
        for enc in tangram_editor::Encoding::ALL {
            for le in tangram_editor::LineEnding::ALL {
                assert_eq!(to_editor(to_fs(enc, le)), (enc, le));
            }
        }
        // Mixed line endings are saved with the more frequent one.
        let mixed = TextFormat {
            encoding: tangram_fs::Encoding::Utf8,
            line_ending: tangram_fs::LineEnding::Mixed,
            save_crlf: true,
            raw: false,
        };
        assert_eq!(to_editor(mixed).1, tangram_editor::LineEnding::CrLf);
    }

    #[test]
    fn paths_compare_like_the_platform() {
        assert!(same_path("C:/t/a.md", "C:/t/a.md/"));
        assert!(same_path("C:\\t\\a.md", "C:/t/a.md"));
        assert_eq!(same_path("C:/t/A.md", "C:/t/a.md"), cfg!(windows));
        assert!(!same_path("C:/t/a.md", "C:/t/b.md"));
        assert_eq!(human_size(300 * 1024 * 1024).resolve_in(Lang::De), "300 MB");
        assert_eq!(
            human_size(3 * 1024 * 1024 * 1024 / 2).resolve_in(Lang::De),
            "1,5 GB"
        );
        assert_eq!(
            human_size(3 * 1024 * 1024 * 1024 / 2).resolve_in(Lang::En),
            "1.5 GB"
        );
    }
}
