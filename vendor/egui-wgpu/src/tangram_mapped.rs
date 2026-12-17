//! tangram patch (see TANGRAM-PATCH.md, point 8): vertex and index data in CPU-visible memory.
//!
//! On WARP (the DX12 software adapter) the copy that `Queue::write_buffer` records, from the
//! staging buffer (CPU-visible, write-combined) to the vertex/index buffer, costs about 0.1 ms
//! per KB (208 KB ≈ 21 ms per frame, measured at 1700×950), while drawing straight from
//! CPU-visible memory costs a fraction of that. With
//! [`wgpu::Features::MAPPABLE_PRIMARY_BUFFERS`] (requested only for such adapters, see `lib.rs`)
//! the renderer writes each frame's indices and vertices into a mapped buffer and draws from it.
//!
//! A buffer is in use until the frame that drew from it has finished, so there is a small
//! ring of them: after a frame is submitted its buffer is mapped again (`map_async`, done once
//! the frame is finished); the next frame takes a buffer that is mapped already. A new buffer
//! is made when none is (up to [`MAX_SLOTS`]); only then a frame waits.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

/// Unmapped, no map requested (e.g. written, but the frame was never submitted).
const IDLE: u8 = 0;
/// `map_async` requested, not done yet.
const PENDING: u8 = 1;
/// Mapped: may be written.
const MAPPED: u8 = 2;

/// More buffers than frames in flight (one per window drawn in a row, plus one).
pub(crate) const MAX_SLOTS: usize = 6;

/// Offsets need 4 bytes (index/vertex buffer offsets, `COPY_BUFFER_ALIGNMENT`), map ranges 8;
/// 256 keeps the vertices on their own cache lines.
const ALIGN: u64 = 256;

fn align_up(v: u64) -> u64 {
    v.div_ceil(ALIGN) * ALIGN
}

/// Byte layout of one frame in a slot: indices at 0, vertices at the returned base; total size.
pub(crate) fn layout(index_bytes: u64, vertex_bytes: u64) -> (u64, u64) {
    let base = align_up(index_bytes);
    (base, align_up(base + vertex_bytes))
}

/// Size of a new buffer for `need` bytes: room to grow, like egui's own buffers.
fn new_size(need: u64, largest: u64) -> u64 {
    align_up(need.saturating_mul(2).max(largest).max(64 * 1024))
}

/// What to do for a frame that needs `need` bytes, given the slots' (state, size).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Pick {
    /// Write into this mapped slot.
    Use(usize),
    /// This mapped slot is too small: replace it by a larger one.
    Replace(usize),
    /// Add a new slot.
    Add,
    /// All slots are busy: wait for this one (the oldest submission).
    Wait(usize),
}

pub(crate) fn pick(slots: &[(u8, u64, u64)], need: u64) -> Pick {
    // (state, size, submission sequence)
    if let Some(i) = slots
        .iter()
        .position(|&(s, size, _)| s == MAPPED && size >= need)
    {
        return Pick::Use(i);
    }
    if let Some(i) = slots.iter().position(|&(s, _, _)| s == MAPPED) {
        return Pick::Replace(i);
    }
    if slots.len() < MAX_SLOTS {
        return Pick::Add;
    }
    let oldest = slots
        .iter()
        .enumerate()
        .min_by_key(|(_, (_, _, seq))| *seq)
        .map_or(0, |(i, _)| i);
    Pick::Wait(oldest)
}

struct Slot {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    /// The last submission that drew from this buffer, and its sequence number.
    submission: Option<wgpu::SubmissionIndex>,
    seq: u64,
}

/// The ring of mapped vertex/index buffers of one [`crate::Renderer`].
pub(crate) struct MappedBuffers {
    slots: Vec<Slot>,
    /// The slot written for the frame being recorded.
    current: Option<usize>,
    seq: u64,
}

/// Where the frame's indices and vertices are.
pub(crate) struct Written {
    pub buffer: wgpu::Buffer,
    pub capacity: u64,
}

