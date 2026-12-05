//! The RDP server's pointer as the system's mouse cursor.
//!
//! Drawn into the window as a small texture at the mouse position, the server's pointer changed the frame with
//! every mouse movement: the patched egui-wgpu could never skip a frame, and on the software adapter (WARP)
//! moving the mouse over an RDP image cost ≈ 350 % CPU. As the real system
//! cursor the pointer moves without a new frame; shape, hotspot and transparency stay the server's.
//!
//! # How
//!
//! Every UI pass, the view of the RDP block under the mouse [`claim`]s the cursor with the server's pointer shape;
//! after all windows ran their pass, [`end_pass`] applies the claim or – nobody claimed (mouse left the image, a
//! dialog lies over it, the block or session is gone) – gives the cursor back to the window. So the cursor never
//! outlives the view that wanted it.
//!
//! On Windows the shape becomes an `HCURSOR` (`CreateIconIndirect`, 32-bit colour with alpha), kept in a small
//! cache by content: servers send the same few shapes again and again. The window procedure (`winguard.rs`)
//! answers `WM_SETCURSOR` in the client area with it; winit's own cursor (egui's cursor icon) applies everywhere
//! else, e.g. on the resize edges. A change is applied with a posted message: egui-winit sets its cursor after the
//! pass, so a direct `SetCursor` could be overwritten until the next mouse movement.
//!
//! winit's `CustomCursor` would do the same on every system, but it can only be made with the running event loop,
//! which eframe 0.37 does not hand out (nor the winit windows of immediate viewports). Elsewhere [`claim`] returns
//! `false` and the view draws the shape itself as before (texture at the mouse position).
//!
//! # Scale
//!
//! The image is normally drawn 1:1 to physical pixels: the server's pointer (in desktop pixels, already sized for
//! the scale factor the block sent) is used as it is. A scaled image (no Display Control, or while a resize is
//! under way) scales the pointer with it (nearest pixel), at most [`MAX_SIDE`] pixels a side.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use tangram_rdp::{PointerBitmap, PointerShape};

/// Largest side of a cursor in pixels (RDP's large pointers are at most 384×384).
const MAX_SIDE: u32 = 384;
/// Cursors kept for shapes seen before.
const CACHE: usize = 16;

/// A pointer image ready for the system: RGBA, not premultiplied.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Image {
    width: u32,
    height: u32,
    hotspot_x: u32,
    hotspot_y: u32,
    rgba: Vec<u8>,
}

impl Image {
    /// Content key for the cache.
    fn key(&self) -> u64 {
        let mut h = std::hash::DefaultHasher::new();
        self.hash(&mut h);
        h.finish()
    }
}

impl Hash for Image {
    fn hash<H: Hasher>(&self, h: &mut H) {
        (self.width, self.height, self.hotspot_x, self.hotspot_y).hash(h);
        self.rgba.hash(h);
    }
}

/// `k` close enough to 1 to use the pointer as it is (the 1:1 image).
fn is_one(k: f32) -> bool {
    (k - 1.0).abs() < 0.01
}

/// The pointer scaled by `k` (physical pixels per desktop pixel), nearest pixel; `None` for an empty or
/// malformed bitmap.
fn scaled(bmp: &PointerBitmap, k: f32) -> Option<Image> {
    let (w, h) = (u32::from(bmp.width), u32::from(bmp.height));
    if w == 0 || h == 0 || bmp.rgba.len() != (w as usize) * (h as usize) * 4 {
        return None;
    }
    let k = if k.is_finite() && k > 0.0 { k } else { 1.0 };
    if is_one(k) && w <= MAX_SIDE && h <= MAX_SIDE {
        return Some(Image {
            width: w,
            height: h,
            hotspot_x: u32::from(bmp.hotspot_x).min(w - 1),
            hotspot_y: u32::from(bmp.hotspot_y).min(h - 1),
            rgba: bmp.rgba.clone(),
        });
    }
    // Same factor for both sides, limited so that the longer side fits.
    let k = k.min(MAX_SIDE as f32 / w.max(h) as f32);
    let side = |v: u32| ((v as f32 * k).round() as u32).clamp(1, MAX_SIDE);
    let (nw, nh) = (side(w), side(h));
    let mut rgba = Vec::with_capacity((nw as usize) * (nh as usize) * 4);
    for y in 0..nh {
        // Source pixel under the centre of the target pixel.
        let sy = ((((y as f32 + 0.5) * h as f32) / nh as f32) as u32).min(h - 1);
        for x in 0..nw {
            let sx = ((((x as f32 + 0.5) * w as f32) / nw as f32) as u32).min(w - 1);
            let i = ((sy * w + sx) * 4) as usize;
            rgba.extend_from_slice(&bmp.rgba[i..i + 4]);
        }
    }
    let hot = |v: u16, src: u32, dst: u32| {
        (((f32::from(v) + 0.5) * dst as f32 / src as f32) as u32).min(dst - 1)
    };
    Some(Image {
        width: nw,
        height: nh,
        hotspot_x: hot(bmp.hotspot_x, w, nw),
        hotspot_y: hot(bmp.hotspot_y, h, nh),
        rgba,
    })
}

