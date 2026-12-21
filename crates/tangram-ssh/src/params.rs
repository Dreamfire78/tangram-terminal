//! Input type for a connection: one fully resolved SSH host.
//!
//! `tangram-ssh` does not read `~/.ssh/config`. The caller (the app, with the resolver from `tangram-config`)
//! resolves a host the way OpenSSH would and hands over a [`HostParams`]. Field names follow the
//! OpenSSH keywords (`IdentityFile` → `identity_files`, `ServerAliveInterval` → `keepalive_interval`,
//! …) so the conversion is a plain field-by-field copy.
//!
//! [`HostParams::new`] fills in the same defaults as OpenSSH where that is sensible (port 22,
//! `~/.ssh/known_hosts`, the default identity files). Two defaults differ from OpenSSH on purpose:
//!
//! * `keepalive_interval` is 30 s (OpenSSH: 0 = off) so that hanging connections are detected
//!   (requirements 3: "Erkennung hängender Verbindungen"). Set it to zero to switch keepalives off.
//! * `connect_timeout` is 15 s (OpenSSH: system TCP timeout).

use std::path::PathBuf;
use std::time::Duration;

/// Default interval for keepalive messages (`ServerAliveInterval`).
pub const DEFAULT_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);
/// Default number of unanswered keepalives before the connection counts as dead
/// (`ServerAliveCountMax`, same as OpenSSH).
pub const DEFAULT_KEEPALIVE_COUNT_MAX: u32 = 3;
/// Default time a connection has to show any sign of life when it is checked after waking up or a network
/// change ([`HostParams::alive_check`]), used while `ServerAliveInterval` is not configured. Any byte from the
/// server counts. 30 s because after waking the network itself may need seconds (Wi-Fi, DHCP), and TCP retransmits a
/// packet lost meanwhile only after its backoff (about 10–20 s after an outage of about 10 s); a later network event
/// starts the time again. A false alarm would end a plain shell that might have survived, so the time is generous.
pub const DEFAULT_ALIVE_CHECK: Duration = Duration::from_secs(30);
/// Default timeout for TCP connect and the SSH handshake up to the host key (`ConnectTimeout`).
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Default key files (in `~/.ssh`) tried when no `IdentityFile` is configured, in OpenSSH order.
/// Security-key (`*_sk`) and DSA/XMSS keys are not supported by russh and therefore left out.
pub const DEFAULT_IDENTITY_NAMES: &[&str] = &["id_rsa", "id_ecdsa", "id_ed25519"];
/// Name of the Windows OpenSSH agent pipe.
pub const WINDOWS_AGENT_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";

