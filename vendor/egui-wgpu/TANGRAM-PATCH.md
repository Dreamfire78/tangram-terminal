# tangram patch of egui-wgpu 0.38.0

This directory is the crates.io package `egui-wgpu` 0.38.0 (emilk/egui, git `21a8dcf`, `crates/egui-wgpu`),
used by tangram instead of the registry version via `[patch.crates-io]` in the workspace `Cargo.toml`. Added files: `LICENSE-MIT`, `LICENSE-APACHE` (the package ships none; standard texts, the
MIT copyright line rebuilt from the `authors` in `Cargo.toml`, not copied from upstream's file), this file,
`src/tangram_skip.rs`.
Removed: `.cargo-ok` (registry marker). Everything else is unchanged except the diff below.

## Why

On a software adapter (`wgpu::DeviceType::Cpu`, e.g. WARP in a remote desktop session without a GPU) filtered
texture sampling (`textureSample`) in the egui fragment shader costs about 1 µs of CPU time per pixel: a
1200×800 frame took ≈ 2.7 core-seconds. egui-wgpu already has a shader path
that filters with `textureLoad` (`predictable_texture_filtering`), but

- eframe does not let the application turn it on, and
- the `textureSample` call stays in the shader in a branch that is never taken – and that alone keeps WARP slow.

Even then a frame costs ≈ 0.1 core-seconds at 1200×800 on WARP, and egui paints one after every input event,
including pure mouse movement, whose output is mostly identical to what the window already shows (
over the terminal 100 %, over buttons and tabs 85–95 % of the frames).

## What

1. `src/lib.rs`, `RenderState::create`: on a `DeviceType::Cpu` adapter turn on `predictable_texture_filtering`.
2. `src/renderer.rs`, `Renderer::new` / `shader_source`: with `predictable_texture_filtering`, compile `egui.wgsl`
   with two text replacements (the file itself stays unchanged):
   - its one `textureSample(...)` call replaced by `vec4<f32>(0.0)` (the branch is never taken then);
   - after the four bilinear taps, a single `textureLoad` where the four taps give the same result: all four on
     one texel (egui's white texel under plain shapes, clamped edges) or the sample point on a texel center
     within 1/512 (pixel-aligned text and images; GPUs resolve the fraction to 1/256 only). About a quarter
     cheaper per frame on WARP.
   If a needle is not found (after an update), the original shader is used (correct, just slow) and a warning
   is logged. Two tests (`tangram_patch_tests`) check the needles and validate both shader variants with naga;
   `scripts/check.ps1` runs them.

3. `src/tangram_skip.rs` (new), `src/winit.rs` `Painter`: on a `DeviceType::Cpu` adapter
   `paint_and_update_textures` computes a 64-bit key (ahash) of the frame – surface size, `pixels_per_point`,
   clear color, every primitive's clip rectangle, texture id, indices and vertices (of a `Primitive::Clear`, new
   in 0.38: its rectangle) – and skips the frame (no
   buffer upload, no rasterizing, no present; the window keeps its image) when the key equals that of the frame
   last presented on that surface. Always drawn: the first frame, after a resize / (re)configuration / new
   surface, a frame that was not presented, with texture updates or frees (`textures_delta` not empty), with a
   screenshot request, with a paint callback primitive that has no key of its own (point 6). A texture update in any window makes every window draw
   its next frame (textures are shared, updates arrive with one window's frame). A skipped frame waits until
   1/60 s after the start of the surface's previous paint call (`pace`): a presented frame waits for vsync, a
   skipped one would not, and repaint requests without visible change (e.g. tooltips waiting for the pointer to
   rest) then spun at thousands of frames/s. The early return comes after the `RendererQueueGuard`, which still
   submits an empty command list. Six tests (`tangram_skip::tangram_patch_tests`).

4. `src/tangram_skip.rs`, `src/lib.rs`, `src/winit.rs`: the wait of a skipped frame (`pace`) goes through
   `pace_wait`, which calls a function the application sets once with the new public
   `egui_wgpu::set_pace_wait(fn(Duration))` – tangram passes a wait that ends early on keyboard / mouse button
   input or terminal output (`app/src/uiwait.rs`); without it a plain sleep as before. A sleep held up a key, a
   click or the echo of a typed key for up to 1/60 s. The next pace is counted from the actual end of the wait.
   One more test.
5. `src/renderer.rs`: with `predictable_texture_filtering`, plain shapes skip the texture access. egui
   paints them with the font texture at `epaint::WHITE_UV` = (0, 0), whose texel is opaque white, so filtering
   there gives exactly white. The texture-flags uniform gets a second component, 1 only for the font texture
   (`TextureId::default()`, only with `predictable_texture_filtering`): `texture_flag_buffers` holds twice as
   many buffers (`white_texel_flags`). The shader patch inserts, before the manual filtering
   (`MANUAL_FILTER` needle), `if r_tex_flags[1] != 0u && all(in.tex_coord == vec2<f32>(0.0)) { return vec4(1.0); }`
   – the interpolated coordinate is exactly (0, 0) only when all three vertices have it. Output bit-identical;
   a 1200×800 frame rasterizes in ≈ 16 instead of ≈ 25 ms on WARP with 4 cores.
   Needle check and naga validation in the existing tests, plus one test.

6. `src/renderer.rs`, `src/tangram_skip.rs`, `src/lib.rs`: `CallbackTrait` gets a method
   `tangram_frame_key(&self) -> Option<u64>` (default `None`): a key of everything the callback draws apart from its
   rectangle. `frame_key` hashes it with the callback rectangle instead of giving up on the frame; a callback
   without a key still makes the frame always drawn. tangram's blurred backdrop behind a magnified block
   (`app/src/backdrop.rs`) gives one, so the frame skipping of point 3 also works while a block is magnified.
   The primitive hashing is shared with the new public `egui_wgpu::primitives_key(&[ClippedPrimitive])`, with
   which the application keys primitives it draws in a callback. Two more tests.

7. `src/tangram_skip.rs`, `src/lib.rs`, `src/winit.rs`: the new public `egui_wgpu::set_root_unshown(bool)`. When
   set, `paint_and_update_textures` draws nothing for the root viewport: nothing is acquired, drawn or presented.
   Its texture updates are still applied (uploads, an empty submit, then the frees; eframe keeps the root's
   `TexturesDelta` apart from those of the immediate viewports, so nobody else would apply them), and the other
   surfaces are marked for redrawing as with any texture upload (point 3). tangram draws all its windows as immediate viewports from the root's frame
   and sets this on Wayland only: a toplevel that never gets a buffer is not mapped, so the root window does not
   appear in the taskbar or the window switcher (Wayland has no other way to hide a window). One test.

With a GPU nothing changes: same options, byte-identical shader, every frame drawn as before (the font texture is
bound to the same flags buffer as before; `set_pace_wait` only matters for skipped frames; `set_root_unshown` is
off unless the application sets it).

## Updating egui-wgpu

1. Find the version eframe needs (`cargo tree -i egui-wgpu` fails / `patch ... was not used` warns when it no
   longer matches).
2. Replace this directory with the new package from the registry cache
   (`%USERPROFILE%\.cargo\registry\src\*\egui-wgpu-<version>`), commit that unchanged.
3. Re-apply the diff below (and the license files and this file), commit separately.
4. Run the patch tests: `cargo test --offline -p egui-wgpu --lib tangram_patch` from the workspace root.
5. Measure on WARP (`WGPU_FORCE_FALLBACK_ADAPTER=1`).

Remove the copy and the `[patch.crates-io]` entry once upstream draws without `textureSample` on software
adapters and skips unchanged frames there (or the skipping moves into tangram).

## Diff against the published package

```diff
diff --git a/vendor/egui-wgpu/src/lib.rs b/vendor/egui-wgpu/src/lib.rs
--- a/vendor/egui-wgpu/src/lib.rs
+++ b/vendor/egui-wgpu/src/lib.rs
@@ -37,6 +37,19 @@ pub mod capture;
 #[cfg(feature = "winit")]
 pub mod winit;
 
+// tangram patch (see TANGRAM-PATCH.md): skip unchanged frames on software adapters.
+#[cfg(any(feature = "winit", test))]
+mod tangram_skip;
+// tangram patch (see TANGRAM-PATCH.md): how a skipped frame waits for its pace.
+#[cfg(feature = "winit")]
+pub use tangram_skip::set_pace_wait;
+// tangram patch (see TANGRAM-PATCH.md): a key of primitives drawn in a paint callback.
+#[cfg(feature = "winit")]
+pub use tangram_skip::primitives_key;
+// tangram patch (see TANGRAM-PATCH.md): the root viewport is never presented (Wayland).
+#[cfg(feature = "winit")]
+pub use tangram_skip::set_root_unshown;
+
 use std::sync::Arc;
 
 use epaint::mutex::RwLock;
@@ -270,6 +283,15 @@ impl RenderState {
         };
         let target_format = crate::preferred_framebuffer_format(&surface_formats)?;
 
+        // tangram patch (see TANGRAM-PATCH.md): on a software adapter (e.g. WARP in a
+        // remote desktop session without a GPU) filtered sampling via `textureSample` costs
+        // about 1 µs of CPU time per pixel. Filter in the shader with `textureLoad` instead,
+        // which `Renderer::new` then compiles without any `textureSample`.
+        let mut options = options;
+        if adapter.get_info().device_type == wgpu::DeviceType::Cpu {
+            options.predictable_texture_filtering = true;
+        }
+
         let renderer = Renderer::new(&device, target_format, options);
 
         // On wasm, depending on feature flags, wgpu objects may or may not implement sync.
diff --git a/vendor/egui-wgpu/src/renderer.rs b/vendor/egui-wgpu/src/renderer.rs
--- a/vendor/egui-wgpu/src/renderer.rs
+++ b/vendor/egui-wgpu/src/renderer.rs
@@ -39,6 +39,12 @@ impl Callback {
             callback: std::sync::Arc::new(Self(Box::new(callback))),
         }
     }
+
+    /// tangram patch: [`CallbackTrait::tangram_frame_key`] of the callback.
+    #[cfg_attr(not(any(feature = "winit", test)), expect(dead_code))]
+    pub(crate) fn tangram_frame_key(&self) -> Option<u64> {
+        self.0.tangram_frame_key()
+    }
 }
 
 /// A callback trait that can be used to compose an [`epaint::PaintCallback`] via [`Callback`]
@@ -118,6 +124,15 @@ pub trait CallbackTrait: Send + Sync {
         render_pass: &mut wgpu::RenderPass<'static>,
         callback_resources: &CallbackResources,
     );
+
+    /// tangram patch (see TANGRAM-PATCH.md): a key of everything this callback draws,
+    /// apart from its rectangle (the same key must mean the same pixels), or `None` if there
+    /// is none. On a software adapter a frame with a paint callback is only skipped as
+    /// unchanged (`crate::tangram_skip`) if each callback has a key and the keys are the same as
+    /// in the frame the window shows.
+    fn tangram_frame_key(&self) -> Option<u64> {
+        None
+    }
 }
 
 /// Information about the screen used for rendering.
@@ -253,7 +268,9 @@ pub struct Renderer {
     /// Uniform buffers each holding a single `u32` of texture flags
     /// (see [`texture_flags`]), indexed by that flag value.
     /// Read by the shader when `predictable_texture_filtering` is on.
-    texture_flag_buffers: [wgpu::Buffer; NUM_TEXTURE_FLAGS],
+    /// tangram patch: twice as many, the second half for the font texture with its
+    /// white texel (see [`white_texel_flags`]).
+    texture_flag_buffers: [wgpu::Buffer; 2 * NUM_TEXTURE_FLAGS],
 
     /// Map of egui texture IDs to textures and their associated bindgroups (texture view +
     /// sampler). The texture may be None if the `TextureId` is just a handle to a user-provided
@@ -284,7 +301,8 @@ impl Renderer {
 
         let shader = wgpu::ShaderModuleDescriptor {
             label: Some("egui"),
-            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("egui.wgsl"))),
+            // tangram patch: see `shader_source`.
+            source: wgpu::ShaderSource::Wgsl(shader_source(options.predictable_texture_filtering)),
         };
         let module = {
             profiling::scope!("create_shader_module");
@@ -373,11 +391,13 @@ impl Renderer {
             })
         };
 
-        let texture_flag_buffers = core::array::from_fn::<_, NUM_TEXTURE_FLAGS, _>(|flag| {
-            let flag = flag as u32;
+        // tangram patch: the second half also says "white texel at uv".
+        let texture_flag_buffers = core::array::from_fn::<_, { 2 * NUM_TEXTURE_FLAGS }, _>(|i| {
+            let flag = (i % NUM_TEXTURE_FLAGS) as u32;
+            let white = u32::from(i >= NUM_TEXTURE_FLAGS);
             device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
-                label: Some(&format!("egui_texture_flags_{flag}")),
-                contents: bytemuck::bytes_of(&[flag, 0, 0, 0]),
+                label: Some(&format!("egui_texture_flags_{flag}_{white}")),
+                contents: bytemuck::bytes_of(&[flag, white, 0, 0]),
                 usage: wgpu::BufferUsages::UNIFORM,
             })
         });
@@ -820,8 +840,13 @@ impl Renderer {
                     },
                     wgpu::BindGroupEntry {
                         binding: 2,
-                        resource: self.texture_flag_buffers[texture_flags(nearest, wrap_mode)]
-                            .as_entire_binding(),
+                        // tangram patch: see `white_texel_flags`.
+                        resource: self.texture_flag_buffers[white_texel_flags(
+                            texture_flags(nearest, wrap_mode),
+                            self.options.predictable_texture_filtering
+                                && id == epaint::TextureId::default(),
+                        )]
+                        .as_entire_binding(),
                     },
                 ],
             })
@@ -1234,6 +1259,15 @@ fn texture_flags(nearest: bool, wrap_mode: u32) -> usize {
     (nearest | (wrap_mode << 1)) as usize
 }
 
+/// tangram patch: index into [`Renderer::texture_flag_buffers`] for a texture whose
+/// texel at uv (0, 0) is opaque white (`white`): egui's font texture, whose top left texel
+/// `epaint::WHITE_UV` points at for every plain shape. The patched shader (`shader_source`)
+/// then skips the texture access there – on a software adapter most of the pixels of a frame.
+/// Only with `predictable_texture_filtering` (software adapters): GPUs bind as before.
+fn white_texel_flags(flags: usize, white: bool) -> usize {
+    if white { flags + NUM_TEXTURE_FLAGS } else { flags }
+}
+
 fn create_sampler(
     options: epaint::textures::TextureOptions,
     device: &wgpu::Device,
@@ -1320,6 +1354,142 @@ impl ScissorRect {
     }
 }
 
+// --- tangram patch (see TANGRAM-PATCH.md) ---------------------------------------------
+
+/// The hardware-filtered sampling in `egui.wgsl`, taken only without
+/// `predictable_texture_filtering`.
+const HARDWARE_SAMPLE: &str = "textureSample(r_tex_color, r_tex_sampler, in.tex_coord)";
+
+/// The last of the four bilinear taps in the manual filtering of `egui.wgsl`.
+const LAST_TAP: &str =
+    "        let p11 = wrap_texel_coord(pixel_floor + vec2<i32>(1, 1), texture_size);
+";
+
+/// Inserted after [`LAST_TAP`]: one tap where four give the same result. All four taps on one
+/// texel (egui's white texel under plain shapes, clamped edges), or the sample point on a
+/// texel center (pixel-aligned text and images; GPUs resolve the fraction to 1/256 only, so
+/// the 1/512 tolerance is below what hardware filtering shows).
+const SINGLE_TAP: &str = "
+        // tangram patch: a single tap where the four taps give the same result.
+        if all(p00 == p11) {
+            return textureLoad(r_tex_color, p00, 0);
+        }
+        let pixel_round = round(pixel_coord);
+        if all(abs(pixel_coord - pixel_round) < vec2<f32>(1.0 / 512.0)) {
+            return textureLoad(r_tex_color, wrap_texel_coord(vec2<i32>(pixel_round), texture_size), 0);
+        }
+";
+
+/// The start of the manual filtering in `egui.wgsl`.
+const MANUAL_FILTER: &str = "        let texture_size = vec2<i32>(textureDimensions(r_tex_color, 0));
+";
+
+/// Inserted before [`MANUAL_FILTER`]: a plain shape samples the font texture's white
+/// texel at uv (0, 0) (`epaint::WHITE_UV`); filtering there gives exactly white, so skip the
+/// texture access. `r_tex_flags[1]` is 1 only for the font texture (`white_texel_flags`).
+/// The interpolated uv is exactly (0, 0) when all vertices of a triangle have it.
+const SOLID: &str = "        // tangram patch: plain shapes, see SOLID in renderer.rs.
+        if r_tex_flags[1] != 0u && all(in.tex_coord == vec2<f32>(0.0)) {
+            return vec4<f32>(1.0);
+        }
+";
+
+/// The WGSL source of the egui shader.
+///
+/// Without `predictable_texture_filtering` (every GPU): `egui.wgsl` unchanged.
+///
+/// With it (tangram: software adapters only) the shader filters with `textureLoad`. Its
+/// `textureSample` branch is then never taken, but its mere presence still keeps the WARP
+/// software adapter (DX12) as slow as with hardware filtering – presumably the branch is
+/// flattened and both paths run. So that call is replaced by a constant, leaving no filtered
+/// sampling in the shader at all. And since every tap costs CPU time there, the manual
+/// bilinear filter takes a single tap where four would give the same result.
+fn shader_source(predictable_texture_filtering: bool) -> Cow<'static, str> {
+    let source = include_str!("egui.wgsl");
+    if !predictable_texture_filtering {
+        return Cow::Borrowed(source);
+    }
+    if source.matches(HARDWARE_SAMPLE).count() != 1
+        || source.matches(LAST_TAP).count() != 1
+        || source.matches(MANUAL_FILTER).count() != 1
+    {
+        // Only after an update of egui.wgsl: still correct, just slow on software adapters.
+        log::warn!("egui.wgsl changed: the tangram shader patch does not apply");
+        return Cow::Borrowed(source);
+    }
+    let with_single_tap = format!("{LAST_TAP}{SINGLE_TAP}");
+    let with_solid = format!("{SOLID}{MANUAL_FILTER}");
+    Cow::Owned(
+        source
+            .replace(HARDWARE_SAMPLE, "vec4<f32>(0.0)")
+            .replace(LAST_TAP, &with_single_tap)
+            .replace(MANUAL_FILTER, &with_solid),
+    )
+}
+
+#[cfg(test)]
+mod tangram_patch_tests {
+    use super::{
+        HARDWARE_SAMPLE, LAST_TAP, MANUAL_FILTER, NUM_TEXTURE_FLAGS, shader_source,
+        white_texel_flags,
+    };
+
+    fn validate(source: &str) {
+        let module = wgpu::naga::front::wgsl::parse_str(source).expect("shader parses");
+        wgpu::naga::valid::Validator::new(
+            wgpu::naga::valid::ValidationFlags::all(),
+            wgpu::naga::valid::Capabilities::empty(),
+        )
+        .validate(&module)
+        .expect("shader validates");
+    }
+
+    #[test]
+    fn hardware_filtering_keeps_the_original_shader() {
+        let source = shader_source(false);
+        assert!(source.contains(HARDWARE_SAMPLE), "original shader");
+        assert!(!source.contains("tangram"), "unpatched");
+        validate(&source);
+    }
+
+    #[test]
+    fn predictable_filtering_has_no_filtered_sampling() {
+        let original = include_str!("egui.wgsl");
+        assert_eq!(
+            original.matches(HARDWARE_SAMPLE).count(),
+            1,
+            "egui.wgsl changed: update HARDWARE_SAMPLE"
+        );
+        assert_eq!(
+            original.matches(LAST_TAP).count(),
+            1,
+            "egui.wgsl changed: update LAST_TAP"
+        );
+        assert_eq!(
+            original.matches(MANUAL_FILTER).count(),
+            1,
+            "egui.wgsl changed: update MANUAL_FILTER"
+        );
+        let source = shader_source(true);
+        assert!(!source.contains("textureSample"), "no textureSample left");
+        assert!(source.contains("tangram patch: a single tap"), "single tap");
+        let solid = source.find("tangram patch: plain shapes").expect("solid path");
+        let manual = source.find(MANUAL_FILTER).expect("manual filtering");
+        assert!(solid < manual, "solid path before any texture access");
+        validate(&source);
+    }
+
+    #[test]
+    fn only_the_font_texture_skips_its_white_texel() {
+        for flags in 0..NUM_TEXTURE_FLAGS {
+            assert_eq!(white_texel_flags(flags, false), flags);
+            assert_eq!(white_texel_flags(flags, true), flags + NUM_TEXTURE_FLAGS);
+        }
+        // The white texel egui's plain shapes point at.
+        assert_eq!(epaint::WHITE_UV, epaint::pos2(0.0, 0.0));
+    }
+}
+
 // Compile-time check that `Renderer` is `Send + Sync`.
 // Deliberately not a `#[test]`: tests never run on wasm, but `cargo check` does.
 // On wasm this only holds with `fragile-send-sync-non-atomic-wasm` and without threads;
diff --git a/vendor/egui-wgpu/src/tangram_skip.rs b/vendor/egui-wgpu/src/tangram_skip.rs
new file mode 100644
--- /dev/null
+++ b/vendor/egui-wgpu/src/tangram_skip.rs
@@ -0,0 +1,396 @@
+//! tangram patch (see TANGRAM-PATCH.md): do not draw a frame again that the window
+//! already shows.
+//!
+//! egui paints a whole frame after every input event, even pure mouse movement, because only
+//! the UI code knows whether a hover effect changes. With a GPU such a frame costs about a
+//! millisecond; on a software adapter (`wgpu::DeviceType::Cpu`, e.g. WARP in a remote desktop
+//! session without a GPU) rasterizing and presenting it costs real CPU time on all cores. Over
+//! a terminal or any area without a hover effect the output is usually identical to the
+//! previous frame. On software adapters [`crate::winit::Painter`] therefore compares a key of
+//! each viewport's output with the last frame it presented there and skips rasterizing and
+//! presenting when they match: the window keeps showing that frame.
+
+use std::hash::{Hash as _, Hasher as _};
+use std::time::Duration;
+
+use web_time::Instant;
+
+use epaint::{ClippedPrimitive, Primitive};
+
+/// A key of everything that decides the pixels of a frame: surface size, `pixels_per_point`,
+/// clear color and all primitives (clip rectangles, texture ids, vertices, indices).
+///
+/// `None` if the frame contains a paint callback without a key of its own
+/// ([`crate::CallbackTrait::tangram_frame_key`]): what such a callback draws is not
+/// visible here, so the frame is always drawn.
+pub(crate) fn frame_key(
+    size_in_pixels: [u32; 2],
+    pixels_per_point: f32,
+    clear_color: [f32; 4],
+    clipped_primitives: &[ClippedPrimitive],
+) -> Option<u64> {
+    let mut hasher = ahash::AHasher::default();
+    size_in_pixels.hash(&mut hasher);
+    pixels_per_point.to_bits().hash(&mut hasher);
+    clear_color.map(f32::to_bits).hash(&mut hasher);
+    hash_primitives(&mut hasher, clipped_primitives)?;
+    Some(hasher.finish())
+}
+
+/// tangram patch: a key of primitives the application draws itself (e.g. in a paint
+/// callback), computed like [`frame_key`]; `None` if they contain a paint callback without a
+/// key. Two calls give the same key for the same primitives within one run.
+pub fn primitives_key(clipped_primitives: &[ClippedPrimitive]) -> Option<u64> {
+    let mut hasher = ahash::AHasher::default();
+    hash_primitives(&mut hasher, clipped_primitives)?;
+    Some(hasher.finish())
+}
+
+fn hash_primitives(
+    hasher: &mut ahash::AHasher,
+    clipped_primitives: &[ClippedPrimitive],
+) -> Option<()> {
+    clipped_primitives.len().hash(hasher);
+    for clipped in clipped_primitives {
+        let r = clipped.clip_rect;
+        [r.min.x, r.min.y, r.max.x, r.max.y]
+            .map(f32::to_bits)
+            .hash(hasher);
+        match &clipped.primitive {
+            Primitive::Mesh(mesh) => {
+                0u8.hash(hasher);
+                mesh.texture_id.hash(hasher);
+                // The lengths keep the byte streams of consecutive meshes apart.
+                mesh.indices.len().hash(hasher);
+                hasher.write(bytemuck::cast_slice(&mesh.indices));
+                mesh.vertices.len().hash(hasher);
+                hasher.write(bytemuck::cast_slice(&mesh.vertices));
+            }
+            Primitive::Callback(cb) => {
+                // Only an egui-wgpu callback that gives a key of what it draws.
+                let key = cb
+                    .callback
+                    .downcast_ref::<crate::Callback>()
+                    .and_then(crate::Callback::tangram_frame_key)?;
+                1u8.hash(hasher);
+                let r = cb.rect;
+                [r.min.x, r.min.y, r.max.x, r.max.y]
+                    .map(f32::to_bits)
+                    .hash(hasher);
+                key.hash(hasher);
+            }
+            Primitive::Clear(rect) => {
+                // Clears its rectangle (within the clip rectangle) to transparent black.
+                2u8.hash(hasher);
+                [rect.min.x, rect.min.y, rect.max.x, rect.max.y]
+                    .map(f32::to_bits)
+                    .hash(hasher);
+            }
+        }
+    }
+    Some(())
+}
+
+/// Can drawing this frame be skipped?
+///
+/// - `presented`: the key of the frame last presented on this surface (`None` after a resize,
+///   a reconfiguration, a frame that was not presented, or a new surface);
+/// - `key`: this frame's [`frame_key`];
+/// - `must_draw`: the frame has to be drawn anyway (texture updates or frees, a screenshot,
+///   a surface that needs reconfiguring).
+pub(crate) fn unchanged(presented: Option<u64>, key: Option<u64>, must_draw: bool) -> bool {
+    !must_draw && key.is_some() && key == presented
+}
+
+/// Shortest time between the starts of two paint calls of one surface when the second one is
+/// skipped: one refresh at 60 Hz, the pace vsync gives presented frames.
+pub(crate) const MIN_SKIP_INTERVAL: Duration = Duration::from_micros(16_667);
+
+/// How long a skipped frame starting at `now` waits, the previous paint call of the same
+/// surface having started at `prev`.
+///
+/// A presented frame waits for vsync. A skipped one would not, and a repaint request that
+/// changes nothing visible (a widget asking for a repaint every frame, a timer) would then
+/// run the UI loop as fast as the CPU allows.
+pub(crate) fn pace(prev: Option<Instant>, now: Instant) -> Option<Duration> {
+    let since = now.saturating_duration_since(prev?);
+    (since < MIN_SKIP_INTERVAL).then(|| MIN_SKIP_INTERVAL - since)
+}
+
+/// How the UI thread waits for [`pace`], if the application set it ([`set_pace_wait`]).
+static PACE_WAIT: std::sync::OnceLock<fn(Duration)> = std::sync::OnceLock::new();
+
+/// tangram patch: lets the application wait for [`pace`] in its own way, typically a
+/// wait that ends early when the user types or clicks or new output arrives: a plain sleep
+/// holds up whatever comes meanwhile (the wait only keeps a pace, nothing depends on it lasting).
+/// Only the first call counts; returns whether it was taken.
+pub fn set_pace_wait(wait: fn(Duration)) -> bool {
+    PACE_WAIT.set(wait).is_ok()
+}
+
+/// Waits `d` for [`pace`]: the application's wait ([`set_pace_wait`]), else a sleep.
+pub(crate) fn pace_wait(d: Duration) {
+    match PACE_WAIT.get() {
+        Some(wait) => wait(d),
+        None => std::thread::sleep(d),
+    }
+}
+
+static ROOT_UNSHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
+
+/// tangram patch: the root viewport is never presented (`true`), so its window never gets
+/// content. On Wayland a toplevel without a buffer is not mapped: the root window, which the
+/// application only uses to draw its other viewports from, shows up nowhere (Wayland cannot hide
+/// a window otherwise). Texture updates that come with a root frame are still applied.
+pub fn set_root_unshown(unshown: bool) {
+    ROOT_UNSHOWN.store(unshown, std::sync::atomic::Ordering::Relaxed);
+}
+
+/// Whether a frame of `viewport` is to be left unpresented ([`set_root_unshown`]).
+pub(crate) fn unshown(viewport: egui::ViewportId) -> bool {
+    viewport == egui::ViewportId::ROOT && ROOT_UNSHOWN.load(std::sync::atomic::Ordering::Relaxed)
+}
+
+#[cfg(test)]
+mod tangram_patch_tests {
+    use super::{Duration, Instant, MIN_SKIP_INTERVAL, frame_key, pace, unchanged};
+    use epaint::{
+        ClippedPrimitive, Color32, Mesh, PaintCallback, Pos2, Primitive, Rect, TextureId, pos2,
+    };
+    use std::sync::Arc;
+
+    fn mesh(texture_id: TextureId, color: Color32, x: f32) -> Mesh {
+        let mut mesh = Mesh::with_texture(texture_id);
+        mesh.add_rect_with_uv(
+            Rect::from_min_max(pos2(x, 0.0), pos2(x + 10.0, 10.0)),
+            Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
+            color,
+        );
+        mesh
+    }
+
+    fn prim(clip: Rect, mesh: Mesh) -> ClippedPrimitive {
+        ClippedPrimitive {
+            clip_rect: clip,
+            primitive: Primitive::Mesh(mesh),
+        }
+    }
+
+    fn frame() -> Vec<ClippedPrimitive> {
+        let clip = Rect::from_min_max(Pos2::ZERO, pos2(100.0, 100.0));
+        vec![
+            prim(clip, mesh(TextureId::default(), Color32::RED, 0.0)),
+            prim(clip, mesh(TextureId::User(1), Color32::WHITE, 20.0)),
+        ]
+    }
+
+    fn key(prims: &[ClippedPrimitive]) -> Option<u64> {
+        frame_key([1200, 800], 1.5, [0.1, 0.1, 0.1, 1.0], prims)
+    }
+
+    #[test]
+    fn same_output_same_key() {
+        assert!(key(&frame()).is_some());
+        assert_eq!(key(&frame()), key(&frame()));
+        assert_eq!(key(&[]), key(&[]));
+    }
+
+    #[test]
+    fn any_difference_changes_the_key() {
+        let base = key(&frame());
+        let prims = frame();
+        assert_ne!(frame_key([1201, 800], 1.5, [0.1, 0.1, 0.1, 1.0], &prims), base);
+        assert_ne!(frame_key([1200, 801], 1.5, [0.1, 0.1, 0.1, 1.0], &prims), base);
+        assert_ne!(frame_key([1200, 800], 1.25, [0.1, 0.1, 0.1, 1.0], &prims), base);
+        assert_ne!(frame_key([1200, 800], 1.5, [0.1, 0.1, 0.1, 0.9], &prims), base);
+
+        let mut clip = frame();
+        clip[1].clip_rect.max.y = 50.0;
+        assert_ne!(key(&clip), base, "clip rectangle");
+
+        let mut texture = frame();
+        if let Primitive::Mesh(m) = &mut texture[1].primitive {
+            m.texture_id = TextureId::User(2);
+        }
+        assert_ne!(key(&texture), base, "texture id");
+
+        let mut color = frame();
+        if let Primitive::Mesh(m) = &mut color[0].primitive {
+            m.vertices[3].color = Color32::GREEN;
+        }
+        assert_ne!(key(&color), base, "vertex color");
+
+        let mut moved = frame();
+        if let Primitive::Mesh(m) = &mut moved[0].primitive {
+            m.vertices[0].pos.x += 0.001;
+        }
+        assert_ne!(key(&moved), base, "vertex position");
+
+        let mut uv = frame();
+        if let Primitive::Mesh(m) = &mut uv[0].primitive {
+            m.vertices[2].uv.y = 0.5;
+        }
+        assert_ne!(key(&uv), base, "texture coordinate");
+
+        let mut indices = frame();
+        if let Primitive::Mesh(m) = &mut indices[0].primitive {
+            m.indices.swap(0, 1);
+        }
+        assert_ne!(key(&indices), base, "index order");
+
+        let mut order = frame();
+        order.swap(0, 1);
+        assert_ne!(key(&order), base, "primitive order");
+
+        let mut fewer = frame();
+        fewer.pop();
+        assert_ne!(key(&fewer), base, "primitive count");
+
+        // The same vertices split differently between two meshes.
+        let clip = Rect::from_min_max(Pos2::ZERO, pos2(100.0, 100.0));
+        let mut both = mesh(TextureId::default(), Color32::RED, 0.0);
+        both.append(mesh(TextureId::default(), Color32::RED, 20.0));
+        let split = vec![
+            prim(clip, mesh(TextureId::default(), Color32::RED, 0.0)),
+            prim(clip, mesh(TextureId::default(), Color32::RED, 20.0)),
+        ];
+        assert_ne!(key(&[prim(clip, both)]), key(&split), "mesh boundaries");
+    }
+
+    #[test]
+    fn a_clear_primitive_changes_the_key() {
+        let base = key(&frame());
+        let clear = |r: Rect| ClippedPrimitive {
+            clip_rect: Rect::from_min_max(Pos2::ZERO, pos2(100.0, 100.0)),
+            primitive: Primitive::Clear(r),
+        };
+        let a = Rect::from_min_max(pos2(10.0, 10.0), pos2(50.0, 50.0));
+        let mut with_clear = frame();
+        with_clear.push(clear(a));
+        assert!(key(&with_clear).is_some());
+        assert_ne!(key(&with_clear), base, "added clear");
+        assert_eq!(key(&with_clear), key(&with_clear), "same clear");
+        let mut moved = frame();
+        moved.push(clear(a.translate(epaint::vec2(0.5, 0.0))));
+        assert_ne!(key(&moved), key(&with_clear), "clear rectangle");
+    }
+
+    #[test]
+    fn a_paint_callback_has_no_key() {
+        let mut prims = frame();
+        prims.push(ClippedPrimitive {
+            clip_rect: Rect::EVERYTHING,
+            primitive: Primitive::Callback(PaintCallback {
+                rect: Rect::EVERYTHING,
+                callback: Arc::new(()),
+            }),
+        });
+        assert_eq!(key(&prims), None);
+    }
+
+    /// A paint callback that says what it draws.
+    struct Keyed(Option<u64>);
+
+    impl crate::CallbackTrait for Keyed {
+        fn paint(
+            &self,
+            _info: epaint::PaintCallbackInfo,
+            _render_pass: &mut wgpu::RenderPass<'static>,
+            _resources: &crate::CallbackResources,
+        ) {
+        }
+
+        fn tangram_frame_key(&self) -> Option<u64> {
+            self.0
+        }
+    }
+
+    fn with_callback(key: Option<u64>, rect: Rect) -> Vec<ClippedPrimitive> {
+        let mut prims = frame();
+        prims.insert(
+            0,
+            ClippedPrimitive {
+                clip_rect: rect,
+                primitive: Primitive::Callback(crate::Callback::new_paint_callback(
+                    rect,
+                    Keyed(key),
+                )),
+            },
+        );
+        prims
+    }
+
+    #[test]
+    fn a_paint_callback_with_a_key_of_its_own_has_a_frame_key() {
+        let r = Rect::from_min_max(Pos2::ZERO, pos2(100.0, 100.0));
+        assert_eq!(key(&with_callback(None, r)), None, "callback without a key");
+        let k = key(&with_callback(Some(5), r));
+        assert!(k.is_some());
+        assert_eq!(k, key(&with_callback(Some(5), r)), "same callback key, same frame key");
+        assert_ne!(k, key(&with_callback(Some(6), r)), "callback key");
+        let r2 = Rect::from_min_max(Pos2::ZERO, pos2(100.0, 99.0));
+        assert_ne!(k, key(&with_callback(Some(5), r2)), "callback rectangle");
+        assert_ne!(k, key(&frame()), "callback left out");
+    }
+
+    #[test]
+    fn primitives_key_follows_the_primitives() {
+        let r = Rect::from_min_max(Pos2::ZERO, pos2(100.0, 100.0));
+        assert_eq!(super::primitives_key(&frame()), super::primitives_key(&frame()));
+        let mut moved = frame();
+        if let Primitive::Mesh(m) = &mut moved[0].primitive {
+            m.vertices[0].pos.x += 0.5;
+        }
+        assert_ne!(super::primitives_key(&moved), super::primitives_key(&frame()));
+        assert_eq!(super::primitives_key(&with_callback(None, r)), None);
+    }
+
+    #[test]
+    fn skips_only_an_unchanged_frame_that_need_not_be_drawn() {
+        let k = Some(7);
+        assert!(unchanged(Some(7), k, false), "same as presented");
+        assert!(!unchanged(Some(8), k, false), "different output");
+        assert!(!unchanged(None, k, false), "nothing presented (first frame, resize)");
+        assert!(!unchanged(Some(7), k, true), "must draw (textures, screenshot, reconfigure)");
+        assert!(!unchanged(None, None, false), "paint callback");
+        assert!(!unchanged(Some(7), None, false), "paint callback");
+    }
+
+    #[test]
+    fn skipped_frames_keep_the_refresh_pace() {
+        let t0 = Instant::now();
+        let ms = Duration::from_millis;
+        assert_eq!(pace(None, t0), None, "first paint call");
+        assert_eq!(pace(Some(t0), t0 + ms(4)), Some(MIN_SKIP_INTERVAL - ms(4)));
+        assert_eq!(pace(Some(t0), t0 + MIN_SKIP_INTERVAL), None);
+        assert_eq!(pace(Some(t0), t0 + ms(40)), None, "a slow frame waits no more");
+        assert_eq!(pace(Some(t0 + ms(5)), t0), Some(MIN_SKIP_INTERVAL), "clock order");
+    }
+
+    #[test]
+    fn the_application_decides_how_to_wait() {
+        use std::sync::atomic::{AtomicU64, Ordering};
+        static WAITED_US: AtomicU64 = AtomicU64::new(0);
+        fn wait(d: Duration) {
+            WAITED_US.fetch_add(u64::try_from(d.as_micros()).unwrap_or(u64::MAX), Ordering::Relaxed);
+        }
+        assert!(super::set_pace_wait(wait));
+        assert!(!super::set_pace_wait(wait), "only once");
+        let t0 = Instant::now();
+        super::pace_wait(Duration::from_secs(5));
+        assert!(t0.elapsed() < Duration::from_secs(1), "no sleep");
+        assert_eq!(WAITED_US.load(Ordering::Relaxed), 5_000_000);
+    }
+
+    #[test]
+    fn only_the_root_is_left_unshown_and_only_on_request() {
+        use egui::ViewportId;
+        let other = ViewportId::from_hash_of("window");
+        assert!(!super::unshown(ViewportId::ROOT));
+        super::set_root_unshown(true);
+        assert!(super::unshown(ViewportId::ROOT));
+        assert!(!super::unshown(other));
+        super::set_root_unshown(false);
+        assert!(!super::unshown(ViewportId::ROOT));
+    }
+}
diff --git a/vendor/egui-wgpu/src/winit.rs b/vendor/egui-wgpu/src/winit.rs
--- a/vendor/egui-wgpu/src/winit.rs
+++ b/vendor/egui-wgpu/src/winit.rs
@@ -22,6 +22,11 @@ struct SurfaceState {
 
     needs_reconfigure: bool,
     needs_recreate: bool,
+    /// tangram patch: the key of the frame last presented on this surface, if it
+    /// is still what the window shows (`crate::tangram_skip`).
+    presented: Option<u64>,
+    /// tangram patch: when the last paint call for this surface started.
+    last_call: Option<web_time::Instant>,
 }
 
 impl SurfaceState {
@@ -73,6 +78,10 @@ pub struct Painter {
     depth_texture_view: ViewportIdMap<wgpu::TextureView>,
     msaa_texture_view: ViewportIdMap<wgpu::TextureView>,
     surfaces: ViewportIdMap<SurfaceState>,
+
+    /// tangram patch: skip frames identical to the one a window shows (software
+    /// adapters only, `crate::tangram_skip`).
+    skip_unchanged: bool,
 }
 
 impl Painter {
@@ -109,6 +118,8 @@ impl Painter {
             depth_texture_view: Default::default(),
             surfaces: Default::default(),
             msaa_texture_view: Default::default(),
+
+            skip_unchanged: false,
         }
     }
 
@@ -390,6 +401,9 @@ impl Painter {
             let render_state =
                 RenderState::create(&self.config, &self.instance, Some(&surface), self.options)
                     .await?;
+            // tangram patch: only where a frame costs real CPU time.
+            self.skip_unchanged =
+                render_state.adapter.get_info().device_type == wgpu::DeviceType::Cpu;
             self.render_state = Some(render_state);
         }
         let transparent = self.support_transparent_backbuffer;
@@ -437,6 +451,8 @@ impl Painter {
                 present_with_transaction: false,
                 needs_reconfigure: false,
                 needs_recreate: false,
+                presented: None,
+                last_call: None,
             },
         );
         let Some(width) = NonZeroU32::new(width) else {
@@ -477,6 +493,7 @@ impl Painter {
 
         surface_state.width = width;
         surface_state.height = height;
+        surface_state.presented = None;
 
         Self::configure_surface(surface_state, render_state, &self.config.surface);
 
@@ -652,10 +669,77 @@ impl Painter {
             commands_submitted: false,
         };
 
+        // tangram patch: textures are shared by all windows, but their updates come
+        // with the frame of one window only; another window may show the old content under
+        // an unchanged key, so it is drawn again next time.
+        if self.skip_unchanged && !textures_delta.set.is_empty() {
+            #[expect(clippy::iter_over_hash_type)] // Order doesn't matter here
+            for surface in self.surfaces.values_mut() {
+                surface.presented = None;
+            }
+        }
+
+        // tangram patch (see TANGRAM-PATCH.md): a viewport that is never shown is not drawn
+        // or presented. Its texture updates are applied all the same (they belong to all
+        // windows): uploads, a submit, then the frees.
+        if crate::tangram_skip::unshown(viewport_id) {
+            let mut renderer = render_state.renderer.write();
+            #[expect(clippy::iter_over_hash_type)] // Order doesn't matter here
+            for (id, image_deltas) in textures_delta.set.drain() {
+                for image_delta in image_deltas {
+                    renderer.update_texture(
+                        &render_state.device,
+                        &render_state.queue,
+                        id,
+                        &image_delta,
+                    );
+                }
+            }
+            render_state.queue.submit([]);
+            render_queue_guard.commands_submitted = true;
+            #[expect(clippy::iter_over_hash_type)] // Order doesn't matter here
+            for id in textures_delta.free.drain() {
+                renderer.free_texture(&id);
+            }
+            return vsync_sec;
+        }
+
         let Some(surface_state) = self.surfaces.get_mut(&viewport_id) else {
             return vsync_sec;
         };
 
+        // tangram patch (see TANGRAM-PATCH.md): on a software adapter, skip a frame the
+        // window already shows – before any buffer is written; the queue guard still submits.
+        let frame_key = if self.skip_unchanged {
+            let key = crate::tangram_skip::frame_key(
+                [surface_state.width, surface_state.height],
+                pixels_per_point,
+                clear_color,
+                clipped_primitives,
+            );
+            let must_draw = capture || !textures_delta.is_empty() || surface_state.needs_reconfigure;
+            let now = web_time::Instant::now();
+            if crate::tangram_skip::unchanged(surface_state.presented, key, must_draw) {
+                // Without presenting there is no wait for vsync: keep the pace a presented
+                // frame would have, so that repaint requests without visible change do not
+                // spin (e.g. a widget asking for a repaint every frame).
+                if let Some(wait) = crate::tangram_skip::pace(surface_state.last_call, now) {
+                    // May end early on user input (see `tangram_skip::set_pace_wait`).
+                    crate::tangram_skip::pace_wait(wait);
+                }
+                let end = web_time::Instant::now();
+                vsync_sec += end.saturating_duration_since(now).as_secs_f32();
+                surface_state.last_call = Some(end);
+                return vsync_sec;
+            }
+            surface_state.last_call = Some(now);
+            key
+        } else {
+            None
+        };
+        // Set again only once this frame is presented.
+        surface_state.presented = None;
+
         let mut encoder =
             render_state
                 .device
@@ -897,6 +981,12 @@ impl Painter {
             let start = web_time::Instant::now();
             render_state.queue.present(output_frame);
             vsync_sec += start.elapsed().as_secs_f32();
+
+            // tangram patch: the window shows this frame now (a capture is drawn
+            // into its own texture first: not taken as a reference, to be safe).
+            if !capture {
+                surface_state.presented = frame_key;
+            }
         }
 
         vsync_sec
```