/// No pixel of the image is visible (a cursor of it is shown as no cursor).
fn invisible(rgba: &[u8]) -> bool {
    rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 0)
}

/// The pixels as BGRA (the order of a 32-bit DIB), alpha kept, not premultiplied.
#[cfg_attr(not(windows), allow(dead_code))]
fn to_bgra(rgba: &[u8]) -> Vec<u8> {
    let mut out = rgba.to_vec();
    for p in out.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    out
}

/// The monochrome AND mask of a cursor (`CreateBitmap`, rows padded to 16 bits, first pixel in the high bit):
/// 1 (screen stays) where the pixel is fully transparent. Windows draws 32-bit cursors with their alpha; the mask
/// counts only where alpha is not used.
#[cfg_attr(not(windows), allow(dead_code))]
fn and_mask(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let stride = width.div_ceil(16) as usize * 2;
    let mut out = vec![0u8; stride * height as usize];
    for y in 0..height as usize {
        for x in 0..width as usize {
            if rgba[(y * width as usize + x) * 4 + 3] == 0 {
                out[y * stride + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    out
}

/// Cursors by content key, most recently used first; at most [`CACHE`]. The one dropped is the least recently
/// used, never the one shown (that is always among the most recent two).
struct Cache<H> {
    entries: Vec<(u64, H)>,
}

impl<H: Copy> Cache<H> {
    fn new() -> Self {
        Cache {
            entries: Vec::new(),
        }
    }

    /// The cursor for `key`, made with `make` if new; the evicted cursor goes to `drop`.
    fn get(
        &mut self,
        key: u64,
        make: impl FnOnce() -> Option<H>,
        drop: impl FnOnce(H),
    ) -> Option<H> {
        if let Some(i) = self.entries.iter().position(|(k, _)| *k == key) {
            let e = self.entries.remove(i);
            self.entries.insert(0, e);
            return Some(e.1);
        }
        let h = make()?;
        self.entries.insert(0, (key, h));
        if self.entries.len() > CACHE
            && let Some((_, old)) = self.entries.pop()
        {
            drop(old);
        }
        Some(h)
    }
}

/// What the cursor over the image shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Show<H> {
    /// No cursor (the server hid its pointer).
    Hidden,
    /// The server's shape.
    Cursor(H),
}

/// Per-thread state (the UI thread).
struct State {
    /// This pass's claim.
    claim: Option<Show<imp::Handle>>,
    /// The last bitmap and scale asked for, with the cursor made of it (skips hashing it every frame).
    last: Option<(Arc<PointerBitmap>, f32, Show<imp::Handle>)>,
    cache: Cache<imp::Handle>,
}

thread_local! {
    static STATE: std::cell::RefCell<State> = std::cell::RefCell::new(State {
        claim: None,
        last: None,
        cache: Cache::new(),
    });
}

/// The mouse is over an RDP image this pass and the server's pointer is `shape`; `scale` is physical pixels per
/// desktop pixel of the image. Returns whether the system cursor shows it; if not, the view draws it itself. The
/// view keeps egui's cursor icon at `Default` meanwhile (winit's hidden cursor would hide this one too).
pub(crate) fn claim(shape: &PointerShape, scale: f32) -> bool {
    if !imp::AVAILABLE {
        return false;
    }
    let show = match shape {
        PointerShape::Default => return true,
        PointerShape::Hidden => Some(Show::Hidden),
        PointerShape::Bitmap(bmp) => STATE.with(|s| {
            let mut s = s.borrow_mut();
            if let Some((b, k, show)) = &s.last
                && Arc::ptr_eq(b, bmp)
                && k.to_bits() == scale.to_bits()
            {
                return Some(*show);
            }
            let img = scaled(bmp, scale)?;
            let show = if invisible(&img.rgba) {
                Show::Hidden
            } else {
                Show::Cursor(s.cache.get(img.key(), || imp::create(&img), imp::destroy)?)
            };
            s.last = Some((Arc::clone(bmp), scale, show));
            Some(show)
        }),
    };
    let Some(show) = show else {
        return false;
    };
    STATE.with(|s| s.borrow_mut().claim = Some(show));
    true
}

/// After every window ran its pass: shows what was claimed, or gives the cursor back to the windows.
pub(crate) fn end_pass() {
    if !imp::AVAILABLE {
        return;
    }
    let claim = STATE.with(|s| s.borrow_mut().claim.take());
    imp::apply(claim);
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
        DeleteObject,
    };
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetCapture;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateIconIndirect, DestroyCursor, GA_ROOT, GetAncestor, GetCursorPos,
        GetWindowThreadProcessId, HTCLIENT, ICONINFO, PostMessageW, RegisterWindowMessageW,
        SendMessageW, SetCursor, WM_MOUSEMOVE, WM_NCHITTEST, WM_SETCURSOR, WindowFromPoint,
    };

    use super::{Image, Show, and_mask, to_bgra};

    pub const AVAILABLE: bool = true;

    /// An `HCURSOR`.
    pub type Handle = isize;

    /// The window whose client area shows the override (0: none).
    static HWND_OVER: AtomicIsize = AtomicIsize::new(0);
    /// The override cursor (0 with [`ACTIVE`]: no cursor).
    static CURSOR: AtomicIsize = AtomicIsize::new(0);
    /// An override is set.
    static ACTIVE: AtomicBool = AtomicBool::new(false);

    /// The private message that re-applies the cursor of a window (registered once).
    fn refresh_msg() -> u32 {
        static MSG: OnceLock<u32> = OnceLock::new();
        *MSG.get_or_init(|| {
            let name: Vec<u16> = "Tangram.RdpCursor.Refresh\0".encode_utf16().collect();
            // SAFETY: `name` is a NUL-terminated UTF-16 string that lives for the call.
            unsafe { RegisterWindowMessageW(name.as_ptr()) }
        })
    }

    pub fn create(img: &Image) -> Option<Handle> {
        let (w, h) = (
            i32::try_from(img.width).ok()?,
            i32::try_from(img.height).ok()?,
        );
        let bgra = to_bgra(&img.rgba);
        let mask = and_mask(&img.rgba, img.width, img.height);
        let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            // Negative: rows top-down, like the RGBA.
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..bmi.bmiHeader
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        // SAFETY: `bmi` describes a w×h 32-bit top-down DIB; `bits` receives the pointer to its pixel memory of
        // w*h*4 bytes, which `bgra` fills exactly; `mask` holds h rows of 16-bit padded bits as CreateBitmap
        // expects. The bitmaps are deleted after CreateIconIndirect, which copies them.
        unsafe {
            let color = CreateDIBSection(
                std::ptr::null_mut(),
                &bmi,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if color.is_null() || bits.is_null() {
                if !color.is_null() {
                    DeleteObject(color);
                }
                return None;
            }
            std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits.cast::<u8>(), bgra.len());
            let hmask = CreateBitmap(w, h, 1, 1, mask.as_ptr().cast());
            if hmask.is_null() {
                DeleteObject(color);
                return None;
            }
            let info = ICONINFO {
                fIcon: 0,
                xHotspot: img.hotspot_x,
                yHotspot: img.hotspot_y,
                hbmMask: hmask,
                hbmColor: color,
            };
            let cursor = CreateIconIndirect(&info);
            DeleteObject(color);
            DeleteObject(hmask);
            (!cursor.is_null()).then_some(cursor as isize)
        }
    }

    pub fn destroy(h: Handle) {
        // SAFETY: `h` was made by `create` and is no longer shown (the cache drops only cursors not in use).
        unsafe {
            DestroyCursor(h as _);
        }
    }

    /// Our top-level window under the mouse (0: none of this thread's).
    fn window_under_mouse() -> isize {
        let mut pt = POINT { x: 0, y: 0 };
        // SAFETY: plain queries; `pt` is a valid POINT.
        unsafe {
            if GetCursorPos(&mut pt) == 0 {
                return 0;
            }
            let hwnd = WindowFromPoint(pt);
            if hwnd.is_null() {
                return 0;
            }
            let root = GetAncestor(hwnd, GA_ROOT);
            if root.is_null()
                || GetWindowThreadProcessId(root, std::ptr::null_mut()) != GetCurrentThreadId()
            {
                return 0;
            }
            root as isize
        }
    }

    pub fn apply(claim: Option<Show<Handle>>) {
        let old_hwnd = HWND_OVER.load(Ordering::Relaxed);
        let old = ACTIVE
            .load(Ordering::Relaxed)
            .then(|| CURSOR.load(Ordering::Relaxed));
        let (hwnd, new) = match claim {
            None => (0, None),
            Some(show) => {
                let cursor = match show {
                    Show::Hidden => 0,
                    Show::Cursor(h) => h,
                };
                // While a button is held the mouse may be outside the window (drag): it stays where it was.
                let under = window_under_mouse();
                (if under != 0 { under } else { old_hwnd }, Some(cursor))
            }
        };
        if hwnd == old_hwnd && new == old {
            return;
        }
        // The cursor is set before the window, so the procedure never pairs a new window with an old cursor.
        CURSOR.store(new.unwrap_or(0), Ordering::Relaxed);
        ACTIVE.store(new.is_some() && hwnd != 0, Ordering::Relaxed);
        HWND_OVER.store(if new.is_some() { hwnd } else { 0 }, Ordering::Relaxed);
        let msg = refresh_msg();
        // The window that had the override gets winit's cursor back, the new one gets the override.
        let windows = if old_hwnd == hwnd {
            [hwnd, 0]
        } else {
            [old_hwnd, hwnd]
        };
        for w in windows {
            if w != 0 && msg != 0 {
                // SAFETY: posting to a window of this thread; a window that is gone just drops the message.
                unsafe {
                    PostMessageW(w as HWND, msg, 0, 0);
                }
            }
        }
    }

    /// `WM_SETCURSOR` of a winit window (`winguard.rs`): the override in the client area, else `None` (winit's).
    pub fn on_set_cursor(hwnd: HWND, lparam: LPARAM) -> Option<LRESULT> {
        if !ACTIVE.load(Ordering::Relaxed)
            || HWND_OVER.load(Ordering::Relaxed) != hwnd as isize
            || (lparam & 0xffff) as u32 != HTCLIENT
        {
            return None;
        }
        // SAFETY: the cursor is a live one of `create` (or none: hides the cursor).
        unsafe {
            SetCursor(CURSOR.load(Ordering::Relaxed) as _);
        }
        Some(1)
    }

    /// The private refresh message (`winguard.rs`): handled (`Some`) or not ours.
    pub fn on_message(hwnd: HWND, msg: u32, _wparam: WPARAM, _lparam: LPARAM) -> Option<LRESULT> {
        let ours = refresh_msg();
        if ours == 0 || msg != ours {
            return None;
        }
        // SAFETY (all below): plain queries and messages to our own window, outside any other message's
        // handling (the message was posted).
        unsafe {
            let capture = GetCapture();
            if capture == hwnd {
                // No WM_SETCURSOR while the mouse is captured (a drag from the image).
                if ACTIVE.load(Ordering::Relaxed)
                    && HWND_OVER.load(Ordering::Relaxed) == hwnd as isize
                {
                    SetCursor(CURSOR.load(Ordering::Relaxed) as _);
                }
                return Some(0);
            }
            if !capture.is_null() || window_under_mouse() != hwnd as isize {
                return Some(0);
            }
            let mut pt = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut pt) == 0 {
                return Some(0);
            }
            let xy = ((pt.y as u16 as u32) << 16 | pt.x as u16 as u32) as LPARAM;
            let hit = SendMessageW(hwnd, WM_NCHITTEST, 0, xy) as u32 & 0xffff;
            SendMessageW(
                hwnd,
                WM_SETCURSOR,
                hwnd as WPARAM,
                ((WM_MOUSEMOVE << 16) | hit) as LPARAM,
            );
        }
        Some(0)
    }
}