/// One fully resolved SSH host (the target or a jump host).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostParams {
    /// Name the user picked (the `Host` alias from `~/.ssh/config` or the name in
    /// `connections.toml`). Shown in prompts and used to tell connections apart. May equal
    /// `hostname`.
    pub alias: String,
    /// Real host name or IP address to connect to (`HostName`).
    pub hostname: String,
    /// TCP port (`Port`), default 22.
    pub port: u16,
    /// Login name (`User`). Default: the local user name.
    pub user: String,
    /// Private key files to try, in order (`IdentityFile`). Missing files are skipped silently.
    /// **Empty** (default, nothing configured): the OpenSSH default keys
    /// [`DEFAULT_IDENTITY_NAMES`] in `default_identity_dir` are tried, like OpenSSH does.
    pub identity_files: Vec<PathBuf>,
    /// The entries of `identity_files` the user did not enter himself (team file, import). One that is not
    /// certainly on this computer (`tangram_base::netpath::is_plain_local`) is only opened after the user agreed
    /// ([`crate::PromptKind::ForeignKeyFile`], remembered by [`crate::KeyApprovals`]); before that nothing touches
    /// it, not even `<file>.pub`. Default: empty.
    pub foreign_identity_files: Vec<ForeignKeyFile>,
    /// Directory with the default keys used when `identity_files` is empty.
    /// `None`: `~/.ssh` of the current user.
    pub default_identity_dir: Option<PathBuf>,
    /// Only use keys from `identity_files`, also when the agent offers more (`IdentitiesOnly`).
    pub identities_only: bool,
    /// Which SSH agent to ask for keys (`IdentityAgent`).
    pub identity_agent: IdentityAgent,
    /// Jump hosts, first hop first (`ProxyJump a,b`). The `proxy_jump` field of the jump hosts
    /// themselves is ignored.
    pub proxy_jump: Vec<HostParams>,
    /// Order of authentication methods (`PreferredAuthentications`).
    /// Default: public key, keyboard-interactive, password.
    pub preferred_auth: Vec<AuthMethod>,
    /// `PubkeyAuthentication` (default `true`).
    pub pubkey_authentication: bool,
    /// `PasswordAuthentication` (default `true`).
    pub password_authentication: bool,
    /// `KbdInteractiveAuthentication` (default `true`).
    pub kbd_interactive_authentication: bool,
    /// How many times a password / passphrase is asked for before giving up
    /// (`NumberOfPasswordPrompts`, default 3).
    pub number_of_password_prompts: u32,
    /// Interval of keepalive messages when nothing arrives from the server
    /// (`ServerAliveInterval`). Zero switches keepalives off. Default 30 s.
    pub keepalive_interval: Duration,
    /// Unanswered keepalives before the connection is closed as "hanging"
    /// (`ServerAliveCountMax`, default 3).
    pub keepalive_count_max: u32,
    /// How long a connection has to show any sign of life when it is checked after waking up or a network
    /// change ([`crate::SshManager::check_alive`]); `None`: it is not checked. Default
    /// [`DEFAULT_ALIVE_CHECK`]; from the configuration see [`alive_check_for`].
    pub alive_check: Option<Duration>,
    /// Timeout for TCP connect and the SSH handshake up to the host key check
    /// (`ConnectTimeout`, default 15 s). Prompts are never subject to a timeout.
    pub connect_timeout: Duration,
    /// Files with known host keys of the user (`UserKnownHostsFile`). New keys are appended to
    /// the first file. Default: `~/.ssh/known_hosts`, `~/.ssh/known_hosts2`.
    pub user_known_hosts_files: Vec<PathBuf>,
    /// Known host files that are read but never changed, checked after `user_known_hosts_files`
    /// (in portable mode the shared `~/.ssh/known_hosts` files, while new keys go to the
    /// program's own file). A changed key found in one of them is not removed there: confirming
    /// the replacement records it in the first `user_known_hosts_files` entry
    /// ([`crate::known_hosts::record_replaced`]). When this list is not empty, the
    /// `global_known_hosts_files` are treated the same way. Default: empty.
    pub read_only_known_hosts_files: Vec<PathBuf>,
    /// System-wide known host files (`GlobalKnownHostsFile`), only read.
    /// Default: `%PROGRAMDATA%\ssh\ssh_known_hosts` (Windows) or `/etc/ssh/ssh_known_hosts`.
    pub global_known_hosts_files: Vec<PathBuf>,
    /// What to do with unknown host keys (`StrictHostKeyChecking`, default `Ask`).
    pub strict_host_key_checking: StrictHostKeyChecking,
    /// Write new known_hosts entries hashed (`HashKnownHosts`, default `false`).
    pub hash_known_hosts: bool,
    /// Name under which the host key is looked up and stored (`HostKeyAlias`).
    /// `None`: `hostname` (with `[host]:port` for ports other than 22).
    pub host_key_alias: Option<String>,
    /// Name of a named secret holding the login password. Tried before a
    /// remembered password and before asking; never overwritten. Only used when the manager
    /// has a secret store ([`crate::SshManager::set_secret_store`]).
    pub password_secret: Option<String>,
    /// Name of a named secret holding the passphrase of the key files (tried for every
    /// encrypted key file before a remembered passphrase and before asking).
    pub passphrase_secret: Option<String>,
}

