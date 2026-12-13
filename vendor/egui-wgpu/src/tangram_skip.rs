//! tangram patch (see TANGRAM-PATCH.md): do not draw a frame again that the window
//! already shows.
//!
//! egui paints a whole frame after every input event, even pure mouse movement, because only
//! the UI code knows whether a hover effect changes. With a GPU such a frame costs about a
//! millisecond; on a software adapter (`wgpu::DeviceType::Cpu`, e.g. WARP in a remote desktop
//! session without a GPU) rasterizing and presenting it costs real CPU time on all cores. Over
//! a terminal or any area without a hover effect the output is usually identical to the
//! previous frame. On software adapters [`crate::winit::Painter`] therefore compares a key of
//! each viewport's output with the last frame it presented there and skips rasterizing and
//! presenting when they match: the window keeps showing that frame.

use std::hash::{Hash as _, Hasher as _};
use std::time::Duration;

use web_time::Instant;

use epaint::{ClippedPrimitive, Primitive};

/// A key of everything that decides the pixels of a frame: surface size, `pixels_per_point`,
/// clear color and all primitives (clip rectangles, texture ids, vertices, indices).
///
/// `None` if the frame contains a paint callback without a key of its own
/// ([`crate::CallbackTrait::tangram_frame_key`]): what such a callback draws is not
/// visible here, so the frame is always drawn.
pub(crate) fn frame_key(
    size_in_pixels: [u32; 2],
    pixels_per_point: f32,
    clear_color: [f32; 4],
    clipped_primitives: &[ClippedPrimitive],
) -> Option<u64> {
    let mut hasher = ahash::AHasher::default();
    size_in_pixels.hash(&mut hasher);
    pixels_per_point.to_bits().hash(&mut hasher);
    clear_color.map(f32::to_bits).hash(&mut hasher);
    hash_primitives(&mut hasher, clipped_primitives)?;
    Some(hasher.finish())
}

/// tangram patch: a key of primitives the application draws itself (e.g. in a paint
/// callback), computed like [`frame_key`]; `None` if they contain a paint callback without a
/// key. Two calls give the same key for the same primitives within one run.
pub fn primitives_key(clipped_primitives: &[ClippedPrimitive]) -> Option<u64> {
    let mut hasher = ahash::AHasher::default();
    hash_primitives(&mut hasher, clipped_primitives)?;
    Some(hasher.finish())
}

fn hash_primitives(
    hasher: &mut ahash::AHasher,
    clipped_primitives: &[ClippedPrimitive],
) -> Option<()> {
    clipped_primitives.len().hash(hasher);
    for clipped in clipped_primitives {
        let r = clipped.clip_rect;
        [r.min.x, r.min.y, r.max.x, r.max.y]
            .map(f32::to_bits)
            .hash(hasher);
        match &clipped.primitive {
            Primitive::Mesh(mesh) => {
                0u8.hash(hasher);
                mesh.texture_id.hash(hasher);
                // The lengths keep the byte streams of consecutive meshes apart.
                mesh.indices.len().hash(hasher);
                hasher.write(bytemuck::cast_slice(&mesh.indices));
                mesh.vertices.len().hash(hasher);
                hasher.write(bytemuck::cast_slice(&mesh.vertices));
            }
            Primitive::Callback(cb) => {
                // Only an egui-wgpu callback that gives a key of what it draws.
                let key = cb
                    .callback
                    .downcast_ref::<crate::Callback>()
                    .and_then(crate::Callback::tangram_frame_key)?;
                1u8.hash(hasher);
                let r = cb.rect;
                [r.min.x, r.min.y, r.max.x, r.max.y]
                    .map(f32::to_bits)
                    .hash(hasher);
                key.hash(hasher);
            }
            Primitive::Clear(rect) => {
                // Clears its rectangle (within the clip rectangle) to transparent black.
                2u8.hash(hasher);
                [rect.min.x, rect.min.y, rect.max.x, rect.max.y]
                    .map(f32::to_bits)
                    .hash(hasher);
            }
        }
    }
    Some(())
}

