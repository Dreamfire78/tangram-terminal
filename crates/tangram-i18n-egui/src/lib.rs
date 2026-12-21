//! The only code that calls egui's text entry points (`docs/i18n.md`).
//!
//! `clippy.toml` forbids `Ui::label`, `Response::on_hover_text`, `Painter::text`, `RichText::new` … everywhere
//! else; the functions here take a [`Text`] instead, which only the catalogs of `tangram-i18n` (or the marked
//! way out [`Text::data`]) make. Missing a wrapper? Add one here: it takes `impl AsRef<Text>` and resolves it
//! with [`Text::resolve`] (current language), nothing else.
#![allow(clippy::disallowed_methods)] // this crate is the allowed place (scripts/i18n-check.ps1)
#![warn(missing_docs)]

use std::sync::Arc;

use egui::text::LayoutJob;
use egui::{
    Align2, Button, CollapsingResponse, Color32, FontId, Galley, InnerResponse, Label, Painter,
    Pos2, Rect, Response, RichText, TextEdit, TextFormat, Ui, ViewportBuilder, ViewportCommand,
};
pub use tangram_i18n::Text;

fn s(text: impl AsRef<Text>) -> String {
    text.as_ref().resolve()
}

/// The text as egui `RichText` (for styling: `.color()`, `.size()`, `.strong()` …).
pub fn rich(text: impl AsRef<Text>) -> RichText {
    RichText::new(s(text))
}

/// A button with this text.
pub fn button(text: impl AsRef<Text>) -> Button<'static> {
    Button::new(rich(text))
}

/// A button whose text is styled by `style` (colour, size …).
pub fn button_styled(
    text: impl AsRef<Text>,
    style: impl FnOnce(RichText) -> RichText,
) -> Button<'static> {
    Button::new(style(rich(text)))
}

/// A label widget with this text (for `ui.add(…)` with `.wrap()`, `.truncate()` …).
pub fn label(text: impl AsRef<Text>) -> Label {
    Label::new(rich(text))
}

/// A label widget whose text is styled by `style`.
pub fn label_styled(text: impl AsRef<Text>, style: impl FnOnce(RichText) -> RichText) -> Label {
    Label::new(style(rich(text)))
}

/// The grey hint shown in an empty text field.
pub fn hint_text<'t>(edit: TextEdit<'t>, text: impl AsRef<Text>) -> TextEdit<'t> {
    edit.hint_text(s(text))
}

/// The command that sets a window title.
pub fn title_command(text: impl AsRef<Text>) -> ViewportCommand {
    ViewportCommand::Title(s(text))
}

/// A viewport builder with this window title.
pub fn with_title(builder: ViewportBuilder, text: impl AsRef<Text>) -> ViewportBuilder {
    builder.with_title(s(text))
}

/// Appends the text to a layout job.
pub fn append(job: &mut LayoutJob, text: impl AsRef<Text>, leading_space: f32, format: TextFormat) {
    job.append(&s(text), leading_space, format);
}

/// Like [`append`] for data shown as it is (a sample line, a file's content).
pub fn append_data(job: &mut LayoutJob, data: &str, leading_space: f32, format: TextFormat) {
    job.append(data, leading_space, format);
}

/// Lays out a finished job (its texts came from [`append`]) with the fonts of `ui`.
pub fn layout_job(ui: &Ui, job: LayoutJob) -> Arc<Galley> {
    ui.fonts_mut(|f| f.layout_job(job))
}

