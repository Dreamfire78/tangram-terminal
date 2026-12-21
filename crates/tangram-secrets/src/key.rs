//! Secret keys and their target names.

use crate::error::{NameProblem, Result, SecretError};

/// Win32 limit for generic target names (`CRED_MAX_GENERIC_TARGET_NAME_LENGTH`), in UTF-16 units.
pub const MAX_TARGET_UNITS: usize = 32767;
/// Maximum length of a named secret's name, in characters.
pub const MAX_NAME_CHARS: usize = 128;

const NAMED: &str = "secret:";
const SSH: &str = "ssh-password:";
const KEY: &str = "key-passphrase:";
const SUDO: &str = "sudo-password:";
const SU: &str = "su-password:";
const RDP: &str = "rdp-password:";
const VIA: &str = ":via:";

/// What a secret is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretKind {
    /// A user-managed named secret ([`SecretKey::Named`]).
    Named,
    /// The remembered SSH password of a connection.
    SshPassword,
    /// The remembered passphrase of a key file.
    KeyPassphrase,
    /// The remembered sudo password of a login user.
    SudoPassword,
    /// The remembered su password of a target user.
    SuPassword,
    /// The remembered password of an RDP connection.
    RdpPassword,
}

/// Identifies one secret.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SecretKey {
    /// User-managed named secret.
    Named(String),
    /// Remembered SSH password of a connection.
    SshPassword {
        /// Login name on the remote host.
        user: String,
        /// Host name or address of the SSH server, as typed in the connection.
        host: String,
        /// TCP port of the SSH server.
        port: u16,
    },
    /// Remembered passphrase of a key file (absolute path).
    KeyPassphrase {
        /// Absolute path of the private key file.
        path: String,
    },
    /// Remembered sudo password: the password of the login user
    /// `login` on `host:port`, the same for every target user. Never shared with
    /// [`SecretKey::SshPassword`], even if both are the same password.
    SudoPassword {
        /// Login user whose password this is.
        login: String,
        /// Host name or address of the SSH server.
        host: String,
        /// TCP port of the SSH server.
        port: u16,
    },
    /// Remembered su password: the password of the target user `target` on
    /// `host:port`, used only when logged in as `login` there.
    SuPassword {
        /// User that `su` switches to; the password is theirs.
        target: String,
        /// Host name or address of the SSH server.
        host: String,
        /// TCP port of the SSH server.
        port: u16,
        /// Login user under which `su` is used.
        login: String,
    },
    /// Remembered password of the RDP connection called `name` in `connections.toml` (the
    /// name is the key, so renaming or deleting the connection moves or removes the secret).
    RdpPassword {
        /// Name of the connection in `connections.toml`.
        name: String,
    },
}

impl SecretKey {
    /// The [`SecretKind`] that matches this key's variant.
    pub fn kind(&self) -> SecretKind {
        match self {
            Self::Named(_) => SecretKind::Named,
            Self::SshPassword { .. } => SecretKind::SshPassword,
            Self::KeyPassphrase { .. } => SecretKind::KeyPassphrase,
            Self::SudoPassword { .. } => SecretKind::SudoPassword,
            Self::SuPassword { .. } => SecretKind::SuPassword,
            Self::RdpPassword { .. } => SecretKind::RdpPassword,
        }
    }

    /// Checks the key for acceptability (name rules, target name length).
    pub fn validate(&self, prefix: &str) -> Result<()> {
        if let Self::Named(name) | Self::RdpPassword { name } = self {
            validate_name(name)?;
        }
        if self.target_name(prefix).encode_utf16().count() > MAX_TARGET_UNITS {
            return Err(SecretError::KeyTooLong);
        }
        Ok(())
    }

    /// Target name in the store, e.g. `tangram:secret:Name`.
    pub fn target_name(&self, prefix: &str) -> String {
        match self {
            Self::Named(n) => format!("{prefix}{NAMED}{n}"),
            Self::SshPassword { user, host, port } => {
                format!("{prefix}{SSH}{user}@{host}:{port}")
            }
            Self::KeyPassphrase { path } => format!("{prefix}{KEY}{path}"),
            Self::SudoPassword { login, host, port } => {
                format!("{prefix}{SUDO}{login}@{host}:{port}")
            }
            Self::SuPassword {
                target,
                host,
                port,
                login,
            } => format!("{prefix}{SU}{target}@{host}:{port}{VIA}{login}"),
            Self::RdpPassword { name } => format!("{prefix}{RDP}{name}"),
        }
    }

