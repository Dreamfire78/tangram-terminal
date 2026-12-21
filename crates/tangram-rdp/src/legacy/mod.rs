//! Legacy "Standard RDP Security" (RC4, MS-RDPBCGR 5.3) for old servers without TLS.
//!
//! Only used with [`crate::ConnectOptions::legacy_security`]. IronRDP runs in its plain standard-security mode
//! (`ENCRYPTION_LEVEL_NONE`); this module adds the encryption around it at frame level:
//!
//! - outgoing MCS Connect Initial: the client's encryption method is filled in (128 bit only),
//! - incoming MCS Connect Response: server random and certificate are taken out and the security block is
//!   replaced by "none" for IronRDP; a server that selects less than 128 bit or level "low" is refused,
//! - after the channel join, before the Client Info PDU (which carries the password): the user's consent, then the
//!   Security Exchange PDU with the client random encrypted for the server's RSA key,
//! - afterwards every PDU in both directions is encrypted/decrypted and checked ([`frames`]), with key updates
//!   every 4096 packets ([`crypto`]).
//!
//! FIPS (Triple DES) is not supported; neither is a server that selects no encryption at all.

pub(crate) mod connect;
pub(crate) mod crypto;
pub(crate) mod frames;
pub(crate) mod server;
#[cfg(test)]
mod session_tests;
#[cfg(test)]
mod test_server;
#[cfg(test)]
mod vectors;

use crate::cert::Fingerprint;
use crate::known_hosts::PinKind;

/// Negotiated RC4 key strength.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyStrength {
    /// 40 bit (export grade; breakable within hours).
    Bits40,
    /// 56 bit (breakable).
    Bits56,
    /// 128 bit.
    Bits128,
}

impl KeyStrength {
    /// Key length in bits.
    pub fn bits(self) -> u16 {
        match self {
            Self::Bits40 => 40,
            Self::Bits56 => 56,
            Self::Bits128 => 128,
        }
    }
}

/// Encryption level the server selected (MS-RDPBCGR 5.4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LegacyLevel {
    /// Only client → server traffic is encrypted; the server's screen content travels **unencrypted**.
    Low,
    /// Both directions, with the strongest method both sides support.
    ClientCompatible,
    /// Both directions, 128 bit.
    High,
}

impl LegacyLevel {
    /// Whether server → client traffic is encrypted.
    pub fn server_to_client_encrypted(self) -> bool {
        !matches!(self, Self::Low)
    }
}

/// Where the server's RSA key came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ServerKeySource {
    /// Proprietary certificate (signed with a key that is public, so it proves nothing).
    Proprietary,
    /// X.509 certificate chain (issued by the server's license server; the chain is not checked).
    X509,
}

/// The pin that was stored for this host before (see [`LegacyPrompt::previous`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviousPin {
    /// SHA-256 over the RSA key that was pinned.
    pub fingerprint: Fingerprint,
    /// [`PinKind::Certificate`]: the host used TLS before and now offers only the legacy mode – a downgrade, possibly
    /// by an attacker in the network.
    pub kind: PinKind,
}

/// Asked before any credential leaves the client when the server only speaks Standard RDP Security
/// ([`crate::RdpEvent::LegacySecurity`], answer with [`crate::RdpSession::answer_legacy_security`]).
///
/// Only 128-bit RC4 with both directions encrypted gets here (anything weaker ends with
/// [`crate::DisconnectReason::LegacyWeakEncryption`] without a prompt); the prompt reports the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyPrompt {
    /// Host name or IP address as the user entered it.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// SHA-256 over the server's RSA public key (PKCS#1 `RSAPublicKey` DER of modulus and exponent; the same for
    /// proprietary and X.509 certificates).
    pub fingerprint: Fingerprint,
    /// Size of the server's RSA modulus in bits (512 is common and weak).
    pub key_bits: u32,
    /// Kind of certificate the server's key came in.
    pub source: ServerKeySource,
    /// RC4 key strength the server selected.
    pub strength: KeyStrength,
    /// Encryption level the server selected.
    pub level: LegacyLevel,
    /// The key equals the pinned RSA key of this host (an earlier "always"). The prompt still comes: whether a
    /// pinned key with this strength and level may continue without asking is the app's decision.
    pub pinned: bool,
    /// Set when a **different** key or a TLS certificate was pinned for this host (show both; only an explicit
    /// "trust the new key" continues).
    pub previous: Option<PreviousPin>,
}
