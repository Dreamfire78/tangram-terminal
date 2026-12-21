//! NUL-terminated UTF-16 strings for Win32 calls, and back.

use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};

/// `s` as UTF-16 with a terminating NUL, for a `PCWSTR` parameter. Takes `&str`, `&OsStr` and `&Path` alike.
///
/// Win32 reads up to the first NUL, so a string with an embedded NUL arrives shortened.
pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// The text in a UTF-16 buffer filled by a Win32 call: up to the first NUL (or the whole buffer), invalid UTF-16
/// replaced by U+FFFD.
pub fn from_wide(buf: &[u16]) -> String {
    String::from_utf16_lossy(until_nul(buf))
}

/// Like [`from_wide`], but keeps invalid UTF-16 (for paths and names that need not be valid Unicode).
pub fn from_wide_os(buf: &[u16]) -> OsString {
    OsString::from_wide(until_nul(buf))
}

/// The text at a NUL-terminated UTF-16 pointer (invalid UTF-16 replaced by U+FFFD); empty for a null pointer.
///
/// # Safety
///
/// `p` is null or points to readable UTF-16 units up to and including a NUL, valid for the duration of the call.
pub unsafe fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    // SAFETY: the caller guarantees readable units up to the terminating NUL; we stop at the first NUL.
    while unsafe { *p.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: the `len` units before the NUL were just read, so they are readable.
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, len) })
}

fn until_nul(buf: &[u16]) -> &[u16] {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    &buf[..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn wide_appends_one_nul() {
        assert_eq!(wide(""), vec![0]);
        assert_eq!(wide("aä€"), vec![0x61, 0xe4, 0x20ac, 0]);
        assert_eq!(wide(Path::new(r"C:\x")), wide(r"C:\x"));
        assert_eq!(wide("😀").len(), 3);
    }

    #[test]
    fn from_wide_stops_at_the_first_nul() {
        assert_eq!(from_wide(&[0x61, 0x62, 0, 0x63]), "ab");
        assert_eq!(from_wide(&[0x61, 0x62]), "ab");
        assert_eq!(from_wide(&[]), "");
        assert_eq!(from_wide(&wide("Grüße")), "Grüße");
    }

    #[test]
    fn invalid_utf16_is_replaced_or_kept() {
        let lone = [0x61, 0xd800, 0];
        assert_eq!(from_wide(&lone), "a\u{fffd}");
        let os = from_wide_os(&lone);
        assert_eq!(os.encode_wide().collect::<Vec<_>>(), vec![0x61, 0xd800]);
    }

    #[test]
    fn from_wide_ptr_reads_up_to_the_nul() {
        let w = wide("Pfad\\Datei");
        // SAFETY: `w` is NUL-terminated and lives for the call.
        assert_eq!(unsafe { from_wide_ptr(w.as_ptr()) }, "Pfad\\Datei");
        // SAFETY: a null pointer is allowed.
        assert_eq!(unsafe { from_wide_ptr(std::ptr::null()) }, "");
    }
}
