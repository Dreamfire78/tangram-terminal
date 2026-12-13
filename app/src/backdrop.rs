//! The blurred, darkened background behind a magnified block.
//!
//! The other blocks of the tab are drawn as usual, but their shapes are taken out of the
//! frame and tessellated separately. A paint callback then renders them on the GPU:
//!
//! 1. `prepare`: a second egui renderer draws them into an offscreen texture of the window
//!    size; two passes of a separable Gaussian blur (at half or quarter resolution) follow.
//! 2. `paint`: one triangle draws the blurred image, darkened, into egui's render pass over
//!    the block area. The magnified block is drawn on top, sharp, by egui as usual.
//!
//! With a translucent window background (glass.rs) the image gets the background
//! opacity; under the magnified block it is thinned so that block and image together have
//! exactly that opacity ([`Glass`]) instead of adding up.
//!
//! The work is only done in frames that are drawn anyway while a block is magnified, so an
//! idle window stays idle. All GPU resources are released when no block is magnified any
//! more ([`Backdrop::release`]).
//!
//! Caching: on a software adapter (WARP) one blurred image costs seconds of CPU
//! time. The composed image (blurred, darkened, with its opacity) is therefore kept in the
//! window-size offscreen texture and `paint` only copies it texel by texel. It is computed
//! again only when its [`ImageKeys`] change: the other blocks' shapes, the blur, the font
//! texture, `pixels_per_point` or the window size (blur and composition), or brightness and
//! opacity (composition only). Output in the magnified block alone recomputes nothing. The
//! callback also gives the frame a key ([`CallbackTrait::tangram_frame_key`]), so that the
//! patched egui-wgpu can skip unchanged frames on a software adapter while a block is
//! magnified, as it does otherwise.

use std::collections::HashMap;
use std::hash::{Hash as _, Hasher as _};
use std::sync::{Arc, Mutex, MutexGuard};

use eframe::egui::{self, ClippedPrimitive, Rect, TextureId, epaint::Primitive};
use eframe::egui_wgpu::{
    self, CallbackResources, CallbackTrait, RenderState, Renderer, RendererOptions,
    ScreenDescriptor, wgpu,
};

/// Colour the offscreen image is cleared with (the gap colour between blocks).
const CLEAR: wgpu::Color = wgpu::Color {
    r: 0x20 as f64 / 255.0,
    g: 0x20 as f64 / 255.0,
    b: 0x20 as f64 / 255.0,
    a: 1.0,
};
/// Most taps per side of one blur pass.
const MAX_TAPS: f32 = 64.0;
/// The id our own renderer gives the first texture registered with it: egui's font texture.
const FONT_ID: TextureId = TextureId::User(0);

/// Blur parameters derived from the setting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BlurPlan {
    /// The blurred image is this many times smaller than the window (1, 2 or 4).
    pub scale: u32,
    /// Standard deviation in pixels of the smaller image.
    pub sigma: f32,
    /// Taps per side.
    pub taps: f32,
}

/// Plans the blur for a radius in points. The radius is taken as two standard deviations
/// (CSS `blur()` uses one, which makes dark terminal content vanish into an even grey).
pub(crate) fn plan(radius_points: f32, ppp: f32) -> BlurPlan {
    let sigma_px = (radius_points * ppp / 2.0).max(0.0);
    let scale = if sigma_px < 1.0 {
        1
    } else if sigma_px <= 24.0 {
        2
    } else {
        4
    };
    let sigma = sigma_px / scale as f32;
    let taps = (sigma * 3.0).ceil().clamp(0.0, MAX_TAPS);
    BlurPlan { scale, sigma, taps }
}

/// Opacity of the presented image: `opacity` outside the magnified block, `body`
/// under its body and `header` under its header (window pixels; the block has rounded corners
/// of `radius`). All 1.0 for an opaque window: the image is drawn as before.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Glass {
    pub opacity: f32,
    pub block: [f32; 4],
    pub header_bottom: f32,
    pub radius: f32,
    pub body: f32,
    pub header: f32,
}

