//! The desktop image towards the app: [`FrameSink`] (called on the session task) and a ready-made
//! implementation [`SharedFrame`] (shared RGBA buffer with merged dirty rectangles, pulled by the UI at its own
//! pace), plus the server's mouse pointer.

use std::sync::{Arc, Mutex, MutexGuard};

use crate::Waker;

/// A rectangle in desktop pixels; `x + width` and `y + height` are exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rect {
    /// Left edge in desktop pixels.
    pub x: u16,
    /// Top edge in desktop pixels.
    pub y: u16,
    /// Width in pixels.
    pub width: u16,
    /// Height in pixels.
    pub height: u16,
}

impl Rect {
    /// A rectangle from its position and size.
    pub const fn new(x: u16, y: u16, width: u16, height: u16) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Exclusive right edge.
    pub fn right(&self) -> u32 {
        u32::from(self.x) + u32::from(self.width)
    }

    /// Exclusive bottom edge.
    pub fn bottom(&self) -> u32 {
        u32::from(self.y) + u32::from(self.height)
    }

    /// Number of pixels.
    pub fn area(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    /// Whether the rectangle covers no pixel.
    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// Smallest rectangle containing both.
    pub fn union(&self, o: &Rect) -> Rect {
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        let r = self.right().max(o.right());
        let b = self.bottom().max(o.bottom());
        Rect::new(x, y, span(x, r), span(y, b))
    }

    /// Overlap, empty if none.
    pub fn intersection(&self, o: &Rect) -> Rect {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        if r <= u32::from(x) || b <= u32::from(y) {
            return Rect::new(x, y, 0, 0);
        }
        Rect::new(x, y, span(x, r), span(y, b))
    }

    /// Cut to a `width` × `height` image.
    pub fn clamp_to(&self, width: u16, height: u16) -> Rect {
        self.intersection(&Rect::new(0, 0, width, height))
    }
}

fn span(start: u16, end: u32) -> u16 {
    u16::try_from(end.saturating_sub(u32::from(start))).unwrap_or(u16::MAX)
}

/// Changed areas of an image, merged so the app uploads few rectangles.
///
/// Rules: rectangles whose union wastes at most 20 % (pixels in the union that neither covers) are merged
/// (overlapping or adjacent tiles become one); at most [`DirtyRegion::MAX_RECTS`] are kept (the pair with the
/// least waste is merged first); once the covered area exceeds half the image, the region is the whole image
/// ([`DirtyRegion::is_full`]): one full upload is cheaper than many partial ones.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DirtyRegion {
    width: u16,
    height: u16,
    rects: Vec<Rect>,
    full: bool,
}

impl DirtyRegion {
    /// Upper bound for separate rectangles.
    pub const MAX_RECTS: usize = 16;

    /// An empty region for a `width` × `height` image.
    pub fn new(width: u16, height: u16) -> Self {
        Self {
            width,
            height,
            rects: Vec::new(),
            full: false,
        }
    }

    /// Marks the whole image.
    pub fn add_full(&mut self) {
        self.rects.clear();
        self.full = true;
    }

    /// Adds a changed rectangle (clipped to the image).
    pub fn add(&mut self, rect: Rect) {
        if self.full {
            return;
        }
        let mut r = rect.clamp_to(self.width, self.height);
        if r.is_empty() {
            return;
        }
        // Merge with every rectangle that wastes little, until nothing merges any more.
        loop {
            let pos = self.rects.iter().position(|o| cheap_merge(&r, o));
            match pos {
                Some(i) => {
                    let o = self.rects.swap_remove(i);
                    r = r.union(&o);
                }
                None => break,
            }
        }
        self.rects.push(r);
        while self.rects.len() > Self::MAX_RECTS {
            self.merge_cheapest_pair();
        }
        let image = u64::from(self.width) * u64::from(self.height);
        let covered: u64 = self.rects.iter().map(Rect::area).sum();
        if image > 0 && covered * 2 > image {
            self.add_full();
        }
    }

    fn merge_cheapest_pair(&mut self) {
        let mut best: Option<(u64, usize, usize)> = None;
        for i in 0..self.rects.len() {
            for j in i + 1..self.rects.len() {
                let w = waste(&self.rects[i], &self.rects[j]);
                if best.is_none_or(|(bw, _, _)| w < bw) {
                    best = Some((w, i, j));
                }
            }
        }
        if let Some((_, i, j)) = best {
            let b = self.rects.swap_remove(j);
            self.rects[i] = self.rects[i].union(&b);
        }
    }

