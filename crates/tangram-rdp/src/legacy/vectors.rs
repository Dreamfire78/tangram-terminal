//! External test vectors from [MS-RDPBCGR] section 4 (Protocol Examples), copied byte for byte from the annotated
//! dumps on learn.microsoft.com (retrieved 2026-12-03):
//!
//! - 4.1.4 Server MCS Connect Response (`d23f7725-876c-48d4-9e41-8288896a19d3`): security block, server random,
//!   proprietary certificate.
//! - 4.1.9 Client Security Exchange PDU (`b6075470-bbdd-465a-b6d9-ef15941ae358`): framing.
//! - 4.1.10 Client Info PDU (`ac6dc9ab-6f32-471e-8374-f80caab50069`): framing of an encrypted slow-path PDU.
//! - 4.8 Java code to encrypt a sample client random (`fb406d1d-8ab1-4517-a9cc-1b761f8866ac`): RSA key with
//!   private exponent.
//!
//! The specification has no example with known session keys (the client random of 4.1 is not given), so key
//! derivation, RC4, MAC and key updates need a recorded exchange with an independent implementation (xrdp).

use std::borrow::Cow;

use ironrdp_pdu::mcs::SendDataRequest;
use ironrdp_pdu::x224::X224;
use rsa::BoxedUint;

use super::crypto::{Direction, derive_session_keys, update_key};
use super::frames::{Channels, Incoming, Outgoing, rewrite_connect_response};
use super::server::{parse_certificate, parse_server_security, security_exchange_pdu};
use super::{KeyStrength, LegacyLevel, ServerKeySource};

fn hex(parts: &[&str]) -> Vec<u8> {
    let s: String = parts.concat();
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
        .collect()
}

const SPEC_4_1_4_CONNECT_RESPONSE: &[&str] = &[
    "0300015102f0807f668201450a0100020100301a020122020103020100020101020100020101020300fff80201020482",
    "011f000500147c00012a14760a01010001c0004d63446e8108010c0c000400080000000000030c1000eb030300ec03ed",
    "03ee030000020cec00020000000200000020000000b80000001011772030610a12e434a11ef2c39f317da45f01893496",
    "e0ff1108697f1ac3d201000000010000000100000006005c005253413148000000000200003f00000001000100cb81fe",
    "ba6d61c35505d55f2e87f87194d6f1a5cbf15f0c3df8700296c4fb9bc83c2d55aee8ff3275ea6879e5a201fd31a0b11f",
    "55a61fc1f6d1838863265612bc000000000000000008004800e9e1d628468b4ef50adffdee2199acb4e18f5f815782ef",
    "9d965263271829dbb34afd9ada42adb56921890e1dc04c1aa8aa713e0f54b99ae499683f6cd676846100000000000000",
    "00",
];

const SPEC_4_1_9_SECURITY_EXCHANGE: &[&str] = &[
    "0300005e02f08064000603eb7050010200004800000091ac0c8f648c39f4e7ff0a3b79115c13512acb728f9db7422ef7",
    "084c8eae559962d28181e466c805ead473063fc85faf2afdfcf164b33f0a151ddb2c109d30110000000000000000",
];

const SPEC_4_1_10_CLIENT_INFO: &[&str] = &[
    "030001ab02f08064000603eb70819c4800000045ca46fa5ea7bebc7421d365e9ba76127c554b9d843b3e07292073257b",
    "e69abbe8418aa0693f269acdbca60327f5cebba8c2ff0f38a3bf7481accbc908490a43cf913136cdba3d164f11d76912",
    "c8e957c0b80fc4726679bd86ba306076b4cd525e798e8895f09a4320d996741d5c8a9ae38a5dd255178cf2666b3f3d3a",
    "e32ad4ffd5113030e2ffe2e4110c7f6a1ea3f42fdd4f898cc0cad38a49d700d90940ab791a72f98942af20aa50c7cdd0",
    "b81eabd3eb100182689ff5c905fe20bb7c68b472cd3753df430a6ddecbbe5f80051eb8f35d040cc6663b395f5da2dab9",
    "eac9daba7c9d4e4a4f4a1604ea4e23d36d2c2b425819691023d4e1af4634fc23815954655f6c675714625794f1818600",
    "fe1c27f676e200eac5f7b5e9b2adef7f878b8ab0d31e43544babf6ba7f5ab9e52d5f81ab2a15c497bcd3929adabe8ab0",
    "fba41aa096268623101b210a9105224d6c4d014c84f350564f3ae4c024bf35f6f58b3f20559891054dee4695446d0633",
    "421f9f8491e7c59f0411decfa5075f27ddc0acb1a7989d6d79007033bf4e162357f5c78882d1c6a3b40b29",
];