impl Glass {
    /// Opaque: the image as it is.
    pub(crate) const OPAQUE: Self = Self {
        opacity: 1.0,
        block: [0.0; 4],
        header_bottom: 0.0,
        radius: 0.0,
        body: 1.0,
        header: 1.0,
    };

    /// For background opacity `a` and a magnified block whose terminal background has the
    /// opacity `m` (`window.magnified_block_opacity`) on top of it; `block`, `header_bottom`
    /// and `radius` in window pixels. Over the image the block paints `m*a` (body) or `a`
    /// (header); with the image at `k` below, `x + k*(1 - x)` is `a` for
    /// `k = a*(1 - m) / (1 - a*m)` (body) and `k = 0` (header).
    pub(crate) fn new(a: f32, m: f32, block: Rect, header_bottom: f32, radius: f32) -> Self {
        let a = a.clamp(0.0, 1.0);
        let m = m.clamp(0.0, 1.0);
        if a >= 1.0 {
            return Self::OPAQUE;
        }
        let body = a * (1.0 - m) / (1.0 - a * m);
        Self {
            opacity: a,
            block: [block.min.x, block.min.y, block.max.x, block.max.y],
            header_bottom,
            radius,
            body,
            header: 0.0,
        }
    }
}

/// What the images of one window were computed from. `None` parts are never equal:
/// the image is computed in every frame then.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct ImageKeys {
    /// Of the blurred image: the other blocks, the blur, the font texture, `pixels_per_point`.
    pub blurred: Option<u64>,
    /// Of the composed image: the blurred one plus brightness and opacity.
    pub composed: Option<u64>,
}

/// What `prepare` has to do for a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Work {
    /// Draw the other blocks, blur them, compose.
    Blur,
    /// Only compose the blurred image again (brightness or opacity changed).
    Compose,
    /// The window's composed image is up to date.
    Nothing,
}

/// What has to be done to get images for `wanted` when the window holds images for `held`.
pub(crate) fn work(held: ImageKeys, wanted: ImageKeys) -> Work {
    let same = |a: Option<u64>, b: Option<u64>| a.is_some() && a == b;
    if !same(held.blurred, wanted.blurred) {
        Work::Blur
    } else if !same(held.composed, wanted.composed) {
        Work::Compose
    } else {
        Work::Nothing
    }
}

/// What the images of one window hold. Work recorded in `prepare` only runs if the frame is
/// submitted, which egui-wgpu does not do when the window gives it no surface texture after
/// `prepare` (minimized, lost surface): the recorded keys only count once `paint` has run for
/// the frame ([`ImageState::painted`]), else the next frame records the work again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct ImageState {
    held: ImageKeys,
    pending: Option<ImageKeys>,
}

impl ImageState {
    /// What to record for images for `wanted` (the work is then pending).
    pub(crate) fn prepare(&mut self, wanted: ImageKeys) -> Work {
        let w = work(self.held, wanted);
        self.pending = (w != Work::Nothing).then_some(wanted);
        w
    }

    /// The frame with the recorded work is being painted (and then submitted).
    pub(crate) fn painted(&mut self) {
        if let Some(p) = self.pending.take() {
            self.held = p;
        }
    }
}

/// What decides the pixels of the images, apart from the window size: the other blocks'
/// primitives (`prims`, [`egui_wgpu::primitives_key`]), the blur, the generation of egui's font
/// texture, `pixels_per_point` (`ppp`, `None` for the frame key, which has it already),
/// brightness and opacity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ImageInputs {
    pub prims: Option<u64>,
    pub blur: BlurPlan,
    pub font_generation: u64,
    pub brightness: f32,
    pub glass: Glass,
}

impl ImageInputs {
    /// The keys of the images for `pixels_per_point`.
    pub(crate) fn keys(&self, ppp: Option<f32>) -> ImageKeys {
        let Some(prims) = self.prims else {
            return ImageKeys::default();
        };
        let mut h = std::collections::hash_map::DefaultHasher::new();
        prims.hash(&mut h);
        let b = self.blur;
        (b.scale, b.sigma.to_bits(), b.taps.to_bits()).hash(&mut h);
        self.font_generation.hash(&mut h);
        ppp.map(f32::to_bits).hash(&mut h);
        let blurred = h.finish();
        let g = self.glass;
        let [x0, y0, x1, y1] = g.block;
        for f in [
            self.brightness,
            g.opacity,
            x0,
            y0,
            x1,
            y1,
            g.header_bottom,
            g.radius,
            g.body,
            g.header,
        ] {
            f.to_bits().hash(&mut h);
        }
        ImageKeys {
            blurred: Some(blurred),
            composed: Some(h.finish()),
        }
    }
}

