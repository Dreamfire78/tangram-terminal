//! Pictures: decoding (PNG, JPEG, GIF – first frame, BMP, WebP, ICO with `image`; SVG
//! with `resvg`) on worker threads, and the view: starts fitted, zoom around the pointer, drag to
//! move, `1` = 100 %, `0` = fit, transparency over a checkerboard.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use eframe::egui::{
    self, Color32, ColorImage, CursorIcon, Pos2, Rect, Sense, TextureHandle, TextureOptions, Vec2,
    pos2, vec2,
};

use tangram_i18n::{Text, t};

use super::super::ui::{self, font};

/// Zoom limits (screen pixels per picture pixel) and the factor of one step.
pub(crate) const MIN_ZOOM: f32 = 0.01;
pub(crate) const MAX_ZOOM: f32 = 64.0;
const STEP: f32 = 1.25;
/// Height of the status line.
const STATUS_H: f32 = 22.0;

/// A decoded picture, ready for a texture.
pub(crate) struct Decoded {
    pub image: ColorImage,
    /// Size of the picture itself (SVG: its document size).
    pub natural: [u32; 2],
    /// Shown smaller than its size (larger than the biggest texture).
    pub reduced: bool,
    /// SVG: pictures it references outside its folder (absolute or network path), each once.
    pub external: Vec<String>,
}

/// Pictures outside the SVG's folder, read beforehand after the user allowed them.
#[derive(Default)]
pub(crate) struct Externals {
    /// Path rules of the file system the SVG is on.
    pub style: Option<tangram_fs::PathStyle>,
    /// Contents by reference as written in the SVG.
    pub files: HashMap<String, Arc<Vec<u8>>>,
}

impl Externals {
    pub fn none() -> Self {
        Self::default()
    }

    fn style(&self) -> tangram_fs::PathStyle {
        self.style.unwrap_or_else(tangram_fs::PathStyle::host)
    }
}

/// Largest picture read for an SVG.
pub(crate) const SVG_PIC_BYTES: u64 = 32 * 1024 * 1024;

/// System fonts for text in SVG files, loaded once when the first SVG with text needs them (on a worker thread).
fn svg_fonts() -> &'static resvg::usvg::FontdbResolver {
    static FONTS: OnceLock<resvg::usvg::FontdbResolver> = OnceLock::new();
    FONTS.get_or_init(resvg::usvg::FontdbResolver::system)
}

/// Decodes `bytes` of file `name`; `max_side`: largest texture side. SVG references are
/// resolved in `dir` (local files only; there is no network access). `local`: the file is on this machine; for
/// a file on another machine `dir` means nothing here, so the SVG may not load other files at all.
pub(crate) fn decode(
    name: &str,
    bytes: &[u8],
    max_side: usize,
    dir: &str,
    local: bool,
    ext: &Externals,
) -> Result<Decoded, Text> {
    if super::kind::is_svg(name) {
        return decode_svg(bytes, max_side, dir, local, ext);
    }
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(t::files::pic_read_failed)?;
    let img = reader.decode().map_err(t::files::pic_read_failed)?;
    let natural = [img.width(), img.height()];
    let (w, h, reduced) = fit_into(natural, max_side);
    let img = if reduced {
        img.resize(w, h, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok(Decoded {
        image: ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()),
        natural,
        reduced,
        external: Vec::new(),
    })
}

/// Raw picture data of a reference inside an SVG (the format is told by its first bytes).
fn svg_image_kind(data: &Arc<Vec<u8>>) -> Option<resvg::usvg::ImageKind> {
    use resvg::usvg::ImageKind;
    let b = data.as_slice();
    if b.starts_with(b"\x89PNG") {
        Some(ImageKind::PNG(data.clone()))
    } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(ImageKind::JPEG(data.clone()))
    } else if b.starts_with(b"GIF8") {
        Some(ImageKind::GIF(data.clone()))
    } else if b.len() > 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some(ImageKind::WEBP(data.clone()))
    } else {
        None
    }
}