    /// Whether nothing changed.
    pub fn is_empty(&self) -> bool {
        !self.full && self.rects.is_empty()
    }

    /// `true` once the whole image is to be updated.
    pub fn is_full(&self) -> bool {
        self.full
    }

    /// The rectangles to update (the whole image if [`DirtyRegion::is_full`]).
    pub fn rects(&self) -> Vec<Rect> {
        if self.full {
            vec![Rect::new(0, 0, self.width, self.height)]
        } else {
            self.rects.clone()
        }
    }

    /// Returns the rectangles and empties the region.
    pub fn take(&mut self) -> Vec<Rect> {
        let out = self.rects();
        self.rects.clear();
        self.full = false;
        out
    }
}

/// Pixels in the union of `a` and `b` that neither covers.
fn waste(a: &Rect, b: &Rect) -> u64 {
    let covered = a.area() + b.area() - a.intersection(b).area();
    a.union(b).area().saturating_sub(covered)
}

fn cheap_merge(a: &Rect, b: &Rect) -> bool {
    let covered = a.area() + b.area() - a.intersection(b).area();
    a.union(b).area() * 4 <= covered * 5
}

/// The server's mouse pointer shape: RGBA, **not** premultiplied, `width * height * 4` bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointerBitmap {
    /// Width in pixels.
    pub width: u16,
    /// Height in pixels.
    pub height: u16,
    /// Horizontal position of the hotspot (the pixel that points) from the left edge, in pixels.
    pub hotspot_x: u16,
    /// Vertical position of the hotspot from the top edge, in pixels.
    pub hotspot_y: u16,
    /// The pixels, 4 bytes (R, G, B, A) each, row by row.
    pub rgba: Vec<u8>,
}

/// A pointer change sent by the server. The session never paints the pointer into the image; the app draws it
/// (as a small texture over the image or as the system cursor).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PointerUpdate {
    /// The system's default arrow.
    Default,
    /// No pointer.
    Hidden,
    /// A custom shape.
    Bitmap(Arc<PointerBitmap>),
    /// The server moved the pointer (e.g. an application warped it), in desktop pixels.
    Position {
        /// Horizontal position in desktop pixels.
        x: u16,
        /// Vertical position in desktop pixels.
        y: u16,
    },
}

/// A read-only view of the decoded desktop: RGBA, 4 bytes per pixel, rows `stride` bytes apart. The alpha
/// byte is as decoded (0xFF with RemoteFX against xrdp; not guaranteed for every codec – [`SharedFrame`]
/// forces it to 0xFF).
#[derive(Debug, Clone, Copy)]
pub struct FrameView<'a> {
    /// The pixels, RGBA, 4 bytes each.
    pub data: &'a [u8],
    /// Width in pixels.
    pub width: u16,
    /// Height in pixels.
    pub height: u16,
    /// Distance between the starts of two rows, in bytes.
    pub stride: usize,
}

/// [`FrameSink::resize`] could not allocate the picture; the session ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameAllocError;

/// Receives the desktop image. Called on the session's runtime thread: implementations must return quickly
/// (copy and wake the UI, never wait for it).
pub trait FrameSink: Send + Sync + 'static {
    /// The desktop has (now) this size; the next [`FrameSink::update`] covers the whole image. Called once
    /// after connecting and after every server-side size change (Display Control resize, reactivation); the size
    /// is within [`crate::MAX_DESKTOP_SIDE`]. Allocate fallibly: an error ends only this session.
    fn resize(&self, width: u16, height: u16) -> Result<(), FrameAllocError>;

    /// `rects` of `frame` changed (as decoded from one server PDU, not merged).
    fn update(&self, frame: FrameView<'_>, rects: &[Rect]);

    /// The server changed the pointer.
    fn pointer(&self, update: PointerUpdate);
}

/// Current pointer, as kept by [`SharedFrame`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PointerShape {
    /// The system's default arrow.
    #[default]
    Default,
    /// No pointer.
    Hidden,
    /// A custom shape.
    Bitmap(Arc<PointerBitmap>),
}