/// The GPU side, shared by the windows (one device, one egui renderer).
#[derive(Clone)]
pub(crate) struct Backdrop {
    render_state: Option<RenderState>,
    gpu: Arc<Mutex<Option<Gpu>>>,
    /// egui's font texture as last seen and its generation (counted up when it is replaced).
    font: Arc<Mutex<(Option<wgpu::Texture>, u64)>>,
}

fn lock(m: &Mutex<Option<Gpu>>) -> MutexGuard<'_, Option<Gpu>> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Backdrop {
    pub(crate) fn new(render_state: Option<RenderState>) -> Self {
        Self {
            render_state,
            gpu: Arc::new(Mutex::new(None)),
            font: Arc::new(Mutex::new((None, 0))),
        }
    }

    /// The generation of egui's font texture `font`: the same as long as it is the same
    /// texture (the atlas only grows into unused space then; a new atlas is a new texture).
    fn font_generation(&self, font: &wgpu::Texture) -> u64 {
        let mut seen = self.font.lock().unwrap_or_else(|e| e.into_inner());
        if seen.0.as_ref() != Some(font) {
            seen.0 = Some(font.clone());
            seen.1 = seen.1.wrapping_add(1);
        }
        seen.1
    }

    /// The paint callback for one window (`key`): `shapes_px` are the tessellated other
    /// blocks, `area` the block area; `brightness` darkens the result (1.0 = unchanged),
    /// `glass` sets its opacity.
    /// `None` if there is no wgpu renderer or egui's font texture is not there (yet).
    pub(crate) fn callback(
        &self,
        key: u64,
        area: Rect,
        mut prims: Vec<ClippedPrimitive>,
        blur: BlurPlan,
        brightness: f32,
        glass: Glass,
    ) -> Option<egui::PaintCallback> {
        let rs = self.render_state.as_ref()?;
        let font = rs
            .renderer
            .read()
            .texture(&TextureId::default())?
            .texture
            .clone()?;
        // Text uses egui's font texture; our renderer knows it under its own id. Meshes with
        // other textures (none today) and clears are left out rather than drawn wrong.
        prims.retain_mut(|p| match &mut p.primitive {
            Primitive::Mesh(m) if m.texture_id == TextureId::default() => {
                m.texture_id = FONT_ID;
                true
            }
            Primitive::Mesh(_) | Primitive::Callback(_) | Primitive::Clear(_) => false,
        });
        let inputs = ImageInputs {
            prims: egui_wgpu::primitives_key(&prims),
            blur,
            font_generation: self.font_generation(&font),
            brightness,
            glass,
        };
        Some(egui_wgpu::Callback::new_paint_callback(
            area,
            BackdropCallback {
                gpu: Arc::clone(&self.gpu),
                target_format: rs.target_format,
                key,
                prims,
                font,
                inputs,
            },
        ))
    }

    /// Size `[w, h]` of egui's font texture as the renderer has it (to notice that the font
    /// atlas grew this frame: the image then shows up one frame later).
    pub(crate) fn font_texture_size(&self) -> Option<[usize; 2]> {
        let rs = self.render_state.as_ref()?;
        let r = rs.renderer.read();
        let t = r.texture(&TextureId::default())?.texture.as_ref()?;
        Some([t.width() as usize, t.height() as usize])
    }

    /// Whether the blur can be drawn at all (wgpu renderer present).
    #[cfg(test)]
    pub(crate) fn available(&self) -> bool {
        self.render_state.is_some()
    }

    /// Drops the offscreen images of one window.
    pub(crate) fn release_window(&self, key: u64) {
        if let Some(g) = lock(&self.gpu).as_mut() {
            g.targets.remove(&key);
        }
    }

    /// Drops all GPU resources (nothing is magnified any more).
    pub(crate) fn release(&self) {
        lock(&self.gpu).take();
    }

    /// Whether GPU resources are held (tests, diagnostics).
    #[cfg(test)]
    pub(crate) fn is_allocated(&self) -> bool {
        lock(&self.gpu).is_some()
    }
}

