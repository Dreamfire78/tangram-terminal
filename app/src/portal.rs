//! The file dialogs through the XDG desktop portal (`org.freedesktop.portal.FileChooser`), which every
//! current desktop answers with its own dialog (GTK, KDE, ...) and which also works in sandboxes. Linux only.
//!
//! A call returns at once with the path of a `Request` object; the user's choice arrives later as its
//! `Response` signal. To not lose an answer that comes quickly the signal is subscribed to *before* the call;
//! the object path is known in advance from our bus name and the `handle_token` we pass (older portals ignore
//! the token, so the path in the reply is accepted as well).
//!
//! Only the *call* has a time limit. The answer is waited for without one: the user is choosing. No portal
//! (no session bus, nobody owns the name, no such interface, a call that does not return) is
//! [`DialogError::Unavailable`], the same message as before; there is no dialog of our own.
//!
//! Parent window: on X11 the dialog is made transient for the active window of the window manager if it is one
//! of ours (`x11:<id in hex>`; the hidden root window is never used). On
//! Wayland the parent stays empty: a parent there needs an `xdg-foreign` handle exported by the compositor,
//! which winit does not offer; the portal then shows an independent (still modal to the user) dialog.

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::StreamExt;
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

use crate::filedlg::{Answer, Ask, DialogError};
use crate::linuxbus::{self, Bus};

const PORTAL_NAME: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const CHOOSER: &str = "org.freedesktop.portal.FileChooser";
const REQUEST: &str = "org.freedesktop.portal.Request";

/// How long the call itself may take (the portal may have to be started by the bus first). The answer has no
/// limit.
const CALL_LIMIT: Duration = Duration::from_secs(10);

/// The X11 window the dialog belongs to: the active window of the window manager if it is one of ours, else
/// 0 (no parent). The program's hidden root window is never used (it sits off-screen, a dialog transient for it
/// could end up there). Looked up on the dialog thread, a few local X requests; 0 without X11 (Wayland: see the
/// top of this file).
pub(crate) fn active_own_window() -> u64 {
    if std::env::var_os("DISPLAY").is_none_or(|d| d.is_empty()) {
        return 0;
    }
    x11::active_window_and_pid().map_or(0, |(w, pid)| pick_parent(Some(w), pid, std::process::id()))
}

/// The window to use as parent: the active one, if it belongs to this process.
pub(crate) fn pick_parent(active: Option<u64>, active_pid: Option<u32>, own_pid: u32) -> u64 {
    match (active, active_pid) {
        (Some(w), Some(pid)) if w != 0 && pid == own_pid => w,
        _ => 0,
    }
}

mod x11 {
    use std::ffi::{c_int, c_long, c_uchar, c_ulong, c_void};
    use x11_dl::xlib::{self, Xlib};

    /// Swallows X errors of the requests below (a window that vanished meanwhile) instead of the default
    /// handler, which would end the program.
    unsafe extern "C" fn ignore_error(_: *mut xlib::Display, _: *mut xlib::XErrorEvent) -> c_int {
        0
    }

    /// Reads a 32-bit property of one value (a window id or a cardinal).
    ///
    /// # Safety
    /// `d` must be an open display of `x`.
    unsafe fn long_property(
        x: &Xlib,
        d: *mut xlib::Display,
        w: c_ulong,
        name: &std::ffi::CStr,
        kind: c_ulong,
    ) -> Option<c_ulong> {
        // SAFETY: per the contract; all out-pointers are valid locals, the data is freed with XFree.
        unsafe {
            let atom = (x.XInternAtom)(d, name.as_ptr(), xlib::True);
            if atom == 0 {
                return None;
            }
            let mut actual_type: c_ulong = 0;
            let mut format: c_int = 0;
            let (mut n, mut after): (c_ulong, c_ulong) = (0, 0);
            let mut data: *mut c_uchar = std::ptr::null_mut();
            let status = (x.XGetWindowProperty)(
                d,
                w,
                atom,
                0,
                1,
                xlib::False,
                kind,
                &mut actual_type,
                &mut format,
                &mut n,
                &mut after,
                &mut data,
            );
            let value = (status == 0 && !data.is_null() && n == 1 && format == 32)
                .then(|| *data.cast::<c_long>() as c_ulong);
            if !data.is_null() {
                (x.XFree)(data.cast::<c_void>());
            }
            value
        }
    }