/// Parses an SVG. Pictures inside it: data URLs and files next to it (`local` only) load by
/// themselves; absolute or network paths only come from `ext` (read after the user allowed
/// it), and the ones met are returned.
fn parse_svg(
    bytes: &[u8],
    dir: &str,
    local: bool,
    ext: &Externals,
) -> Result<(resvg::usvg::Tree, Vec<String>), Text> {
    let files = resvg::usvg::ImageHrefResolver::default_string_resolver();
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_in = seen.clone();
    let style = ext.style();
    let given = ext.files.clone();
    let image_href = resvg::usvg::ImageHrefResolver {
        resolve_data: resvg::usvg::ImageHrefResolver::default_data_resolver(),
        resolve_string: Box::new(
            move |href: &str, opts: &resvg::usvg::Options, resolvers: &resvg::usvg::Resolvers| {
                if super::markdown::is_external_path(href, style) {
                    if let Ok(mut v) = seen_in.lock()
                        && !v.iter().any(|h| h == href)
                    {
                        v.push(href.to_owned());
                    }
                    given.get(href).and_then(svg_image_kind)
                } else if local && super::markdown::is_relative(href, tangram_fs::PathStyle::host())
                {
                    files(href, opts, resolvers)
                } else {
                    None
                }
            },
        ),
    };
    let opt = resvg::usvg::Options {
        resources_dir: (local && !dir.is_empty()).then(|| std::path::PathBuf::from(dir)),
        ..Default::default()
    };
    let resolvers = resvg::usvg::Resolvers {
        image_href,
        font: svg_fonts(),
    };
    let tree =
        resvg::usvg::Tree::from_data(bytes, &opt, &resolvers).map_err(t::files::svg_read_failed)?;
    let seen = seen.lock().map(|v| v.clone()).unwrap_or_default();
    Ok((tree, seen))
}

fn decode_svg(
    bytes: &[u8],
    max_side: usize,
    dir: &str,
    local: bool,
    ext: &Externals,
) -> Result<Decoded, Text> {
    let (tree, external) = parse_svg(bytes, dir, local, ext)?;
    let size = tree.size();
    let natural = [size.width().ceil() as u32, size.height().ceil() as u32];
    // Rendered at twice its size (sharp when zoomed in), within the texture limit.
    let long = size.width().max(size.height()).max(1.0);
    let target = (long * 2.0).clamp(256.0, (max_side as f32).min(4096.0));
    let scale = target / long;
    let w = ((size.width() * scale).round() as u32).max(1);
    let h = ((size.height() * scale).round() as u32).max(1);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h).ok_or_else(t::files::svg_too_large)?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Ok(Decoded {
        image: ColorImage::from_rgba_premultiplied([w as usize, h as usize], pixmap.data()),
        natural,
        reduced: false,
        external,
    })
}

/// Size within `max_side` (aspect kept) and whether it had to shrink.
pub(crate) fn fit_into(size: [u32; 2], max_side: usize) -> (u32, u32, bool) {
    let max = max_side.max(1) as u32;
    let [w, h] = size;
    if w <= max && h <= max {
        return (w, h, false);
    }
    let s = max as f64 / w.max(h) as f64;
    (
        ((w as f64 * s).round() as u32).clamp(1, max),
        ((h as f64 * s).round() as u32).clamp(1, max),
        true,
    )
}

/// Scale that fits `pic` (points) into `view`, never larger than `full` (100 %).
pub(crate) fn fit_scale(view: Vec2, pic: Vec2, full: f32) -> f32 {
    if pic.x <= 0.0 || pic.y <= 0.0 {
        return full;
    }
    (view.x / pic.x)
        .min(view.y / pic.y)
        .min(full)
        .max(MIN_ZOOM * full)
}