const SPEC_4_1_10_CLIENT_INFO_PLAIN: &[&str] = &[
    "09040904b34300000a000c000000000000004e005400440045005600000065006c0074006f006e007300000000000000",
    "000002001e003100350037002e00350039002e003200340032002e003100350036000000840043003a005c0064006500",
    "70006f00740073005c00770032006b0033005f0031005c007400650072006d007300720076005c006e00650077006300",
    "6c00690065006e0074005c006c00690062005c00770069006e00330032005c006f0062006a005c006900330038003600",
    "5c006d007300740073006300610078002e0064006c006c000000e0010000500061006300690066006900630020005300",
    "740061006e0064006100720064002000540069006d006500000000000000000000000000000000000000000000000000",
    "0a0000000500020000000000000000000000500061006300690066006900630020004400610079006c00690067006800",
    "74002000540069006d006500000000000000000000000000000000000000000000000000040000000100020000000000",
    "0000c4ffffff00000000010000000000",
];

/// 4.8: 512-bit key, little-endian as on the wire.
const SPEC_4_8_MODULUS: &[&str] = &[
    "37a870fe9ab9a854cb9879447ab9eb3806ea26a147ea19705df352887021b59e",
    "50b4e1f51ad82d514d1aad797c8946b0cc667402d8285d9dd7cafc600f38f9b3",
];
const SPEC_4_8_PRIVATE_EXPONENT: &[&str] = &[
    "c107e7d4d3388d36f59e8b960d5565082825a32ec768d644852d32f672a89bba",
    "5e8282f05c0ceb6b126aa74515ce41e003e5e66ddffd58610b07a47bb3f37194",
];
const SPEC_4_8_CLIENT_RANDOM: &[&str] =
    &["ffee0000000000000000000000000000000000000000000000000000000000ff"];

/// Builds a proprietary certificate (2.2.1.4.3.1.1) around a little-endian modulus, e = 65537, empty signature.
fn proprietary_certificate(modulus_le: &[u8]) -> Vec<u8> {
    let bits = u32::try_from(modulus_le.len() * 8).expect("bits");
    let mut blob = Vec::new();
    blob.extend_from_slice(b"RSA1");
    blob.extend_from_slice(&(bits / 8 + 8).to_le_bytes());
    blob.extend_from_slice(&bits.to_le_bytes());
    blob.extend_from_slice(&(bits / 8 - 1).to_le_bytes());
    blob.extend_from_slice(&65537u32.to_le_bytes());
    blob.extend_from_slice(modulus_le);
    blob.extend_from_slice(&[0; 8]);
    let mut cert = Vec::new();
    cert.extend_from_slice(&1u32.to_le_bytes()); // CERT_CHAIN_VERSION_1
    cert.extend_from_slice(&1u32.to_le_bytes()); // SIGNATURE_ALG_RSA
    cert.extend_from_slice(&1u32.to_le_bytes()); // KEY_EXCHANGE_ALG_RSA
    cert.extend_from_slice(&6u16.to_le_bytes()); // BB_RSA_KEY_BLOB
    cert.extend_from_slice(&u16::try_from(blob.len()).expect("len").to_le_bytes());
    cert.extend_from_slice(&blob);
    cert.extend_from_slice(&8u16.to_le_bytes()); // BB_RSA_SIGNATURE_BLOB
    cert.extend_from_slice(&72u16.to_le_bytes());
    cert.extend_from_slice(&[0; 72]);
    cert
}