/// The time of the check after waking up or a network change ([`HostParams::alive_check`]) from the
/// configuration: `interval` is `ServerAliveInterval` as configured (`None`: not set), `count_max` is
/// `ServerAliveCountMax`.
///
/// * not set: [`DEFAULT_ALIVE_CHECK`];
/// * `0`: no check (keepalives are off, as in OpenSSH);
/// * otherwise `interval × count_max`, the time after which OpenSSH gives a silent server up
///   (`ServerAliveCountMax 0` counts as 1: OpenSSH then gives up after the first unanswered interval).
pub fn alive_check_for(interval: Option<Duration>, count_max: u32) -> Option<Duration> {
    match interval {
        None => Some(DEFAULT_ALIVE_CHECK),
        Some(i) if i.is_zero() => None,
        Some(i) => Some(i.saturating_mul(count_max.max(1))),
    }
}

/// Where a key file comes from when the user did not enter it himself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyOrigin {
    /// A linked connection file (team file).
    TeamFile,
    /// An imported connection (MobaXterm, PuTTY, SuperPuTTY).
    Import,
}

/// A key file of [`HostParams::identity_files`] the user did not enter himself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignKeyFile {
    /// The file, as in `identity_files`.
    pub path: PathBuf,
    /// Who wrote it.
    pub origin: KeyOrigin,
}

/// Source of agent keys (`IdentityAgent`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum IdentityAgent {
    /// The platform default: `SSH_AUTH_SOCK` if set; on Windows otherwise the OpenSSH agent pipe
    /// `\\.\pipe\openssh-ssh-agent`.
    #[default]
    Default,
    /// Do not use an agent (`IdentityAgent none`).
    None,
    /// A specific agent: a named pipe path on Windows (`\\.\pipe\…`), a Unix socket path on Unix.
    Path(String),
}

/// An authentication method (`PreferredAuthentications`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AuthMethod {
    /// Keys from the agent and key files (`publickey`).
    PublicKey,
    /// Challenge-response, e.g. password or one-time code (`keyboard-interactive`).
    KeyboardInteractive,
    /// Plain password (`password`).
    Password,
}

impl AuthMethod {
    /// OpenSSH name of the method.
    pub fn as_str(self) -> &'static str {
        match self {
            AuthMethod::PublicKey => "publickey",
            AuthMethod::KeyboardInteractive => "keyboard-interactive",
            AuthMethod::Password => "password",
        }
    }

    /// Parses an OpenSSH method name (`publickey`, `keyboard-interactive`, `password`).
    pub fn parse(name: &str) -> Option<AuthMethod> {
        match name.trim().to_ascii_lowercase().as_str() {
            "publickey" => Some(AuthMethod::PublicKey),
            "keyboard-interactive" => Some(AuthMethod::KeyboardInteractive),
            "password" => Some(AuthMethod::Password),
            _ => None,
        }
    }
}

/// `StrictHostKeyChecking`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum StrictHostKeyChecking {
    /// Ask the user about unknown keys (`ask`, default).
    #[default]
    Ask,
    /// Reject unknown keys without asking (`yes`).
    Yes,
    /// Accept and store unknown keys without asking (`accept-new`).
    AcceptNew,
    /// Like `AcceptNew` (`no`/`off`). Changed keys are still rejected — unlike OpenSSH, which
    /// connects with restrictions.
    No,
}

impl HostParams {
    /// Parameters for `hostname` with the defaults described in the module documentation.
    /// `alias` is set to `hostname`; the user name is the local user.
    pub fn new(hostname: impl Into<String>) -> HostParams {
        let hostname = hostname.into();
        let ssh_dir = default_ssh_dir();
        let in_ssh_dir = |name: &str| ssh_dir.as_ref().map(|d| d.join(name));
        HostParams {
            alias: hostname.clone(),
            hostname,
            port: 22,
            user: local_user_name(),
            identity_files: Vec::new(),
            foreign_identity_files: Vec::new(),
            default_identity_dir: None,
            identities_only: false,
            identity_agent: IdentityAgent::Default,
            proxy_jump: Vec::new(),
            preferred_auth: vec![
                AuthMethod::PublicKey,
                AuthMethod::KeyboardInteractive,
                AuthMethod::Password,
            ],
            pubkey_authentication: true,
            password_authentication: true,
            kbd_interactive_authentication: true,
            number_of_password_prompts: 3,
            keepalive_interval: DEFAULT_KEEPALIVE_INTERVAL,
            keepalive_count_max: DEFAULT_KEEPALIVE_COUNT_MAX,
            alive_check: Some(DEFAULT_ALIVE_CHECK),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            user_known_hosts_files: ["known_hosts", "known_hosts2"]
                .iter()
                .filter_map(|n| in_ssh_dir(n))
                .collect(),
            read_only_known_hosts_files: Vec::new(),
            global_known_hosts_files: default_global_known_hosts(),
            strict_host_key_checking: StrictHostKeyChecking::Ask,
            hash_known_hosts: false,
            host_key_alias: None,
            password_secret: None,
            passphrase_secret: None,
        }
    }