impl MappedBuffers {
    pub(crate) fn new() -> Self {
        Self {
            slots: Vec::new(),
            current: None,
            seq: 0,
        }
    }

    fn create(device: &wgpu::Device, size: u64) -> Slot {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("egui_mapped_index_vertex_buffer"),
            size,
            usage: wgpu::BufferUsages::INDEX
                | wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::MAP_WRITE,
            mapped_at_creation: true,
        });
        Slot {
            buffer,
            state: Arc::new(AtomicU8::new(MAPPED)),
            submission: None,
            seq: 0,
        }
    }

    fn request_map(slot: &Slot) {
        slot.state.store(PENDING, Ordering::Release);
        let state = Arc::clone(&slot.state);
        slot.buffer
            .slice(..)
            .map_async(wgpu::MapMode::Write, move |result| {
                state.store(
                    if result.is_ok() { MAPPED } else { IDLE },
                    Ordering::Release,
                );
            });
    }

    /// Lets `fill` write a frame (indices at 0, vertices at the given base) into a mapped
    /// buffer and unmaps it, ready to be drawn from in the frame being recorded.
    pub(crate) fn write(
        &mut self,
        device: &wgpu::Device,
        index_bytes: u64,
        vertex_bytes: u64,
        fill: impl FnOnce(&mut wgpu::BufferViewMut, usize),
    ) -> Written {
        let (base, need) = layout(index_bytes, vertex_bytes);
        // Run the callbacks of maps that are done.
        let _ = device.poll(wgpu::PollType::Poll);
        let mut waits = 0;
        let i = loop {
            // Ask again for buffers left unmapped (frame not submitted, or a failed map).
            for slot in &self.slots {
                if slot.state.load(Ordering::Acquire) == IDLE {
                    Self::request_map(slot);
                }
            }
            let states: Vec<(u8, u64, u64)> = self
                .slots
                .iter()
                .map(|s| (s.state.load(Ordering::Acquire), s.buffer.size(), s.seq))
                .collect();
            match pick(&states, need) {
                Pick::Use(i) => break i,
                Pick::Replace(i) => {
                    let largest = states.iter().map(|s| s.1).max().unwrap_or(0);
                    let old = core::mem::replace(
                        &mut self.slots[i],
                        Self::create(device, new_size(need, largest)),
                    );
                    old.buffer.destroy();
                    break i;
                }
                Pick::Add => {
                    let largest = states.iter().map(|s| s.1).max().unwrap_or(0);
                    self.slots
                        .push(Self::create(device, new_size(need, largest)));
                    break self.slots.len() - 1;
                }
                Pick::Wait(i) => {
                    let poll = match self.slots[i].submission.clone() {
                        Some(index) => wgpu::PollType::Wait {
                            submission_index: Some(index),
                            timeout: None,
                        },
                        None => wgpu::PollType::wait_indefinitely(),
                    };
                    waits += 1;
                    if device.poll(poll).is_err() || waits > MAX_SLOTS {
                        // Device lost or maps that keep failing: draw from a fresh buffer
                        // rather than hang.
                        let largest = states.iter().map(|s| s.1).max().unwrap_or(0);
                        self.slots[i] = Self::create(device, new_size(need, largest));
                        break i;
                    }
                }
            }
        };
        let slot = &mut self.slots[i];
        if let Ok(mut view) = slot.buffer.slice(..need).get_mapped_range_mut() {
            fill(&mut view, base as usize);
        }
        slot.buffer.unmap();
        slot.state.store(IDLE, Ordering::Release);
        slot.submission = None;
        self.current = Some(i);
        Written {
            buffer: slot.buffer.clone(),
            capacity: slot.buffer.size(),
        }
    }

    /// The frame that drew from the current buffer was submitted: map that buffer again (done
    /// once the frame is finished).
    pub(crate) fn submitted(&mut self, index: &wgpu::SubmissionIndex) {
        let Some(i) = self.current.take() else {
            return;
        };
        let Some(slot) = self.slots.get_mut(i) else {
            return;
        };
        self.seq += 1;
        slot.seq = self.seq;
        slot.submission = Some(index.clone());
        if slot.state.load(Ordering::Acquire) == IDLE {
            Self::request_map(slot);
        }
    }
}