#[test]
fn connect_response_4_1_4() {
    let (rewritten, info) =
        rewrite_connect_response(&hex(SPEC_4_1_4_CONNECT_RESPONSE)).expect("spec frame decodes");
    assert_eq!(
        info.channels,
        Channels {
            io: 1003,
            message: None
        }
    );
    let sec = parse_server_security(&info.security).expect("usable");
    assert_eq!(sec.strength, KeyStrength::Bits128);
    assert_eq!(sec.level, LegacyLevel::ClientCompatible);
    assert_eq!(sec.source, ServerKeySource::Proprietary);
    assert_eq!(
        sec.server_random.to_vec(),
        hex(&["1011772030610a12e434a11ef2c39f317da45f01893496e0ff1108697f1ac3d2"])
    );
    assert_eq!(sec.key.bits(), 512);

    // For IronRDP the security block is "none" now; everything else is kept.
    let X224(x224) =
        ironrdp_core::decode::<X224<ironrdp_pdu::x224::X224Data<'_>>>(&rewritten).expect("x224");
    let cr =
        ironrdp_core::decode::<ironrdp_pdu::mcs::ConnectResponse>(x224.data.as_ref()).expect("mcs");
    let blocks = cr.conference_create_response.gcc_blocks();
    assert_eq!(
        blocks.security,
        ironrdp_pdu::gcc::ServerSecurityData::no_security()
    );
    assert_eq!(blocks.network.io_channel, 1003);
    assert_eq!(blocks.network.channel_ids, [1004, 1005, 1006]);

    // The key in the certificate is the 4.1.4 modulus, little-endian on the wire, e = 65537.
    let mut modulus_le = hex(&[
        "cb81feba6d61c35505d55f2e87f87194d6f1a5cbf15f0c3df8700296c4fb9bc8",
        "3c2d55aee8ff3275ea6879e5a201fd31a0b11f55a61fc1f6d1838863265612bc",
    ]);
    let (key, _) = parse_certificate(&proprietary_certificate(&modulus_le)).expect("own blob");
    assert_eq!(key, sec.key);
    modulus_le[0] ^= 2; // another (odd) modulus → another fingerprint
    let (other, _) = parse_certificate(&proprietary_certificate(&modulus_le)).expect("own blob");
    assert_ne!(other.fingerprint(), sec.key.fingerprint());
}

#[test]
fn client_random_encryption_4_8() {
    let modulus_le = hex(SPEC_4_8_MODULUS);
    let (key, _) = parse_certificate(&proprietary_certificate(&modulus_le)).expect("spec key");
    let random: [u8; 32] = hex(SPEC_4_8_CLIENT_RANDOM).try_into().expect("32 bytes");
    let encrypted = key.encrypt_client_random(&random).expect("encrypts");
    // (bitlen / 8) + 8 bytes, the last 8 zero (5.3.4.1).
    assert_eq!(encrypted.len(), 72);
    assert_eq!(&encrypted[64..], &[0; 8]);
    // Decrypt with the specification's private exponent, reading everything little-endian as 5.3.4.1 says.
    let n = BoxedUint::from_le_slice_vartime(&modulus_le);
    let d = BoxedUint::from_le_slice_vartime(&hex(SPEC_4_8_PRIVATE_EXPONENT));
    let private = rsa::PublicKey::new_unchecked(n.clone(), d);
    let c = BoxedUint::from_le_slice(&encrypted[..64], n.bits_precision()).expect("c");
    let m = rsa::hazmat::rsa_encrypt(&private, &c).expect("decrypts");
    let m = m.to_le_bytes();
    assert_eq!(&m[..32], &random);
    assert!(m[32..].iter().all(|&b| b == 0));
}

#[test]
fn security_exchange_framing_4_1_9() {
    let spec = hex(SPEC_4_1_9_SECURITY_EXCHANGE);
    // TPKT (4) + X.224 (3) + MCS (7) + flags/flagsHi (4) + length (4) = 22 bytes before the encrypted random.
    let encrypted = &spec[22..];
    assert_eq!(encrypted.len(), 72);
    assert_eq!(
        security_exchange_pdu(1007, 1003, encrypted).expect("encodes"),
        spec
    );
}