    /// The active window of the window manager (`_NET_ACTIVE_WINDOW`) and its `_NET_WM_PID`.
    pub(super) fn active_window_and_pid() -> Option<(u64, Option<u32>)> {
        let x = Xlib::open().ok()?;
        // SAFETY: plain Xlib calls on a display opened here and closed before returning; the error handler is
        // put back after a sync so no error of our requests reaches the one of the window system library.
        unsafe {
            let d = (x.XOpenDisplay)(std::ptr::null());
            if d.is_null() {
                return None;
            }
            let previous = (x.XSetErrorHandler)(Some(ignore_error));
            let root = (x.XDefaultRootWindow)(d);
            let active = long_property(&x, d, root, c"_NET_ACTIVE_WINDOW", xlib::XA_WINDOW);
            let pid =
                active.and_then(|w| long_property(&x, d, w, c"_NET_WM_PID", xlib::XA_CARDINAL));
            (x.XSync)(d, xlib::False);
            (x.XSetErrorHandler)(previous);
            (x.XCloseDisplay)(d);
            active.map(|w| (w, pid.and_then(|p| u32::try_from(p).ok())))
        }
    }
}

/// The `parent_window` argument for an X11 window id (empty without one).
pub(crate) fn parent_arg(x11_id: u64) -> String {
    if x11_id == 0 {
        String::new()
    } else {
        format!("x11:{x11_id:x}")
    }
}

/// An option value of the portal call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Opt {
    Bool(bool),
    Str(String),
}

/// One call of the file chooser, ready to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Call {
    pub method: &'static str,
    pub title: String,
    pub options: Vec<(&'static str, Opt)>,
}

/// The portal call for a question; `token` becomes the `handle_token`.
pub(crate) fn call_for(ask: &Ask, token: &str) -> Call {
    let mut options = vec![
        ("handle_token", Opt::Str(token.to_owned())),
        ("modal", Opt::Bool(true)),
    ];
    match ask {
        Ask::OpenFiles { title } => {
            options.push(("multiple", Opt::Bool(true)));
            Call {
                method: "OpenFile",
                title: title.resolve(),
                options,
            }
        }
        Ask::Folder { title, ok } => {
            options.push(("directory", Opt::Bool(true)));
            options.push(("accept_label", Opt::Str(ok.resolve())));
            Call {
                method: "OpenFile",
                title: title.resolve(),
                options,
            }
        }
        Ask::SaveAs { title, name } => {
            options.push(("current_name", Opt::Str(name.clone())));
            Call {
                method: "SaveFile",
                title: title.resolve(),
                options,
            }
        }
    }
}

/// The object path of the request that the portal makes for our bus name (`:1.42`) and `handle_token`.
pub(crate) fn request_path(unique_name: &str, token: &str) -> String {
    let sender = unique_name.trim_start_matches(':').replace('.', "_");
    format!("/org/freedesktop/portal/desktop/request/{sender}/{token}")
}

/// A path from a `file://` URI of the portal (percent-encoded; empty host or `localhost`). `None` for
/// anything else.
pub(crate) fn path_from_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let slash = rest.find('/')?;
    let (host, path) = rest.split_at(slash);
    if !(host.is_empty() || host.eq_ignore_ascii_case("localhost")) {
        return None;
    }
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(v) = path
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(PathBuf::from(OsString::from_vec(out)))
}

/// What a `Response` (code and URIs) means: 0 = the chosen paths, 1 = cancelled, anything else = the dialog
/// ended abnormally.
pub(crate) fn answer_from(code: u32, uris: &[String]) -> Answer {
    match code {
        0 => {
            let mut paths = Vec::new();
            for u in uris {
                match path_from_uri(u) {
                    Some(p) => paths.push(p),
                    None => return Err(DialogError::System(format!("portal returned {u}"))),
                }
            }
            Ok(paths)
        }
        1 => Ok(Vec::new()),
        other => Err(DialogError::System(format!("portal response {other}"))),
    }
}

/// Whether a D-Bus error name says "there is no portal" (as opposed to a real failure).
pub(crate) fn error_means_no_portal(name: &str) -> bool {
    matches!(
        name,
        "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.NameHasNoOwner"
            | "org.freedesktop.DBus.Error.UnknownMethod"
            | "org.freedesktop.DBus.Error.UnknownInterface"
            | "org.freedesktop.DBus.Error.UnknownObject"
            | "org.freedesktop.DBus.Error.NotSupported"
            | "org.freedesktop.DBus.Error.Disconnected"
            | "org.freedesktop.DBus.Error.NoReply"
            | "org.freedesktop.DBus.Error.Timeout"
            | "org.freedesktop.DBus.Error.TimedOut"
            | "org.freedesktop.portal.Error.NotFound"
    )
}