#[cfg(test)]
mod tangram_patch_mapped_tests {
    use super::*;

    #[test]
    fn layout_keeps_offsets_aligned() {
        assert_eq!(layout(0, 20), (0, 256));
        assert_eq!(layout(12, 40), (256, 512));
        assert_eq!(layout(256, 256), (256, 512));
        let (base, total) = layout(4 * 6001, 20 * 4001);
        assert_eq!(base % 256, 0);
        assert!(base >= 4 * 6001);
        assert!(total >= base + 20 * 4001);
        assert_eq!(total % 256, 0);
    }

    #[test]
    fn new_buffers_have_room_to_grow() {
        assert_eq!(new_size(1000, 0), 64 * 1024);
        assert_eq!(new_size(100_000, 0), align_up(200_000));
        assert_eq!(new_size(1000, 300_000), align_up(300_000));
    }

    #[test]
    fn pick_prefers_a_mapped_buffer_that_fits() {
        assert_eq!(pick(&[], 100), Pick::Add);
        assert_eq!(
            pick(&[(PENDING, 1000, 1), (MAPPED, 1000, 0)], 100),
            Pick::Use(1)
        );
        assert_eq!(
            pick(&[(MAPPED, 50, 0), (MAPPED, 1000, 1)], 100),
            Pick::Use(1)
        );
        assert_eq!(
            pick(&[(MAPPED, 50, 0), (PENDING, 1000, 1)], 100),
            Pick::Replace(0)
        );
        assert_eq!(pick(&[(PENDING, 1000, 1), (IDLE, 1000, 2)], 100), Pick::Add);
    }

    #[test]
    fn pick_waits_for_the_oldest_when_all_are_busy() {
        let busy: Vec<(u8, u64, u64)> = (0..MAX_SLOTS as u64)
            .map(|i| (PENDING, 1000, 10 - i))
            .collect();
        assert_eq!(pick(&busy, 100), Pick::Wait(MAX_SLOTS - 1));
    }
}

/// Draws the same frames with and without mapped buffers on WARP and compares the pixels.
#[cfg(all(test, windows))]
mod tangram_patch_mapped_warp_tests {
    use crate::{Renderer, RendererOptions, ScreenDescriptor};
    use epaint::{ClippedPrimitive, Color32, Mesh, Pos2, Rect, TextureId};

    const SIZE: u32 = 128;

    fn block_on<F: core::future::Future>(f: F) -> F::Output {
        let mut f = core::pin::pin!(f);
        let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
        loop {
            if let core::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
            std::thread::yield_now();
        }
    }

    struct Gpu {
        device: wgpu::Device,
        queue: wgpu::Queue,
        renderer: Renderer,
        target: wgpu::Texture,
        readback: wgpu::Buffer,
    }

