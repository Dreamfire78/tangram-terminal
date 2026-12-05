//! What the app passes to [`crate::RdpClient::connect`].

use std::time::Duration;

use crate::known_hosts::KnownHosts;
use crate::license::LicenseStore;

/// Which security protocols the client offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SecurityMode {
    /// NLA (CredSSP over TLS, NTLM only) or plain TLS with the server's graphical logon; the server picks
    /// (Windows picks NLA, xrdp TLS).
    #[default]
    NlaOrTls,
    /// NLA only: credentials are checked before the server creates a session.
    NlaOnly,
}

/// Desktop size in **physical** pixels of the block plus the monitor's scale factor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopSize {
    pub width: u16,
    pub height: u16,
    /// Monitor scale in percent (100 = no scaling, 150 = 150 %); clamped to 100..=500. Sent as desktop scale
    /// factor; the device scale factor is derived (100/140/180).
    pub scale_percent: u32,
}

impl DesktopSize {
    pub fn new(width: u16, height: u16, scale_percent: u32) -> Self {
        Self {
            width,
            height,
            scale_percent,
        }
    }

    pub(crate) fn scale(&self) -> u32 {
        self.scale_percent.clamp(100, 500)
    }

    /// MS-RDPBCGR: only 100, 140 and 180 are valid device scale factors.
    pub(crate) fn device_scale(&self) -> u32 {
        match self.scale() {
            0..=119 => 100,
            120..=159 => 140,
            _ => 180,
        }
    }

    /// Size for a Display Control request (MS-RDPEDISP 2.2.2.2.1: width even, both 200..=8192).
    pub(crate) fn for_display_control(&self) -> (u32, u32) {
        let w = u32::from(self.width).clamp(200, 8192) & !1;
        let h = u32::from(self.height).clamp(200, 8192);
        (w, h)
    }
}

/// A password that does not show up in `Debug` output and is wiped from memory when dropped.
#[derive(Clone, Default)]
pub struct Password(zeroize::Zeroizing<String>);

impl PartialEq for Password {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_str() == other.0.as_str()
    }
}

impl Eq for Password {}

impl Password {
    pub fn new(p: impl Into<String>) -> Self {
        Self(zeroize::Zeroizing::new(p.into()))
    }

    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Everything needed to open one session.
#[derive(Debug, Clone)]
pub struct ConnectOptions {
    /// Host name or IP address as the user entered it (also the key in the pin file).
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: Password,
    /// Windows domain (`None`: local account or `user@domain` in `user`).
    pub domain: Option<String>,
    pub size: DesktopSize,
    /// Windows keyboard layout id of the client (e.g. 0x0407 German); 0 lets the server choose.
    pub keyboard_layout: u32,
    pub security: SecurityMode,
    /// Name in the server's session list (at most 15 characters are sent).
    pub client_name: String,
    /// Offer RemoteFX in addition to the classic bitmap codecs (less bandwidth, slightly lossy).
    pub remotefx: bool,
    /// Send the user name in the X.224 cookie (`mstshash=`). It travels **unencrypted, before TLS**;
    /// only connection brokers need it. Off by default: an empty cookie is sent instead.
    pub user_name_cookie: bool,
    /// Open the text clipboard channel (`cliprdr`, text only). Off by default: the server then
    /// sees no clipboard channel at all and [`crate::RdpSession::offer_clipboard_text`] does nothing.
    pub clipboard: bool,
    /// Allow the legacy "Standard RDP Security" (RC4, no TLS) for servers that speak nothing else.
    /// Off by default: the client never offers it, and a server that answers with it ends the attempt with
    /// [`crate::DisconnectReason::StandardSecurityOnly`]. On: such a server gets a second connection, and before
    /// any credential is sent the session asks with [`crate::RdpEvent::LegacySecurity`] (answer with
    /// [`crate::RdpSession::answer_legacy_security`]). Ignored with [`SecurityMode::NlaOnly`].
    pub legacy_security: bool,
    /// Pinned certificates (`rdp_known_hosts.toml`).
    pub known_hosts: KnownHosts,
    /// RDS license cache (`rdp_licenses.toml`); `None`: no cache.
    pub licenses: Option<LicenseStore>,
    /// Limit for TCP connect (incl. resolving the name).
    pub connect_timeout: Duration,
    /// Limit for TLS handshake and for the connection sequence after the certificate decision.
    pub setup_timeout: Duration,
}

impl ConnectOptions {
    /// Options with defaults: port 3389, NLA or TLS, 1024×768 at 100 %, RemoteFX on, no cookie, no clipboard, no legacy
    /// security, no license cache, 15 s connect / 30 s setup timeout.
    pub fn new(
        host: impl Into<String>,
        user: impl Into<String>,
        password: Password,
        known_hosts: KnownHosts,
    ) -> Self {
        Self {
            host: host.into(),
            port: 3389,
            user: user.into(),
            password,
            domain: None,
            size: DesktopSize::new(1024, 768, 100),
            keyboard_layout: 0,
            security: SecurityMode::NlaOrTls,
            client_name: "tangram".into(),
            remotefx: true,
            user_name_cookie: false,
            clipboard: false,
            legacy_security: false,
            known_hosts,
            licenses: None,
            connect_timeout: Duration::from_secs(15),
            setup_timeout: Duration::from_secs(30),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_and_display_control_limits() {
        assert_eq!(
            DesktopSize::new(801, 100, 50).for_display_control(),
            (800, 200)
        );
        assert_eq!(
            DesktopSize::new(9000, 9000, 150).for_display_control(),
            (8192, 8192)
        );
        assert_eq!(DesktopSize::new(1, 1, 50).scale(), 100);
        assert_eq!(DesktopSize::new(1, 1, 150).device_scale(), 140);
        assert_eq!(DesktopSize::new(1, 1, 200).device_scale(), 180);
        assert_eq!(DesktopSize::new(1, 1, 100).device_scale(), 100);
    }

    #[test]
    fn password_is_redacted() {
        let o = ConnectOptions::new("h", "u", Password::new("geheim"), KnownHosts::new("x"));
        assert!(!format!("{o:?}").contains("geheim"));
    }
}
