//! Standard RDP Security key schedule and record protection (MS-RDPBCGR 5.3.5–5.3.7, non-FIPS only).
//!
//! Only RustCrypto primitives are used (`md-5`, `sha1`, `rc4`); this module combines them as the specification
//! describes. All functions are pure except [`Direction`], which holds the RC4 state of one traffic direction.

use md5::{Digest as _, Md5};
use rc4::{KeyInit as _, Rc4, StreamCipher as _};
use sha1::Sha1;

use super::KeyStrength;

/// Packets per key before the key is updated (MS-RDPBCGR 5.3.7).
pub(crate) const KEY_UPDATE_INTERVAL: u32 = 4096;

const PAD1: [u8; 40] = [0x36; 40];
const PAD2: [u8; 48] = [0x5c; 48];

/// The client's three session keys, already reduced to the negotiated strength (5.3.5.1).
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SessionKeys {
    pub mac: Vec<u8>,
    /// Client → server (the server's decryption key).
    pub encrypt: Vec<u8>,
    /// Server → client (the server's encryption key).
    pub decrypt: Vec<u8>,
}

impl std::fmt::Debug for SessionKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionKeys(<redacted>)")
    }
}

/// `SaltedHash(S, I) = MD5(S + SHA(I + S + ClientRandom + ServerRandom))` (5.3.5.1).
fn salted_hash(s: &[u8], i: &[u8], client_random: &[u8; 32], server_random: &[u8; 32]) -> [u8; 16] {
    let sha = Sha1::new()
        .chain_update(i)
        .chain_update(s)
        .chain_update(client_random)
        .chain_update(server_random)
        .finalize();
    let md5 = Md5::new().chain_update(s).chain_update(sha).finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&md5);
    out
}

/// `FinalHash(K) = MD5(K + ClientRandom + ServerRandom)`.
fn final_hash(k: &[u8], client_random: &[u8; 32], server_random: &[u8; 32]) -> [u8; 16] {
    let md5 = Md5::new()
        .chain_update(k)
        .chain_update(client_random)
        .chain_update(server_random)
        .finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&md5);
    out
}

/// Reduces a 128-bit key to the negotiated strength: 40 bit = `D1 26 9E` + bytes 3..8, 56 bit = `D1` + bytes 1..8.
pub(crate) fn reduce(key128: &[u8], strength: KeyStrength) -> Vec<u8> {
    match strength {
        KeyStrength::Bits128 => key128.iter().take(16).copied().collect(),
        KeyStrength::Bits56 => {
            let mut k = key128.iter().take(8).copied().collect::<Vec<u8>>();
            if let Some(first) = k.first_mut() {
                *first = 0xd1;
            }
            k
        }
        KeyStrength::Bits40 => {
            let mut k = key128.iter().take(8).copied().collect::<Vec<u8>>();
            for (b, salt) in k.iter_mut().zip([0xd1, 0x26, 0x9e]) {
                *b = salt;
            }
            k
        }
    }
}

/// Initial session keys of the client (5.3.5.1).
pub(crate) fn derive_session_keys(
    client_random: &[u8; 32],
    server_random: &[u8; 32],
    strength: KeyStrength,
) -> SessionKeys {
    let mut pre_master = [0u8; 48];
    pre_master[..24].copy_from_slice(&client_random[..24]);
    pre_master[24..].copy_from_slice(&server_random[..24]);
    let hash = |s: &[u8], i: &[u8]| salted_hash(s, i, client_random, server_random);

    let mut master = [0u8; 48];
    master[..16].copy_from_slice(&hash(&pre_master, b"A"));
    master[16..32].copy_from_slice(&hash(&pre_master, b"BB"));
    master[32..].copy_from_slice(&hash(&pre_master, b"CCC"));

    let mut blob = [0u8; 48];
    blob[..16].copy_from_slice(&hash(&master, b"X"));
    blob[16..32].copy_from_slice(&hash(&master, b"YY"));
    blob[32..].copy_from_slice(&hash(&master, b"ZZZ"));

    let mac = &blob[..16];
    // The client decrypts with the server's encryption key (second 128 bits) and encrypts with the third.
    let decrypt = final_hash(&blob[16..32], client_random, server_random);
    let encrypt = final_hash(&blob[32..], client_random, server_random);
    SessionKeys {
        mac: reduce(mac, strength),
        encrypt: reduce(&encrypt, strength),
        decrypt: reduce(&decrypt, strength),
    }
}

/// Key update after 4096 packets (5.3.7.1). `initial` and `current` are the reduced keys of one direction.
pub(crate) fn update_key(initial: &[u8], current: &[u8], strength: KeyStrength) -> Vec<u8> {
    let take = match strength {
        KeyStrength::Bits128 => 16,
        KeyStrength::Bits40 | KeyStrength::Bits56 => 8,
    };
    let initial = initial.get(..take).unwrap_or(initial);
    let current = current.get(..take).unwrap_or(current);
    let sha = Sha1::new()
        .chain_update(initial)
        .chain_update(PAD1)
        .chain_update(current)
        .finalize();
    let temp = Md5::new()
        .chain_update(initial)
        .chain_update(PAD2)
        .chain_update(sha)
        .finalize();
    let mut key = temp.get(..take).unwrap_or(&temp).to_vec();
    match Rc4::new_from_slice(&key) {
        Ok(mut rc4) => rc4.apply_keystream(&mut key),
        // Unreachable: 8 or 16 bytes are always a valid RC4 key.
        Err(_) => return key,
    }
    match strength {
        KeyStrength::Bits128 => key,
        KeyStrength::Bits40 | KeyStrength::Bits56 => reduce(&key, strength),
    }
}

