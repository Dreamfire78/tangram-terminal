//! Text editor widget for egui.
//!
//! A rope buffer ([`ropey`]) with undo/redo, cursor and selection by mouse and keyboard,
//! search/replace, go to line, line numbers, optional line wrapping and syntax highlighting with
//! `syntect` on a background thread. Only the visible lines are laid out and drawn, so large
//! files (100 MB, millions of lines) stay responsive.
//!
//! The editor does not read or write files: the caller loads text ([`PreparedText`]), takes
//! [`TextSnapshot`]s to save, and reacts to [`EditorEvent::SaveRequested`] (Ctrl+S).

#![warn(missing_docs)]

pub mod altgr;
mod bars;
mod buffer;
mod editor;
mod find;
mod highlight;
mod indent;
mod marks;
mod motion;
mod search;
mod style;
mod text;
mod view;
mod wrap;

pub use editor::{Editor, EditorEvent, FieldFn, MAX_ZOOM, MIN_ZOOM};
pub use find::COUNT_LIMIT;
pub use highlight::{MAX_LINE_BYTES, SnippetSpan, SyntaxChoice, highlight_snippet, syntax_names};
pub use indent::{IndentUnit, TAB_WIDTH};
pub use search::SearchQuery;
pub use style::EditorStyle;
pub use text::{Encoding, LineEnding, LineEndingCount, PreparedText, TextSnapshot, normalize};
pub use view::EditorOutput;
pub use wrap::MAX_DISPLAY_CHARS;