/// The state behind [`SharedFrame`], read by the UI under the lock.
#[derive(Debug, Default)]
pub struct FrameState {
    width: u16,
    height: u16,
    pixels: Vec<u8>,
    dirty: DirtyRegion,
    /// Bumped on every size change (the UI recreates its texture).
    size_generation: u64,
    pointer: PointerShape,
    /// Bumped whenever [`FrameState::pointer`] changes.
    pointer_generation: u64,
    pointer_position: Option<(u16, u16)>,
}

impl FrameState {
    /// Image size in pixels (0×0 before the first frame).
    pub fn size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    /// Counts size changes; compare with the value the texture was created for.
    pub fn size_generation(&self) -> u64 {
        self.size_generation
    }

    /// The whole image, RGBA, rows `width * 4` bytes, alpha 0xFF.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// `true` if something changed since the last [`FrameState::take_dirty`].
    pub fn has_dirty(&self) -> bool {
        !self.dirty.is_empty()
    }

    /// Takes the merged changed rectangles (see [`DirtyRegion`]); empty if nothing changed.
    pub fn take_dirty(&mut self) -> Vec<Rect> {
        self.dirty.take()
    }

    /// Copies the pixels of `rect` into a tightly packed RGBA buffer (for a partial texture upload).
    pub fn copy_rect(&self, rect: Rect) -> Vec<u8> {
        let r = rect.clamp_to(self.width, self.height);
        let stride = usize::from(self.width) * 4;
        let row_len = usize::from(r.width) * 4;
        let mut out = Vec::with_capacity(row_len * usize::from(r.height));
        for y in usize::from(r.y)..usize::from(r.y) + usize::from(r.height) {
            let start = y * stride + usize::from(r.x) * 4;
            if let Some(row) = self.pixels.get(start..start + row_len) {
                out.extend_from_slice(row);
            }
        }
        out
    }

    /// Current pointer shape.
    pub fn pointer(&self) -> &PointerShape {
        &self.pointer
    }

    /// Counts pointer shape changes.
    pub fn pointer_generation(&self) -> u64 {
        self.pointer_generation
    }

    /// Last position the server set for the pointer, if any (the app normally draws the pointer at the
    /// local mouse position).
    pub fn pointer_position(&self) -> Option<(u16, u16)> {
        self.pointer_position
    }
}

/// [`FrameSink`] that keeps a copy of the desktop and the merged dirty rectangles for the UI; wakes the UI
/// when something changes after it last took the changes. The UI decides how often it uploads (e.g. at most
/// 10× per second on a software adapter).
pub struct SharedFrame {
    state: Mutex<FrameState>,
    waker: Waker,
}

impl std::fmt::Debug for SharedFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedFrame").finish_non_exhaustive()
    }
}

impl SharedFrame {
    /// `waker` is called (on the session thread) when there is something new to draw.
    pub fn new(waker: Waker) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(FrameState::default()),
            waker,
        })
    }

    /// Locks the state (keep the lock short: the session thread waits for it while copying).
    pub fn lock(&self) -> MutexGuard<'_, FrameState> {
        tangram_base::lock(&self.state)
    }
}

impl FrameSink for SharedFrame {
    fn resize(&self, width: u16, height: u16) -> Result<(), FrameAllocError> {
        {
            let mut s = self.lock();
            // Keep the old picture (top left) until the first bitmaps of the new size arrive, so a resize does
            // not flash black; the rest is opaque black. Allocated fallibly (`vec!` would abort the program).
            let len = usize::from(width) * usize::from(height) * 4;
            let mut pixels: Vec<u8> = Vec::new();
            pixels.try_reserve_exact(len).map_err(|_| FrameAllocError)?;
            pixels.resize(len, 0);
            for px in pixels.as_chunks_mut::<4>().0 {
                px[3] = 0xFF;
            }
            let (old_w, old_h) = (usize::from(s.width), usize::from(s.height));
            let copy_w = old_w.min(usize::from(width)) * 4;
            for y in 0..old_h.min(usize::from(height)) {
                let src = y * old_w * 4;
                let dst = y * usize::from(width) * 4;
                if let (Some(from), Some(to)) = (
                    s.pixels.get(src..src + copy_w),
                    pixels.get_mut(dst..dst + copy_w),
                ) {
                    to.copy_from_slice(from);
                }
            }
            s.pixels = pixels;
            s.width = width;
            s.height = height;
            s.dirty = DirtyRegion::new(width, height);
            s.dirty.add_full();
            s.size_generation += 1;
        }
        (self.waker)();
        Ok(())
    }