/// MAC over the plain data (5.3.6.1); `salt` is the encryption count for the salted variant (5.3.6.1.1).
pub(crate) fn mac(mac_key: &[u8], data: &[u8], salt: Option<u32>) -> [u8; 8] {
    let len = u32::try_from(data.len()).unwrap_or(u32::MAX).to_le_bytes();
    let mut sha = Sha1::new()
        .chain_update(mac_key)
        .chain_update(PAD1)
        .chain_update(len)
        .chain_update(data);
    if let Some(count) = salt {
        sha.update(count.to_le_bytes());
    }
    let sha = sha.finalize();
    let md5 = Md5::new()
        .chain_update(mac_key)
        .chain_update(PAD2)
        .chain_update(sha)
        .finalize();
    let mut out = [0u8; 8];
    out.copy_from_slice(&md5[..8]);
    out
}

/// The MAC did not match: the data was changed on the way (or the keys differ).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MacMismatch;

/// RC4 state of one direction plus the counters for key updates and the salted MAC.
pub(crate) struct Direction {
    strength: KeyStrength,
    mac_key: Vec<u8>,
    initial: Vec<u8>,
    current: Vec<u8>,
    rc4: Rc4,
    /// Packets since the last key (update after [`KEY_UPDATE_INTERVAL`]).
    since_update: u32,
    /// All packets of this direction (salted MAC).
    total: u32,
}

impl std::fmt::Debug for Direction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Direction")
            .field("strength", &self.strength)
            .field("total", &self.total)
            .finish_non_exhaustive()
    }
}

impl Direction {
    pub(crate) fn new(key: Vec<u8>, mac_key: Vec<u8>, strength: KeyStrength) -> Option<Self> {
        let rc4 = Rc4::new_from_slice(&key).ok()?;
        Some(Self {
            strength,
            mac_key,
            initial: key.clone(),
            current: key,
            rc4,
            since_update: 0,
            total: 0,
        })
    }

    /// Updates the key every 4096 packets, before the next packet is processed.
    fn next_packet(&mut self) {
        if self.since_update >= KEY_UPDATE_INTERVAL {
            let new = update_key(&self.initial, &self.current, self.strength);
            if let Ok(rc4) = Rc4::new_from_slice(&new) {
                self.rc4 = rc4;
            }
            self.current = new;
            self.since_update = 0;
        }
    }

    fn count(&mut self) {
        self.since_update += 1;
        self.total = self.total.wrapping_add(1);
    }

    /// Encrypts `data` in place and returns its MAC (plain variant unless `salted`).
    pub(crate) fn encrypt(&mut self, data: &mut [u8], salted: bool) -> [u8; 8] {
        let signature = mac(&self.mac_key, data, salted.then_some(self.total));
        self.next_packet();
        self.rc4.apply_keystream(data);
        self.count();
        signature
    }

    /// Decrypts `data` in place and checks its MAC.
    pub(crate) fn decrypt(
        &mut self,
        data: &mut [u8],
        signature: &[u8],
        salted: bool,
    ) -> Result<(), MacMismatch> {
        let salt = salted.then_some(self.total);
        self.next_packet();
        self.rc4.apply_keystream(data);
        self.count();
        let expected = mac(&self.mac_key, data, salt);
        // Constant-time comparison; the result only decides whether the session goes on.
        let diff = expected
            .iter()
            .zip(signature)
            .fold(u8::from(signature.len() != 8), |acc, (a, b)| acc | (a ^ b));
        if diff == 0 { Ok(()) } else { Err(MacMismatch) }
    }

    #[cfg(test)]
    pub(crate) fn current_key(&self) -> &[u8] {
        &self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduction_salts() {
        let k: Vec<u8> = (1..=16).collect();
        assert_eq!(reduce(&k, KeyStrength::Bits128), k);
        assert_eq!(reduce(&k, KeyStrength::Bits56), [0xd1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(
            reduce(&k, KeyStrength::Bits40),
            [0xd1, 0x26, 0x9e, 4, 5, 6, 7, 8]
        );
    }

    #[test]
    fn directions_mirror_each_other_and_update_keys() {
        // Consistency only (both sides are this code); the external vectors are in `vectors.rs`.
        let keys = derive_session_keys(&[1; 32], &[2; 32], KeyStrength::Bits128);
        let mut tx = Direction::new(keys.encrypt.clone(), keys.mac.clone(), KeyStrength::Bits128)
            .expect("key");
        let mut rx = Direction::new(keys.encrypt.clone(), keys.mac.clone(), KeyStrength::Bits128)
            .expect("key");
        for n in 0..(KEY_UPDATE_INTERVAL + 3) {
            let plain = n.to_le_bytes().repeat(3);
            let mut data = plain.clone();
            let sig = tx.encrypt(&mut data, n % 2 == 0);
            rx.decrypt(&mut data, &sig, n % 2 == 0).expect("mac");
            assert_eq!(data, plain);
        }
        assert_ne!(tx.current_key(), keys.encrypt.as_slice());
        let mut data = vec![7u8; 5];
        let sig = tx.encrypt(&mut data, false);
        data[0] ^= 1;
        assert_eq!(rx.decrypt(&mut data, &sig, false), Err(MacMismatch));
    }
}
