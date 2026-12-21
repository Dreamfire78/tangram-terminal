//! `harden_dll_search` (SC-02): a DLL in the current folder is no longer loaded by bare name.
//!
//! Its own test binary (= its own process) with a single test: the restriction and the current folder
//! are process-wide.

#[cfg(windows)]
#[test]
fn a_dll_in_the_current_folder_is_not_loaded_after_hardening() {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{ERROR_MOD_NOT_FOUND, FreeLibrary, GetLastError};
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryExW;

    fn load(name: &str) -> Result<(), u32> {
        let wide: Vec<u16> = std::ffi::OsStr::new(name)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide` is NUL-terminated and outlives the call; the module is freed right away.
        let h = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), 0) };
        if h.is_null() {
            // SAFETY: no other call in between.
            return Err(unsafe { GetLastError() });
        }
        // SAFETY: `h` was returned by `LoadLibraryExW` above.
        unsafe { FreeLibrary(h) };
        Ok(())
    }

    // A harmless system DLL under a name that exists nowhere else, in a fresh folder that becomes the
    // current folder (the planted DLL of the attack).
    let system = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap();
    let dir = std::env::temp_dir().join(format!("tangram-dllsearch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let name = "tangram-dllsearch-probe.dll";
    std::fs::copy(system.join("System32").join("version.dll"), dir.join(name)).unwrap();
    std::env::set_current_dir(&dir).unwrap();

    // Before: the standard search order finds it in the current folder.
    assert_eq!(load(name), Ok(()), "the probe must load before hardening");

    assert!(tangram_sys::harden_dll_search());
    assert_eq!(load(name), Err(ERROR_MOD_NOT_FOUND));
    // System DLLs are still found by name.
    assert_eq!(load("version.dll"), Ok(()));

    std::env::set_current_dir(std::env::temp_dir()).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
