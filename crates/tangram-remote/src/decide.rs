//! What to do after looking at the target: one pure function over the connection's settings, the probe and the
//! helpers this program carries (decision table).

use crate::embedded::{Catalog, normalize_arch};
use crate::issue::Unsupported;
use crate::script::Probe;
use crate::state::{HelperPolicy, InstallPolicy, UpdatePolicy};

/// What to do about the helper on a connection after checking the target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// "Never" for this connection.
    Off,
    /// Nothing can be offered (shown only in views).
    Unsupported(Unsupported),
    /// The installed helper is current (or cannot be compared): use it, start on demand.
    Use,
    /// Ask the user first. `update`: a different version is installed.
    Ask {
        /// `true`: a different version is installed; `false`: none is.
        update: bool,
    },
    /// Install (`update == false`) or replace (`update == true`) without asking, with a short message.
    Auto {
        /// `true`: replace a different version; `false`: install the first one.
        update: bool,
    },
    /// A different version is installed, but a session daemon of another protocol generation runs: keep
    /// using the installed helper (its sessions stay reachable) and tell the user once; ask or update at a later
    /// connect when that daemon has ended.
    Defer,
}

/// The decision table:
///
/// | setting | target | installed | result |
/// |---|---|---|---|
/// | never | – | – | `Off` |
/// | – | not Linux / no build for the architecture | – | `Unsupported` |
/// | – | no build in this program | executable file | `Use` (the handshake decides) |
/// | – | | same SHA-256 | `Use` |
/// | – | | different (executable), a session daemon of another generation runs | `Defer` |
/// | allowed + auto | | none or different | `Auto` |
/// | ask, or allowed + ask | | none or different | `Ask` |
///
/// A current helper is used even without recorded consent: it is this program's own file in its own folder,
/// installed earlier by a Tangram. A *different* version is only replaced automatically after consent.
pub fn decide(policy: HelperPolicy, probe: &Probe, catalog: &Catalog) -> Decision {
    if policy.install == InstallPolicy::Never {
        return Decision::Off;
    }
    if probe.os != "Linux" {
        return Decision::Unsupported(Unsupported::NotLinux {
            os: probe.os.clone(),
        });
    }
    let installed = probe.installed.as_ref();
    let Some(bin) = catalog.for_arch(&probe.arch) else {
        if installed.is_some_and(|i| i.executable) {
            return Decision::Use;
        }
        let arch = probe.arch.clone();
        return Decision::Unsupported(if normalize_arch(&probe.arch).is_none() {
            Unsupported::UnknownArch { arch }
        } else {
            Unsupported::NotBuilt { arch }
        });
    };
    let update = match installed {
        Some(i) if i.matches(bin.sha256(), bin.len()) => return Decision::Use,
        Some(i) if i.executable && probe.daemons.iter().any(|g| *g != bin.session_generation) => {
            return Decision::Defer;
        }
        Some(_) => true,
        None => false,
    };
    match (policy.install, policy.update) {
        (InstallPolicy::Allowed, UpdatePolicy::Auto) => Decision::Auto { update },
        _ => Decision::Ask { update },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embedded::HelperBinary;
    use crate::script::Installed;

    fn catalog() -> Catalog {
        Catalog::new(vec![HelperBinary::new("x86_64", b"helper-x64")])
    }

    fn probe(os: &str, arch: &str, installed: Option<Installed>) -> Probe {
        Probe {
            os: os.into(),
            arch: arch.into(),
            installed,
            daemons: Vec::new(),
        }
    }

    fn same() -> Installed {
        let c = catalog();
        let b = c.for_arch("x86_64").unwrap();
        Installed {
            size: Some(b.len()),
            sha256: Some(b.sha256().to_owned()),
            mark: None,
            executable: true,
        }
    }

    fn other() -> Installed {
        Installed {
            sha256: Some("0".repeat(64)),
            ..same()
        }
    }

    fn pol(install: InstallPolicy, update: UpdatePolicy) -> HelperPolicy {
        HelperPolicy { install, update }
    }

    #[test]
    fn decision_table() {
        use InstallPolicy::*;
        use UpdatePolicy::Ask as UAsk;
        use UpdatePolicy::Auto;
        let c = catalog();
        let lin = |i| probe("Linux", "x86_64", i);
        let cases: Vec<(HelperPolicy, Probe, Decision)> = vec![
            (pol(Never, Auto), lin(None), Decision::Off),
            (pol(Never, Auto), lin(Some(same())), Decision::Off),
            // Missing.
            (pol(Ask, Auto), lin(None), Decision::Ask { update: false }),
            (pol(Ask, UAsk), lin(None), Decision::Ask { update: false }),
            (
                pol(Allowed, Auto),
                lin(None),
                Decision::Auto { update: false },
            ),
            (
                pol(Allowed, UAsk),
                lin(None),
                Decision::Ask { update: false },
            ),
            // Current.
            (pol(Ask, Auto), lin(Some(same())), Decision::Use),
            (pol(Allowed, UAsk), lin(Some(same())), Decision::Use),
            // Different version.
            (
                pol(Ask, Auto),
                lin(Some(other())),
                Decision::Ask { update: true },
            ),
            (
                pol(Allowed, Auto),
                lin(Some(other())),
                Decision::Auto { update: true },
            ),
            (
                pol(Allowed, UAsk),
                lin(Some(other())),
                Decision::Ask { update: true },
            ),
        ];
        for (p, pr, want) in cases {
            assert_eq!(decide(p, &pr, &c), want, "{p:?} {pr:?}");
        }
    }

    /// An update waits while a daemon of another session generation runs; one of the own generation (the
    /// new helper talks to it) or a missing/broken installed helper does not hold it back.
    #[test]
    fn update_waits_for_a_daemon_of_another_generation() {
        use InstallPolicy::*;
        let c = catalog();
        let g = tangram_proto::session::SESSION_GENERATION;
        let with = |inst: Option<Installed>, daemons: Vec<u16>| Probe {
            daemons,
            ..probe("Linux", "x86_64", inst)
        };
        for p in [
            pol(Allowed, UpdatePolicy::Auto),
            pol(Allowed, UpdatePolicy::Ask),
            pol(Ask, UpdatePolicy::Auto),
        ] {
            assert_eq!(
                decide(p, &with(Some(other()), vec![g + 1]), &c),
                Decision::Defer
            );
            assert_eq!(
                decide(p, &with(Some(other()), vec![g, g + 1]), &c),
                Decision::Defer
            );
            assert_ne!(
                decide(p, &with(Some(other()), vec![g]), &c),
                Decision::Defer
            );
            // Current helper: nothing to update.
            assert_eq!(
                decide(p, &with(Some(same()), vec![g + 1]), &c),
                Decision::Use
            );
            // No usable helper installed: nothing to keep, install.
            let broken = Installed {
                executable: false,
                ..other()
            };
            assert_ne!(
                decide(p, &with(Some(broken), vec![g + 1]), &c),
                Decision::Defer
            );
            assert_ne!(decide(p, &with(None, vec![g + 1]), &c), Decision::Defer);
        }
        // The catalog's binary of another generation: the running daemon of this build's generation holds it back.
        let c2 = Catalog::new(vec![
            HelperBinary::new("x86_64", b"helper-x64").with_session_generation(g + 1),
        ]);
        assert_eq!(
            decide(
                pol(Allowed, UpdatePolicy::Auto),
                &with(Some(other()), vec![g]),
                &c2
            ),
            Decision::Defer
        );
        assert_eq!(
            decide(
                pol(Never, UpdatePolicy::Auto),
                &with(Some(other()), vec![g + 1]),
                &c
            ),
            Decision::Off
        );
    }

    #[test]
    fn unsupported_targets_are_not_offered() {
        let c = catalog();
        let p = pol(InstallPolicy::Allowed, UpdatePolicy::Auto);
        for pr in [
            probe("Darwin", "arm64", None),
            probe("FreeBSD", "amd64", None),
            probe("", "", None),
            probe("Linux", "armv7l", None),
            probe("Linux", "aarch64", None), // no build in this catalog
        ] {
            assert!(
                matches!(decide(p, &pr, &c), Decision::Unsupported(_)),
                "{pr:?}"
            );
        }
        let t = match decide(p, &probe("Linux", "aarch64", None), &c) {
            Decision::Unsupported(t) => t,
            d => panic!("{d:?}"),
        };
        assert_eq!(
            t,
            Unsupported::NotBuilt {
                arch: "aarch64".into()
            }
        );
        let t = match decide(p, &probe("Darwin", "arm64", None), &c) {
            Decision::Unsupported(t) => t,
            d => panic!("{d:?}"),
        };
        assert_eq!(
            t,
            Unsupported::NotLinux {
                os: "Darwin".into()
            }
        );
        let t = match decide(p, &probe("Linux", "armv7l", None), &c) {
            Decision::Unsupported(t) => t,
            d => panic!("{d:?}"),
        };
        assert_eq!(
            t,
            Unsupported::UnknownArch {
                arch: "armv7l".into()
            }
        );
        // Empty program (no helper built in): nothing offered, an installed helper is still used.
        let empty = Catalog::default();
        assert!(matches!(
            decide(p, &probe("Linux", "x86_64", None), &empty),
            Decision::Unsupported(_)
        ));
        assert_eq!(
            decide(p, &probe("Linux", "x86_64", Some(other())), &empty),
            Decision::Use
        );
    }

    #[test]
    fn not_executable_or_unknown_counts_as_different() {
        let c = catalog();
        let p = pol(InstallPolicy::Ask, UpdatePolicy::Auto);
        let mut i = same();
        i.executable = false;
        assert_eq!(
            decide(p, &probe("Linux", "x86_64", Some(i)), &c),
            Decision::Ask { update: true }
        );
        let unknown = Installed {
            size: Some(3),
            executable: true,
            ..Installed::default()
        };
        assert_eq!(
            decide(p, &probe("Linux", "x86_64", Some(unknown)), &c),
            Decision::Ask { update: true }
        );
    }
}
