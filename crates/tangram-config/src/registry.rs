//! Reading the Windows registry below `HKEY_CURRENT_USER` (only reading; the tests write below a key of their
//! own). Shared by the WSL distribution list and the PuTTY sessions.

use std::ptr::null_mut;

use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW,
    RegGetValueW, RegOpenKeyExW,
};

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// An open key, closed when dropped.
pub(crate) struct Key(HKEY);

impl Key {
    /// Opens `path` below `HKEY_CURRENT_USER` for reading; `None` if it does not exist (or cannot be read).
    pub(crate) fn open_current_user(path: &str) -> Option<Self> {
        let path = wide(path);
        let mut key: HKEY = null_mut();
        // SAFETY: `path` is NUL-terminated and `key` receives the opened handle.
        let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_READ, &mut key) };
        (rc == ERROR_SUCCESS).then_some(Self(key))
    }

    /// The names of the subkeys, in the order of the registry.
    pub(crate) fn subkeys(&self) -> Vec<String> {
        let mut out = Vec::new();
        for index in 0u32.. {
            // A key name has at most 255 characters.
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            // SAFETY: `name` has `len` writable UTF-16 units; unused out-parameters are null.
            let rc = unsafe {
                RegEnumKeyExW(
                    self.0,
                    index,
                    name.as_mut_ptr(),
                    &mut len,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            if rc != ERROR_SUCCESS {
                break;
            }
            out.push(from_wide(&name));
        }
        out
    }

    /// A `REG_SZ` value `name` of subkey `sub` (`sub` may be empty: this key).
    pub(crate) fn string(&self, sub: &str, name: &str) -> Option<String> {
        let sub_w = wide(sub);
        let name_w = wide(name);
        let sub_ptr = if sub.is_empty() {
            std::ptr::null()
        } else {
            sub_w.as_ptr()
        };
        let mut size: u32 = 0;
        // SAFETY: all pointers refer to live, NUL-terminated buffers or are null as allowed.
        let rc = unsafe {
            RegGetValueW(
                self.0,
                sub_ptr,
                name_w.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                null_mut(),
                &mut size,
            )
        };
        if rc != ERROR_SUCCESS || size == 0 {
            return None;
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2) + 1];
        let mut size_bytes = (buf.len() * 2) as u32;
        // SAFETY: `buf` has `size_bytes` writable bytes.
        let rc = unsafe {
            RegGetValueW(
                self.0,
                sub_ptr,
                name_w.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size_bytes,
            )
        };
        (rc == ERROR_SUCCESS).then(|| from_wide(&buf))
    }

    /// A `REG_DWORD` value `name` of subkey `sub` (`sub` may be empty: this key).
    pub(crate) fn dword(&self, sub: &str, name: &str) -> Option<u32> {
        let sub_w = wide(sub);
        let name_w = wide(name);
        let sub_ptr = if sub.is_empty() {
            std::ptr::null()
        } else {
            sub_w.as_ptr()
        };
        let mut value: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: `value` has `size` writable bytes; the names are NUL-terminated or null.
        let rc = unsafe {
            RegGetValueW(
                self.0,
                sub_ptr,
                name_w.as_ptr(),
                RRF_RT_REG_DWORD,
                null_mut(),
                (&mut value as *mut u32).cast(),
                &mut size,
            )
        };
        (rc == ERROR_SUCCESS).then_some(value)
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the key was opened by `open_current_user` and is closed exactly once.
        unsafe { RegCloseKey(self.0) };
    }
}

/// Writing below a test key of `HKEY_CURRENT_USER` (tests only; removed with the guard).
#[cfg(test)]
pub(crate) mod testkey {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_DWORD, REG_SZ, RegDeleteKeyW, RegDeleteTreeW, RegSetKeyValueW,
    };

    use super::wide;

    /// A key `Software\TangramTest\<name>-<pid>` below `HKEY_CURRENT_USER`, deleted with everything below it on
    /// drop.
    pub(crate) struct TestKey {
        pub path: String,
    }

    impl TestKey {
        pub(crate) fn new(name: &str) -> Self {
            let path = format!(r"Software\TangramTest\{name}-{}", std::process::id());
            let k = Self { path };
            k.delete();
            k
        }

        /// Sets value `name` of subkey `sub` (created if needed).
        fn set(&self, sub: &str, name: &str, kind: u32, data: &[u8]) {
            let full = wide(&format!(r"{}\{sub}", self.path));
            let name = wide(name);
            // SAFETY: the strings are NUL-terminated, `data` is readable for its length.
            let rc = unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    full.as_ptr(),
                    name.as_ptr(),
                    kind,
                    data.as_ptr().cast(),
                    data.len() as u32,
                )
            };
            assert_eq!(rc, ERROR_SUCCESS, "set test value");
        }

        pub(crate) fn set_string(&self, sub: &str, name: &str, value: &str) {
            let bytes: Vec<u8> = wide(value).iter().flat_map(|u| u.to_le_bytes()).collect();
            self.set(sub, name, REG_SZ, &bytes);
        }

        pub(crate) fn set_dword(&self, sub: &str, name: &str, value: u32) {
            self.set(sub, name, REG_DWORD, &value.to_le_bytes());
        }

        fn delete(&self) {
            let path = wide(&self.path);
            // SAFETY: `path` is NUL-terminated; a missing key is fine.
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, path.as_ptr()) };
            let parent = wide(r"Software\TangramTest");
            // Removes the parent only if it is empty now (other tests may run in parallel).
            // SAFETY: as above.
            unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, parent.as_ptr()) };
        }
    }

    impl Drop for TestKey {
        fn drop(&mut self) {
            self.delete();
        }
    }
}