#[cfg(not(windows))]
mod imp {
    //! Linux (M9): no system cursor from here yet (see the module documentation); the view draws the shape.
    use super::{Image, Show};

    pub const AVAILABLE: bool = false;

    pub type Handle = usize;

    pub fn create(_img: &Image) -> Option<Handle> {
        None
    }

    pub fn destroy(_h: Handle) {}

    pub fn apply(_claim: Option<Show<Handle>>) {}
}

#[cfg(windows)]
pub(crate) use imp::{on_message, on_set_cursor};

#[cfg(test)]
mod tests {
    use super::*;

    fn bmp(w: u16, h: u16, hx: u16, hy: u16) -> PointerBitmap {
        let rgba = (0..u32::from(w) * u32::from(h))
            .flat_map(|i| [i as u8, (i >> 8) as u8, 7, 255])
            .collect();
        PointerBitmap {
            width: w,
            height: h,
            hotspot_x: hx,
            hotspot_y: hy,
            rgba,
        }
    }

    #[test]
    fn one_to_one_keeps_the_pointer() {
        let b = bmp(32, 32, 3, 5);
        let img = scaled(&b, 1.0).unwrap();
        assert_eq!((img.width, img.height), (32, 32));
        assert_eq!((img.hotspot_x, img.hotspot_y), (3, 5));
        assert_eq!(img.rgba, b.rgba);
        // Rounding noise of the layout counts as 1:1.
        assert_eq!(scaled(&b, 1.004).unwrap(), img);
        // Nonsense factors too.
        assert_eq!(scaled(&b, f32::NAN).unwrap(), img);
        assert_eq!(scaled(&b, 0.0).unwrap(), img);
    }