/// Text widgets on a `Ui`.
pub trait UiText {
    /// A label from a [`RichText`] made with [`rich`] (or an icon glyph): the words came from a [`Text`].
    fn label_rich(&mut self, text: RichText) -> Response;
    /// A label from a [`Text`] in the current language.
    fn label_t(&mut self, text: impl AsRef<Text>) -> Response;
    /// A label in `color`.
    fn colored_label_t(&mut self, color: Color32, text: impl AsRef<Text>) -> Response;
    /// Bold text (`Ui::strong`).
    fn strong_t(&mut self, text: impl AsRef<Text>) -> Response;
    /// Dimmed text (`Ui::weak`).
    fn weak_t(&mut self, text: impl AsRef<Text>) -> Response;
    /// Small text (`Ui::small`).
    fn small_t(&mut self, text: impl AsRef<Text>) -> Response;
    /// A heading (`Ui::heading`).
    fn heading_t(&mut self, text: impl AsRef<Text>) -> Response;
    /// A button; the response tells whether it was clicked.
    fn button_t(&mut self, text: impl AsRef<Text>) -> Response;
    /// A small button (no frame padding), for toolbars and rows.
    fn small_button_t(&mut self, text: impl AsRef<Text>) -> Response;
    /// A selectable label, shown highlighted when `selected`.
    fn selectable_label_t(&mut self, selected: bool, text: impl AsRef<Text>) -> Response;
    /// A checkbox that reads and writes `checked`.
    fn checkbox_t(&mut self, checked: &mut bool, text: impl AsRef<Text>) -> Response;
    /// A radio button, on when `selected`.
    fn radio_t(&mut self, selected: bool, text: impl AsRef<Text>) -> Response;
    /// A menu button; `add_contents` fills the popup and its result is `Some` while the menu is open.
    fn menu_button_t<R>(
        &mut self,
        text: impl AsRef<Text>,
        add_contents: impl FnOnce(&mut Ui) -> R,
    ) -> InnerResponse<Option<R>>;
    /// A collapsing header; `add_contents` runs only while it is open.
    fn collapsing_t<R>(
        &mut self,
        text: impl AsRef<Text>,
        add_contents: impl FnOnce(&mut Ui) -> R,
    ) -> CollapsingResponse<R>;
}

impl UiText for Ui {
    fn label_rich(&mut self, text: RichText) -> Response {
        self.label(text)
    }
    fn label_t(&mut self, text: impl AsRef<Text>) -> Response {
        self.label(s(text))
    }
    fn colored_label_t(&mut self, color: Color32, text: impl AsRef<Text>) -> Response {
        self.colored_label(color, s(text))
    }
    fn strong_t(&mut self, text: impl AsRef<Text>) -> Response {
        self.strong(s(text))
    }
    fn weak_t(&mut self, text: impl AsRef<Text>) -> Response {
        self.weak(s(text))
    }
    fn small_t(&mut self, text: impl AsRef<Text>) -> Response {
        self.small(s(text))
    }
    fn heading_t(&mut self, text: impl AsRef<Text>) -> Response {
        self.heading(s(text))
    }
    fn button_t(&mut self, text: impl AsRef<Text>) -> Response {
        self.button(s(text))
    }
    fn small_button_t(&mut self, text: impl AsRef<Text>) -> Response {
        self.small_button(s(text))
    }
    fn selectable_label_t(&mut self, selected: bool, text: impl AsRef<Text>) -> Response {
        self.selectable_label(selected, s(text))
    }
    fn checkbox_t(&mut self, checked: &mut bool, text: impl AsRef<Text>) -> Response {
        self.checkbox(checked, s(text))
    }
    fn radio_t(&mut self, selected: bool, text: impl AsRef<Text>) -> Response {
        self.radio(selected, s(text))
    }
    fn menu_button_t<R>(
        &mut self,
        text: impl AsRef<Text>,
        add_contents: impl FnOnce(&mut Ui) -> R,
    ) -> InnerResponse<Option<R>> {
        self.menu_button(s(text), add_contents)
    }
    fn collapsing_t<R>(
        &mut self,
        text: impl AsRef<Text>,
        add_contents: impl FnOnce(&mut Ui) -> R,
    ) -> CollapsingResponse<R> {
        self.collapsing(s(text), add_contents)
    }
}

/// Tooltips on a `Response`.
pub trait ResponseText: Sized {
    /// A tooltip shown when the widget is hovered.
    fn on_hover_t(self, text: impl AsRef<Text>) -> Self;
    /// A tooltip that follows the pointer instead of sitting next to the widget.
    fn on_hover_t_at_pointer(self, text: impl AsRef<Text>) -> Self;
    /// A tooltip shown while the widget is disabled.
    fn on_disabled_hover_t(self, text: impl AsRef<Text>) -> Self;
}

impl ResponseText for Response {
    fn on_hover_t(self, text: impl AsRef<Text>) -> Self {
        self.on_hover_text(s(text))
    }
    fn on_hover_t_at_pointer(self, text: impl AsRef<Text>) -> Self {
        self.on_hover_text_at_pointer(s(text))
    }
    fn on_disabled_hover_t(self, text: impl AsRef<Text>) -> Self {
        self.on_disabled_hover_text(s(text))
    }
}