    fn update(&self, frame: FrameView<'_>, rects: &[Rect]) {
        let wake = {
            let mut s = self.lock();
            if (s.width, s.height) != (frame.width, frame.height) {
                return;
            }
            let was_clean = s.dirty.is_empty();
            let stride = usize::from(s.width) * 4;
            for r in rects {
                let r = r.clamp_to(s.width, s.height);
                let len = usize::from(r.width) * 4;
                for y in usize::from(r.y)..usize::from(r.y) + usize::from(r.height) {
                    let src = y * frame.stride + usize::from(r.x) * 4;
                    let dst = y * stride + usize::from(r.x) * 4;
                    if let (Some(from), Some(to)) = (
                        frame.data.get(src..src + len),
                        s.pixels.get_mut(dst..dst + len),
                    ) {
                        to.copy_from_slice(from);
                        // The desktop is opaque; not every codec path is known to write alpha.
                        for px in to.as_chunks_mut::<4>().0 {
                            px[3] = 0xFF;
                        }
                    }
                }
                s.dirty.add(r);
            }
            was_clean && !s.dirty.is_empty()
        };
        if wake {
            (self.waker)();
        }
    }

    fn pointer(&self, update: PointerUpdate) {
        {
            let mut s = self.lock();
            let shape = match update {
                PointerUpdate::Position { x, y } => {
                    s.pointer_position = Some((x, y));
                    None
                }
                PointerUpdate::Default => Some(PointerShape::Default),
                PointerUpdate::Hidden => Some(PointerShape::Hidden),
                PointerUpdate::Bitmap(b) => Some(PointerShape::Bitmap(b)),
            };
            if let Some(shape) = shape {
                s.pointer = shape;
                s.pointer_generation += 1;
            }
        }
        (self.waker)();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn covers(region: &[Rect], r: &Rect) -> bool {
        // Every pixel of r is inside some rectangle of the region (checked on a coarse grid of corners+centre).
        let pts = [
            (u32::from(r.x), u32::from(r.y)),
            (r.right() - 1, r.bottom() - 1),
            (u32::from(r.x), r.bottom() - 1),
            (r.right() - 1, u32::from(r.y)),
            (
                (u32::from(r.x) + r.right()) / 2,
                (u32::from(r.y) + r.bottom()) / 2,
            ),
        ];
        pts.iter().all(|&(px, py)| {
            region.iter().any(|q| {
                px >= u32::from(q.x) && px < q.right() && py >= u32::from(q.y) && py < q.bottom()
            })
        })
    }

    #[test]
    fn rect_math() {
        let a = Rect::new(0, 0, 10, 10);
        let b = Rect::new(5, 5, 10, 10);
        assert_eq!(a.union(&b), Rect::new(0, 0, 15, 15));
        assert_eq!(a.intersection(&b), Rect::new(5, 5, 5, 5));
        assert!(a.intersection(&Rect::new(10, 0, 5, 5)).is_empty());
        assert_eq!(
            Rect::new(90, 90, 20, 20).clamp_to(100, 100),
            Rect::new(90, 90, 10, 10)
        );
        assert!(Rect::new(200, 0, 5, 5).clamp_to(100, 100).is_empty());
    }

    #[test]
    fn identical_and_adjacent_tiles_merge() {
        let mut d = DirtyRegion::new(1024, 768);
        d.add(Rect::new(0, 0, 64, 64));
        d.add(Rect::new(0, 0, 64, 64));
        assert_eq!(d.rects(), vec![Rect::new(0, 0, 64, 64)]);
        // A row of RemoteFX tiles becomes one rectangle.
        for i in 1..8 {
            d.add(Rect::new(i * 64, 0, 64, 64));
        }
        assert_eq!(d.rects(), vec![Rect::new(0, 0, 512, 64)]);
    }

    #[test]
    fn distant_rects_stay_apart() {
        let mut d = DirtyRegion::new(1024, 768);
        d.add(Rect::new(0, 0, 10, 10));
        d.add(Rect::new(500, 500, 10, 10));
        assert_eq!(d.rects().len(), 2);
        assert!(!d.is_full());
    }

    #[test]
    fn bounded_count_keeps_coverage() {
        let mut d = DirtyRegion::new(4000, 4000);
        let mut added = Vec::new();
        for i in 0..100u16 {
            let r = Rect::new((i * 37) % 3900, (i * 91) % 3900, 8, 8);
            added.push(r);
            d.add(r);
        }
        let rects = d.rects();
        assert!(rects.len() <= DirtyRegion::MAX_RECTS);
        for r in &added {
            assert!(covers(&rects, r), "{r:?} lost");
        }
        assert_eq!(d.take().len(), rects.len());
        assert!(d.is_empty());
    }

    #[test]
    fn big_area_becomes_full() {
        let mut d = DirtyRegion::new(100, 100);
        d.add(Rect::new(0, 0, 100, 40));
        assert!(!d.is_full());
        d.add(Rect::new(0, 60, 100, 40));
        assert!(d.is_full());
        assert_eq!(d.rects(), vec![Rect::new(0, 0, 100, 100)]);
        d.add(Rect::new(1, 1, 1, 1));
        assert_eq!(d.take(), vec![Rect::new(0, 0, 100, 100)]);
        assert!(d.is_empty());
    }

    #[test]
    fn offscreen_rect_is_ignored() {
        let mut d = DirtyRegion::new(100, 100);
        d.add(Rect::new(150, 150, 10, 10));
        d.add(Rect::new(0, 0, 0, 10));
        assert!(d.is_empty());
    }

    #[test]
    fn resize_keeps_the_old_picture_top_left() {
        let frame = SharedFrame::new(Arc::new(|| {}));
        frame.resize(4, 2).expect("small");
        let src = [9u8, 8, 7, 255].repeat(8);
        frame.update(
            FrameView {
                data: &src,
                width: 4,
                height: 2,
                stride: 16,
            },
            &[Rect::new(0, 0, 4, 2)],
        );
        // Larger: old content top left, the rest opaque black.
        frame.resize(6, 3).expect("small");
        let mut s = frame.lock();
        assert_eq!(s.copy_rect(Rect::new(3, 1, 1, 1)), vec![9, 8, 7, 255]);
        assert_eq!(s.copy_rect(Rect::new(4, 0, 1, 1)), vec![0, 0, 0, 255]);
        assert_eq!(s.copy_rect(Rect::new(0, 2, 1, 1)), vec![0, 0, 0, 255]);
        assert_eq!(s.take_dirty(), vec![Rect::new(0, 0, 6, 3)]);
        drop(s);
        // Smaller: cropped.
        frame.resize(2, 1).expect("small");
        let s = frame.lock();
        assert_eq!(s.pixels().len(), 8);
        assert_eq!(s.copy_rect(Rect::new(1, 0, 1, 1)), vec![9, 8, 7, 255]);
    }

    #[test]
    fn shared_frame_copies_and_wakes_once_until_taken() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let frame = SharedFrame::new(Arc::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        }));
        frame.resize(4, 2).expect("small");
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        assert_eq!(frame.lock().take_dirty(), vec![Rect::new(0, 0, 4, 2)]);
        // Source image with stride 20 (padding), pixel (1,1) = 1,2,3,255.
        let mut src = vec![0u8; 20 * 2];
        src[20 + 4..20 + 8].copy_from_slice(&[1, 2, 3, 255]);
        let view = FrameView {
            data: &src,
            width: 4,
            height: 2,
            stride: 20,
        };
        frame.update(view, &[Rect::new(1, 1, 1, 1)]);
        frame.update(view, &[Rect::new(1, 1, 1, 1)]);
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            2,
            "second update while dirty: no wake"
        );
        let mut s = frame.lock();
        assert_eq!(s.copy_rect(Rect::new(1, 1, 1, 1)), vec![1, 2, 3, 255]);
        assert_eq!(s.take_dirty(), vec![Rect::new(1, 1, 1, 1)]);
        assert_eq!(s.size_generation(), 1);
        drop(s);
        frame.pointer(PointerUpdate::Hidden);
        assert_eq!(*frame.lock().pointer(), PointerShape::Hidden);
        assert_eq!(frame.lock().pointer_generation(), 1);
    }
}