/// Pipelines, our own egui renderer and the offscreen images per window.
struct Gpu {
    renderer: Renderer,
    /// egui's font texture as registered with `renderer` (re-registered when it changes).
    font: Option<wgpu::Texture>,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    blur: wgpu::RenderPipeline,
    present: wgpu::RenderPipeline,
    /// Copies the composed image into egui's render pass.
    show: wgpu::RenderPipeline,
    targets: HashMap<u64, Targets>,
}

/// Offscreen images of one window.
struct Targets {
    size: [u32; 2],
    scale: u32,
    /// Window size: the other blocks, after blurring the composed image.
    scene: wgpu::TextureView,
    /// Bind groups and parameter buffers: horizontal pass (scene → a), vertical pass
    /// (a → b), compose (b → scene), show (scene).
    a: wgpu::TextureView,
    b: wgpu::TextureView,
    pass_h: (wgpu::BindGroup, wgpu::Buffer),
    pass_v: (wgpu::BindGroup, wgpu::Buffer),
    present: (wgpu::BindGroup, wgpu::Buffer),
    show: (wgpu::BindGroup, wgpu::Buffer),
    /// What `b` and the composed image in `scene` were computed from.
    images: ImageState,
}

/// Size of the parameter block (two `vec4<f32>`).
const PARAMS_SIZE: u64 = 64;

fn params_bytes(v: [f32; 16]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

impl Gpu {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let renderer = Renderer::new(
            device,
            format,
            RendererOptions {
                msaa_samples: 1,
                depth_stencil_format: None,
                dithering: true,
                predictable_texture_filtering: false,
            },
        );
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("tangram backdrop"),
            source: wgpu::ShaderSource::Wgsl(include_str!("backdrop.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tangram backdrop"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(PARAMS_SIZE),
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tangram backdrop"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("tangram backdrop"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let blur = pipeline("fs_blur");
        let present = pipeline("fs_present");
        let show = pipeline("fs_show");
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("tangram backdrop"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            renderer,
            font: None,
            layout,
            sampler,
            blur,
            present,
            show,
            targets: HashMap::new(),
        }
    }

    fn bind(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
    ) -> (wgpu::BindGroup, wgpu::Buffer) {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("tangram backdrop params"),
            size: PARAMS_SIZE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("tangram backdrop"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: buffer.as_entire_binding(),
                },
            ],
        });
        (group, buffer)
    }

    fn targets(
        &self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        size: [u32; 2],
        scale: u32,
    ) -> Targets {
        let texture = |w: u32, h: u32| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("tangram backdrop"),
                    size: wgpu::Extent3d {
                        width: w.max(1),
                        height: h.max(1),
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let small = small_size(size, scale);
        let scene = texture(size[0], size[1]);
        let a = texture(small[0], small[1]);
        let b = texture(small[0], small[1]);
        let pass_h = self.bind(device, &scene);
        let pass_v = self.bind(device, &a);
        let present = self.bind(device, &b);
        let show = self.bind(device, &scene);
        Targets {
            size,
            scale,
            scene,
            a,
            b,
            pass_h,
            pass_v,
            present,
            show,
            images: ImageState::default(),
        }
    }
}

/// Size of the blurred image.
fn small_size(size: [u32; 2], scale: u32) -> [u32; 2] {
    let s = scale.max(1);
    [size[0].div_ceil(s).max(1), size[1].div_ceil(s).max(1)]
}

/// One frame of the backdrop of one window.
struct BackdropCallback {
    gpu: Arc<Mutex<Option<Gpu>>>,
    target_format: wgpu::TextureFormat,
    key: u64,
    prims: Vec<ClippedPrimitive>,
    font: wgpu::Texture,
    inputs: ImageInputs,
}

