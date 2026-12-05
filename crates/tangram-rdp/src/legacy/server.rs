//! What the server sends in its security block (MS-RDPBCGR 2.2.1.4.3) and the client's answer, the Security
//! Exchange PDU (2.2.1.10, 5.3.4).

use std::borrow::Cow;

use ironrdp_core::ReadCursor;
use ironrdp_pdu::gcc::{EncryptionLevel, EncryptionMethod, ServerSecurityData};
use ironrdp_pdu::mcs::SendDataRequest;
use ironrdp_pdu::rdp::server_license::ServerCertificate;
use ironrdp_pdu::rdp::server_license::cert::CertificateType;
use ironrdp_pdu::x224::X224;
use rsa::BoxedUint;
use rsa::pkcs1::der::{Decode as _, Encode as _};
use rsa::traits::PublicKeyParts as _;

use super::{KeyStrength, LegacyLevel, ServerKeySource};
use crate::cert::Fingerprint;

/// `SEC_EXCHANGE_PKT | SEC_LICENSE_ENCRYPT_SC`, as in the specification's example (4.1.9). The second flag allows the
/// server to encrypt licensing PDUs; [`super::frames::Incoming`] decrypts whatever carries `SEC_ENCRYPT`.
const SECURITY_EXCHANGE_FLAGS: u16 = 0x0201;

/// Smallest accepted RSA modulus. 512 bit is what Windows' proprietary certificates use (4.1.4); it is weak, which
/// the consent prompt shows ([`super::LegacyPrompt::key_bits`]).
const MIN_KEY_BITS: usize = 512;
const MAX_KEY_BITS: usize = 8192;

/// Why the server's security block cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Unsupported {
    /// Level or method "none": the password would travel in clear text.
    NoEncryption,
    /// FIPS (Triple DES) – not offered by us, not implemented.
    Fips,
    /// Anything malformed (method, random, certificate, key).
    Invalid(String),
}

impl Unsupported {
    pub(crate) fn detail(&self) -> String {
        match self {
            Self::NoEncryption => "server selected no encryption".into(),
            Self::Fips => "server selected FIPS encryption".into(),
            Self::Invalid(s) => s.clone(),
        }
    }
}

/// The server's RSA public key (big-endian magnitudes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServerKey {
    modulus: Vec<u8>,
    exponent: Vec<u8>,
}

impl ServerKey {
    fn new(modulus_be: &[u8], exponent_be: &[u8]) -> Result<Self, Unsupported> {
        let strip = |b: &[u8]| -> Vec<u8> {
            let first = b.iter().position(|&x| x != 0).unwrap_or(b.len());
            b[first..].to_vec()
        };
        let key = Self {
            modulus: strip(modulus_be),
            exponent: strip(exponent_be),
        };
        // Validates size, oddness and exponent once.
        key.public_key()?;
        Ok(key)
    }

    fn public_key(&self) -> Result<rsa::PublicKey, Unsupported> {
        let n = BoxedUint::from_be_slice_vartime(&self.modulus);
        let e = BoxedUint::from_be_slice_vartime(&self.exponent);
        rsa::PublicKey::new_with_size_limits(n, e, MIN_KEY_BITS..=MAX_KEY_BITS)
            .map_err(|e| Unsupported::Invalid(format!("server RSA key: {e}")))
    }

    pub(crate) fn bits(&self) -> u32 {
        let lead = self.modulus.first().copied().unwrap_or(0);
        let len = u32::try_from(self.modulus.len()).unwrap_or(u32::MAX);
        len.saturating_sub(1).saturating_mul(8) + (8 - lead.leading_zeros())
    }

    /// SHA-256 over the PKCS#1 `RSAPublicKey` DER encoding (canonical for both certificate formats).
    pub(crate) fn fingerprint(&self) -> Fingerprint {
        let der = rsa::pkcs1::UintRef::new(&self.modulus)
            .and_then(|n| {
                let e = rsa::pkcs1::UintRef::new(&self.exponent)?;
                rsa::pkcs1::RsaPublicKey {
                    modulus: n,
                    public_exponent: e,
                }
                .to_der()
            })
            // Unreachable for a key that passed `new` (both values are non-empty integers).
            .unwrap_or_else(|_| [self.modulus.as_slice(), self.exponent.as_slice()].concat());
        Fingerprint::of(&der)
    }

    /// `c = r^e mod n` with `r` read little-endian, written little-endian into a zeroed buffer of
    /// `modulus length + 8` bytes (5.3.4.1).
    pub(crate) fn encrypt_client_random(&self, random: &[u8; 32]) -> Result<Vec<u8>, Unsupported> {
        let key = self.public_key()?;
        let m = BoxedUint::from_le_slice(random, key.n().bits_precision())
            .map_err(|e| Unsupported::Invalid(format!("client random: {e}")))?;
        let c = rsa::hazmat::rsa_encrypt(&key, &m)
            .map_err(|e| Unsupported::Invalid(format!("RSA: {e}")))?;
        let mut out = c.to_le_bytes().into_vec();
        out.resize(self.modulus.len(), 0);
        out.resize(self.modulus.len() + 8, 0);
        Ok(out)
    }
}

/// The usable part of the server's security block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServerSecurity {
    pub strength: KeyStrength,
    pub level: LegacyLevel,
    pub server_random: [u8; 32],
    pub key: ServerKey,
    pub source: ServerKeySource,
}

