//! Drawing the Markdown preview: the document is laid out once per width / zoom / search (only
//! the visible part is painted), links react to the pointer, local pictures load on worker
//! threads.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{
    self, Color32, CursorIcon, FontFamily, FontId, Galley, Pos2, Rect, Sense, Stroke,
    TextureHandle, TextureOptions, Vec2, pos2, vec2,
};
use tangram_fs::{FileSystem, FsWorker, Pending};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText};

use super::super::find::{BAR_H, FindBar};
use super::super::picture;
use super::{Align, Block, Doc, Inline, Target, slug};
use crate::view::scrollbar::{self, BarDrag, ScrollBar};
use crate::view::ui;

/// Padding around the document.
const PAD: f32 = 16.0;
/// Widest text column (points at zoom 1); wider blocks get a centred column.
const MAX_COLUMN: f32 = 980.0;
/// Pictures in Markdown are decoded to at most this side.
const PIC_SIDE: usize = 2048;
/// Largest picture file loaded for a preview.
const PIC_BYTES: u64 = 64 * 1024 * 1024;

/// What the preview wants from the file view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Out {
    None,
    /// A link was clicked.
    Open(Target),
}

/// A picture that does not arrive within this time shows as unreadable (a network path can hang).
const PIC_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
/// Pictures outside the folder loading at the same time.
const EXT_PIC_PARALLEL: usize = 2;
/// After this many stuck pictures no more outside pictures are tried.
const EXT_PIC_STUCK_MAX: usize = 2;

enum Pic {
    Loading(
        Pending<Result<picture::Decoded, tangram_i18n::Text>>,
        std::time::Instant,
    ),
    Ready(TextureHandle, Vec2),
    Failed,
}

enum Item {
    Text {
        pos: Pos2,
        galley: Arc<Galley>,
        /// Character ranges of links and their index in [`Doc::links`].
        links: Vec<(Range<usize>, usize)>,
    },
    Fill {
        rect: Rect,
        color: Color32,
        round: f32,
    },
    Frame {
        rect: Rect,
        color: Color32,
    },
    Line {
        a: Pos2,
        b: Pos2,
        color: Color32,
    },
    Pic {
        rect: Rect,
        path: String,
    },
    Check {
        rect: Rect,
        checked: bool,
    },
}

impl Item {
    fn bounds(&self) -> Rect {
        match self {
            Item::Text { pos, galley, .. } => Rect::from_min_size(*pos, galley.size()),
            Item::Fill { rect, .. }
            | Item::Frame { rect, .. }
            | Item::Pic { rect, .. }
            | Item::Check { rect, .. } => *rect,
            Item::Line { a, b, .. } => Rect::from_two_pos(*a, *b).expand(1.0),
        }
    }
}

/// Which fonts (and font atlas) a layout was made with. Galleys kept across frames point into
/// the atlas of those fonts; after a change (substitute font loaded, font setting, a full atlas)
/// they draw nothing or garbage and have to be laid out again. egui has no counter for that, so
/// a probe text is laid out every frame: egui hands out the same `Arc` while its galley cache is
/// valid and a new one once the fonts or the atlas were rebuilt.
#[derive(Clone)]
struct FontStamp(Arc<Galley>);

impl FontStamp {
    fn now(p: &egui::Painter) -> Self {
        Self(p.layout_no_wrap_data("A", FontId::proportional(13.0), Color32::WHITE))
    }
}

impl PartialEq for FontStamp {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone, PartialEq)]
struct Key {
    fonts: FontStamp,
    width: u32,
    scale: u32,
    dark: bool,
    query: String,
    pics: usize,
}

struct Layout {
    key: Key,
    items: Vec<Item>,
    height: f32,
    anchors: Vec<(String, f32)>,
    /// Search hits (content coordinates).
    hits: Vec<Rect>,
}

/// The Markdown preview of one document.
pub(crate) struct Preview {
    doc: Arc<Doc>,
    layout: Option<Layout>,
    /// Scrolled points (content above the view).
    pub scroll: f32,
    pics: HashMap<String, Pic>,
    /// Pictures that finished loading (part of the layout key).
    pics_done: usize,
    /// Pictures outside the folder that ran into the time limit (their threads may be stuck).
    stuck: usize,
    pub find: Option<FindBar>,
    hit: usize,
    reveal_hit: bool,
    view_h: f32,
}