/// Painting and measuring text with a `Painter`.
pub trait PainterText {
    /// Paints the text anchored at `pos`; returns its rect.
    fn text_t(
        &self,
        pos: Pos2,
        anchor: Align2,
        text: impl AsRef<Text>,
        font: FontId,
        color: Color32,
    ) -> Rect;
    /// Lays the text out in one line (for measuring and `Painter::galley`).
    fn layout_no_wrap_t(&self, text: impl AsRef<Text>, font: FontId, color: Color32)
    -> Arc<Galley>;
    /// Lays the text out, wrapped at `wrap_width`.
    fn layout_t(
        &self,
        text: impl AsRef<Text>,
        font: FontId,
        color: Color32,
        wrap_width: f32,
    ) -> Arc<Galley>;
    /// [`layout_no_wrap_t`](Self::layout_no_wrap_t) for pure data on a hot path (terminal content): like
    /// [`Text::data`], only for text shown as it is, never for words of the UI (the i18n ratchet rejects a
    /// literal with words here). Costs no more than egui's own call: one copy into the layout job.
    fn layout_no_wrap_data(&self, data: &str, font: FontId, color: Color32) -> Arc<Galley>;
    /// Lays out a finished job (its texts came from [`append`]).
    fn layout_job_t(&self, job: LayoutJob) -> Arc<Galley>;
}

impl PainterText for Painter {
    fn text_t(
        &self,
        pos: Pos2,
        anchor: Align2,
        text: impl AsRef<Text>,
        font: FontId,
        color: Color32,
    ) -> Rect {
        self.text(pos, anchor, s(text), font, color)
    }
    fn layout_no_wrap_t(
        &self,
        text: impl AsRef<Text>,
        font: FontId,
        color: Color32,
    ) -> Arc<Galley> {
        self.layout_no_wrap(s(text), font, color)
    }
    fn layout_t(
        &self,
        text: impl AsRef<Text>,
        font: FontId,
        color: Color32,
        wrap_width: f32,
    ) -> Arc<Galley> {
        self.layout(s(text), font, color, wrap_width)
    }
    fn layout_no_wrap_data(&self, data: &str, font: FontId, color: Color32) -> Arc<Galley> {
        self.layout_no_wrap(data.to_owned(), font, color)
    }
    fn layout_job_t(&self, job: LayoutJob) -> Arc<Galley> {
        self.layout_job(job)
    }
}

// ----- Window frame, menus, input fields -------------------------------------------------

/// A menu entry button with `text` and the grey `shortcut` on its right (right-click menus).
pub fn button_shortcut(text: impl AsRef<Text>, shortcut: impl AsRef<Text>) -> Button<'static> {
    Button::new(rich(text)).shortcut_text(rich(shortcut))
}

/// A menu entry button from a layout job (icon and text) with the grey `shortcut` on its right.
pub fn button_job_shortcut(job: LayoutJob, shortcut: impl AsRef<Text>) -> Button<'static> {
    Button::new(job).shortcut_text(rich(shortcut))
}

/// A drop-down whose closed box shows `text`.
pub fn combo_selected_text(combo: egui::ComboBox, text: impl AsRef<Text>) -> egui::ComboBox {
    combo.selected_text(rich(text))
}

// ----- Settings page -----------------------------------------------------------------------

/// A collapsing header whose title is styled by `style` (the open state is kept under `id_salt`, so it
/// survives a change of the language).
pub fn collapsing_header(
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    text: impl AsRef<Text>,
    style: impl FnOnce(RichText) -> RichText,
) -> egui::CollapsingHeader<'static> {
    egui::CollapsingHeader::new(style(rich(text))).id_salt(id_salt)
}

/// A slider with a unit after the value (a text of the catalog or [`Text::data`] for a bare unit such as `%`).
pub fn slider_suffix(slider: egui::Slider<'_>, text: impl AsRef<Text>) -> egui::Slider<'_> {
    slider.suffix(s(text))
}

/// A button from a layout job (an icon followed by a text made with [`append`]).
pub fn button_job(job: LayoutJob) -> Button<'static> {
    Button::new(job)
}

/// A label widget from a layout job (see [`button_job`]).
pub fn label_job(job: LayoutJob) -> Label {
    Label::new(job)
}

/// A button that shows only an icon glyph (a [`RichText`] without words, e.g. from the icon font).
pub fn button_icon(glyph: RichText) -> Button<'static> {
    Button::new(glyph)
}