/// Only 128-bit RC4 in both directions is accepted: 40/56 bit can be broken, and at level "low" the server's
/// data (the screen) travels unencrypted. `Err` carries the server's choice for the message.
pub(crate) fn check_strength(
    strength: KeyStrength,
    level: LegacyLevel,
) -> Result<(), (KeyStrength, LegacyLevel)> {
    if strength == KeyStrength::Bits128 && level.server_to_client_encrypted() {
        Ok(())
    } else {
        Err((strength, level))
    }
}

/// Reads the server's choice and certificate. Everything except 40/56/128-bit RC4 with a server random and an RSA
/// key is refused.
pub(crate) fn parse_server_security(
    data: &ServerSecurityData,
) -> Result<ServerSecurity, Unsupported> {
    let level = match data.encryption_level {
        EncryptionLevel::None => return Err(Unsupported::NoEncryption),
        EncryptionLevel::Fips => return Err(Unsupported::Fips),
        EncryptionLevel::Low => LegacyLevel::Low,
        EncryptionLevel::ClientCompatible => LegacyLevel::ClientCompatible,
        EncryptionLevel::High => LegacyLevel::High,
    };
    let method = data.encryption_method;
    let strength = if method == EncryptionMethod::BIT_128 {
        KeyStrength::Bits128
    } else if method == EncryptionMethod::BIT_56 {
        KeyStrength::Bits56
    } else if method == EncryptionMethod::BIT_40 {
        KeyStrength::Bits40
    } else if method.is_empty() {
        return Err(Unsupported::NoEncryption);
    } else if method == EncryptionMethod::FIPS {
        return Err(Unsupported::Fips);
    } else {
        return Err(Unsupported::Invalid(format!(
            "encryption method {:#x}",
            method.bits()
        )));
    };
    let server_random = data
        .server_random
        .ok_or_else(|| Unsupported::Invalid("no server random".into()))?;
    let (key, source) = parse_certificate(&data.server_cert)?;
    Ok(ServerSecurity {
        strength,
        level,
        server_random,
        key,
        source,
    })
}

/// Server certificate (2.2.1.4.3.1): proprietary (RSA1 blob, little-endian) or an X.509 chain whose last
/// certificate holds the server's key. Signatures are not checked: the proprietary signing key is public
/// (5.3.3.1.1) and the chain is issued by the server's own license server, so neither proves the server's
/// identity – the fingerprint and the user's consent do.
pub(crate) fn parse_certificate(blob: &[u8]) -> Result<(ServerKey, ServerKeySource), Unsupported> {
    let mut src = ReadCursor::new(blob);
    let cert = <ServerCertificate as ironrdp_core::Decode<'_>>::decode(&mut src)
        .map_err(|e| Unsupported::Invalid(format!("server certificate: {e}")))?;
    match cert.certificate {
        CertificateType::Proprietary(p) => {
            let mut modulus = p.public_key.modulus;
            modulus.reverse();
            let exponent = p.public_key.public_exponent.to_be_bytes();
            Ok((
                ServerKey::new(&modulus, &exponent)?,
                ServerKeySource::Proprietary,
            ))
        }
        CertificateType::X509(chain) => {
            let leaf = chain
                .certificate_array
                .last()
                .ok_or_else(|| Unsupported::Invalid("empty X.509 chain".into()))?;
            let cert = <x509_cert::Certificate as x509_cert::der::Decode<'_>>::from_der(leaf)
                .map_err(|e| Unsupported::Invalid(format!("X.509 certificate: {e}")))?;
            let spki = cert
                .tbs_certificate()
                .subject_public_key_info()
                .subject_public_key
                .as_bytes()
                .ok_or_else(|| Unsupported::Invalid("X.509 key has unused bits".into()))?;
            let rsa_key = rsa::pkcs1::RsaPublicKey::<rsa::pkcs1::UintRef<'_>>::from_der(spki)
                .map_err(|e| Unsupported::Invalid(format!("X.509 key is no RSA key: {e}")))?;
            Ok((
                ServerKey::new(
                    rsa_key.modulus.as_bytes(),
                    rsa_key.public_exponent.as_bytes(),
                )?,
                ServerKeySource::X509,
            ))
        }
    }
}

/// Security Exchange PDU (2.2.1.10) on the I/O channel, not encrypted.
pub(crate) fn security_exchange_pdu(
    user_channel_id: u16,
    io_channel_id: u16,
    encrypted_random: &[u8],
) -> Result<Vec<u8>, String> {
    let len = u32::try_from(encrypted_random.len()).map_err(|e| e.to_string())?;
    let mut user_data = Vec::with_capacity(8 + encrypted_random.len());
    user_data.extend_from_slice(&SECURITY_EXCHANGE_FLAGS.to_le_bytes());
    user_data.extend_from_slice(&0u16.to_le_bytes());
    user_data.extend_from_slice(&len.to_le_bytes());
    user_data.extend_from_slice(encrypted_random);
    ironrdp_core::encode_vec(&X224(SendDataRequest {
        initiator_id: user_channel_id,
        channel_id: io_channel_id,
        user_data: Cow::Owned(user_data),
    }))
    .map_err(|e| e.to_string())
}
