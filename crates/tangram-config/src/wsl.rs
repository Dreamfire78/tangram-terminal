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
    /// A distribution called `name`; `is_default` marks the default of `wsl.exe`.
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
    use super::{WslDistribution, distributions_from};
    use crate::registry::Key;

    pub(super) fn read() -> Vec<WslDistribution> {
        let Some(key) =
            Key::open_current_user("Software\\Microsoft\\Windows\\CurrentVersion\\Lxss")
        else {
            return Vec::new();
        };
        let default_guid = key.string("", "DefaultDistribution");
        let items = key
            .subkeys()
            .into_iter()
            .filter_map(|guid| {
                let dist = key.string(&guid, "DistributionName")?;
                Some((guid, dist))
            })
            .collect();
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