/// A name for the `handle_token`: unique per call in this process.
fn next_token() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    format!(
        "tangram_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    )
}

/// Shows the dialog and waits for the choice (blocking; call it on a thread of its own). `x11_id` is the
/// parent window (0 = none).
pub(crate) fn run(ask: &Ask, x11_id: u64) -> Answer {
    if !tangram_secrets::session_bus_present() {
        return Err(DialogError::Unavailable);
    }
    let call = call_for(ask, &next_token());
    let parent = parent_arg(x11_id);
    match linuxbus::block_on(ask_portal(call, parent)) {
        Some(a) => a,
        None => Err(DialogError::Unavailable),
    }
}

fn option_value(o: &Opt) -> Variant<'_> {
    match o {
        Opt::Bool(b) => Variant::from(*b),
        Opt::Str(s) => Variant::from(s.as_str()),
    }
}

/// What a failed call means: no portal, or a real failure with the system's message.
fn classify(e: &zbus::Error) -> DialogError {
    use zbus::DBusError as _;
    match e {
        zbus::Error::MethodError(name, text, _) => {
            if error_means_no_portal(name.as_str()) {
                DialogError::Unavailable
            } else {
                DialogError::System(text.clone().unwrap_or_else(|| name.to_string()))
            }
        }
        zbus::Error::FDO(f) => {
            if error_means_no_portal(f.name().as_str()) {
                DialogError::Unavailable
            } else {
                DialogError::System(e.to_string())
            }
        }
        zbus::Error::InputOutput(_) | zbus::Error::Address(_) => DialogError::Unavailable,
        _ => DialogError::System(e.to_string()),
    }
}