    fn gpu(mapped: bool) -> Option<Gpu> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            force_fallback_adapter: true,
            ..Default::default()
        }))
        .ok()?;
        if adapter.get_info().device_type != wgpu::DeviceType::Cpu {
            return None;
        }
        let features = if mapped {
            wgpu::Features::MAPPABLE_PRIMARY_BUFFERS
        } else {
            wgpu::Features::empty()
        };
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: features,
            ..Default::default()
        }))
        .ok()?;
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut renderer = Renderer::new(&device, format, RendererOptions::PREDICTABLE);
        assert_eq!(renderer.tangram_mapped.is_some(), mapped);
        let image = epaint::ColorImage::new([2, 2], vec![Color32::WHITE; 4]);
        renderer.update_texture(
            &device,
            &queue,
            TextureId::Managed(0),
            &epaint::ImageDelta::full(image, epaint::textures::TextureOptions::NEAREST),
        );
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(SIZE * SIZE * 4),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Some(Gpu {
            device,
            queue,
            renderer,
            target,
            readback,
        })
    }

    /// Frame `k`: a different number of quads (some frames grow far beyond the last), colours
    /// and positions depending on `k`, in two or three meshes.
    fn frame(k: u32) -> Vec<ClippedPrimitive> {
        let quads = [3, 40, 7, 900, 2, 2500, 60, 1, 1800, 5][(k % 10) as usize];
        let mut out = Vec::new();
        for part in 0..(2 + k % 2) {
            let mut mesh = Mesh::with_texture(TextureId::Managed(0));
            for q in 0..quads {
                let x = ((q * 7 + k * 3 + part * 11) % SIZE) as f32;
                let y = ((q * 5 + k * 13 + part * 17) % SIZE) as f32;
                let color = Color32::from_rgba_premultiplied(
                    (q * 37 + k * 50) as u8,
                    (part * 90 + k * 20) as u8,
                    (q * 11) as u8,
                    255,
                );
                mesh.add_colored_rect(
                    Rect::from_min_max(Pos2::new(x, y), Pos2::new(x + 3.0, y + 2.0)),
                    color,
                );
            }
            out.push(ClippedPrimitive {
                clip_rect: Rect::from_min_max(Pos2::ZERO, Pos2::new(SIZE as f32, SIZE as f32)),
                primitive: epaint::Primitive::Mesh(mesh),
            });
        }
        out
    }

    /// Draws `jobs`; `submit: false` records the frame and drops it (a frame that is never
    /// submitted, e.g. no surface texture). Returns the pixels when submitted.
    fn draw(g: &mut Gpu, jobs: &[ClippedPrimitive], submit: bool) -> Option<Vec<u8>> {
        let screen = ScreenDescriptor {
            size_in_pixels: [SIZE, SIZE],
            pixels_per_point: 1.0,
        };
        let mut encoder = g.device.create_command_encoder(&Default::default());
        let user = g
            .renderer
            .update_buffers(&g.device, &g.queue, &mut encoder, jobs, &screen);
        assert!(user.is_empty());
        let view = g.target.create_view(&Default::default());
        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            g.renderer
                .render(&mut pass.forget_lifetime(), jobs, &screen);
        }
        if !submit {
            drop(encoder);
            g.queue.submit([]);
            return None;
        }
        encoder.copy_texture_to_buffer(
            g.target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &g.readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(SIZE * 4),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
                depth_or_array_layers: 1,
            },
        );
        let index = g.queue.submit([encoder.finish()]);
        g.renderer.tangram_submitted(&index);
        g.readback.slice(..).map_async(wgpu::MapMode::Read, |r| {
            assert!(r.is_ok(), "readback map");
        });
        g.device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        let pixels = g
            .readback
            .slice(..)
            .get_mapped_range()
            .expect("mapped")
            .to_vec();
        g.readback.unmap();
        Some(pixels)
    }

    #[test]
    fn mapped_buffers_draw_the_same_pixels() {
        let (Some(mut plain), Some(mut mapped)) = (gpu(false), gpu(true)) else {
            eprintln!("no WARP adapter: skipped");
            return;
        };
        for k in 0..30 {
            let jobs = frame(k);
            // Every fourth frame is recorded but not submitted first (its buffer stays unmapped).
            if k % 4 == 3 {
                assert!(draw(&mut mapped, &frame(k + 100), false).is_none());
            }
            let a = draw(&mut plain, &jobs, true).expect("pixels");
            let b = draw(&mut mapped, &jobs, true).expect("pixels");
            assert!(
                a.chunks(4).any(|p| p[..3] != [0, 0, 0]),
                "frame {k} drew something"
            );
            let differing = a.iter().zip(&b).filter(|(x, y)| x != y).count();
            assert_eq!(differing, 0, "frame {k}: {differing} bytes differ");
        }
        let slots = mapped
            .renderer
            .tangram_mapped
            .as_ref()
            .map_or(0, |m| m.slots.len());
        assert!((1..=super::MAX_SLOTS).contains(&slots), "{slots} buffers");
    }
}
