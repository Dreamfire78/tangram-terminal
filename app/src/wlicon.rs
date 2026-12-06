//! The icon of the program's windows on Wayland (`xdg_toplevel_icon_v1`).
//!
//! Under X11 winit sets the icon given to the viewport builder. Wayland has no such property: a desktop looks the
//! icon up through the window's app id and a desktop file, and without one (the menu entry is only written on
//! request) it shows a generic icon. Compositors that offer `xdg_toplevel_icon_manager_v1` (KDE Plasma from 6.x)
//! take the icon from the window itself: this module hands them the built-in logo as pixel buffers for every
//! window, on the first event winit reports for it (and again when a new toplevel shows up under the same window
//! id). Without the protocol nothing is sent and nothing is written
//! anywhere.
//!
//! The objects live on winit's own Wayland connection (a guest backend with an event queue of its own, as for
//! the keyboard shortcuts inhibitor in `syskeys.rs`); winit's `xdg_toplevel` comes from
//! `WindowExtWayland::xdg_toplevel`. The pixel buffers are made once and kept for the life of the program
//! (the protocol forbids changing or destroying them while an icon uses them).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::io::Write;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};

use tangram_config::APP_NAME;
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer::WlBuffer,
    wl_registry::WlRegistry,
    wl_shm::{self, WlShm},
    wl_shm_pool::WlShmPool,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;
use wayland_protocols::xdg::toplevel_icon::v1::client::{
    xdg_toplevel_icon_manager_v1::{self, XdgToplevelIconManagerV1 as Manager},
    xdg_toplevel_icon_v1::XdgToplevelIconV1 as Icon,
};
use winit::event::WindowEvent;
use winit::platform::wayland::WindowExtWayland;
use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use winit::window::{Window, WindowId};

/// The largest edge a compositor may ask for that is honoured (larger requests are left out; the
/// built-in sizes are always there).
const MAX_SIZE: u32 = 512;

/// Called with every window event (egui-winit's window event hook, before egui).
pub(crate) fn window_event(window: &Window, event: &WindowEvent) {
    let id = window.id();
    if matches!(event, WindowEvent::Destroyed) {
        with_wl(None, |wl| wl.forget(id));
        return;
    }
    // `None` for X11 windows: the viewport's icon is already set there.
    let Some(toplevel) = window.xdg_toplevel() else {
        return;
    };
    let Ok(display) = window.display_handle() else {
        return;
    };
    let RawDisplayHandle::Wayland(display) = display.as_raw() else {
        return;
    };
    let set = with_wl(Some(display.display.as_ptr()), |wl| {
        wl.ensure_icon(id, toplevel.as_ptr())
    });
    if set == Some(true) {
        // The icon is applied with the surface's next commit.
        window.request_redraw();
    }
}

thread_local! {
    /// `None`: not tried yet; `Some(None)`: not available (no Wayland protocol, or it failed once).
    static WL: RefCell<Option<Option<&'static mut Wl>>> = const { RefCell::new(None) };
}

/// Runs `f` with the Wayland objects. `display` set: made on first use for that display; `None`: only if they
/// exist already.
fn with_wl<R>(display: Option<*mut c_void>, f: impl FnOnce(&mut Wl) -> R) -> Option<R> {
    WL.with(|w| {
        let mut w = w.try_borrow_mut().ok()?;
        if w.is_none() {
            let display = display?;
            // Made once and never dropped: dropping would touch the display, which winit may have closed by then.
            *w = Some(Wl::new(display).map(|wl| &mut *Box::leak(Box::new(wl))));
        }
        let wl = w.as_mut()?.as_deref_mut()?;
        // A second display would be another winit event loop; not the case in tangram.
        if display.is_some_and(|d| d != wl.display) {
            return None;
        }
        Some(f(wl))
    })
}

/// Our objects on winit's Wayland connection.
struct Wl {
    conn: Connection,
    queue: EventQueue<State>,
    qh: QueueHandle<State>,
    manager: Manager,
    /// One square buffer per size, never changed or destroyed.
    buffers: Vec<WlBuffer>,
    /// Whether the icon also carries its name (only when the icon theme has it).
    named: bool,
    /// The icon of each window. A window id is the address of winit's surface and may come back for a new
    /// window, and a closed viewport's `Destroyed` may never reach the hook: the toplevel decides.
    icons: HashMap<WindowId, Given>,
    display: *mut c_void,
}