    /// Short label for messages and prompts: `user@alias` plus `:port` when not 22; when the alias names
    /// another host, the real host follows in brackets (`user@web1 (10.0.0.5:2222)`).
    pub fn label(&self) -> String {
        let port = if self.port == 22 {
            String::new()
        } else {
            format!(":{}", self.port)
        };
        if same_host(&self.alias, &self.hostname) {
            format!("{}@{}{port}", self.user, self.alias)
        } else {
            format!("{}@{} ({}{port})", self.user, self.alias, self.hostname)
        }
    }

    /// Label for the host key question: always shows the real `hostname:port`, and the
    /// connection name in addition when it differs (`user@alias (hostname:port)`).
    pub fn endpoint_label(&self) -> String {
        if same_host(&self.alias, &self.hostname) {
            format!("{}@{}:{}", self.user, self.hostname, self.port)
        } else {
            format!(
                "{}@{} ({}:{})",
                self.user, self.alias, self.hostname, self.port
            )
        }
    }

    /// Key files that are actually tried: `identity_files`, or the OpenSSH default keys when it
    /// is empty.
    pub fn effective_identity_files(&self) -> Vec<PathBuf> {
        if !self.identity_files.is_empty() {
            return self.identity_files.clone();
        }
        let dir = self.default_identity_dir.clone().or_else(default_ssh_dir);
        match dir {
            Some(d) => DEFAULT_IDENTITY_NAMES.iter().map(|n| d.join(n)).collect(),
            None => Vec::new(),
        }
    }

    /// Who wrote the key file `path` when the user did not enter it himself (`None`: the user, or a default key).
    pub fn foreign_origin(&self, path: &std::path::Path) -> Option<KeyOrigin> {
        self.foreign_identity_files
            .iter()
            .find(|f| f.path == path)
            .map(|f| f.origin)
    }

    /// Whether an authentication method is switched on (`PubkeyAuthentication`, …).
    pub fn method_enabled(&self, method: AuthMethod) -> bool {
        match method {
            AuthMethod::PublicKey => self.pubkey_authentication,
            AuthMethod::KeyboardInteractive => self.kbd_interactive_authentication,
            AuthMethod::Password => self.password_authentication,
        }
    }
}

/// A connection name with the real host name in brackets when they differ (`web1 (10.0.0.5)`), else the name
/// alone: how dialogs name a host. Host names are compared without regard to case.
pub fn alias_with_host(alias: &str, hostname: &str) -> String {
    if same_host(alias, hostname) || hostname.is_empty() {
        alias.to_owned()
    } else {
        format!("{alias} ({hostname})")
    }
}

fn same_host(alias: &str, hostname: &str) -> bool {
    alias.eq_ignore_ascii_case(hostname)
}

/// `~/.ssh` of the current user, if the home directory is known.
pub fn default_ssh_dir() -> Option<PathBuf> {
    std::env::home_dir().map(|h| h.join(".ssh"))
}

fn default_global_known_hosts() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let base = std::env::var_os("PROGRAMDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        vec![base.join("ssh").join("ssh_known_hosts")]
    }
    #[cfg(unix)]
    {
        vec![
            PathBuf::from("/etc/ssh/ssh_known_hosts"),
            PathBuf::from("/etc/ssh/ssh_known_hosts2"),
        ]
    }
    #[cfg(not(any(windows, unix)))]
    {
        Vec::new()
    }
}