/// Points per picture pixel as shown: the own `scale` (at global zoom 1) times the global zoom,
/// or fitted into `view` (never larger than 100 % times the global zoom, so small pictures grow
/// with it and large ones keep filling the block).
pub(crate) fn shown_scale(scale: Option<f32>, global: f32, view: Vec2, pic: Vec2, ppp: f32) -> f32 {
    let full = 1.0 / ppp.max(0.1);
    match scale {
        Some(s) => s * global,
        None => fit_scale(view, pic, full * global),
    }
}

/// New offset of the picture centre (from the view centre) after zooming from `old` to `new`
/// around `at` (also from the view centre): the picture point under `at` stays there.
pub(crate) fn zoom_about(offset: Vec2, at: Vec2, old: f32, new: f32) -> Vec2 {
    if old <= 0.0 {
        return offset;
    }
    at - (at - offset) * (new / old)
}

/// Keeps the picture (size `pic` on screen) from leaving the view: a smaller side is centred,
/// a larger one may move up to its edges.
pub(crate) fn clamp_offset(offset: Vec2, pic: Vec2, view: Vec2) -> Vec2 {
    let lim = |o: f32, p: f32, v: f32| {
        if p <= v {
            0.0
        } else {
            let m = (p - v) / 2.0;
            o.clamp(-m, m)
        }
    };
    vec2(lim(offset.x, pic.x, view.x), lim(offset.y, pic.y, view.y))
}

/// Zoom in percent for the status line (100 % = one picture pixel per screen pixel).
pub(crate) fn percent(scale_points: f32, ppp: f32) -> u32 {
    (scale_points * ppp * 100.0).round().max(1.0) as u32
}

/// The picture view.
pub(crate) struct Picture {
    tex: TextureHandle,
    natural: [u32; 2],
    reduced: bool,
    file_size: u64,
    /// Points per picture pixel at global zoom 1 (shown: times [`Self::global`]); `None`: fitted.
    scale: Option<f32>,
    /// The global zoom at the last paint: it enlarges the picture like all block content.
    global: f32,
    offset: Vec2,
    /// Last pointer position over the picture (zoom with keys / block zoom).
    pointer: Option<Pos2>,
    view: Rect,
    ppp: f32,
    /// Checkerboard texture and whether it was made for the dark design.
    checker: Option<(TextureHandle, bool)>,
}

impl Picture {
    pub fn new(ctx: &egui::Context, name: &str, d: Decoded, file_size: u64) -> Self {
        let tex = ctx.load_texture(format!("pic:{name}"), d.image, TextureOptions::LINEAR);
        Self {
            tex,
            natural: d.natural,
            reduced: d.reduced,
            file_size,
            scale: None,
            global: 1.0,
            offset: Vec2::ZERO,
            pointer: None,
            view: Rect::NOTHING,
            ppp: 1.0,
            checker: None,
        }
    }

    fn natural_vec(&self) -> Vec2 {
        vec2(self.natural[0].max(1) as f32, self.natural[1].max(1) as f32)
    }

    /// Points per picture pixel now (as shown).
    fn current(&self) -> f32 {
        shown_scale(
            self.scale,
            self.global,
            self.view.size(),
            self.natural_vec(),
            self.ppp,
        )
    }

    /// `new`: points per picture pixel as shown.
    fn set_scale(&mut self, new: f32, at: Option<Pos2>) {
        let full = 1.0 / self.ppp.max(0.1);
        let old = self.current();
        let new = new.clamp(MIN_ZOOM * full, MAX_ZOOM * full);
        let at = at
            .filter(|p| self.view.contains(*p))
            .map_or(Vec2::ZERO, |p| p - self.view.center());
        self.offset = zoom_about(self.offset, at, old, new);
        self.scale = Some(new / self.global);
        self.offset = clamp_offset(self.offset, self.natural_vec() * new, self.view.size());
    }

    /// `steps` zoom steps around the pointer (negative: out).
    pub fn zoom_steps(&mut self, steps: i32) {
        let s = self.current() * STEP.powi(steps.clamp(-20, 20));
        self.set_scale(s, self.pointer);
    }