async fn ask_portal(call: Call, parent: String) -> Answer {
    let conn = linuxbus::connect(Bus::Session)
        .await
        .map_err(|_| DialogError::Unavailable)?;
    let token = call
        .options
        .iter()
        .find_map(|(k, v)| match (k, v) {
            (&"handle_token", Opt::Str(s)) => Some(s.clone()),
            _ => None,
        })
        .unwrap_or_default();
    let expected = conn
        .unique_name()
        .map(|n| request_path(n.as_str(), &token))
        .unwrap_or_default();
    // Subscribe first, then call: an answer that comes at once must not be lost.
    let mut responses = linuxbus::signals(&conn, REQUEST, "Response")
        .await
        .map_err(|_| DialogError::Unavailable)?;
    let options: HashMap<&str, Variant<'_>> = call
        .options
        .iter()
        .map(|(k, v)| (*k, option_value(v)))
        .collect();
    let sent = tokio::time::timeout(
        CALL_LIMIT,
        conn.call_method(
            Some(PORTAL_NAME),
            PORTAL_PATH,
            Some(CHOOSER),
            call.method,
            &(parent.as_str(), call.title.as_str(), options),
        ),
    )
    .await;
    let reply = match sent {
        Err(_) => return Err(DialogError::Unavailable),
        Ok(Ok(r)) => r,
        Ok(Err(e)) => return Err(classify(&e)),
    };
    let handle = reply
        .body()
        .deserialize::<OwnedObjectPath>()
        .map(|p| p.to_string())
        .unwrap_or_default();

    while let Some(msg) = responses.next().await {
        let Ok(msg) = msg else {
            return Err(DialogError::Unavailable);
        };
        let header = msg.header();
        let path = header.path().map(|p| p.as_str()).unwrap_or_default();
        if path != expected && path != handle {
            continue;
        }
        let Ok((code, results)) = msg
            .body()
            .deserialize::<(u32, HashMap<String, OwnedVariant>)>()
        else {
            return Err(DialogError::System("portal: malformed response".into()));
        };
        let uris: Vec<String> = results
            .get("uris")
            .and_then(|v| v.try_clone().ok())
            .and_then(|v| Vec::<String>::try_from(v).ok())
            .unwrap_or_default();
        return answer_from(code, &uris);
    }
    Err(DialogError::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_i18n::t;

    #[test]
    fn uris_become_paths() {
        assert_eq!(
            path_from_uri("file:///home/dev/a%20b.txt"),
            Some(PathBuf::from("/home/dev/a b.txt"))
        );
        assert_eq!(
            path_from_uri("file://localhost/tmp/x"),
            Some(PathBuf::from("/tmp/x"))
        );
        // UTF-8 and a literal percent sign
        assert_eq!(
            path_from_uri("file:///tmp/%C3%A4%25%23"),
            Some(PathBuf::from("/tmp/ä%#"))
        );
        // not a valid escape: kept as it is
        assert_eq!(
            path_from_uri("file:///tmp/100%"),
            Some(PathBuf::from("/tmp/100%"))
        );
        assert_eq!(path_from_uri("file://host/tmp/x"), None);
        assert_eq!(path_from_uri("http://x/y"), None);
        assert_eq!(path_from_uri("file://nopath"), None);
    }

    #[test]
    fn non_utf8_bytes_survive() {
        let p = path_from_uri("file:///tmp/%FF%FE").expect("path");
        assert_eq!(p.into_os_string().into_vec(), b"/tmp/\xFF\xFE".to_vec());
    }

    #[test]
    fn request_path_follows_the_portal_rules() {
        assert_eq!(
            request_path(":1.42", "tok"),
            "/org/freedesktop/portal/desktop/request/1_42/tok"
        );
    }

    #[test]
    fn only_an_active_window_of_ours_becomes_the_parent() {
        assert_eq!(pick_parent(Some(0x400007), Some(42), 42), 0x400007);
        assert_eq!(
            pick_parent(Some(0x400007), Some(43), 42),
            0,
            "another program"
        );
        assert_eq!(
            pick_parent(Some(0x400007), None, 42),
            0,
            "no pid: not known to be ours"
        );
        assert_eq!(pick_parent(None, None, 42), 0);
        assert_eq!(pick_parent(Some(0), Some(42), 42), 0);
    }

    #[test]
    fn parent_is_x11_or_empty() {
        assert_eq!(parent_arg(0), "");
        assert_eq!(parent_arg(0x3a00007), "x11:3a00007");
    }

    fn opt<'a>(c: &'a Call, key: &str) -> Option<&'a Opt> {
        c.options.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    }

    #[test]
    fn ask_maps_to_portal_options() {
        let files = call_for(
            &Ask::OpenFiles {
                title: t::dir::dlg_upload_files(),
            },
            "t1",
        );
        assert_eq!(files.method, "OpenFile");
        assert!(!files.title.is_empty());
        assert_eq!(opt(&files, "multiple"), Some(&Opt::Bool(true)));
        assert_eq!(opt(&files, "directory"), None);
        assert_eq!(opt(&files, "handle_token"), Some(&Opt::Str("t1".into())));

        let folder = call_for(
            &Ask::Folder {
                title: t::dir::dlg_upload_folder(),
                ok: t::dir::dlg_upload_ok(),
            },
            "t2",
        );
        assert_eq!(folder.method, "OpenFile");
        assert_eq!(opt(&folder, "directory"), Some(&Opt::Bool(true)));
        assert_eq!(opt(&folder, "multiple"), None);
        assert_eq!(
            opt(&folder, "accept_label"),
            Some(&Opt::Str(t::dir::dlg_upload_ok().resolve()))
        );

        let save = call_for(
            &Ask::SaveAs {
                title: t::dir::dlg_upload_files(),
                name: "log.txt".into(),
            },
            "t3",
        );
        assert_eq!(save.method, "SaveFile");
        assert_eq!(
            opt(&save, "current_name"),
            Some(&Opt::Str("log.txt".into()))
        );
    }

    #[test]
    fn responses_become_answers() {
        let ok = answer_from(0, &["file:///a/b".into(), "file:///c%20d".into()]);
        assert!(matches!(ok, Ok(v) if v == vec![PathBuf::from("/a/b"), PathBuf::from("/c d")]));
        assert!(matches!(answer_from(1, &[]), Ok(v) if v.is_empty()));
        assert!(matches!(answer_from(2, &[]), Err(DialogError::System(_))));
        assert!(matches!(
            answer_from(0, &["http://x".into()]),
            Err(DialogError::System(_))
        ));
    }

    #[test]
    fn missing_portal_errors_are_recognised() {
        assert!(error_means_no_portal(
            "org.freedesktop.DBus.Error.ServiceUnknown"
        ));
        assert!(!error_means_no_portal(
            "org.freedesktop.DBus.Error.AccessDenied"
        ));
    }
}
