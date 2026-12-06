//! Installed WSL distributions (Windows only; empty elsewhere).
//!
//! Read from the registry (`HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss`), only when
//! asked for - never at program start.

/// An installed WSL distribution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WslDistribution {
    /// `DistributionName`, e.g. `Ubuntu`.
    pub name: String,
    /// The default distribution of `wsl.exe`.
    pub is_default: bool,
}

impl WslDistribution {
    pub fn new(name: impl Into<String>, is_default: bool) -> Self {
        Self {
            name: name.into(),
            is_default,
        }
    }

    /// Program and arguments that open a shell in the user's home folder:
    /// `wsl.exe -d <name> --cd ~`.
    pub fn command(&self) -> (String, Vec<String>) {
        (
            "wsl.exe".to_string(),
            vec![
                "-d".to_string(),
                self.name.clone(),
                "--cd".to_string(),
                "~".to_string(),
            ],
        )
    }
}

/// Distributions used internally by Docker Desktop are not interactive shells.
#[cfg_attr(not(windows), allow(dead_code))]
fn is_internal(name: &str) -> bool {
    name.starts_with("docker-desktop")
}

/// Builds the list from registry data: `(subkey GUID, DistributionName)` pairs and the GUID of
/// `DefaultDistribution`. Sorted by name; internal distributions are left out.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn distributions_from(
    items: Vec<(String, String)>,
    default_guid: Option<&str>,
) -> Vec<WslDistribution> {
    let mut out: Vec<WslDistribution> = items
        .into_iter()
        .filter(|(_, name)| !name.is_empty() && !is_internal(name))
        .map(|(guid, name)| {
            let is_default = default_guid.is_some_and(|d| d.eq_ignore_ascii_case(&guid));
            WslDistribution { name, is_default }
        })
        .collect();
    out.sort_by_key(|d| d.name.to_lowercase());
    out
}

/// Lists the installed distributions. Empty if WSL is not installed (or not on Windows).
#[cfg(windows)]
pub fn list_wsl_distributions() -> Vec<WslDistribution> {
    registry::read()
}

/// Lists the installed distributions. Always empty off Windows.
#[cfg(not(windows))]
pub fn list_wsl_distributions() -> Vec<WslDistribution> {
    Vec::new()
}

#[cfg(windows)]
mod registry {
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW,
        RegOpenKeyExW,
    };

    use super::{WslDistribution, distributions_from};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn from_wide(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    /// Reads a `REG_SZ` value `name` of subkey `sub` below `key` (`sub` may be empty).
    fn read_string(key: HKEY, sub: &str, name: &str) -> Option<String> {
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
                key,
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
                key,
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

    pub(super) fn read() -> Vec<WslDistribution> {
        let path = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Lxss");
        let mut key: HKEY = null_mut();
        // SAFETY: `path` is NUL-terminated and `key` receives the opened handle.
        let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_READ, &mut key) };
        if rc != ERROR_SUCCESS {
            return Vec::new();
        }
        let default_guid = read_string(key, "", "DefaultDistribution");
        let mut items = Vec::new();
        for index in 0u32.. {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            // SAFETY: `name` has `len` writable UTF-16 units; unused out-parameters are null.
            let rc = unsafe {
                RegEnumKeyExW(
                    key,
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
            let guid = from_wide(&name);
            if let Some(dist) = read_string(key, &guid, "DistributionName") {
                items.push((guid, dist));
            }
        }
        // SAFETY: `key` was opened above and is closed exactly once.
        unsafe { RegCloseKey(key) };
        distributions_from(items, default_guid.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_sorted_list_with_default_and_skips_internal() {
        let items = vec![
            ("{B}".to_string(), "Ubuntu".to_string()),
            ("{A}".to_string(), "debian".to_string()),
            ("{C}".to_string(), "docker-desktop-data".to_string()),
            ("{D}".to_string(), String::new()),
        ];
        let l = distributions_from(items, Some("{b}"));
        assert_eq!(
            l,
            [
                WslDistribution::new("debian", false),
                WslDistribution::new("Ubuntu", true)
            ]
        );
    }

    #[test]
    fn start_command() {
        let (prog, args) = WslDistribution::new("Debian", false).command();
        assert_eq!(prog, "wsl.exe");
        assert_eq!(args, ["-d", "Debian", "--cd", "~"]);
    }

    #[test]
    fn listing_does_not_panic() {
        // The result depends on the machine; only the call itself is checked.
        let _ = list_wsl_distributions();
    }
}