impl BackdropCallback {
    /// One full-target pass: a blur direction or the composition.
    fn blur_pass(
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        group: &wgpu::BindGroup,
        target: &wgpu::TextureView,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("tangram backdrop pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(CLEAR),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
    }
}

impl CallbackTrait for BackdropCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        _resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let mut guard = lock(&self.gpu);
        let gpu = guard.get_or_insert_with(|| Gpu::new(device, self.target_format));

        // egui's font texture (it is replaced when the atlas grows).
        if gpu.font.as_ref() != Some(&self.font) {
            let view = self
                .font
                .create_view(&wgpu::TextureViewDescriptor::default());
            if gpu.font.is_none() {
                let id =
                    gpu.renderer
                        .register_native_texture(device, &view, wgpu::FilterMode::Linear);
                if id != FONT_ID {
                    // Cannot happen with a fresh renderer; draw nothing rather than garbage.
                    return Vec::new();
                }
            } else {
                gpu.renderer.update_egui_texture_from_wgpu_texture(
                    device,
                    &view,
                    wgpu::FilterMode::Linear,
                    FONT_ID,
                );
            }
            gpu.font = Some(self.font.clone());
            // The images were drawn with the old texture.
            #[expect(clippy::iter_over_hash_type)] // order does not matter
            for t in gpu.targets.values_mut() {
                t.images = ImageState::default();
            }
        }

        let size = screen.size_in_pixels;
        let scale = self.inputs.blur.scale;
        let fits = gpu
            .targets
            .get(&self.key)
            .is_some_and(|t| t.size == size && t.scale == scale);
        if !fits {
            let t = gpu.targets(device, self.target_format, size, scale);
            gpu.targets.insert(self.key, t);
        }
        let wanted = self.inputs.keys(Some(screen.pixels_per_point));
        let todo = gpu
            .targets
            .get_mut(&self.key)
            .map_or(Work::Blur, |t| t.images.prepare(wanted));
        if todo == Work::Nothing {
            return Vec::new();
        }

        let mut cmds = Vec::new();
        if todo == Work::Blur {
            // 1. The other blocks into the offscreen image, exactly where egui would draw them.
            let sd = ScreenDescriptor {
                size_in_pixels: size,
                pixels_per_point: screen.pixels_per_point,
            };
            cmds = gpu
                .renderer
                .update_buffers(device, queue, encoder, &self.prims, &sd);
            let Some(t) = gpu.targets.get(&self.key) else {
                return cmds;
            };
            {
                let mut pass = encoder
                    .begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("tangram backdrop scene"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &t.scene,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(CLEAR),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    })
                    .forget_lifetime();
                gpu.renderer.render(&mut pass, &self.prims, &sd);
            }