/// The icon given to one window.
struct Given {
    /// The window's toplevel (winit's object; its address reads as null once winit destroyed it).
    toplevel: XdgToplevel,
    icon: Icon,
}

impl Given {
    fn is_for(&self, toplevel: *mut c_void) -> bool {
        self.toplevel.is_alive() && self.toplevel.id().as_ptr().cast::<c_void>() == toplevel
    }
}

/// The compositor's preferred icon sizes (`icon_size` … `done`).
#[derive(Default)]
struct State {
    sizes: Vec<i32>,
    done: bool,
}

impl Wl {
    fn new(display: *mut c_void) -> Option<Self> {
        // SAFETY: winit's `wl_display`, alive as long as its windows; the backend is a guest and never closes it.
        let backend = unsafe { Backend::from_foreign_display(display.cast()) };
        let conn = Connection::from_backend(backend);
        let (globals, mut queue) = match registry_queue_init::<State>(&conn) {
            Ok(g) => g,
            Err(e) => {
                eprintln!("tangram: wayland registry not available for the window icon: {e}");
                return None;
            }
        };
        let qh = queue.handle();
        let Ok(manager) = globals.bind::<Manager, _, _>(&qh, 1..=1, ()) else {
            // The usual case on many desktops: no icon of our own, the desktop shows its default.
            if std::env::var_os("WAYLAND_DEBUG").is_some() {
                eprintln!(
                    "tangram: the compositor offers no xdg_toplevel_icon_manager_v1: windows keep the desktop's icon"
                );
            }
            return None;
        };
        let shm = match globals.bind::<WlShm, _, _>(&qh, 1..=1, ()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("tangram: no wl_shm for the window icon: {e}");
                return None;
            }
        };
        // The manager sends its preferred sizes right after the bind.
        let mut state = State::default();
        if let Err(e) = queue.roundtrip(&mut state) {
            eprintln!("tangram: wayland roundtrip for the window icon failed: {e}");
            return None;
        }
        if !state.done {
            eprintln!("tangram: the compositor sent no icon sizes; using the built-in ones");
        }
        let images: Vec<(u32, Vec<u8>)> = icon_sizes(&state.sizes)
            .into_iter()
            .filter_map(|size| Some((size, shm_pixels(&rgba_of_size(size)?))))
            .collect();
        let buffers = match make_buffers(&shm, &qh, &images) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("tangram: window icon buffers not made: {e}");
                return None;
            }
        };
        let _ = conn.flush();
        Some(Self {
            conn,
            queue,
            qh,
            manager,
            buffers,
            named: crate::menuentry::theme_icon_installed(),
            icons: HashMap::new(),
            display,
        })
    }

    /// Gives the window's `toplevel` (winit's `xdg_toplevel`) the logo unless it has it already. `true` if a new
    /// icon was set.
    fn ensure_icon(&mut self, window: WindowId, toplevel: *mut c_void) -> bool {
        if self.icons.get(&window).is_some_and(|g| g.is_for(toplevel)) {
            return false;
        }
        self.set_icon(window, toplevel)
    }

    /// Gives the window's `toplevel` the logo. `false` if that was not possible.
    fn set_icon(&mut self, window: WindowId, toplevel: *mut c_void) -> bool {
        if let Err(e) = self.queue.dispatch_pending(&mut State::default()) {
            eprintln!("tangram: wayland dispatch for the window icon failed: {e}");
        }
        // SAFETY: winit's `xdg_toplevel` of a live window (the hook runs with the window borrowed).
        let Ok(id) = (unsafe { ObjectId::from_ptr(XdgToplevel::interface(), toplevel.cast()) })
        else {
            return false;
        };
        let Ok(toplevel) = XdgToplevel::from_id(&self.conn, id) else {
            return false;
        };
        let icon = self.manager.create_icon(&self.qh, ());
        if self.named {
            icon.set_name(APP_NAME.to_owned());
        }
        for buffer in &self.buffers {
            icon.add_buffer(buffer, 1);
        }
        self.manager.set_icon(&toplevel, Some(&icon));
        let _ = self.conn.flush();
        // The icon object is kept with the window; it is immutable from here on.
        if let Some(old) = self.icons.insert(window, Given { toplevel, icon }) {
            old.icon.destroy();
        }
        true
    }

    /// The window is gone: its icon object goes too (the buffers stay for other windows).
    fn forget(&mut self, window: WindowId) {
        if let Some(given) = self.icons.remove(&window) {
            given.icon.destroy();
            let _ = self.conn.flush();
        }
    }
}