fn local_user_name() -> String {
    #[cfg(windows)]
    let var = "USERNAME";
    #[cfg(not(windows))]
    let var = "USER";
    std::env::var(var).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_follow_openssh() {
        let p = HostParams::new("example");
        assert_eq!(p.alias, "example");
        assert_eq!(p.port, 22);
        assert_eq!(
            p.preferred_auth,
            vec![
                AuthMethod::PublicKey,
                AuthMethod::KeyboardInteractive,
                AuthMethod::Password
            ]
        );
        assert_eq!(p.strict_host_key_checking, StrictHostKeyChecking::Ask);
        assert_eq!(p.keepalive_count_max, 3);
        assert_eq!(p.connect_timeout, Duration::from_secs(15));
        assert!(
            p.user_known_hosts_files
                .first()
                .is_some_and(|f| f.ends_with("known_hosts"))
        );
    }

    #[test]
    fn alive_check_follows_server_alive_settings() {
        let s = Duration::from_secs;
        // Not configured: the default, whatever the count says.
        assert_eq!(alive_check_for(None, 3), Some(s(30)));
        assert_eq!(alive_check_for(None, 7), Some(s(30)));
        assert_eq!(HostParams::new("h").alive_check, Some(s(30)));
        // Configured: interval × count, like OpenSSH.
        assert_eq!(alive_check_for(Some(s(15)), 3), Some(s(45)));
        assert_eq!(alive_check_for(Some(s(30)), 3), Some(s(90)));
        assert_eq!(alive_check_for(Some(s(5)), 1), Some(s(5)));
        assert_eq!(alive_check_for(Some(s(5)), 0), Some(s(5)));
        // `ServerAliveInterval 0`: never checked.
        assert_eq!(alive_check_for(Some(Duration::ZERO), 3), None);
        assert_eq!(alive_check_for(Some(Duration::ZERO), 0), None);
    }

    #[test]
    fn empty_identity_files_mean_default_keys() {
        let mut p = HostParams::new("h");
        assert!(p.identity_files.is_empty());
        p.default_identity_dir = Some(PathBuf::from("keys"));
        assert_eq!(
            p.effective_identity_files(),
            vec![
                PathBuf::from("keys").join("id_rsa"),
                PathBuf::from("keys").join("id_ecdsa"),
                PathBuf::from("keys").join("id_ed25519"),
            ]
        );
        p.identity_files = vec![PathBuf::from("mine")];
        assert_eq!(p.effective_identity_files(), vec![PathBuf::from("mine")]);
    }

    #[test]
    fn label_includes_non_default_port() {
        let mut p = HostParams::new("h");
        p.user = "u".into();
        assert_eq!(p.label(), "u@h");
        p.port = 2222;
        assert_eq!(p.label(), "u@h:2222");
        // An alias for another host: the real host follows.
        p.alias = "web1".into();
        p.hostname = "10.0.0.5".into();
        assert_eq!(p.label(), "u@web1 (10.0.0.5:2222)");
        p.port = 22;
        assert_eq!(p.label(), "u@web1 (10.0.0.5)");
        p.alias = "WEB1".into();
        p.hostname = "web1".into();
        assert_eq!(p.label(), "u@WEB1");
    }

    #[test]
    fn alias_with_host_only_when_different() {
        assert_eq!(alias_with_host("web1", "10.0.0.5"), "web1 (10.0.0.5)");
        assert_eq!(alias_with_host("web1", "web1"), "web1");
        assert_eq!(alias_with_host("Web1", "web1"), "Web1");
        assert_eq!(alias_with_host("web1", ""), "web1");
    }

    #[test]
    fn endpoint_label_shows_host_and_port() {
        let mut p = HostParams::new("m3test");
        p.user = "u".into();
        p.hostname = "127.0.0.1".into();
        p.port = 2222;
        assert_eq!(p.endpoint_label(), "u@m3test (127.0.0.1:2222)");
        p.alias = "127.0.0.1".into();
        assert_eq!(p.endpoint_label(), "u@127.0.0.1:2222");
    }

    #[test]
    fn auth_method_names_round_trip() {
        for m in [
            AuthMethod::PublicKey,
            AuthMethod::KeyboardInteractive,
            AuthMethod::Password,
        ] {
            assert_eq!(AuthMethod::parse(m.as_str()), Some(m));
        }
        assert_eq!(AuthMethod::parse("gssapi-with-mic"), None);
    }
}