    /// Reverse of [`target_name`](Self::target_name); `None` for foreign or malformed names.
    pub fn parse_target(prefix: &str, target: &str) -> Option<Self> {
        let rest = target.strip_prefix(prefix)?;
        if let Some(n) = rest.strip_prefix(NAMED) {
            return Some(Self::Named(n.to_owned()));
        }
        if let Some(n) = rest.strip_prefix(RDP) {
            return Some(Self::RdpPassword { name: n.to_owned() });
        }
        if let Some(r) = rest.strip_prefix(SSH) {
            let (user, host, port) = user_host_port(r)?;
            return Some(Self::SshPassword { user, host, port });
        }
        if let Some(r) = rest.strip_prefix(SUDO) {
            let (login, host, port) = user_host_port(r)?;
            return Some(Self::SudoPassword { login, host, port });
        }
        if let Some(r) = rest.strip_prefix(SU) {
            // Login names never contain `:`, so the last `:via:` is the separator.
            let (r, login) = r.rsplit_once(VIA)?;
            if login.is_empty() {
                return None;
            }
            let (target, host, port) = user_host_port(r)?;
            return Some(Self::SuPassword {
                target,
                host,
                port,
                login: login.to_owned(),
            });
        }
        rest.strip_prefix(KEY)
            .map(|p| Self::KeyPassphrase { path: p.to_owned() })
    }
}

/// `<user>@<host>:<port>`: the user may contain `@`, the host `:` (IPv6), the port is last.
fn user_host_port(s: &str) -> Option<(String, String, u16)> {
    let (user_host, port) = s.rsplit_once(':')?;
    let port: u16 = port.parse().ok()?;
    let (user, host) = user_host.rsplit_once('@')?;
    Some((user.to_owned(), host.to_owned(), port))
}

/// Rules for named secrets: not empty, at most [`MAX_NAME_CHARS`], no control characters.
pub fn validate_name(name: &str) -> Result<()> {
    if name.trim().is_empty() {
        return Err(SecretError::InvalidName(NameProblem::Empty));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(SecretError::InvalidName(NameProblem::TooLong {
            max: MAX_NAME_CHARS,
        }));
    }
    if name.chars().any(char::is_control) {
        return Err(SecretError::InvalidName(NameProblem::ControlChars));
    }
    Ok(())
}

/// Checks a prefix given by a test: the production prefix `tangram:` is refused so that tests can never
/// touch the user's entries; also empty ones, wildcards and control characters.
pub(crate) fn check_test_prefix(prefix: &str) -> Result<()> {
    let bad = prefix.is_empty()
        || prefix == "tangram:"
        || prefix.contains('*')
        || prefix.chars().any(char::is_control);
    if bad {
        return Err(SecretError::InvalidName(NameProblem::BadPrefix));
    }
    Ok(())
}

/// Default target prefix: `tangram:`, or `tangram-dev-<8 hex>:` when `TANGRAM_HOME` is set.
pub fn default_prefix() -> String {
    prefix_for_home(std::env::var_os("TANGRAM_HOME").as_deref())
}

pub(crate) fn prefix_for_home(home: Option<&std::ffi::OsStr>) -> String {
    match home {
        Some(h) if !h.is_empty() => {
            format!("tangram-dev-{:08x}:", fnv1a(h.to_string_lossy().as_bytes()))
        }
        _ => "tangram:".to_owned(),
    }
}

