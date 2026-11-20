//! SRT's encryption: AES in counter mode over each data packet's payload, with a stream
//! key the caller makes up and sends wrapped (RFC 3394) in a key derived from the
//! passphrase (PBKDF2-HMAC-SHA1, 2048 rounds). AES itself is the system's (CNG on Windows,
//! CommonCrypto on a Mac); SHA-1 and HMAC come from `aw-turn`.

use anyhow::Result;
use aw_turn::crypto::{hmac_sha1, same};

const PBKDF2_ROUNDS: u32 = 2048;
/// libsrt derives the key from the salt's last 8 bytes.
const PBKDF2_SALT: usize = 8;
pub(crate) const SALT: usize = 16;
/// The RFC 3394 integrity check value.
const WRAP_IV: [u8; 8] = [0xa6; 8];

#[cfg(windows)]
mod aes {
    use anyhow::{Result, bail};
    use windows::Win32::Security::Cryptography::*;

    /// One AES key, for single blocks (ECB): counter mode and key wrapping are built on it.
    pub(crate) struct Aes {
        algorithm: BCRYPT_ALG_HANDLE,
        key: BCRYPT_KEY_HANDLE,
    }

    // CNG handles may be used from any thread.
    unsafe impl Send for Aes {}

    impl Aes {
        pub(crate) fn new(key: &[u8]) -> Result<Self> {
            if ![16, 24, 32].contains(&key.len()) {
                bail!("an AES key is 16, 24 or 32 bytes");
            }
            let mut algorithm = BCRYPT_ALG_HANDLE::default();
            let mut handle = BCRYPT_KEY_HANDLE::default();
            unsafe {
                BCryptOpenAlgorithmProvider(
                    &mut algorithm,
                    BCRYPT_AES_ALGORITHM,
                    None,
                    BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
                )
                .ok()?;
                let mode: Vec<u8> = BCRYPT_CHAIN_MODE_ECB
                    .as_wide()
                    .iter()
                    .chain([&0])
                    .flat_map(|c| c.to_le_bytes())
                    .collect();
                let aes = Self {
                    algorithm,
                    key: BCRYPT_KEY_HANDLE::default(),
                };
                BCryptSetProperty(BCRYPT_HANDLE(algorithm.0), BCRYPT_CHAINING_MODE, &mode, 0).ok()?;
                BCryptGenerateSymmetricKey(algorithm, &mut handle, None, key, 0).ok()?;
                Ok(Self { key: handle, ..aes })
            }
        }

        /// Encrypts whole blocks in place.
        pub(crate) fn encrypt(&self, blocks: &mut [u8]) {
            debug_assert!(blocks.len().is_multiple_of(16));
            let input = blocks.to_vec();
            let mut written = 0u32;
            unsafe {
                let _ = BCryptEncrypt(
                    self.key,
                    Some(&input),
                    None,
                    None,
                    Some(blocks),
                    &mut written,
                    BCRYPT_FLAGS(0),
                );
            }
        }

        pub(crate) fn decrypt(&self, blocks: &mut [u8]) {
            debug_assert!(blocks.len().is_multiple_of(16));
            let input = blocks.to_vec();
            let mut written = 0u32;
            unsafe {
                let _ = BCryptDecrypt(
                    self.key,
                    Some(&input),
                    None,
                    None,
                    Some(blocks),
                    &mut written,
                    BCRYPT_FLAGS(0),
                );
            }
        }
    }