/// Can drawing this frame be skipped?
///
/// - `presented`: the key of the frame last presented on this surface (`None` after a resize,
///   a reconfiguration, a frame that was not presented, or a new surface);
/// - `key`: this frame's [`frame_key`];
/// - `must_draw`: the frame has to be drawn anyway (texture updates or frees, a screenshot,
///   a surface that needs reconfiguring).
pub(crate) fn unchanged(presented: Option<u64>, key: Option<u64>, must_draw: bool) -> bool {
    !must_draw && key.is_some() && key == presented
}

/// Shortest time between the starts of two paint calls of one surface when the second one is
/// skipped: one refresh at 60 Hz, the pace vsync gives presented frames.
pub(crate) const MIN_SKIP_INTERVAL: Duration = Duration::from_micros(16_667);

/// How long a skipped frame starting at `now` waits, the previous paint call of the same
/// surface having started at `prev`.
///
/// A presented frame waits for vsync. A skipped one would not, and a repaint request that
/// changes nothing visible (a widget asking for a repaint every frame, a timer) would then
/// run the UI loop as fast as the CPU allows.
pub(crate) fn pace(prev: Option<Instant>, now: Instant) -> Option<Duration> {
    let since = now.saturating_duration_since(prev?);
    (since < MIN_SKIP_INTERVAL).then(|| MIN_SKIP_INTERVAL - since)
}

/// How the UI thread waits for [`pace`], if the application set it ([`set_pace_wait`]).
static PACE_WAIT: std::sync::OnceLock<fn(Duration)> = std::sync::OnceLock::new();

/// tangram patch: lets the application wait for [`pace`] in its own way, typically a
/// wait that ends early when the user types or clicks or new output arrives: a plain sleep
/// holds up whatever comes meanwhile (the wait only keeps a pace, nothing depends on it lasting).
/// Only the first call counts; returns whether it was taken.
pub fn set_pace_wait(wait: fn(Duration)) -> bool {
    PACE_WAIT.set(wait).is_ok()
}

/// Waits `d` for [`pace`]: the application's wait ([`set_pace_wait`]), else a sleep.
pub(crate) fn pace_wait(d: Duration) {
    match PACE_WAIT.get() {
        Some(wait) => wait(d),
        None => std::thread::sleep(d),
    }
}

static ROOT_UNSHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// tangram patch: the root viewport is never presented (`true`), so its window never gets
/// content. On Wayland a toplevel without a buffer is not mapped: the root window, which the
/// application only uses to draw its other viewports from, shows up nowhere (Wayland cannot hide
/// a window otherwise). Texture updates that come with a root frame are still applied.
pub fn set_root_unshown(unshown: bool) {
    ROOT_UNSHOWN.store(unshown, std::sync::atomic::Ordering::Relaxed);
}

/// Whether a frame of `viewport` is to be left unpresented ([`set_root_unshown`]).
pub(crate) fn unshown(viewport: egui::ViewportId) -> bool {
    viewport == egui::ViewportId::ROOT && ROOT_UNSHOWN.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(test)]
mod tangram_patch_tests {
    use super::{Duration, Instant, MIN_SKIP_INTERVAL, frame_key, pace, unchanged};
    use epaint::{
        ClippedPrimitive, Color32, Mesh, PaintCallback, Pos2, Primitive, Rect, TextureId, pos2,
    };
    use std::sync::Arc;

    fn mesh(texture_id: TextureId, color: Color32, x: f32) -> Mesh {
        let mut mesh = Mesh::with_texture(texture_id);
        mesh.add_rect_with_uv(
            Rect::from_min_max(pos2(x, 0.0), pos2(x + 10.0, 10.0)),
            Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
            color,
        );
        mesh
    }

    fn prim(clip: Rect, mesh: Mesh) -> ClippedPrimitive {
        ClippedPrimitive {
            clip_rect: clip,
            primitive: Primitive::Mesh(mesh),
        }
    }

    fn frame() -> Vec<ClippedPrimitive> {
        let clip = Rect::from_min_max(Pos2::ZERO, pos2(100.0, 100.0));
        vec![
            prim(clip, mesh(TextureId::default(), Color32::RED, 0.0)),
            prim(clip, mesh(TextureId::User(1), Color32::WHITE, 20.0)),
        ]
    }

    fn key(prims: &[ClippedPrimitive]) -> Option<u64> {
        frame_key([1200, 800], 1.5, [0.1, 0.1, 0.1, 1.0], prims)
    }