/// 32-bit FNV-1a (stable, no dependency).
fn fnv1a(data: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in data {
        h ^= u32::from(*b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    const P: &str = "tangram:";

    #[test]
    fn target_names() {
        assert_eq!(
            SecretKey::Named("Prod DB".into()).target_name(P),
            "tangram:secret:Prod DB"
        );
        let k = SecretKey::SshPassword {
            user: "root".into(),
            host: "10.0.0.1".into(),
            port: 22,
        };
        assert_eq!(k.target_name(P), "tangram:ssh-password:root@10.0.0.1:22");
        let k = SecretKey::KeyPassphrase {
            path: r"C:\Users\x\.ssh\id_ed25519".into(),
        };
        assert_eq!(
            k.target_name(P),
            r"tangram:key-passphrase:C:\Users\x\.ssh\id_ed25519"
        );
        // The remembered sudo password.
        let k = SecretKey::SudoPassword {
            login: "alice".into(),
            host: "web.example".into(),
            port: 22,
        };
        assert_eq!(
            k.target_name(P),
            "tangram:sudo-password:alice@web.example:22"
        );
        assert_eq!(k.kind(), SecretKind::SudoPassword);
        let k = SecretKey::SuPassword {
            target: "root".into(),
            host: "web.example".into(),
            port: 2222,
            login: "alice".into(),
        };
        assert_eq!(
            k.target_name(P),
            "tangram:su-password:root@web.example:2222:via:alice"
        );
        assert_eq!(k.kind(), SecretKind::SuPassword);
    }

    #[test]
    fn rdp_password_key() {
        let k = SecretKey::RdpPassword {
            name: "Büro-PC".into(),
        };
        assert_eq!(k.target_name(P), "tangram:rdp-password:Büro-PC");
        assert_eq!(k.kind(), SecretKind::RdpPassword);
        assert_eq!(SecretKey::parse_target(P, &k.target_name(P)), Some(k));
        assert!(
            SecretKey::RdpPassword { name: "".into() }
                .validate(P)
                .is_err()
        );
    }

    #[test]
    fn sudo_and_ssh_passwords_are_separate_entries() {
        let ssh = SecretKey::SshPassword {
            user: "alice".into(),
            host: "h".into(),
            port: 22,
        };
        let sudo = SecretKey::SudoPassword {
            login: "alice".into(),
            host: "h".into(),
            port: 22,
        };
        assert_ne!(ssh.target_name(P), sudo.target_name(P));
        assert_eq!(SecretKey::parse_target(P, &sudo.target_name(P)), Some(sudo));
        assert_eq!(SecretKey::parse_target(P, &ssh.target_name(P)), Some(ssh));
    }

    #[test]
    fn roundtrip_with_special_characters() {
        let keys = [
            SecretKey::Named("Ünï:cödé @ *x*".into()),
            SecretKey::Named("a:b:c".into()),
            SecretKey::SshPassword {
                user: "me@corp.example".into(),
                host: "host:with:colons".into(),
                port: 65535,
            },
            SecretKey::SshPassword {
                user: "u".into(),
                host: "h".into(),
                port: 0,
            },
            SecretKey::KeyPassphrase {
                path: r"C:\a b\ü:x".into(),
            },
            SecretKey::SudoPassword {
                login: "me@corp.example".into(),
                host: "::1".into(),
                port: 22,
            },
            SecretKey::SuPassword {
                target: "admin@corp.example".into(),
                host: "fe80::1:2".into(),
                port: 2222,
                login: "me".into(),
            },
            SecretKey::SuPassword {
                target: r"CORP\Admin".into(),
                host: "web".into(),
                port: 22,
                login: "u".into(),
            },
        ];
        for k in keys {
            let t = k.target_name(P);
            assert_eq!(SecretKey::parse_target(P, &t), Some(k));
        }
    }

    #[test]
    fn parse_rejects_foreign_and_malformed() {
        assert_eq!(SecretKey::parse_target(P, "other:secret:x"), None);
        assert_eq!(SecretKey::parse_target(P, "tangram:unknown:x"), None);
        assert_eq!(
            SecretKey::parse_target(P, "tangram:ssh-password:nohost"),
            None
        );
        assert_eq!(
            SecretKey::parse_target(P, "tangram:ssh-password:u@h:99999"),
            None
        );
        assert_eq!(
            SecretKey::parse_target(P, "tangram:ssh-password:uh:22"),
            None
        );
        assert_eq!(
            SecretKey::parse_target(P, "tangram:su-password:root@h:22"),
            None,
            "no login"
        );
        assert_eq!(
            SecretKey::parse_target(P, "tangram:su-password:root@h:22:via:"),
            None
        );
        assert_eq!(
            SecretKey::parse_target(P, "tangram:sudo-password:h:22"),
            None
        );
        // A dev prefix must not parse production entries.
        assert_eq!(
            SecretKey::parse_target("tangram-dev-00000000:", "tangram:secret:x"),
            None
        );
    }

    #[test]
    fn name_rules() {
        assert!(validate_name("ok").is_ok());
        assert!(validate_name("").is_err());
        assert!(validate_name("   ").is_err());
        assert!(validate_name("a\nb").is_err());
        assert!(validate_name("a\0b").is_err());
        assert!(validate_name(&"x".repeat(MAX_NAME_CHARS)).is_ok());
        assert!(validate_name(&"x".repeat(MAX_NAME_CHARS + 1)).is_err());
        assert!(validate_name(&"ü".repeat(MAX_NAME_CHARS)).is_ok());
    }

    #[test]
    fn target_length_limit() {
        let ok = SecretKey::KeyPassphrase {
            path: "x".repeat(MAX_TARGET_UNITS - (P.len() + KEY.len())),
        };
        assert!(ok.validate(P).is_ok());
        let long = SecretKey::KeyPassphrase {
            path: "x".repeat(MAX_TARGET_UNITS),
        };
        assert_eq!(long.validate(P), Err(SecretError::KeyTooLong));
    }

    #[test]
    fn prefix_selection() {
        assert_eq!(prefix_for_home(None), "tangram:");
        assert_eq!(prefix_for_home(Some("".as_ref())), "tangram:");
        let a = prefix_for_home(Some(r"C:\x".as_ref()));
        assert!(a.starts_with("tangram-dev-") && a.ends_with(':'));
        assert_eq!(a.len(), "tangram-dev-".len() + 8 + 1);
        assert_eq!(a, prefix_for_home(Some(r"C:\x".as_ref())));
        assert_ne!(a, prefix_for_home(Some(r"C:\y".as_ref())));
    }

    #[test]
    fn fnv_known_values() {
        assert_eq!(fnv1a(b""), 0x811c_9dc5);
        assert_eq!(fnv1a(b"a"), 0xe40c_292c);
    }
}