#[test]
fn encrypted_slow_path_framing_4_1_10() {
    let spec = hex(SPEC_4_1_10_CLIENT_INFO);
    let plain = hex(SPEC_4_1_10_CLIENT_INFO_PLAIN);
    assert_eq!(plain.len(), 400);
    // IronRDP's form: Basic Security Header with SEC_INFO_PKT, then TS_INFO_PACKET.
    let ironrdp = ironrdp_core::encode_vec(&X224(SendDataRequest {
        initiator_id: 1007,
        channel_id: 1003,
        user_data: Cow::Owned([vec![0x40, 0, 0, 0], plain].concat()),
    }))
    .expect("encode");
    let keys = derive_session_keys(&[0; 32], &[0; 32], KeyStrength::Bits128);
    let cipher = Direction::new(keys.encrypt, keys.mac, KeyStrength::Bits128).expect("key");
    let mut out = Outgoing::new(
        cipher,
        Channels {
            io: 1003,
            message: None,
        },
    );
    let wire = out.frame(&ironrdp).expect("protects");
    // Same length fields, headers and flags (0x0048 = SEC_INFO_PKT | SEC_ENCRYPT) as the specification;
    // signature and ciphertext differ because the example's keys are unknown.
    assert_eq!(wire.len(), spec.len());
    assert_eq!(&wire[..19], &spec[..19]);
}

// --- Recorded xrdp exchange -------------------------------------------------------------------------------

/// A real exchange with xrdp (`tests/wsl_xrdp_legacy.rs::record_server_vectors`, xrdp from the WSL test
/// distribution, `crypt_level=high`): server-to-client packets only plus the client random of that test session.
/// The MACs inside were computed by xrdp, so they check key derivation, RC4, MAC and the key update
/// independently of this implementation. Contains no credentials (those travel client to server).
const XRDP_RECORDING: &str = include_str!("xrdp_recording.txt");

fn recorded(name: &str) -> Vec<u8> {
    let value = XRDP_RECORDING
        .lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix('='))
        .unwrap_or_else(|| panic!("{name} not recorded"));
    hex(&[value])
}

#[test]
fn recorded_xrdp_exchange_decrypts_and_verifies() {
    let (_, server) = rewrite_connect_response(&recorded("connect_response")).expect("response");
    let security = parse_server_security(&server.security).expect("security");
    assert_eq!(security.strength, KeyStrength::Bits128);
    assert_eq!(security.level, LegacyLevel::High);
    let client_random: [u8; 32] = recorded("client_random").try_into().expect("32 bytes");
    let keys = derive_session_keys(&client_random, &security.server_random, security.strength);
    let direction =
        |key: Vec<u8>| Direction::new(key, keys.mac.clone(), security.strength).expect("RC4 key");

    // The first packets in order (RC4 is one stream per direction); every MAC is xrdp's.
    let mut incoming = Incoming::new(direction(keys.decrypt.clone()), server.channels);
    for i in 1..=3 {
        let plain = incoming
            .frame(&recorded(&format!("packet_{i}")))
            .unwrap_or_else(|e| panic!("packet {i}: {e:?}"));
        assert_eq!(complete_frame(&plain), plain.len(), "packet {i}");
    }

    // Packet 4097 is the first after the server's key update (5.3.7): new key from the initial one, fresh RC4.
    let updated = update_key(&keys.decrypt, &keys.decrypt, security.strength);
    let mut after = Incoming::new(direction(updated), server.channels);
    for i in [4097, 4098] {
        let plain = after
            .frame(&recorded(&format!("packet_{i}")))
            .unwrap_or_else(|e| panic!("packet {i}: {e:?}"));
        assert_eq!(complete_frame(&plain), plain.len(), "packet {i}");
    }
    // Without the update the MAC does not match.
    let mut stale = Incoming::new(direction(keys.decrypt.clone()), server.channels);
    assert!(stale.frame(&recorded("packet_4097")).is_err());
}

fn complete_frame(frame: &[u8]) -> usize {
    ironrdp_pdu::find_size(frame)
        .expect("valid frame")
        .expect("complete frame")
        .length
}
