//! Safe DLL search for the whole process (Windows).
//!
//! Without this, a DLL that is loaded by bare name and is not in the system folder (wgpu's optional
//! `dxcompiler.dll`, for example) is searched in the current folder and in every folder of `PATH` –
//! places another user or a downloaded archive can put a DLL into (CWE-427). [`harden_dll_search`]
//! limits the search of every later `LoadLibrary`/`LoadLibraryEx` call of the process to the program's
//! own folder and the system folder. Child processes (shells) are not affected.

/// Limits the DLL search of this process to the program folder and `System32` (no current folder, no
/// `PATH`). Call it first thing in `main`, before any window, GPU or other library is used. Returns
/// whether the restriction is in place; on failure the current folder is at least taken out of the
/// search. Does nothing on other systems (they do not search the current folder).
pub fn harden_dll_search() -> bool {
    imp::harden()
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_APPLICATION_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
        SetDefaultDllDirectories, SetDllDirectoryW,
    };

    pub(super) fn harden() -> bool {
        // SAFETY: plain flag argument; the call only changes the loader's search path of this process.
        let ok = unsafe {
            SetDefaultDllDirectories(
                LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        } != 0;
        if !ok {
            // Fallback (should not happen on supported Windows versions): an empty DLL directory
            // removes the current folder from the standard search order.
            let empty: [u16; 1] = [0];
            // SAFETY: `empty` is a valid, NUL-terminated wide string that outlives the call.
            unsafe { SetDllDirectoryW(empty.as_ptr()) };
        }
        ok
    }
}

#[cfg(not(windows))]
mod imp {
    pub(super) fn harden() -> bool {
        true
    }
}