impl Preview {
    pub fn new(doc: Doc) -> Self {
        Self {
            doc: Arc::new(doc),
            layout: None,
            scroll: 0.0,
            pics: HashMap::new(),
            pics_done: 0,
            stuck: 0,
            find: None,
            hit: 0,
            reveal_hit: false,
            view_h: 400.0,
        }
    }

    /// A new version of the text (after editing); scroll position and pictures stay.
    pub fn set_doc(&mut self, doc: Doc) {
        self.doc = Arc::new(doc);
        self.layout = None;
    }

    /// Number of pictures outside the document's folder that wait for the user's permission.
    pub fn external_count(&self) -> usize {
        self.doc.external.len()
    }

    pub fn open_find(&mut self) {
        match &mut self.find {
            Some(f) => f.focused = true,
            None => self.find = Some(FindBar::new(t::files::find_md_hint())),
        }
    }

    /// Keys for scrolling and the search; returns whether used.
    pub fn scroll_key(&mut self, key: egui::Key, mods: egui::Modifiers) -> bool {
        use egui::Key;
        let line = 40.0;
        let page = (self.view_h - 40.0).max(40.0);
        let d = match key {
            Key::ArrowDown if mods.is_none() => line,
            Key::ArrowUp if mods.is_none() => -line,
            Key::PageDown => page,
            Key::Space if mods.is_none() => page,
            Key::Space if mods.shift_only() => -page,
            Key::PageUp => -page,
            Key::Home if mods.ctrl || mods.is_none() => -f32::INFINITY,
            Key::End if mods.ctrl || mods.is_none() => f32::INFINITY,
            _ => return false,
        };
        self.scroll = if d.is_infinite() {
            if d > 0.0 { f32::MAX } else { 0.0 }
        } else {
            self.scroll + d
        };
        true
    }

    /// Next / previous search hit.
    pub fn step_hit(&mut self, forward: bool) {
        let n = self.layout.as_ref().map_or(0, |l| l.hits.len());
        if n == 0 {
            return;
        }
        self.hit = if forward {
            (self.hit + 1) % n
        } else {
            (self.hit + n - 1) % n
        };
        self.reveal_hit = true;
    }

    pub fn query_changed(&mut self) {
        self.hit = 0;
        self.reveal_hit = true;
    }

    /// Starts loading the pictures; returns whether some wait for a free slot.
    fn load_pics(&mut self, fs: &FsWorker, max_side: usize) -> bool {
        let mut deferred = false;
        for path in self.doc.images() {
            if self.pics.contains_key(&path) {
                continue;
            }
            // Pictures on a network path may hang: only a few at a time, and none after some got stuck, so
            // the worker threads stay free for other files.
            if super::is_unc(&path) {
                let running = self
                    .pics
                    .iter()
                    .filter(|(k, v)| matches!(v, Pic::Loading(..)) && super::is_unc(k))
                    .count();
                if self.stuck >= EXT_PIC_STUCK_MAX {
                    self.pics.insert(path, Pic::Failed);
                    self.pics_done += 1;
                    continue;
                }
                if running >= EXT_PIC_PARALLEL {
                    deferred = true;
                    continue;
                }
            }
            let p = path.clone();
            let side = max_side.min(PIC_SIDE);
            let job = fs.run(move |fs: &dyn FileSystem| {
                // A network path never reaches through a remote helper.
                if !fs.is_local() && super::is_unc(&p) {
                    return Err(tangram_i18n::Text::data(
                        tangram_fs::ErrorKind::Unsupported.code(),
                    ));
                }
                let dir = fs.path_style().parent(&p).unwrap_or_default();
                let bytes = fs
                    .read_bytes(&p, PIC_BYTES)
                    .map_err(|e| tangram_i18n::Text::data(e.kind().code()))?;
                picture::decode(
                    &p,
                    &bytes,
                    side,
                    &dir,
                    fs.is_local(),
                    &picture::Externals::none(),
                )
            });
            self.pics
                .insert(path, Pic::Loading(job, std::time::Instant::now()));
        }
        deferred
    }