    impl Drop for Aes {
        fn drop(&mut self) {
            unsafe {
                if !self.key.is_invalid() {
                    let _ = BCryptDestroyKey(self.key);
                }
                let _ = BCryptCloseAlgorithmProvider(self.algorithm, 0);
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod aes {
    use anyhow::{Result, bail};

    const ENCRYPT: u32 = 0;
    const DECRYPT: u32 = 1;
    const AES: u32 = 0;
    const ECB: u32 = 2;

    // CommonCrypto, part of the system library every program is linked with.
    unsafe extern "C" {
        fn CCCrypt(
            operation: u32,
            algorithm: u32,
            options: u32,
            key: *const u8,
            key_len: usize,
            iv: *const u8,
            input: *const u8,
            input_len: usize,
            output: *mut u8,
            output_room: usize,
            output_len: *mut usize,
        ) -> i32;
    }

    /// One AES key, for single blocks (ECB): counter mode and key wrapping are built on it.
    pub(crate) struct Aes {
        key: Vec<u8>,
    }

    impl Aes {
        pub(crate) fn new(key: &[u8]) -> Result<Self> {
            if ![16, 24, 32].contains(&key.len()) {
                bail!("an AES key is 16, 24 or 32 bytes");
            }
            Ok(Self { key: key.to_vec() })
        }

        fn run(&self, operation: u32, blocks: &mut [u8]) {
            debug_assert!(blocks.len().is_multiple_of(16));
            let mut written = 0usize;
            // In place, which CommonCrypto allows. With a key of a right length over whole
            // blocks it has nothing to fail on.
            unsafe {
                CCCrypt(
                    operation,
                    AES,
                    ECB,
                    self.key.as_ptr(),
                    self.key.len(),
                    std::ptr::null(),
                    blocks.as_ptr(),
                    blocks.len(),
                    blocks.as_mut_ptr(),
                    blocks.len(),
                    &mut written,
                );
            }
        }

        /// Encrypts whole blocks in place.
        pub(crate) fn encrypt(&self, blocks: &mut [u8]) {
            self.run(ENCRYPT, blocks);
        }

        pub(crate) fn decrypt(&self, blocks: &mut [u8]) {
            self.run(DECRYPT, blocks);
        }
    }
}

pub(crate) use aes::Aes;

/// PBKDF2 with HMAC-SHA1 (RFC 8018).
pub(crate) fn pbkdf2_sha1(password: &[u8], salt: &[u8], rounds: u32, len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    for block in 1u32.. {
        let mut input = salt.to_vec();
        input.extend(block.to_be_bytes());
        let mut u = hmac_sha1(password, &input);
        let mut t = u;
        for _ in 1..rounds {
            u = hmac_sha1(password, &u);
            for (t, u) in t.iter_mut().zip(u) {
                *t ^= u;
            }
        }
        out.extend(t);
        if out.len() >= len {
            break;
        }
    }
    out.truncate(len);
    out
}

/// RFC 3394 key wrap.
pub(crate) fn wrap(kek: &Aes, key: &[u8]) -> Vec<u8> {
    let n = key.len() / 8;
    let mut a = WRAP_IV;
    let mut r: Vec<[u8; 8]> = key.chunks(8).map(|c| c.try_into().unwrap()).collect();
    for j in 0..6 {
        for (i, ri) in r.iter_mut().enumerate() {
            let mut block = [0u8; 16];
            block[..8].copy_from_slice(&a);
            block[8..].copy_from_slice(ri);
            kek.encrypt(&mut block);
            let t = (n * j + i + 1) as u64;
            a.copy_from_slice(&block[..8]);
            for (a, t) in a.iter_mut().zip(t.to_be_bytes()) {
                *a ^= t;
            }
            ri.copy_from_slice(&block[8..]);
        }
    }
    let mut out = a.to_vec();
    for ri in r {
        out.extend(ri);
    }
    out
}

/// RFC 3394 key unwrap; None if the integrity check fails (the wrong passphrase).
pub(crate) fn unwrap(kek: &Aes, wrapped: &[u8]) -> Option<Vec<u8>> {
    if wrapped.len() < 24 || !wrapped.len().is_multiple_of(8) {
        return None;
    }
    let n = wrapped.len() / 8 - 1;
    let mut a: [u8; 8] = wrapped[..8].try_into().unwrap();
    let mut r: Vec<[u8; 8]> = wrapped[8..]
        .chunks(8)
        .map(|c| c.try_into().unwrap())
        .collect();
    for j in (0..6).rev() {
        for i in (0..n).rev() {
            let t = (n * j + i + 1) as u64;
            for (a, t) in a.iter_mut().zip(t.to_be_bytes()) {
                *a ^= t;
            }
            let mut block = [0u8; 16];
            block[..8].copy_from_slice(&a);
            block[8..].copy_from_slice(&r[i]);
            kek.decrypt(&mut block);
            a.copy_from_slice(&block[..8]);
            r[i].copy_from_slice(&block[8..]);
        }
    }
    // Told apart in constant time: this is the check that the passphrase was right.
    same(&a, &WRAP_IV).then(|| r.concat())
}

/// The stream's key and salt: what encrypts and decrypts payloads.
pub(crate) struct StreamKey {
    aes: Aes,
    pub(crate) salt: [u8; SALT],
    key: Vec<u8>,
}

impl StreamKey {
    /// A new random key of `len` bytes (16, 24 or 32), as a caller makes.
    pub(crate) fn random(len: usize) -> Result<Self> {
        let mut key = vec![0u8; len];
        let mut salt = [0u8; SALT];
        getrandom::fill(&mut key)?;
        getrandom::fill(&mut salt)?;
        Ok(Self {
            aes: Aes::new(&key)?,
            salt,
            key,
        })
    }

    /// The Key Material message (KMREQ) that carries this key to a peer with
    /// `passphrase`, as the even key.
    pub(crate) fn message(&self, passphrase: &str) -> Result<Vec<u8>> {
        self.message_as(passphrase, false)
    }

    /// The same, saying which of the two keys this is: a sender changes keys by giving
    /// the other one ahead of time, then marking its packets with it.
    pub(crate) fn message_as(&self, passphrase: &str, odd: bool) -> Result<Vec<u8>> {
        let kek = Aes::new(&kek(passphrase, &self.salt, self.key.len()))?;
        let mut m = vec![
            0x12, // version 1, packet type: key material
            0x20,
            0x29, // signature "HAI"
            if odd { 0x02 } else { 0x01 },
        ];
        m.extend([0; 4]); // KEKI
        m.extend([2, 0, 2, 0]); // AES-CTR, no authentication, MPEG-TS over SRT
        m.extend([0, 0, (SALT / 4) as u8, (self.key.len() / 4) as u8]);
        m.extend(self.salt);
        m.extend(wrap(&kek, &self.key));
        Ok(m)
    }

    /// The key a peer sent (the first, if it sent both); an error says whether the
    /// passphrase is wrong.
    pub(crate) fn from_message(message: &[u8], passphrase: &str) -> Result<Self, KeyError> {
        let (even, odd) = Self::keys_from_message(message, passphrase)?;
        even.or(odd).ok_or(KeyError::Unreadable)
    }

    /// The keys a peer sent, as (even, odd): one of them, or both. A data packet says
    /// which of the two encrypted it.
    pub(crate) fn keys_from_message(
        message: &[u8],
        passphrase: &str,
    ) -> Result<(Option<Self>, Option<Self>), KeyError> {
        if message.len() < 16 || message[0] != 0x12 || message[1..3] != [0x20, 0x29] {
            return Err(KeyError::Unreadable);
        }
        let keys = message[3] & 3;
        let (cipher, salt_len, key_len) = (
            message[8],
            message[14] as usize * 4,
            message[15] as usize * 4,
        );
        if cipher != 2 || salt_len != SALT || ![16, 24, 32].contains(&key_len) || keys == 0 {
            return Err(KeyError::Unreadable);
        }
        let salt: [u8; SALT] = message
            .get(16..32)
            .ok_or(KeyError::Unreadable)?
            .try_into()
            .unwrap();
        let wrapped = message.get(32..).ok_or(KeyError::Unreadable)?;
        let count = if keys == 3 { 2 } else { 1 };
        if wrapped.len() != 8 + key_len * count {
            return Err(KeyError::Unreadable);
        }
        let kek = Aes::new(&kek(passphrase, &salt, key_len)).map_err(|_| KeyError::Unreadable)?;
        let which = keys;
        let keys = unwrap(&kek, wrapped).ok_or(KeyError::BadSecret)?;
        let make = |key: &[u8]| -> Result<Self, KeyError> {
            Ok(Self {
                aes: Aes::new(key).map_err(|_| KeyError::Unreadable)?,
                salt,
                key: key.to_vec(),
            })
        };
        // With both keys, the even one comes first.
        Ok(match which {
            1 => (Some(make(&keys[..key_len])?), None),
            2 => (None, Some(make(&keys[..key_len])?)),
            _ => (Some(make(&keys[..key_len])?), Some(make(&keys[key_len..])?)),
        })
    }

    pub(crate) fn key_len(&self) -> usize {
        self.key.len()
    }

    /// Encrypts or decrypts the payload of packet `seq` (counter mode both ways): the
    /// counter starts at the salt's first 14 bytes with the sequence number in bytes 10
    /// to 13, and counts blocks in the last two.
    pub(crate) fn apply(&self, seq: u32, data: &mut [u8]) {
        let mut iv = [0u8; 16];
        iv[10..14].copy_from_slice(&seq.to_be_bytes());
        for (iv, salt) in iv[..14].iter_mut().zip(&self.salt) {
            *iv ^= salt;
        }
        ctr(&self.aes, iv, data);
    }
}

/// AES in counter mode from `counter`, which counts up as one 128-bit number.
fn ctr(aes: &Aes, counter: [u8; 16], data: &mut [u8]) {
    let start = u128::from_be_bytes(counter);
    let blocks = data.len().div_ceil(16);
    let mut stream = Vec::with_capacity(blocks * 16);
    for i in 0..blocks {
        stream.extend(start.wrapping_add(i as u128).to_be_bytes());
    }
    aes.encrypt(&mut stream);
    for (d, s) in data.iter_mut().zip(stream) {
        *d ^= s;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyError {
    Unreadable,
    BadSecret,
}

/// The key that wraps the stream key.
fn kek(passphrase: &str, salt: &[u8; SALT], len: usize) -> Vec<u8> {
    pbkdf2_sha1(
        passphrase.as_bytes(),
        &salt[SALT - PBKDF2_SALT..],
        PBKDF2_ROUNDS,
        len,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    /// FIPS 197, appendix C.1.
    #[test]
    fn aes_matches_fips_197() {
        let aes = Aes::new(&hex("000102030405060708090a0b0c0d0e0f")).unwrap();
        let mut block = hex("00112233445566778899aabbccddeeff");
        aes.encrypt(&mut block);
        assert_eq!(block, hex("69c4e0d86a7b0430d8cdb78070b4c55a"));
        aes.decrypt(&mut block);
        assert_eq!(block, hex("00112233445566778899aabbccddeeff"));
    }

    /// RFC 6070.
    #[test]
    fn pbkdf2_matches_rfc_6070() {
        assert_eq!(
            pbkdf2_sha1(b"password", b"salt", 2, 20),
            hex("ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957")
        );
        assert_eq!(
            pbkdf2_sha1(
                b"passwordPASSWORDpassword",
                b"saltSALTsaltSALTsaltSALTsaltSALTsalt",
                4096,
                25
            ),
            hex("3d2eec4fe41c849b80c8d83662c0e44a8b291a964cf2f07038")
        );
    }

    /// RFC 3394, 4.1 and 4.6.
    #[test]
    fn key_wrap_matches_rfc_3394() {
        let kek = Aes::new(&hex("000102030405060708090a0b0c0d0e0f")).unwrap();
        let key = hex("00112233445566778899aabbccddeeff");
        let wrapped = wrap(&kek, &key);
        assert_eq!(
            wrapped,
            hex("1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5")
        );
        assert_eq!(unwrap(&kek, &wrapped), Some(key));
        let kek = Aes::new(&hex(
            "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
        ))
        .unwrap();
        let key = hex("00112233445566778899aabbccddeeff000102030405060708090a0b0c0d0e0f");
        assert_eq!(
            wrap(&kek, &key),
            hex("28c9f404c4b810f4cbccb35cfb87f8263f5786e2d80ed326cbc7f0e71a99f43bfb988b9b7a02dd21")
        );
        let mut bad = wrapped.clone();
        bad[3] ^= 1;
        let kek = Aes::new(&hex("000102030405060708090a0b0c0d0e0f")).unwrap();
        assert_eq!(unwrap(&kek, &bad), None);
    }

    #[test]
    fn keys_travel_in_key_material_and_payloads_come_back() {
        let key = StreamKey::random(16).unwrap();
        let message = key.message("a passphrase").unwrap();
        assert_eq!(message.len(), 32 + 24);
        let got = StreamKey::from_message(&message, "a passphrase").unwrap();
        assert_eq!((got.key.clone(), got.salt), (key.key.clone(), key.salt));
        assert_eq!(
            StreamKey::from_message(&message, "another one").err(),
            Some(KeyError::BadSecret)
        );
        let plain: Vec<u8> = (0..1316).map(|i| i as u8).collect();
        let mut data = plain.clone();
        key.apply(77, &mut data);
        assert_ne!(data, plain);
        got.apply(77, &mut data);
        assert_eq!(data, plain);
    }

    /// NIST SP 800-38A, F.5.1 (its counter carries past the last byte).
    #[test]
    fn counter_mode_matches_sp_800_38a() {
        let aes = Aes::new(&hex("2b7e151628aed2a6abf7158809cf4f3c")).unwrap();
        let counter = hex("f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff").try_into().unwrap();
        let mut data = hex(concat!(
            "6bc1bee22e409f96e93d7e117393172a",
            "ae2d8a571e03ac9c9eb76fac45af8e51",
            "30c81c46a35ce411e5fbc1191a0a52ef",
            "f69f2445df4f9b17ad2b417be66c3710"
        ));
        ctr(&aes, counter, &mut data);
        assert_eq!(
            data,
            hex(concat!(
                "874d6191b620e3261bef6864990db6ce",
                "9806f66b7970fdff8617187bb9fffdff",
                "5ae4df3edbd5d35e5b4f09020db03eab",
                "1e031dda2fbe03d1792170a0f3009cee"
            ))
        );
    }
}