    #[test]
    fn scaling_follows_the_image() {
        let b = bmp(32, 16, 10, 4);
        let img = scaled(&b, 2.0).unwrap();
        assert_eq!((img.width, img.height), (64, 32));
        assert_eq!((img.hotspot_x, img.hotspot_y), (21, 9));
        assert_eq!(img.rgba.len(), 64 * 32 * 4);
        // Each source pixel becomes 2×2.
        assert_eq!(&img.rgba[0..4], &b.rgba[0..4]);
        assert_eq!(&img.rgba[4..8], &b.rgba[0..4]);
        assert_eq!(&img.rgba[8..12], &b.rgba[4..8]);
        let small = scaled(&b, 0.5).unwrap();
        assert_eq!((small.width, small.height), (16, 8));
        assert_eq!((small.hotspot_x, small.hotspot_y), (5, 2));
        // Never below one pixel, the hotspot inside.
        let tiny = scaled(&bmp(2, 2, 1, 1), 0.1).unwrap();
        assert_eq!(
            (tiny.width, tiny.height, tiny.hotspot_x, tiny.hotspot_y),
            (1, 1, 0, 0)
        );
    }

    #[test]
    fn cursors_are_limited_in_size() {
        let img = scaled(&bmp(256, 128, 255, 127), 3.0).unwrap();
        assert_eq!((img.width, img.height), (MAX_SIDE, MAX_SIDE / 2));
        assert!(img.hotspot_x < img.width && img.hotspot_y < img.height);
        // Already too large at 1:1.
        let big = scaled(&bmp(400, 10, 0, 0), 1.0).unwrap();
        assert_eq!(big.width, MAX_SIDE);
    }