    pub fn fit(&mut self) {
        self.scale = None;
        self.offset = Vec2::ZERO;
    }

    pub fn actual_size(&mut self) {
        let full = 1.0 / self.ppp.max(0.1);
        self.set_scale(full, self.pointer);
    }

    /// Zoom in percent (status line, block title).
    pub fn percent(&self) -> u32 {
        percent(self.current(), self.ppp)
    }

    /// Keys: `1`, `0`, Ctrl+Plus/Minus, arrows move. Returns whether used.
    pub fn key(&mut self, key: egui::Key, mods: egui::Modifiers) -> bool {
        use egui::Key;
        let step = 40.0;
        match key {
            Key::Num1 | Key::Num0 if mods.ctrl || mods.alt => false,
            Key::Num1 => {
                self.actual_size();
                true
            }
            Key::Num0 => {
                self.fit();
                true
            }
            Key::Plus | Key::Equals if mods.ctrl && !mods.alt => {
                self.zoom_steps(1);
                true
            }
            Key::Minus if mods.ctrl && !mods.alt => {
                self.zoom_steps(-1);
                true
            }
            Key::Plus | Key::Equals if mods.is_none() => {
                self.zoom_steps(1);
                true
            }
            Key::Minus if mods.is_none() => {
                self.zoom_steps(-1);
                true
            }
            Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown if mods.is_none() => {
                let d = match key {
                    Key::ArrowLeft => vec2(step, 0.0),
                    Key::ArrowRight => vec2(-step, 0.0),
                    Key::ArrowUp => vec2(0.0, step),
                    _ => vec2(0.0, -step),
                };
                let pic = self.natural_vec() * self.current();
                self.offset = clamp_offset(self.offset + d, pic, self.view.size());
                true
            }
            _ => false,
        }
    }

    fn checker(&mut self, ctx: &egui::Context) -> egui::TextureId {
        let dark = crate::palette::is_dark();
        if self.checker.as_ref().is_some_and(|c| c.1 != dark) {
            self.checker = None;
        }
        let tex = self.checker.get_or_insert_with(|| {
            let (a, b) = if dark {
                (Color32::from_gray(58), Color32::from_gray(80))
            } else {
                (Color32::from_gray(255), Color32::from_gray(222))
            };
            let img = ColorImage::new([2, 2], vec![a, b, b, a]);
            let tex = ctx.load_texture(
                "pic-checker",
                img,
                TextureOptions {
                    magnification: egui::TextureFilter::Nearest,
                    minification: egui::TextureFilter::Nearest,
                    wrap_mode: egui::TextureWrapMode::Repeat,
                    mipmap_mode: None,
                },
            );
            (tex, dark)
        });
        tex.0.id()
    }

