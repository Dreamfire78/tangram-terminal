//! Which view shows a file: by extension first, then by content. This is the one place
//! that knows the views; "Open as …" lists [`OPEN_AS`].
//!
//! A new view (log) adds a variant to [`FileView`] (`tangram-layout`, persisted), a row to
//! [`OPEN_AS`], a branch to [`by_name`] / [`resolve`] and, if it is a [`BlockContent`] of its
//! own, a branch to `files::make`. "Open as" into or out of such a view replaces the top
//! view of the block (`ViewAction::Close` + `ViewAction::Open(files::open(..))`); its
//! `open_file()` returns the [`tangram_layout::OpenFile`] with its variant so that a restart opens
//! it again.
//!
//! [`BlockContent`]: crate::view::BlockContent

use tangram_i18n::{Text, t};
use tangram_layout::FileView;

/// Text files up to this size open directly; larger ones only after "Open anyway".
pub(crate) const TEXT_LIMIT: u64 = 200 * 1024 * 1024;
/// Upper bound for text files opened after the question (the whole file is held in memory).
pub(crate) const TEXT_HARD_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
/// Pictures larger than this are not decoded.
pub(crate) const IMAGE_LIMIT: u64 = 512 * 1024 * 1024;

/// Extensions shown as pictures.
const IMAGE_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "jpe", "jfif", "gif", "bmp", "dib", "webp", "ico", "svg",
];

/// "Open as …" in menu order: view, icon (the label: [`open_as_label`]).
pub(crate) const OPEN_AS: &[(FileView, &str)] = &[
    (FileView::Editor, "pen"),
    (FileView::Markdown, "markdown"),
    (FileView::Table, "table"),
    (FileView::Image, "image"),
    (FileView::Log, "file-lines"),
];

/// Menu label of an entry of [`OPEN_AS`].
pub(crate) fn open_as_label(v: FileView) -> Text {
    match v {
        FileView::Editor => t::files::menu_open_as_text(),
        FileView::Markdown => t::files::menu_open_as_markdown(),
        FileView::Table => t::files::menu_open_as_table(),
        FileView::Image => t::files::menu_open_as_image(),
        FileView::Log => t::files::menu_open_as_log(),
        FileView::Info | FileView::Stream | FileView::Auto => t::files::chip_file(),
    }
}

/// Lower-case extension of a file name (`""` without one; `.bashrc` has none).
pub(crate) fn ext(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => name[i + 1..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// The view by name alone. `None`: text in the editor if the content is text, otherwise the
/// "cannot be shown" view (decided after reading).
pub(crate) fn by_name(name: &str) -> Option<FileView> {
    let e = ext(name);
    if IMAGE_EXTS.contains(&e.as_str()) {
        return Some(FileView::Image);
    }
    match e.as_str() {
        "md" | "markdown" | "mdown" | "mkd" => Some(FileView::Markdown),
        "csv" | "tsv" | "tab" => Some(FileView::Table),
        _ => None,
    }
}

/// The view that is used: the chosen one, else by name, else by content.
pub(crate) fn resolve(want: FileView, name: &str, is_text: Option<bool>) -> FileView {
    if want != FileView::Auto {
        return want;
    }
    match (by_name(name), is_text) {
        (Some(v), _) => v,
        (None, Some(false)) => FileView::Info,
        (None, _) => FileView::Editor,
    }
}

/// Whether the view reads the file as text.
pub(crate) fn reads_text(v: FileView) -> bool {
    matches!(
        v,
        FileView::Editor | FileView::Markdown | FileView::Table | FileView::Auto
    )
}

/// Whether the view is an SVG picture (rendered, not decoded).
pub(crate) fn is_svg(name: &str) -> bool {
    ext(name) == "svg"
}

/// A text file of `size` bytes needs the "Open anyway" question.
pub(crate) fn needs_question(size: u64, forced: bool) -> bool {
    !forced && size > TEXT_LIMIT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_by_extension() {
        assert_eq!(by_name("a.PNG"), Some(FileView::Image));
        assert_eq!(by_name("logo.svg"), Some(FileView::Image));
        assert_eq!(by_name("x.jpeg"), Some(FileView::Image));
        assert_eq!(by_name("README.md"), Some(FileView::Markdown));
        assert_eq!(by_name("notes.markdown"), Some(FileView::Markdown));
        assert_eq!(by_name("data.csv"), Some(FileView::Table));
        assert_eq!(by_name("data.TSV"), Some(FileView::Table));
        assert_eq!(by_name("main.rs"), None);
        assert_eq!(
            by_name("app.log"),
            None,
            "logs are chosen by the log patterns (view/log), before this"
        );
        assert_eq!(by_name(".bashrc"), None);
        assert_eq!(by_name("noext"), None);
    }

    #[test]
    fn content_decides_without_known_extension() {
        assert_eq!(
            resolve(FileView::Auto, "a.rs", Some(true)),
            FileView::Editor
        );
        assert_eq!(
            resolve(FileView::Auto, "a.bin", Some(false)),
            FileView::Info
        );
        assert_eq!(resolve(FileView::Auto, "a.bin", None), FileView::Editor);
        assert_eq!(
            resolve(FileView::Auto, "a.md", Some(true)),
            FileView::Markdown
        );
        // The choice of "Open as …" wins.
        assert_eq!(
            resolve(FileView::Editor, "a.md", Some(true)),
            FileView::Editor
        );
        assert_eq!(
            resolve(FileView::Table, "a.txt", Some(true)),
            FileView::Table
        );
    }

    #[test]
    fn large_text_asks_first() {
        assert!(!needs_question(TEXT_LIMIT, false));
        assert!(needs_question(TEXT_LIMIT + 1, false));
        assert!(!needs_question(TEXT_LIMIT + 1, true));
        assert!(reads_text(FileView::Markdown) && !reads_text(FileView::Image));
        assert!(is_svg("x.SVG") && !is_svg("x.png"));
    }

    #[test]
    fn open_as_lists_every_view_once() {
        let mut seen: Vec<FileView> = OPEN_AS.iter().map(|r| r.0).collect();
        seen.dedup();
        assert_eq!(seen.len(), OPEN_AS.len());
        assert!(!seen.contains(&FileView::Auto));
    }
}