    #[test]
    fn malformed_pointers_are_refused() {
        assert!(scaled(&bmp(0, 5, 0, 0), 1.0).is_none());
        let mut b = bmp(4, 4, 0, 0);
        b.rgba.pop();
        assert!(scaled(&b, 1.0).is_none());
        // A hotspot outside is pulled in.
        let img = scaled(&bmp(4, 4, 9, 9), 1.0).unwrap();
        assert_eq!((img.hotspot_x, img.hotspot_y), (3, 3));
    }

    #[test]
    fn colour_order_and_mask() {
        assert_eq!(
            to_bgra(&[1, 2, 3, 4, 5, 6, 7, 0]),
            vec![3, 2, 1, 4, 7, 6, 5, 0]
        );
        // 3×2: first row opaque, transparent, half; second row all transparent. Rows padded to 2 bytes.
        let rgba = [
            [0, 0, 0, 255],
            [9, 9, 9, 0],
            [0, 0, 0, 128],
            [0, 0, 0, 0],
            [0, 0, 0, 0],
            [0, 0, 0, 0],
        ]
        .concat();
        assert_eq!(and_mask(&rgba, 3, 2), vec![0b0100_0000, 0, 0b1110_0000, 0]);
        // 17 pixels wide: 4 bytes a row, the 17th pixel in the third byte's high bit.
        let mut wide = vec![255u8; 17 * 4];
        wide[16 * 4 + 3] = 0;
        assert_eq!(and_mask(&wide, 17, 1), vec![0, 0, 0x80, 0]);
        assert!(invisible(&[1, 2, 3, 0, 4, 5, 6, 0]));
        assert!(!invisible(&[1, 2, 3, 0, 4, 5, 6, 1]));
    }