    #[test]
    fn same_output_same_key() {
        assert!(key(&frame()).is_some());
        assert_eq!(key(&frame()), key(&frame()));
        assert_eq!(key(&[]), key(&[]));
    }

    #[test]
    fn any_difference_changes_the_key() {
        let base = key(&frame());
        let prims = frame();
        assert_ne!(frame_key([1201, 800], 1.5, [0.1, 0.1, 0.1, 1.0], &prims), base);
        assert_ne!(frame_key([1200, 801], 1.5, [0.1, 0.1, 0.1, 1.0], &prims), base);
        assert_ne!(frame_key([1200, 800], 1.25, [0.1, 0.1, 0.1, 1.0], &prims), base);
        assert_ne!(frame_key([1200, 800], 1.5, [0.1, 0.1, 0.1, 0.9], &prims), base);

        let mut clip = frame();
        clip[1].clip_rect.max.y = 50.0;
        assert_ne!(key(&clip), base, "clip rectangle");

        let mut texture = frame();
        if let Primitive::Mesh(m) = &mut texture[1].primitive {
            m.texture_id = TextureId::User(2);
        }
        assert_ne!(key(&texture), base, "texture id");

        let mut color = frame();
        if let Primitive::Mesh(m) = &mut color[0].primitive {
            m.vertices[3].color = Color32::GREEN;
        }
        assert_ne!(key(&color), base, "vertex color");

        let mut moved = frame();
        if let Primitive::Mesh(m) = &mut moved[0].primitive {
            m.vertices[0].pos.x += 0.001;
        }
        assert_ne!(key(&moved), base, "vertex position");

        let mut uv = frame();
        if let Primitive::Mesh(m) = &mut uv[0].primitive {
            m.vertices[2].uv.y = 0.5;
        }
        assert_ne!(key(&uv), base, "texture coordinate");

        let mut indices = frame();
        if let Primitive::Mesh(m) = &mut indices[0].primitive {
            m.indices.swap(0, 1);
        }
        assert_ne!(key(&indices), base, "index order");

        let mut order = frame();
        order.swap(0, 1);
        assert_ne!(key(&order), base, "primitive order");

        let mut fewer = frame();
        fewer.pop();
        assert_ne!(key(&fewer), base, "primitive count");

        // The same vertices split differently between two meshes.
        let clip = Rect::from_min_max(Pos2::ZERO, pos2(100.0, 100.0));
        let mut both = mesh(TextureId::default(), Color32::RED, 0.0);
        both.append(mesh(TextureId::default(), Color32::RED, 20.0));
        let split = vec![
            prim(clip, mesh(TextureId::default(), Color32::RED, 0.0)),
            prim(clip, mesh(TextureId::default(), Color32::RED, 20.0)),
        ];
        assert_ne!(key(&[prim(clip, both)]), key(&split), "mesh boundaries");
    }

    #[test]
    fn a_clear_primitive_changes_the_key() {
        let base = key(&frame());
        let clear = |r: Rect| ClippedPrimitive {
            clip_rect: Rect::from_min_max(Pos2::ZERO, pos2(100.0, 100.0)),
            primitive: Primitive::Clear(r),
        };
        let a = Rect::from_min_max(pos2(10.0, 10.0), pos2(50.0, 50.0));
        let mut with_clear = frame();
        with_clear.push(clear(a));
        assert!(key(&with_clear).is_some());
        assert_ne!(key(&with_clear), base, "added clear");
        assert_eq!(key(&with_clear), key(&with_clear), "same clear");
        let mut moved = frame();
        moved.push(clear(a.translate(epaint::vec2(0.5, 0.0))));
        assert_ne!(key(&moved), key(&with_clear), "clear rectangle");
    }

    #[test]
    fn a_paint_callback_has_no_key() {
        let mut prims = frame();
        prims.push(ClippedPrimitive {
            clip_rect: Rect::EVERYTHING,
            primitive: Primitive::Callback(PaintCallback {
                rect: Rect::EVERYTHING,
                callback: Arc::new(()),
            }),
        });
        assert_eq!(key(&prims), None);
    }

    /// A paint callback that says what it draws.
    struct Keyed(Option<u64>);

    impl crate::CallbackTrait for Keyed {
        fn paint(
            &self,
            _info: epaint::PaintCallbackInfo,
            _render_pass: &mut wgpu::RenderPass<'static>,
            _resources: &crate::CallbackResources,
        ) {
        }