    /// Draws into `rect` (status line at the bottom) and handles the mouse.
    pub fn paint(&mut self, ui: &egui::Ui, rect: Rect, id: egui::Id, _now: Instant) {
        self.ppp = ui.ctx().pixels_per_point();
        self.global = crate::view::zscale::global();
        let view = Rect::from_min_max(rect.min, pos2(rect.max.x, rect.max.y - STATUS_H));
        self.view = view;
        let p = ui.painter_at(rect);
        let resp = ui.interact(view, id.with("pic"), Sense::click_and_drag());
        if let Some(pos) = ui
            .input(|i| i.pointer.hover_pos())
            .filter(|p| view.contains(*p))
        {
            self.pointer = Some(pos);
        }
        if resp.dragged() {
            let pic = self.natural_vec() * self.current();
            if self.scale.is_none() {
                self.scale = Some(self.current() / self.global);
            }
            self.offset = clamp_offset(self.offset + resp.drag_delta(), pic, view.size());
        }
        if resp.double_clicked() {
            if self.scale.is_none() {
                self.actual_size();
            } else {
                self.fit();
            }
        }
        let s = self.current();
        let size = self.natural_vec() * s;
        // The global zoom may have changed the size: stay within the view.
        self.offset = clamp_offset(self.offset, size, view.size());
        let pic = Rect::from_center_size(view.center() + self.offset, size);
        if resp.hovered() && (pic.width() > view.width() || pic.height() > view.height()) {
            ui.ctx().set_cursor_icon(if resp.dragged() {
                CursorIcon::Grabbing
            } else {
                CursorIcon::Grab
            });
        }
        // Checkerboard under the picture (8-point squares), then the picture.
        let shown = pic.intersect(view);
        if shown.is_positive() {
            let checker = self.checker(ui.ctx());
            let cell = 16.0;
            let uv = Rect::from_min_max(
                pos2(
                    (shown.min.x - pic.min.x) / cell,
                    (shown.min.y - pic.min.y) / cell,
                ),
                pos2(
                    (shown.max.x - pic.min.x) / cell,
                    (shown.max.y - pic.min.y) / cell,
                ),
            );
            p.image(checker, shown, uv, Color32::WHITE);
            p.image(
                self.tex.id(),
                pic,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        // Status line.
        let status = Rect::from_min_max(pos2(rect.min.x, view.max.y), rect.max);
        p.rect_filled(status, 0.0, ui::PANEL.c());
        let mut segs = vec![
            format!("{} × {} px", self.natural[0], self.natural[1]),
            super::doc::human_size(self.file_size).resolve(),
            t::files::pic_percent(self.percent()).resolve(),
        ];
        if self.scale.is_none() {
            segs.push(t::files::pic_fitted().resolve());
        }
        if self.reduced {
            segs.push(t::files::pic_reduced().resolve());
        }
        crate::view::status::paint(
            ui,
            &p,
            status,
            id.with("status"),
            8.0,
            &segs,
            "  ·  ",
            &t::files::pic_help().resolve(),
            false,
            font(12.0),
            font(11.5),
            ui::MUTED.c(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_zoom_scales_the_shown_size() {
        let view = vec2(100.0, 100.0);
        // Own scale: times the global zoom.
        assert_eq!(
            shown_scale(Some(2.0), 1.5, view, vec2(10.0, 10.0), 1.0),
            3.0
        );
        assert_eq!(
            shown_scale(Some(2.0), 1.0, view, vec2(10.0, 10.0), 1.0),
            2.0
        );
        // Fitted, small picture: grows up to 100 % times the global zoom.
        assert_eq!(shown_scale(None, 1.5, view, vec2(50.0, 20.0), 1.0), 1.5);
        assert_eq!(shown_scale(None, 3.0, view, vec2(50.0, 20.0), 1.0), 2.0);
        // Fitted, large picture: keeps filling the view.
        assert_eq!(shown_scale(None, 1.5, view, vec2(400.0, 200.0), 1.0), 0.25);
        // Physical pixels: 100 % is one picture pixel per screen pixel.
        assert_eq!(shown_scale(None, 1.0, view, vec2(50.0, 20.0), 2.0), 0.5);
    }

    #[test]
    fn fitting_never_enlarges() {
        let full = 1.0;
        assert_eq!(fit_scale(vec2(100.0, 100.0), vec2(50.0, 20.0), full), 1.0);
        assert_eq!(
            fit_scale(vec2(100.0, 100.0), vec2(400.0, 200.0), full),
            0.25
        );
        assert_eq!(fit_scale(vec2(100.0, 50.0), vec2(100.0, 100.0), full), 0.5);
        // 150 % display scaling: 100 % is 1/1.5 points per pixel.
        assert!(
            (fit_scale(vec2(1000.0, 1000.0), vec2(10.0, 10.0), 1.0 / 1.5) - 1.0 / 1.5).abs() < 1e-6
        );
        assert_eq!(percent(1.0 / 1.5, 1.5), 100);
    }

    #[test]
    fn zoom_keeps_the_point_under_the_pointer() {
        // Pointer 40 right of centre, picture centred: after doubling the picture point under
        // the pointer is still there.
        let at = vec2(40.0, 0.0);
        let off = zoom_about(Vec2::ZERO, at, 1.0, 2.0);
        assert_eq!(off, vec2(-40.0, 0.0));
        // Picture point under the pointer: (at - off) / scale is the same before and after.
        assert_eq!((at - Vec2::ZERO) / 1.0, (at - off) / 2.0);
        assert_eq!(
            zoom_about(vec2(5.0, 5.0), Vec2::ZERO, 1.0, 3.0),
            vec2(15.0, 15.0)
        );
    }

    #[test]
    fn offset_stays_inside() {
        let view = vec2(100.0, 100.0);
        assert_eq!(
            clamp_offset(vec2(30.0, -30.0), vec2(50.0, 50.0), view),
            Vec2::ZERO
        );
        assert_eq!(
            clamp_offset(vec2(80.0, -80.0), vec2(200.0, 300.0), view),
            vec2(50.0, -80.0)
        );
    }

    #[test]
    fn huge_pictures_shrink_to_the_texture_limit() {
        assert_eq!(fit_into([100, 50], 16384), (100, 50, false));
        assert_eq!(fit_into([32768, 8192], 16384), (16384, 4096, true));
        assert_eq!(fit_into([10, 40000], 16384), (4, 16384, true));
    }

    #[test]
    fn decodes_png_with_alpha_and_svg() {
        let mut png = Vec::new();
        let img = image::RgbaImage::from_fn(3, 2, |x, _| image::Rgba([255, 0, 0, (x * 100) as u8]));
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let d = decode("a.png", &png, 16384, "", true, &Externals::none()).unwrap();
        assert_eq!(d.natural, [3, 2]);
        assert_eq!(d.image.resolution(), [3, 2]);
        assert_eq!(d.image.pixels()[0].a(), 0, "transparent pixel kept");
        let small = decode("a.png", &png, 2, "", true, &Externals::none()).unwrap();
        assert!(small.reduced && small.image.resolution()[0] <= 2);

        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="20" height="10" fill="blue"/></svg>"#;
        let d = decode("x.svg", svg, 16384, "", true, &Externals::none()).unwrap();
        assert_eq!(d.natural, [20, 10]);
        assert_eq!(d.image.resolution()[0], d.image.resolution()[1] * 2);
        assert!(
            decode(
                "x.png",
                b"not a picture",
                16384,
                "",
                true,
                &Externals::none()
            )
            .is_err()
        );
        assert!(decode("x.svg", b"<svg", 16384, "", true, &Externals::none()).is_err());
    }

    #[test]
    fn svg_external_pictures_need_permission() {
        // 1x1 transparent PNG
        let png = {
            let mut out = Vec::new();
            image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]))
                .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
                .unwrap();
            Arc::new(out)
        };
        let svg = b"<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' width='4' height='4'><image xlink:href='/abs/p.png' width='4' height='4'/><image xlink:href='//srv/x.png' width='4' height='4'/><image href='https://web/x.png' width='4' height='4'/></svg>";
        let style = tangram_fs::PathStyle::Posix;
        // Without permission the picture is not drawn and the references are counted.
        let ext = Externals {
            style: Some(style),
            files: HashMap::new(),
        };
        let off = decode("x.svg", svg, 4096, "", false, &ext).unwrap();
        assert_eq!(
            off.external,
            vec!["/abs/p.png".to_owned(), "//srv/x.png".to_owned()]
        );
        assert!(off.image.pixels().iter().all(|c| c.a() == 0));
        // With the bytes given it is drawn.
        let mut files = HashMap::new();
        files.insert("/abs/p.png".to_owned(), png);
        let ext = Externals {
            style: Some(style),
            files,
        };
        let on = decode("x.svg", svg, 4096, "", false, &ext).unwrap();
        assert!(on.image.pixels().iter().any(|c| c.a() > 0));
    }
}