/// The edges to provide: every built-in size and every size the compositor prefers (up to [`MAX_SIZE`]),
/// ascending, each once.
fn icon_sizes(preferred: &[i32]) -> Vec<u32> {
    let mut sizes: Vec<u32> = crate::menuentry::PNG_ICONS
        .iter()
        .map(|(s, _)| *s)
        .collect();
    sizes.extend(
        preferred
            .iter()
            .filter_map(|&s| u32::try_from(s).ok())
            .filter(|&s| (1..=MAX_SIZE).contains(&s)),
    );
    sizes.sort_unstable();
    sizes.dedup();
    sizes
}

/// The logo as straight RGBA, `size` × `size`: the built-in image of that size, else the next larger one (the
/// largest if none is larger) scaled.
fn rgba_of_size(size: u32) -> Option<Vec<u8>> {
    let icons = &crate::menuentry::PNG_ICONS;
    let (src_size, png) = icons
        .iter()
        .find(|(s, _)| *s >= size)
        .or_else(|| icons.last())?;
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    let img = if *src_size == size && img.width() == size && img.height() == size {
        img
    } else {
        image::imageops::resize(&img, size, size, image::imageops::FilterType::Triangle)
    };
    Some(img.into_raw())
}

/// Straight RGBA bytes as `wl_shm` ARGB8888: premultiplied alpha, little endian (B, G, R, A in memory).
fn shm_pixels(rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len());
    for [r, g, b, a] in rgba.as_chunks::<4>().0 {
        let alpha = u16::from(*a);
        let pre = |c: u8| ((u16::from(c) * alpha + 127) / 255) as u8;
        out.extend_from_slice(&[pre(*b), pre(*g), pre(*r), *a]);
    }
    out
}

/// Byte offsets of the images in one pool, and the pool's size.
fn layout(images: &[(u32, Vec<u8>)]) -> (Vec<usize>, usize) {
    let mut offsets = Vec::with_capacity(images.len());
    let mut total = 0;
    for (_, px) in images {
        offsets.push(total);
        total += px.len();
    }
    (offsets, total)
}

/// One shared-memory pool with all images, one buffer per image. The pool object is destroyed right away (the
/// buffers keep the memory); the file is closed once the request is on its way.
fn make_buffers(
    shm: &WlShm,
    qh: &QueueHandle<State>,
    images: &[(u32, Vec<u8>)],
) -> std::io::Result<Vec<WlBuffer>> {
    let (offsets, total) = layout(images);
    let too_big = || std::io::Error::other("icon pool too large");
    let pool_size = i32::try_from(total).map_err(|_| too_big())?;
    if pool_size == 0 {
        return Err(std::io::Error::other("no icon image"));
    }
    let mut file = std::fs::File::from(memfd()?);
    file.set_len(total as u64)?;
    for (_, px) in images {
        file.write_all(px)?;
    }
    file.flush()?;
    let pool = shm.create_pool(file.as_fd(), pool_size, qh, ());
    let mut buffers = Vec::with_capacity(images.len());
    for ((size, _), offset) in images.iter().zip(offsets) {
        let edge = i32::try_from(*size).map_err(|_| too_big())?;
        let offset = i32::try_from(offset).map_err(|_| too_big())?;
        buffers.push(pool.create_buffer(
            offset,
            edge,
            edge,
            edge * 4,
            wl_shm::Format::Argb8888,
            qh,
            (),
        ));
    }
    pool.destroy();
    Ok(buffers)
}