        fn tangram_frame_key(&self) -> Option<u64> {
            self.0
        }
    }

    fn with_callback(key: Option<u64>, rect: Rect) -> Vec<ClippedPrimitive> {
        let mut prims = frame();
        prims.insert(
            0,
            ClippedPrimitive {
                clip_rect: rect,
                primitive: Primitive::Callback(crate::Callback::new_paint_callback(
                    rect,
                    Keyed(key),
                )),
            },
        );
        prims
    }

    #[test]
    fn a_paint_callback_with_a_key_of_its_own_has_a_frame_key() {
        let r = Rect::from_min_max(Pos2::ZERO, pos2(100.0, 100.0));
        assert_eq!(key(&with_callback(None, r)), None, "callback without a key");
        let k = key(&with_callback(Some(5), r));
        assert!(k.is_some());
        assert_eq!(k, key(&with_callback(Some(5), r)), "same callback key, same frame key");
        assert_ne!(k, key(&with_callback(Some(6), r)), "callback key");
        let r2 = Rect::from_min_max(Pos2::ZERO, pos2(100.0, 99.0));
        assert_ne!(k, key(&with_callback(Some(5), r2)), "callback rectangle");
        assert_ne!(k, key(&frame()), "callback left out");
    }

    #[test]
    fn primitives_key_follows_the_primitives() {
        let r = Rect::from_min_max(Pos2::ZERO, pos2(100.0, 100.0));
        assert_eq!(super::primitives_key(&frame()), super::primitives_key(&frame()));
        let mut moved = frame();
        if let Primitive::Mesh(m) = &mut moved[0].primitive {
            m.vertices[0].pos.x += 0.5;
        }
        assert_ne!(super::primitives_key(&moved), super::primitives_key(&frame()));
        assert_eq!(super::primitives_key(&with_callback(None, r)), None);
    }

    #[test]
    fn skips_only_an_unchanged_frame_that_need_not_be_drawn() {
        let k = Some(7);
        assert!(unchanged(Some(7), k, false), "same as presented");
        assert!(!unchanged(Some(8), k, false), "different output");
        assert!(!unchanged(None, k, false), "nothing presented (first frame, resize)");
        assert!(!unchanged(Some(7), k, true), "must draw (textures, screenshot, reconfigure)");
        assert!(!unchanged(None, None, false), "paint callback");
        assert!(!unchanged(Some(7), None, false), "paint callback");
    }

    #[test]
    fn skipped_frames_keep_the_refresh_pace() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(pace(None, t0), None, "first paint call");
        assert_eq!(pace(Some(t0), t0 + ms(4)), Some(MIN_SKIP_INTERVAL - ms(4)));
        assert_eq!(pace(Some(t0), t0 + MIN_SKIP_INTERVAL), None);
        assert_eq!(pace(Some(t0), t0 + ms(40)), None, "a slow frame waits no more");
        assert_eq!(pace(Some(t0 + ms(5)), t0), Some(MIN_SKIP_INTERVAL), "clock order");
    }

    #[test]
    fn the_application_decides_how_to_wait() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static WAITED_US: AtomicU64 = AtomicU64::new(0);
        fn wait(d: Duration) {
            WAITED_US.fetch_add(u64::try_from(d.as_micros()).unwrap_or(u64::MAX), Ordering::Relaxed);
        }
        assert!(super::set_pace_wait(wait));
        assert!(!super::set_pace_wait(wait), "only once");
        let t0 = Instant::now();
        super::pace_wait(Duration::from_secs(5));
        assert!(t0.elapsed() < Duration::from_secs(1), "no sleep");
        assert_eq!(WAITED_US.load(Ordering::Relaxed), 5_000_000);
    }

    #[test]
    fn only_the_root_is_left_unshown_and_only_on_request() {
        use egui::ViewportId;
        let other = ViewportId::from_hash_of("window");
        assert!(!super::unshown(ViewportId::ROOT));
        super::set_root_unshown(true);
        assert!(super::unshown(ViewportId::ROOT));
        assert!(!super::unshown(other));
        super::set_root_unshown(false);
        assert!(!super::unshown(ViewportId::ROOT));
    }
}