    fn poll_pics(&mut self, ctx: &egui::Context) -> bool {
        let mut waiting = false;
        for (path, pic) in &mut self.pics {
            if let Pic::Loading(job, since) = pic {
                match job.try_take() {
                    Some(Ok(d)) => {
                        let size = vec2(d.natural[0] as f32, d.natural[1] as f32);
                        let tex =
                            ctx.load_texture(format!("md:{path}"), d.image, TextureOptions::LINEAR);
                        *pic = Pic::Ready(tex, size);
                        self.pics_done += 1;
                    }
                    Some(Err(_)) => {
                        *pic = Pic::Failed;
                        self.pics_done += 1;
                    }
                    None if since.elapsed() > PIC_TIMEOUT => {
                        // The job is dropped; a stuck read stays on its worker thread.
                        if super::is_unc(path) {
                            self.stuck += 1;
                        }
                        *pic = Pic::Failed;
                        self.pics_done += 1;
                    }
                    None => waiting = true,
                }
            }
        }
        waiting
    }

    /// Draws into `rect`; `scale`: zoom of the block (1 = like the terminals' default).
    /// Returns what was clicked and whether something is still loading.
    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        ui: &egui::Ui,
        rect: Rect,
        id: egui::Id,
        scale: f32,
        fs: &FsWorker,
        active: bool,
    ) -> (Out, bool) {
        let ctx = ui.ctx().clone();
        let max_side = ctx.input(|i| i.max_texture_side);
        let deferred = self.load_pics(fs, max_side);
        let loading = self.poll_pics(&ctx) || deferred;
        let mut out = Out::None;

        let mut view = rect;
        if self.find.is_some() {
            let bar = Rect::from_min_size(rect.min, vec2(rect.width(), BAR_H));
            view.min.y = bar.max.y;
            let status = match self.layout.as_ref().map_or(0, |l| l.hits.len()) {
                _ if self
                    .find
                    .as_ref()
                    .is_some_and(|f| f.query().trim().is_empty()) =>
                {
                    None
                }
                0 => Some(t::files::find_none()),
                n => Some(t::files::find_pos(n, self.hit.min(n - 1) + 1)),
            };
            let closed = self
                .find
                .as_mut()
                .is_some_and(|f| f.paint(ui, bar, id.with("find"), status.as_ref(), active));
            if closed {
                self.find = None;
                self.layout = None;
            } else if self.find.as_mut().is_some_and(|f| f.take_menu_changed()) {
                self.query_changed();
            }
        }
        self.view_h = view.height();
        let p = ui.painter_at(view);

        let bar_w = 10.0;
        let col_w = (view.width() - 2.0 * PAD - bar_w).max(80.0);
        let width = col_w.min(MAX_COLUMN * scale);
        let x0 = view.min.x + PAD + ((col_w - width) / 2.0).max(0.0);
        let key = Key {
            fonts: FontStamp::now(&p),
            width: width.round() as u32,
            scale: (scale * 100.0).round() as u32,
            dark: crate::palette::is_dark(),
            query: self
                .find
                .as_ref()
                .map(|f| f.query().trim().to_owned())
                .unwrap_or_default(),
            pics: self.pics_done,
        };
        if self.layout.as_ref().is_none_or(|l| l.key != key) {
            let layout = lay_out(&p, &self.doc, &self.pics, width, scale, key);
            self.layout = Some(layout);
        }
        let Some(layout) = &self.layout else {
            return (out, loading);
        };
        let content_h = layout.height + 2.0 * PAD;
        let max_scroll = (content_h - view.height()).max(0.0);
        if self.reveal_hit {
            self.reveal_hit = false;
            if let Some(h) = layout.hits.get(self.hit) {
                let y = h.min.y + PAD;
                if y < self.scroll + 20.0 || y > self.scroll + view.height() - 40.0 {
                    self.scroll = y - view.height() / 3.0;
                }
            }
        }

        // Mouse: wheel, clicks on links, scroll bar.
        let resp = ui.interact(view, id.with("md"), Sense::CLICK);
        let d = crate::inputs::view_wheel(ui, view).y;
        if d != 0.0 {
            self.scroll -= d;
        }
        let strip = Rect::from_min_max(pos2(view.max.x - bar_w, view.min.y), view.max);
        if max_scroll > 0.0 {
            let bar = ScrollBar::new(
                scrollbar::track_column(strip),
                view.height(),
                content_h,
                self.scroll,
                max_scroll,
            )
            .hit(strip);
            if let Some(pos) = bar.show(ui, &p, id.with("md-bar"), BarDrag::Grab) {
                self.scroll = pos * max_scroll;
            }
        }
        self.scroll = self.scroll.clamp(0.0, max_scroll);
        let origin = pos2(x0, view.min.y + PAD - self.scroll);

        let pointer = ui
            .input(|i| i.pointer.hover_pos())
            .filter(|p| view.contains(*p));
        let mut hovered: Option<usize> = None;
        let visible = view.translate(-origin.to_vec2());
        // Pass 1: backgrounds and lines.
        for it in &layout.items {
            if !it.bounds().intersects(visible) {
                continue;
            }
            match it {
                Item::Fill { rect, color, round } => {
                    p.rect_filled(rect.translate(origin.to_vec2()), *round, *color);
                }
                Item::Frame { rect, color } => {
                    p.rect_stroke(
                        rect.translate(origin.to_vec2()),
                        0.0,
                        Stroke::new(1.0, *color),
                        egui::StrokeKind::Inside,
                    );
                }
                Item::Line { a, b, color } => {
                    p.line_segment(
                        [*a + origin.to_vec2(), *b + origin.to_vec2()],
                        Stroke::new(1.0, *color),
                    );
                }
                _ => {}
            }
        }
        // Pass 2: search hits.
        for (i, h) in layout.hits.iter().enumerate() {
            if h.intersects(visible) {
                let c = if i == self.hit {
                    Color32::from_rgba_unmultiplied(0xF5, 0xA6, 0x23, 0xB0)
                } else {
                    Color32::from_rgba_unmultiplied(0xEB, 0xCB, 0x8B, 0x60)
                };
                p.rect_filled(h.translate(origin.to_vec2()), 2.0, c);
            }
        }
        // Pass 3: text, pictures, check boxes.
        for it in &layout.items {
            if !it.bounds().intersects(visible) {
                continue;
            }
            match it {
                Item::Text { pos, galley, links } => {
                    let at = *pos + origin.to_vec2();
                    p.galley(at, galley.clone(), ui::TEXT.c());
                    if let Some(ptr) = pointer
                        && !links.is_empty()
                        && Rect::from_min_size(at, galley.size()).contains(ptr)
                    {
                        let c = galley.cursor_from_pos(ptr - at).index.0;
                        if let Some((_, l)) = links.iter().find(|(r, _)| r.contains(&c)) {
                            hovered = Some(*l);
                        }
                    }
                }
                Item::Pic { rect, path } => {
                    if let Some(Pic::Ready(tex, _)) = self.pics.get(path) {
                        p.image(
                            tex.id(),
                            rect.translate(origin.to_vec2()),
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                }
                Item::Check { rect, checked } => {
                    let r = rect.translate(origin.to_vec2());
                    p.rect_stroke(
                        r,
                        2.0,
                        Stroke::new(1.2, ui::DIM.c()),
                        egui::StrokeKind::Inside,
                    );
                    if *checked {
                        p.rect_filled(r.shrink(1.0), 2.0, ui::ACCENT.c());
                        crate::icons::paint(
                            &p,
                            "check",
                            r.center(),
                            r.height() * 0.7,
                            Color32::WHITE,
                        );
                    }
                }
                _ => {}
            }
        }
        if let Some(l) = hovered {
            ctx.set_cursor_icon(CursorIcon::PointingHand);
            let tip = match self.doc.links.get(l) {
                Some(Target::Web(u) | Target::Mail(u)) => u.clone(),
                Some(Target::Local(p)) => p.clone(),
                Some(Target::Anchor(a)) => format!("#{a}"),
                Some(Target::Unsupported(u)) => t::files::link_unsupported(u).resolve(),
                None => String::new(),
            };
            resp.clone().on_hover_t_at_pointer(Text::data(tip));
            if resp.clicked()
                && let Some(t) = self.doc.links.get(l)
            {
                match t {
                    Target::Anchor(a) => {
                        let want = slug(a);
                        if let Some((_, y)) = layout.anchors.iter().find(|(s, _)| *s == want) {
                            self.scroll = *y;
                        }
                    }
                    Target::Unsupported(_) => {}
                    other => out = Out::Open(other.clone()),
                }
            }
        }
        (out, loading)
    }
}

/// Builds the layout of `doc` for a column of `width` points.
fn lay_out(
    p: &egui::Painter,
    doc: &Doc,
    pics: &HashMap<String, Pic>,
    width: f32,
    scale: f32,
    key: Key,
) -> Layout {
    let mut l = Lay {
        p,
        pics,
        scale,
        items: Vec::new(),
        anchors: Vec::new(),
        query: key.query.chars().flat_map(char::to_lowercase).collect(),
        hits: Vec::new(),
    };
    let h = l.blocks(&doc.blocks, 0.0, width, 0.0, false);
    Layout {
        key,
        items: l.items,
        height: h,
        anchors: l.anchors,
        hits: l.hits,
    }
}

struct Lay<'a> {
    p: &'a egui::Painter,
    pics: &'a HashMap<String, Pic>,
    scale: f32,
    items: Vec<Item>,
    anchors: Vec<(String, f32)>,
    query: Vec<char>,
    hits: Vec<Rect>,
}