    #[test]
    fn same_shape_same_key() {
        let a = scaled(&bmp(8, 8, 1, 1), 1.0).unwrap();
        let b = scaled(&bmp(8, 8, 1, 1), 1.0).unwrap();
        assert_eq!(a.key(), b.key());
        assert_ne!(a.key(), scaled(&bmp(8, 8, 2, 1), 1.0).unwrap().key());
        assert_ne!(a.key(), scaled(&bmp(8, 8, 1, 1), 2.0).unwrap().key());
    }

    /// The Win32 side: an odd-sized, scaled pointer becomes a 32-bit cursor with its size and hotspot.
    #[cfg(windows)]
    #[test]
    fn windows_cursor_keeps_size_and_hotspot() {
        use windows_sys::Win32::Graphics::Gdi::{BITMAP, DeleteObject, GetObjectW};
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetIconInfo, ICONINFO};

        let img = scaled(&bmp(22, 27, 5, 9), 2.0).unwrap();
        assert_eq!(
            (img.width, img.height, img.hotspot_x, img.hotspot_y),
            (44, 54, 11, 19)
        );
        let h = imp::create(&img).expect("cursor");
        let mut info: ICONINFO = unsafe { std::mem::zeroed() };
        assert_ne!(unsafe { GetIconInfo(h as _, &mut info) }, 0);
        assert_eq!(info.fIcon, 0, "a cursor, not an icon");
        assert_eq!((info.xHotspot, info.yHotspot), (11, 19));
        let mut bm: BITMAP = unsafe { std::mem::zeroed() };
        let n = unsafe {
            GetObjectW(
                info.hbmColor,
                std::mem::size_of::<BITMAP>() as i32,
                (&mut bm as *mut BITMAP).cast(),
            )
        };
        assert!(n > 0);
        assert_eq!((bm.bmWidth, bm.bmHeight, bm.bmBitsPixel), (44, 54, 32));
        unsafe {
            DeleteObject(info.hbmColor);
            DeleteObject(info.hbmMask);
        }
        imp::destroy(h);
    }

    #[test]
    fn cache_reuses_and_drops_the_oldest() {
        let mut c: Cache<u32> = Cache::new();
        let mut made = 0;
        let mut dropped = Vec::new();
        for k in 0..CACHE as u64 {
            c.get(
                k,
                || {
                    made += 1;
                    Some(k as u32)
                },
                |h| dropped.push(h),
            );
        }
        assert_eq!(made, CACHE);
        // Known shape: no new cursor, becomes the most recent.
        assert_eq!(
            c.get(
                0,
                || {
                    made += 1;
                    Some(99)
                },
                |h| dropped.push(h)
            ),
            Some(0)
        );
        assert_eq!(made, CACHE);
        // One more: the least recently used (1) goes.
        assert_eq!(c.get(100, || Some(100), |h| dropped.push(h)), Some(100));
        assert_eq!(dropped, vec![1]);
        // A cursor that cannot be made is not kept.
        assert_eq!(c.get(200, || None, |h| dropped.push(h)), None);
        assert_eq!(c.entries.len(), CACHE);
    }
}