            // 2. Blur: horizontal (scene → a, also scales down), vertical (a → b).
            let small = small_size(size, scale);
            let inv_small = [1.0 / small[0] as f32, 1.0 / small[1] as f32];
            let step_h = [scale as f32 / size[0].max(1) as f32, 0.0];
            let step_v = [0.0, inv_small[1]];
            let b = self.inputs.blur;
            queue.write_buffer(
                &t.pass_h.1,
                0,
                &params_bytes([
                    step_h[0],
                    step_h[1],
                    b.sigma,
                    b.taps,
                    inv_small[0],
                    inv_small[1],
                    1.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                ]),
            );
            queue.write_buffer(
                &t.pass_v.1,
                0,
                &params_bytes([
                    step_v[0],
                    step_v[1],
                    b.sigma,
                    b.taps,
                    inv_small[0],
                    inv_small[1],
                    1.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                ]),
            );
            Self::blur_pass(encoder, &gpu.blur, &t.pass_h.0, &t.a);
            Self::blur_pass(encoder, &gpu.blur, &t.pass_v.0, &t.b);
        }
        let Some(t) = gpu.targets.get_mut(&self.key) else {
            return cmds;
        };

        // 3. Compose (b → scene): darkened, with its opacity, by window pixel position – what
        // `paint` used to draw into egui's render pass directly; it now copies it.
        let g = self.inputs.glass;
        queue.write_buffer(
            &t.present.1,
            0,
            &params_bytes([
                0.0,
                0.0,
                0.0,
                0.0,
                1.0 / size[0].max(1) as f32,
                1.0 / size[1].max(1) as f32,
                self.inputs.brightness,
                g.opacity,
                g.block[0],
                g.block[1],
                g.block[2],
                g.block[3],
                g.header_bottom,
                g.radius,
                g.body,
                g.header,
            ]),
        );
        Self::blur_pass(encoder, &gpu.present, &t.present.0, &t.scene);
        cmds
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        _resources: &CallbackResources,
    ) {
        let mut guard = lock(&self.gpu);
        let Some(gpu) = guard.as_mut() else {
            return;
        };
        let Some(t) = gpu.targets.get_mut(&self.key) else {
            return;
        };
        t.images.painted();
        render_pass.set_pipeline(&gpu.show);
        render_pass.set_bind_group(0, &t.show.0, &[]);
        render_pass.draw(0..3, 0..1);
    }

    /// The images without `pixels_per_point` and window size, which the frame key has already.
    fn tangram_frame_key(&self) -> Option<u64> {
        self.inputs.keys(None).composed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_plan_scales_down_for_strong_blur() {
        let p = plan(0.0, 1.0);
        assert_eq!((p.scale, p.taps), (1, 0.0));
        let p = plan(20.0, 1.0);
        assert_eq!(p.scale, 2);
        assert!((p.sigma - 5.0).abs() < 1e-6);
        assert_eq!(p.taps, 15.0);
        let p = plan(20.0, 3.0);
        assert_eq!(p.scale, 4);
        assert!(p.taps <= MAX_TAPS);
        // The strongest setting (40 px) at 400 % still fits the tap limit.
        assert!(plan(40.0, 4.0).taps < MAX_TAPS);
        let p = plan(80.0, 4.0);
        assert_eq!(p.taps, MAX_TAPS);
    }

    #[test]
    fn small_size_rounds_up() {
        assert_eq!(small_size([101, 50], 2), [51, 25]);
        assert_eq!(small_size([1, 1], 4), [1, 1]);
        assert_eq!(small_size([0, 0], 1), [1, 1]);
    }

    #[test]
    fn glass_opacity_under_the_magnified_block_adds_up_to_the_setting() {
        let r = Rect::from_min_max(egui::pos2(10.0, 10.0), egui::pos2(90.0, 90.0));
        assert_eq!(Glass::new(1.0, 0.6, r, 20.0, 6.0), Glass::OPAQUE);
        for (a, m) in [(0.4f32, 0.6f32), (0.0, 0.6), (0.9, 0.0), (0.5, 1.0)] {
            let g = Glass::new(a, m, r, 20.0, 6.0);
            assert_eq!(g.opacity, a);
            assert_eq!(g.header, 0.0);
            // Body painted with m*a over the image at `body`: together a.
            let x = m * a;
            assert!((x + g.body * (1.0 - x) - a).abs() < 1e-6, "{a} {m}");
            assert!((0.0..=1.0).contains(&g.body));
        }
    }

    #[test]
    fn params_are_four_vec4() {
        assert_eq!(params_bytes([0.0; 16]).len() as u64, PARAMS_SIZE);
    }

    fn inputs() -> ImageInputs {
        let r = Rect::from_min_max(egui::pos2(10.0, 10.0), egui::pos2(90.0, 90.0));
        ImageInputs {
            prims: Some(1),
            blur: plan(10.0, 1.5),
            font_generation: 1,
            brightness: 0.5,
            glass: Glass::new(0.4, 0.6, r, 20.0, 6.0),
        }
    }

    #[test]
    fn the_images_follow_what_is_behind_but_not_the_magnified_block() {
        let base = inputs();
        let k = base.keys(Some(1.5));
        assert!(k.blurred.is_some() && k.composed.is_some());
        assert_eq!(k, inputs().keys(Some(1.5)), "same inputs, same images");

        // Everything that changes the blurred image changes both keys.
        let blurred_changes = [
            ImageInputs {
                prims: Some(2),
                ..base
            },
            ImageInputs {
                blur: plan(20.0, 1.5),
                ..base
            },
            ImageInputs {
                font_generation: 2,
                ..base
            },
        ];
        for changed in blurred_changes {
            let c = changed.keys(Some(1.5));
            assert_ne!(c.blurred, k.blurred, "{changed:?}");
            assert_ne!(c.composed, k.composed, "{changed:?}");
        }
        let c = base.keys(Some(2.0));
        assert_ne!(c.blurred, k.blurred, "pixels_per_point");

        // Brightness and opacity only change the composed image.
        let r = Rect::from_min_max(egui::pos2(10.0, 10.0), egui::pos2(90.0, 91.0));
        let composed_changes = [
            ImageInputs {
                brightness: 0.6,
                ..base
            },
            ImageInputs {
                glass: Glass::OPAQUE,
                ..base
            },
            ImageInputs {
                glass: Glass::new(0.4, 0.6, r, 20.0, 6.0),
                ..base
            },
            ImageInputs {
                glass: Glass::new(0.5, 0.6, r, 20.0, 6.0),
                ..base
            },
        ];
        for changed in composed_changes {
            let c = changed.keys(Some(1.5));
            assert_eq!(c.blurred, k.blurred, "{changed:?}");
            assert_ne!(c.composed, k.composed, "{changed:?}");
        }

        // Shapes that cannot be keyed: no keys, computed every frame.
        let none = ImageInputs {
            prims: None,
            ..base
        };
        assert_eq!(none.keys(Some(1.5)), ImageKeys::default());
        assert_eq!(none.keys(None).composed, None, "no frame key either");
    }

    #[test]
    fn recomputes_only_what_changed() {
        let k = inputs().keys(Some(1.5));
        assert_eq!(
            work(ImageKeys::default(), k),
            Work::Blur,
            "new or resized images, font texture replaced"
        );
        assert_eq!(work(k, k), Work::Nothing, "unchanged");
        let brighter = ImageInputs {
            brightness: 0.7,
            ..inputs()
        }
        .keys(Some(1.5));
        assert_eq!(work(k, brighter), Work::Compose, "brightness only");
        let other = ImageInputs {
            prims: Some(9),
            ..inputs()
        }
        .keys(Some(1.5));
        assert_eq!(work(k, other), Work::Blur, "other blocks changed");
        let unkeyed = ImageKeys::default();
        assert_eq!(work(unkeyed, unkeyed), Work::Blur, "no keys: always");
    }

    #[test]
    fn work_counts_only_once_its_frame_is_painted() {
        let k = inputs().keys(Some(1.5));
        let mut s = ImageState::default();
        assert_eq!(s.prepare(k), Work::Blur);
        // The frame was not submitted (no surface texture): record it again.
        assert_eq!(s.prepare(k), Work::Blur);
        s.painted();
        assert_eq!(s.prepare(k), Work::Nothing);
        s.painted();
        assert_eq!(
            s.prepare(k),
            Work::Nothing,
            "painting without work changes nothing"
        );

        let brighter = ImageInputs {
            brightness: 0.7,
            ..inputs()
        }
        .keys(Some(1.5));
        assert_eq!(s.prepare(brighter), Work::Compose);
        // Dropped again: the images still hold `k`.
        assert_eq!(s.prepare(k), Work::Nothing);
        s.painted();
        assert_eq!(s.prepare(brighter), Work::Compose);
        s.painted();
        assert_eq!(s.prepare(brighter), Work::Nothing);
    }

    #[test]
    fn the_frame_key_has_no_pixels_per_point_but_everything_else() {
        let base = inputs();
        let f = base.keys(None).composed;
        assert!(f.is_some());
        assert_ne!(f, base.keys(Some(1.5)).composed);
        let brighter = ImageInputs {
            brightness: 0.7,
            ..base
        };
        assert_ne!(f, brighter.keys(None).composed);
        let other = ImageInputs {
            prims: Some(9),
            ..base
        };
        assert_ne!(f, other.keys(None).composed);
    }

    #[test]
    fn without_renderer_there_is_no_callback() {
        let b = Backdrop::new(None);
        assert!(!b.available());
        assert!(
            b.callback(
                1,
                Rect::ZERO,
                Vec::new(),
                plan(10.0, 1.0),
                0.5,
                Glass::OPAQUE
            )
            .is_none()
        );
        b.release();
        assert!(!b.is_allocated());
    }
}