impl Lay<'_> {
    fn base(&self) -> f32 {
        14.0 * self.scale
    }

    fn job(
        &self,
        inline: &Inline,
        size: f32,
        bold: bool,
        color: Color32,
        width: f32,
    ) -> (LayoutJob, Vec<(Range<usize>, usize)>) {
        let mut job = LayoutJob::default();
        job.wrap.max_width = width.max(10.0);
        let mut links = Vec::new();
        let mut chars = 0usize;
        for run in &inline.runs {
            let s = &inline.text[run.range.clone()];
            let st = run.style;
            let family = if st.code {
                FontFamily::Monospace
            } else if st.bold || bold {
                FontFamily::Name(crate::fonts::UI_BOLD.into())
            } else {
                FontFamily::Proportional
            };
            let fsize = if st.code { size * 0.92 } else { size };
            let mut f = TextFormat {
                font_id: FontId::new(fsize, family),
                color: if st.link.is_some() {
                    ui::ACCENT_TEXT.c()
                } else {
                    color
                },
                italics: st.italic,
                ..TextFormat::default()
            };
            if st.code {
                f.background = ui::PANEL.c();
            }
            if st.strike {
                f.strikethrough = Stroke::new(1.0, color);
            }
            if st.link.is_some() {
                f.underline = Stroke::new(1.0, ui::ACCENT.c().gamma_multiply(0.6));
            }
            let n = s.chars().count();
            if let Some(l) = st.link {
                links.push((chars..chars + n, l));
            }
            chars += n;
            tangram_i18n_egui::append(&mut job, Text::data(s), 0.0, f);
        }
        (job, links)
    }

    /// Lays out text at (x, y); returns its height.
    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self,
        inline: &Inline,
        x: f32,
        y: f32,
        width: f32,
        size: f32,
        bold: bool,
        color: Color32,
    ) -> f32 {
        let (job, links) = self.job(inline, size, bold, color, width);
        let galley = self.p.layout_job_t(job);
        let h = galley.size().y;
        let pos = pos2(x, y);
        self.find_hits(&galley, pos);
        self.items.push(Item::Text { pos, galley, links });
        h
    }

    fn find_hits(&mut self, galley: &Galley, pos: Pos2) {
        if self.query.is_empty() {
            return;
        }
        let text: Vec<char> = galley
            .text()
            .chars()
            .map(|c| c.to_lowercase().next().unwrap_or(c))
            .collect();
        let q = &self.query;
        if q.len() > text.len() {
            return;
        }
        let mut starts = Vec::new();
        let mut i = 0;
        while i + q.len() <= text.len() {
            if text[i..i + q.len()] == q[..] {
                starts.push(i..i + q.len());
                i += q.len();
            } else {
                i += 1;
            }
        }
        if starts.is_empty() {
            return;
        }
        // Rectangles from the glyphs (a hit may span rows).
        let mut idx = 0usize;
        for row in &galley.rows {
            let rr = row.rect();
            for g in &row.row.glyphs {
                if let Some(m) = starts.iter().find(|m| m.contains(&idx)) {
                    let r = Rect::from_min_max(
                        pos2(row.pos.x + g.pos.x, rr.min.y),
                        pos2(row.pos.x + g.pos.x + g.advance_width, rr.max.y),
                    )
                    .translate(pos.to_vec2());
                    // Merge with the previous glyph of the same hit and row.
                    match self.hits.last_mut() {
                        Some(last) if idx > m.start && (last.min.y - r.min.y).abs() < 0.5 => {
                            *last = last.union(r);
                        }
                        _ => self.hits.push(r),
                    }
                }
                idx += 1;
            }
            if row.ends_with_newline {
                idx += 1;
            }
        }
    }

    /// Lays out `blocks` in the column (x, width) from `y`; returns the y below them.
    fn blocks(&mut self, blocks: &[Block], x: f32, width: f32, mut y: f32, tight: bool) -> f32 {
        let base = self.base();
        let gap = if tight { base * 0.3 } else { base * 0.75 };
        for (i, b) in blocks.iter().enumerate() {
            if i > 0 {
                y += gap;
            }
            y = self.block(b, x, width, y, i == 0);
        }
        y
    }

    fn block(&mut self, b: &Block, x: f32, width: f32, y: f32, first: bool) -> f32 {
        let base = self.base();
        match b {
            Block::Heading(level, inline) => {
                let f =
                    [1.7, 1.4, 1.2, 1.07, 1.0, 0.93][usize::from(level.saturating_sub(1)).min(5)];
                let top = if first { 0.0 } else { base * 0.6 };
                let y = y + top;
                self.anchors.push((slug(&inline.text), (y - base).max(0.0)));
                let h = self.text(inline, x, y, width, base * f, true, ui::STRONG.c());
                let mut y = y + h;
                if *level <= 2 {
                    y += base * 0.3;
                    self.items.push(Item::Line {
                        a: pos2(x, y),
                        b: pos2(x + width, y),
                        color: ui::LINE.c(),
                    });
                    y += 2.0;
                }
                y
            }
            Block::Para(inline) => y + self.text(inline, x, y, width, base, false, ui::TEXT.c()),
            Block::Code { text, colors, .. } => {
                let pad = base * 0.6;
                let size = base * 0.92;
                let mut job = LayoutJob::default();
                job.wrap.max_width = (width - 2.0 * pad).max(10.0);
                let font = FontId::new(size, FontFamily::Monospace);
                let plain = TextFormat {
                    font_id: font.clone(),
                    color: ui::TEXT.c(),
                    ..TextFormat::default()
                };
                for (li, line) in text.split('\n').enumerate() {
                    if li > 0 {
                        tangram_i18n_egui::append(&mut job, Text::data("\n"), 0.0, plain.clone());
                    }
                    let spans = colors.as_ref().and_then(|c| c.get(li));
                    let mut at = 0;
                    for sp in spans.into_iter().flatten() {
                        let r = sp.range.start.min(line.len())..sp.range.end.min(line.len());
                        if r.start > at
                            && line.is_char_boundary(at)
                            && line.is_char_boundary(r.start)
                        {
                            tangram_i18n_egui::append(
                                &mut job,
                                Text::data(&line[at..r.start]),
                                0.0,
                                plain.clone(),
                            );
                        }
                        if line.is_char_boundary(r.start)
                            && line.is_char_boundary(r.end)
                            && !r.is_empty()
                        {
                            tangram_i18n_egui::append(
                                &mut job,
                                Text::data(&line[r.clone()]),
                                0.0,
                                TextFormat {
                                    color: sp.color,
                                    italics: sp.italic,
                                    ..plain.clone()
                                },
                            );
                        }
                        at = r.end.max(at);
                    }
                    if at < line.len() && line.is_char_boundary(at) {
                        tangram_i18n_egui::append(
                            &mut job,
                            Text::data(&line[at..]),
                            0.0,
                            plain.clone(),
                        );
                    }
                }
                let galley = self.p.layout_job_t(job);
                let h = galley.size().y + 2.0 * pad;
                self.items.push(Item::Fill {
                    rect: Rect::from_min_size(pos2(x, y), vec2(width, h)),
                    color: ui::PANEL.c(),
                    round: 4.0,
                });
                let pos = pos2(x + pad, y + pad);
                self.find_hits(&galley, pos);
                self.items.push(Item::Text {
                    pos,
                    galley,
                    links: Vec::new(),
                });
                y + h
            }
            Block::Quote(inner) => {
                let indent = base * 1.1;
                let end = self.blocks(inner, x + indent, width - indent, y, false);
                self.items.push(Item::Fill {
                    rect: Rect::from_min_max(pos2(x, y), pos2(x + 3.0, end)),
                    color: ui::LINE.c(),
                    round: 1.5,
                });
                end
            }
            Block::List { start, items } => {
                let marker_w = base * if start.is_some() { 2.2 } else { 1.5 };
                let mut y = y;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        y += base * 0.25;
                    }
                    let row_h = self
                        .p
                        .ctx()
                        .fonts_mut(|f| f.row_height(&FontId::proportional(base)));
                    match (item.task, start) {
                        (Some(checked), _) => {
                            let s = base * 0.95;
                            self.items.push(Item::Check {
                                rect: Rect::from_min_size(
                                    pos2(x + marker_w - s - base * 0.35, y + (row_h - s) / 2.0),
                                    vec2(s, s),
                                ),
                                checked,
                            });
                        }
                        (None, Some(n)) => {
                            let label = format!("{}.", n + i as u64);
                            let g = self.p.layout_no_wrap_data(
                                &label,
                                FontId::proportional(base),
                                ui::DIM.c(),
                            );
                            let pos = pos2(x + marker_w - g.size().x - base * 0.35, y);
                            self.items.push(Item::Text {
                                pos,
                                galley: g,
                                links: Vec::new(),
                            });
                        }
                        (None, None) => {
                            let g = self.p.layout_no_wrap_data(
                                "•",
                                FontId::proportional(base),
                                ui::DIM.c(),
                            );
                            let pos = pos2(x + marker_w - g.size().x - base * 0.5, y);
                            self.items.push(Item::Text {
                                pos,
                                galley: g,
                                links: Vec::new(),
                            });
                        }
                    }
                    let end = self.blocks(&item.blocks, x + marker_w, width - marker_w, y, true);
                    y = end.max(y + row_h);
                }
                y
            }
            Block::Table { aligns, head, rows } => self.table(aligns, head, rows, x, width, y),
            Block::Image { path, alt } => match self.pics.get(path) {
                Some(Pic::Ready(_, size)) => {
                    let ppp = self.p.ctx().pixels_per_point().max(0.5);
                    let natural = *size / ppp * self.scale;
                    let s = (width / natural.x).min(1.0);
                    let shown = natural * s;
                    self.items.push(Item::Pic {
                        rect: Rect::from_min_size(pos2(x, y), shown),
                        path: path.clone(),
                    });
                    y + shown.y
                }
                other => {
                    let label = if matches!(other, Some(Pic::Failed)) {
                        t::files::img_unreadable(if alt.is_empty() { path } else { alt }).resolve()
                    } else {
                        t::files::img_loading().resolve()
                    };
                    let inline = Inline {
                        runs: vec![super::Run {
                            range: 0..label.len(),
                            style: super::Style {
                                italic: true,
                                ..Default::default()
                            },
                        }],
                        text: label,
                    };
                    y + self.text(&inline, x, y, width, base, false, ui::MUTED.c())
                }
            },
            Block::Rule => {
                let y = y + base * 0.4;
                self.items.push(Item::Line {
                    a: pos2(x, y),
                    b: pos2(x + width, y),
                    color: ui::LINE.c(),
                });
                y + base * 0.4
            }
        }
    }

    fn table(
        &mut self,
        aligns: &[Align],
        head: &[Inline],
        rows: &[Vec<Inline>],
        x: f32,
        width: f32,
        y: f32,
    ) -> f32 {
        let base = self.base();
        let pad = base * 0.5;
        let n = head
            .len()
            .max(rows.iter().map(Vec::len).max().unwrap_or(0))
            .max(1);
        // Natural widths (no wrapping), then shrunk to the column if needed.
        let mut natural = vec![base * 2.0; n];
        for (ci, w) in natural.iter_mut().enumerate() {
            for (cell, bold) in std::iter::once((head.get(ci), true))
                .chain(rows.iter().map(|r| (r.get(ci), false)))
                .filter_map(|(c, b)| c.map(|c| (c, b)))
            {
                let (mut job, _) = self.job(cell, base, bold, ui::TEXT.c(), f32::INFINITY);
                job.wrap.max_width = f32::INFINITY;
                let g = self.p.layout_job_t(job);
                *w = w.max(g.size().x + 2.0 * pad + 2.0);
            }
        }
        let total: f32 = natural.iter().sum();
        let widths: Vec<f32> = if total <= width {
            natural
        } else {
            let even = width / n as f32;
            // Narrow columns keep their width, the rest share what is left.
            let small: f32 = natural.iter().filter(|w| **w <= even).sum();
            let big = natural.iter().filter(|w| **w > even).count().max(1) as f32;
            let share = ((width - small) / big).max(base * 3.0);
            natural
                .iter()
                .map(|w| w.min(share).max(base * 2.0))
                .collect()
        };
        let mut y0 = y;
        let mut all = Vec::with_capacity(rows.len() + 1);
        all.push((head, true));
        all.extend(rows.iter().map(|r| (r.as_slice(), false)));
        for (ri, (cells, is_head)) in all.into_iter().enumerate() {
            if is_head && cells.is_empty() {
                continue;
            }
            // Lay out the cells first (row height = highest cell).
            let mut laid = Vec::new();
            let mut h: f32 = 0.0;
            for (ci, w) in widths.iter().enumerate() {
                let empty = Inline::default();
                let cell = cells.get(ci).unwrap_or(&empty);
                let color = if is_head {
                    ui::STRONG.c()
                } else {
                    ui::TEXT.c()
                };
                let (job, links) = self.job(cell, base, is_head, color, w - 2.0 * pad);
                let g = self.p.layout_job_t(job);
                h = h.max(g.size().y);
                laid.push((g, links));
            }
            let row_h = h + 2.0 * pad;
            let row_w: f32 = widths.iter().sum();
            if is_head {
                self.items.push(Item::Fill {
                    rect: Rect::from_min_size(pos2(x, y0), vec2(row_w, row_h)),
                    color: ui::HOVER.c(),
                    round: 0.0,
                });
            } else if ri % 2 == 0 {
                self.items.push(Item::Fill {
                    rect: Rect::from_min_size(pos2(x, y0), vec2(row_w, row_h)),
                    color: ui::HOVER.c().gamma_multiply(0.35),
                    round: 0.0,
                });
            }
            let mut cx = x;
            for (ci, (g, links)) in laid.into_iter().enumerate() {
                let w = widths[ci];
                let free = (w - 2.0 * pad - g.size().x).max(0.0);
                let dx = match aligns.get(ci) {
                    Some(Align::Right) => free,
                    Some(Align::Center) => free / 2.0,
                    _ => 0.0,
                };
                let pos = pos2(cx + pad + dx, y0 + pad);
                self.find_hits(&g, pos);
                self.items.push(Item::Text {
                    pos,
                    galley: g,
                    links,
                });
                self.items.push(Item::Frame {
                    rect: Rect::from_min_size(pos2(cx, y0), vec2(w, row_h)),
                    color: ui::LINE.c(),
                });
                cx += w;
            }
            y0 += row_h;
        }
        y0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(ctx: &egui::Context) -> FontStamp {
        let mut stamp = None;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            stamp = Some(FontStamp::now(ui.painter()));
        });
        out.textures_delta.clear();
        stamp.expect("the frame ran")
    }

    #[test]
    fn the_font_stamp_changes_only_with_the_fonts() {
        let ctx = egui::Context::default();
        let mut defs = crate::fonts::definitions("Hack Nerd Font Mono", &[]).defs;
        ctx.set_fonts(defs.clone());
        stamp(&ctx); // egui loads the fonts at the start of a frame
        let first = stamp(&ctx);
        assert!(first == stamp(&ctx), "nothing changed: keep the layout");
        // As after loading a substitute font: a family gets one face more.
        let again = defs.families[&FontFamily::Proportional][0].clone();
        if let Some(family) = defs.families.get_mut(&FontFamily::Proportional) {
            family.push(again);
        }
        ctx.set_fonts(defs);
        let rebuilt = stamp(&ctx);
        assert!(first != rebuilt, "new fonts: lay out again");
        assert!(rebuilt == stamp(&ctx));
    }
}
