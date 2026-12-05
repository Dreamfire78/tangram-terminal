//! Junction to a network target. Windows only.
#![cfg(windows)]

use super::*;

/// Creates a junction whose stored target is `target` (any text, e.g. `\??\UNC\srv\share`).
/// `mklink /J` refuses UNC targets, so the reparse point is written directly. The target is
/// never looked at: the test uses a server name that does not exist.
fn make_junction(dir: &std::path::Path, target: &str) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    std::fs::create_dir_all(dir)?;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let sub: Vec<u16> = target.encode_utf16().collect();
    let sub_bytes = u16::try_from(sub.len() * 2).map_err(|_| std::io::Error::other("long"))?;
    let mut buf: Vec<u8> = Vec::new();
    buf.extend_from_slice(&0xA000_0003u32.to_le_bytes());
    buf.extend_from_slice(&(8 + sub_bytes + 4).to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&sub_bytes.to_le_bytes());
    buf.extend_from_slice(&(sub_bytes + 2).to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    for c in &sub {
        buf.extend_from_slice(&c.to_le_bytes());
    }
    buf.extend_from_slice(&[0, 0, 0, 0]);
    // SAFETY: plain Win32 calls with valid buffers; the handle is closed below.
    unsafe {
        let h = CreateFileW(
            wide.as_ptr(),
            GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        let mut got = 0u32;
        let ok = DeviceIoControl(
            h,
            0x0009_00A4, // FSCTL_SET_REPARSE_POINT
            buf.as_ptr().cast(),
            buf.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut got,
            std::ptr::null_mut(),
        );
        let err = std::io::Error::last_os_error();
        CloseHandle(h);
        if ok == 0 {
            return Err(err);
        }
    }
    Ok(())
}

/// A local folder that is a junction to a UNC target asks like the UNC path. The server does
/// not exist: the test also shows that the target is never touched (that would take seconds
/// or fail loudly).
#[test]
fn junction_to_network_target_is_a_network_path() {
    let base = tangram_testutil::TestDir::new("junction");
    let to_net = base.join("to-net");
    let to_local = base.join("to-local");
    let made = make_junction(&to_net, r"\??\UNC\tangram-nonexistent-srv-junction\share");
    let made_local = make_junction(&to_local, &format!(r"\??\{}", base.display()));
    let drives = |p: &str| p.starts_with("Z:");
    let t = std::time::Instant::now();
    let net = to_net.to_string_lossy().into_owned();
    let sub = format!(r"{net}\sub\dir");
    let local = to_local.to_string_lossy().into_owned();
    let plain = base.to_string_lossy().into_owned();
    let r = (
        is_network(&net, &drives),
        is_network(&sub, &drives),
        is_network(&local, &drives),
        is_network(&plain, &drives),
    );
    let took = t.elapsed();
    let _ = std::fs::remove_dir(&to_net);
    let _ = std::fs::remove_dir(&to_local);
    made.unwrap();
    made_local.unwrap();
    assert_eq!(r, (true, true, false, false));
    assert!(took < std::time::Duration::from_secs(2), "{took:?}");
    // The folder asks for shell and widget origins, but never for a typed command.
    assert!(needs_question(Origin::ShellCwd, r.0));
    assert!(needs_question(Origin::Widget, r.0));
    assert!(!needs_question(Origin::Command, r.0));
}