/// An anonymous file in memory for the pool.
fn memfd() -> std::io::Result<OwnedFd> {
    // SAFETY: a valid C string and flags; the returned descriptor is checked and owned from here on.
    let fd = unsafe { libc::memfd_create(c"tangram-icon".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `fd` is a fresh descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<Manager, ()> for State {
    fn event(
        state: &mut Self,
        _: &Manager,
        event: xdg_toplevel_icon_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel_icon_manager_v1::Event::IconSize { size } => state.sizes.push(size),
            xdg_toplevel_icon_manager_v1::Event::Done => state.done = true,
            _ => {}
        }
    }
}

macro_rules! no_events {
    ($($t:ty),*) => {$(
        impl Dispatch<$t, ()> for State {
            fn event(
                _: &mut Self,
                _: &$t,
                _: <$t as Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }
    )*};
}

// `wl_shm.format` (ARGB8888 is always supported), `wl_buffer.release` (unused by this protocol), and the icon
// object has no events.
no_events!(WlShm, WlShmPool, WlBuffer, Icon);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_and_preferred_sizes_once_each() {
        assert_eq!(icon_sizes(&[]), vec![16, 24, 32, 48, 64, 128, 256]);
        assert_eq!(
            icon_sizes(&[64, 96, 0, -3, 4096, 96]),
            vec![16, 24, 32, 48, 64, 96, 128, 256]
        );
    }

    #[test]
    fn every_size_has_square_pixels() {
        for size in [16, 20, 64, 96, 300] {
            let px = rgba_of_size(size).expect("image");
            assert_eq!(px.len(), (size * size * 4) as usize, "size {size}");
        }
    }

    #[test]
    fn pixels_are_premultiplied_bgra() {
        let rgba = [
            0x2e, 0xc4, 0xb6, 0xff, // opaque teal
            0xff, 0x80, 0x00, 0x80, // half transparent orange
            0x12, 0x34, 0x56, 0x00, // transparent
        ];
        assert_eq!(
            shm_pixels(&rgba),
            vec![
                0xb6, 0xc4, 0x2e, 0xff, //
                0x00, 0x40, 0x80, 0x80, //
                0x00, 0x00, 0x00, 0x00,
            ]
        );
    }

    #[test]
    fn images_follow_each_other_in_the_pool() {
        let images = vec![(2, vec![0; 16]), (1, vec![0; 4]), (3, vec![0; 36])];
        assert_eq!(layout(&images), (vec![0, 16, 20], 56));
    }

    #[test]
    fn the_logo_corner_is_transparent_and_the_tile_opaque() {
        let px = shm_pixels(&rgba_of_size(64).expect("image"));
        assert_eq!(&px[0..4], &[0, 0, 0, 0]);
        let mid = (32 * 64 + 56) * 4;
        assert_eq!(px[mid + 3], 255);
    }

    #[test]
    fn interfaces_carry_their_c_description() {
        // `ObjectId::from_ptr` needs it (the system library compares interface names).
        assert!(XdgToplevel::interface().c_ptr.is_some());
        assert!(Manager::interface().c_ptr.is_some());
        assert!(Icon::interface().c_ptr.is_some());
    }

    /// The shared-memory half against a running compositor (WSLg's Weston, a desktop session):
    /// `cargo test -p tangram wlicon -- --ignored --nocapture`. A malformed pool or buffer ends the connection
    /// with a protocol error, which the roundtrip reports.
    #[test]
    #[ignore = "needs a Wayland compositor (WAYLAND_DISPLAY)"]
    fn buffers_are_accepted_by_a_compositor() {
        let conn = Connection::connect_to_env().expect("a Wayland compositor");
        let (globals, mut queue) = registry_queue_init::<State>(&conn).expect("registry");
        let qh = queue.handle();
        let shm = globals.bind::<WlShm, _, _>(&qh, 1..=1, ()).expect("wl_shm");
        let images: Vec<(u32, Vec<u8>)> = icon_sizes(&[96])
            .into_iter()
            .map(|s| (s, shm_pixels(&rgba_of_size(s).expect("image"))))
            .collect();
        let buffers = make_buffers(&shm, &qh, &images).expect("buffers");
        queue
            .roundtrip(&mut State::default())
            .expect("no protocol error");
        assert_eq!(buffers.len(), images.len());
        let offered = globals.contents().with_list(|list| {
            list.iter()
                .any(|g| g.interface == Manager::interface().name)
        });
        eprintln!("xdg_toplevel_icon_manager_v1 offered: {offered}");
    }
}
