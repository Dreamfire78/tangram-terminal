//! The system's file dialogs for downloads and uploads: "Open" (several files), folder selection and
//! "Save as". Each dialog runs on its own thread (COM single-threaded apartment), owned by the window that
//! was in front when it was asked for, so the UI thread keeps painting; the result comes on a channel.
//!
//! Windows: `IFileOpenDialog` / `IFileSaveDialog`. Linux: the XDG desktop portal (portal.rs; without one the
//! answer is [`DialogError::Unavailable`]). Other platforms have no dialog.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};

use tangram_i18n::{Text, t};

/// What to ask (the texts are read by the Windows dialogs and the Linux portal only).
#[derive(Debug, Clone)]
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub(crate) enum Ask {
    /// Files to upload (several).
    OpenFiles { title: Text },
    /// One folder (download target, or a folder to upload).
    Folder { title: Text, ok: Text },
    /// Where to save one file; the dialog asks itself before replacing an existing one (Windows; the GTK and
    /// KDE portal backends do the same).
    SaveAs { title: Text, name: String },
}

/// Why a dialog could not be shown.
#[derive(Debug, Clone)]
pub(crate) enum DialogError {
    /// There are no dialogs on this system yet.
    #[cfg_attr(windows, allow(dead_code))]
    Unavailable,
    /// The system said no (its own message).
    System(String),
}

impl DialogError {
    /// The message for the banner.
    pub(crate) fn text(&self) -> Text {
        match self {
            Self::Unavailable => t::dir::dlg_unavailable(),
            Self::System(detail) => t::dir::dlg_failed(detail.as_str()),
        }
    }
}

/// The chosen paths; empty if the dialog was cancelled. `Err`: the dialog could not be shown.
pub(crate) type Answer = Result<Vec<PathBuf>, DialogError>;

/// Show the dialog on a new thread; the answer arrives on the channel (`wake` repaints the UI).
pub(crate) fn show(ask: Ask, wake: impl Fn() + Send + 'static) -> Receiver<Answer> {
    let (tx, rx) = mpsc::channel();
    let owner = platform::foreground_owner();
    let spawned = std::thread::Builder::new()
        .name("tangram-file-dialog".into())
        .spawn(move || {
            let a = platform::run(&ask, owner);
            let _ = tx.send(a);
            wake();
        });
    if let Err(e) = spawned {
        let (tx, rx2) = mpsc::channel();
        let _ = tx.send(Err(DialogError::System(e.to_string())));
        return rx2;
    }
    rx
}

#[cfg(windows)]
mod platform {
    use super::{Answer, Ask, DialogError};
    use std::path::PathBuf;
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
        CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR,
        FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog, FileSaveDialog,
        IFileOpenDialog, IFileSaveDialog, IShellItem, SIGDN_FILESYSPATH,
    };
    use windows::core::{HRESULT, HSTRING};

    /// The foreground window if it belongs to this process (the window the menu was used in); as an integer so
    /// it can go to the dialog thread.
    pub(super) fn foreground_owner() -> isize {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, GetWindowThreadProcessId,
        };
        // SAFETY: plain queries without pointers to our memory except `pid`, which lives across the call.
        unsafe {
            let h = GetForegroundWindow();
            if h.is_null() {
                return 0;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, &mut pid);
            if pid == std::process::id() {
                h as isize
            } else {
                0
            }
        }
    }

    fn path_of(item: &IShellItem) -> windows::core::Result<PathBuf> {
        // SAFETY: the returned string is owned by us and freed with CoTaskMemFree after copying it.
        unsafe {
            let p = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let s = p.to_string();
            CoTaskMemFree(Some(p.0 as *const _));
            s.map(PathBuf::from)
                .map_err(|_| windows::core::Error::from_hresult(HRESULT(-1)))
        }
    }

    fn cancelled(e: &windows::core::Error) -> bool {
        e.code() == HRESULT::from_win32(ERROR_CANCELLED.0)
    }

    fn ask(ask: &Ask, owner: Option<HWND>) -> windows::core::Result<Vec<PathBuf>> {
        // SAFETY: COM calls on interfaces created on this thread (initialised as STA by the caller).
        unsafe {
            match ask {
                Ask::OpenFiles { title } => {
                    let d: IFileOpenDialog =
                        CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
                    d.SetOptions(
                        d.GetOptions()?
                            | FOS_ALLOWMULTISELECT
                            | FOS_FORCEFILESYSTEM
                            | FOS_FILEMUSTEXIST
                            | FOS_NOCHANGEDIR,
                    )?;
                    d.SetTitle(&HSTRING::from(title.resolve().as_str()))?;
                    d.Show(owner)?;
                    let items = d.GetResults()?;
                    let mut out = Vec::new();
                    for i in 0..items.GetCount()? {
                        out.push(path_of(&items.GetItemAt(i)?)?);
                    }
                    Ok(out)
                }
                Ask::Folder { title, ok } => {
                    let d: IFileOpenDialog =
                        CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
                    d.SetOptions(
                        d.GetOptions()?
                            | FOS_PICKFOLDERS
                            | FOS_FORCEFILESYSTEM
                            | FOS_PATHMUSTEXIST
                            | FOS_NOCHANGEDIR,
                    )?;
                    d.SetTitle(&HSTRING::from(title.resolve().as_str()))?;
                    d.SetOkButtonLabel(&HSTRING::from(ok.resolve().as_str()))?;
                    d.Show(owner)?;
                    Ok(vec![path_of(&d.GetResult()?)?])
                }
                Ask::SaveAs { title, name } => {
                    let d: IFileSaveDialog =
                        CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
                    d.SetOptions(
                        d.GetOptions()?
                            | FOS_OVERWRITEPROMPT
                            | FOS_FORCEFILESYSTEM
                            | FOS_PATHMUSTEXIST
                            | FOS_NOCHANGEDIR,
                    )?;
                    d.SetTitle(&HSTRING::from(title.resolve().as_str()))?;
                    d.SetFileName(&HSTRING::from(name.as_str()))?;
                    d.Show(owner)?;
                    Ok(vec![path_of(&d.GetResult()?)?])
                }
            }
        }
    }

    pub(super) fn run(a: &Ask, owner: isize) -> Answer {
        // SAFETY: initialises COM for this (new, dialog-only) thread; balanced by CoUninitialize below.
        let init =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if init.is_err() {
            return Err(DialogError::System(format!("COM: {init:?}")));
        }
        let owner = (owner != 0).then_some(HWND(owner as *mut _));
        let r = match ask(a, owner) {
            Ok(v) => Ok(v),
            Err(e) if cancelled(&e) => Ok(Vec::new()),
            Err(e) => Err(DialogError::System(e.message())),
        };
        // SAFETY: matches the successful CoInitializeEx of this thread; all interfaces are released above.
        unsafe { CoUninitialize() };
        r
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{Answer, Ask};

    /// Nothing is looked up on the UI thread: the dialog thread finds the active window itself (portal.rs).
    pub(super) fn foreground_owner() -> isize {
        0
    }

    pub(super) fn run(a: &Ask, _owner: isize) -> Answer {
        crate::portal::run(a, crate::portal::active_own_window())
    }
}

#[cfg(all(not(windows), not(target_os = "linux")))]
mod platform {
    use super::{Answer, Ask, DialogError};

    pub(super) fn foreground_owner() -> isize {
        0
    }

    pub(super) fn run(_a: &Ask, _owner: isize) -> Answer {
        Err(DialogError::Unavailable)
    }
}
