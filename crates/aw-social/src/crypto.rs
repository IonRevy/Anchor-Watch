//! The crypto, all the system's own: SHA-256, ECDSA and ECDH on P-256, AES-256-GCM, and a
//! way to keep the private keys on disk readable only by this account.
//!
//! - Windows (`cng`): CNG, and DPAPI for the key file.
//! - macOS (`apple`): the Security framework and CommonCrypto, with a key in the Keychain
//!   for the key file. Neither has AES-GCM an app may call, so GCM's own part is ours
//!   (`gcm`), over the system's AES.
//!
//! Both give the same bytes for the same input, so a Mac and a Windows PC are friends like
//! any two nodes. Public keys travel as their 64-byte point (X then Y, big-endian);
//! signatures as the 64-byte r then s.

pub const PUBLIC_LEN: usize = 64;
pub const SIGNATURE_LEN: usize = 64;
pub const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

#[cfg(target_os = "macos")]
mod apple;
#[cfg(windows)]
mod cng;
#[cfg(any(target_os = "macos", test))]
mod gcm;

#[cfg(target_os = "macos")]
pub use apple::*;
#[cfg(windows)]
pub use cng::*;

/// Bytes from the system's random number generator.
pub fn random<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    getrandom::fill(&mut out).expect("the OS random number generator failed");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The test vectors everyone uses for PBKDF2-HMAC-SHA256 ("password", "salt").
    #[test]
    fn pbkdf2_matches_the_standard() {
        let hex = |rounds| -> String {
            pbkdf2_sha256(b"password", b"salt", rounds)
                .unwrap()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        };
        assert_eq!(
            hex(1),
            "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
        );
        assert_eq!(
            hex(2),
            "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43"
        );
        assert_eq!(
            hex(4096),
            "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a"
        );
    }

    #[test]
    fn a_hash_made_in_parts_is_the_hash_of_the_whole() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i * 7) as u8).collect();
        let mut parts = Sha256::new();
        for part in data.chunks(4099) {
            parts.update(part);
        }
        assert_eq!(parts.finish(), sha256(&data));
        assert_eq!(Sha256::new().finish(), sha256(b""));
    }

    #[test]
    fn sha256_matches_the_standard() {
        let hex: String = sha256(b"abc").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn signatures_verify_only_for_their_message_and_key() {
        let key = KeyPair::new_signing().unwrap();
        let other = KeyPair::new_signing().unwrap();
        let sig = key.sign(b"hello");
        assert!(verify(&key.public(), b"hello", &sig));
        assert!(!verify(&key.public(), b"hellO", &sig));
        assert!(!verify(&other.public(), b"hello", &sig));
        let restored = KeyPair::restore_signing(&key.save()).unwrap();
        assert!(verify(&key.public(), b"x", &restored.sign(b"x")));
    }

    #[test]
    fn both_sides_agree_on_the_same_secret() {
        let a = KeyPair::new_agreeing().unwrap();
        let b = KeyPair::new_agreeing().unwrap();
        let c = KeyPair::new_agreeing().unwrap();
        let ab = a.agree(&b.public(), b"ctx").unwrap();
        assert_eq!(ab, b.agree(&a.public(), b"ctx").unwrap());
        assert_ne!(ab, a.agree(&c.public(), b"ctx").unwrap());
        assert_ne!(ab, a.agree(&b.public(), b"other").unwrap());
        assert!(a.agree(&[7u8; 64], b"ctx").is_err());
    }

    #[test]
    fn sealed_data_opens_only_unchanged_and_with_the_key() {
        let key = random::<32>();
        let nonce = random::<12>();
        let sealed = seal(&key, &nonce, b"aad", b"secret words").unwrap();
        assert_eq!(
            open(&key, &nonce, b"aad", &sealed).unwrap(),
            b"secret words"
        );
        assert!(open(&key, &nonce, b"aaD", &sealed).is_none());
        let mut changed = sealed.clone();
        changed[0] ^= 1;
        assert!(open(&key, &nonce, b"aad", &changed).is_none());
        assert!(open(&random::<32>(), &nonce, b"aad", &sealed).is_none());
        assert_eq!(
            open(&key, &nonce, b"", &seal(&key, &nonce, b"", b"").unwrap()).unwrap(),
            b""
        );
    }

    #[test]
    fn protected_data_reads_back() {
        let sealed = protect(b"private key").unwrap();
        assert_ne!(sealed, b"private key");
        assert_eq!(unprotect(&sealed).unwrap(), b"private key");
    }

    /// Values worked out once on Windows (keys made for this test and used for nothing
    /// else). Every system must give the same: it is what lets a Mac and a Windows PC
    /// read each other's sealed messages and check each other's signatures.
    #[test]
    fn every_system_gives_the_same() {
        fn hex(text: &str) -> Vec<u8> {
            (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
        }
        let a = KeyPair::restore_agreeing(&hex(
            "060ca0cd64f142955c0e3bd0dacc6b850765b557c724b279ee674aa084d393db7b948223ce80f59a12dca8f1178b345881572e63dd0d88720c73d04efa2b99c5a143f8e0d017eda2a5eeea9582b8ae90de0f3905ea1b94812b9bf0b69be128a0",
        ))
        .unwrap();
        let b = KeyPair::restore_agreeing(&hex(
            "32970f553d4f1c1484fb25273fc684db86fc8f0552de004bdae7d5ea56ff9173dbb86ceea9b1a5f81dbb00907234f3bb2a9adb86f2d2fc0caa67025917cc4aec430bdcfffdb6b689af110638f590a18e4b4f1b4de810a5daf8acc7eba2c42ca1",
        ))
        .unwrap();
        let agreed = hex("75ce6ef473723271ca347ef107b57c1ee0486d37e7c6707da9ede43dd34eb69c");
        assert_eq!(a.agree(&b.public(), b"ctx").unwrap()[..], agreed[..]);
        assert_eq!(b.agree(&a.public(), b"ctx").unwrap()[..], agreed[..]);

        let s = KeyPair::restore_signing(&hex(
            "3ae4a94a01b4d3e307cee7c2eba4d632f1ecdc1e0ca534f349304f2fb06df8946ffa99d723c78366331d224b23e9d16224d3450b0de1e7722a2f47dcfb5eb4e2a93d71f9d44efc0877ec001c1c9f8656035c1cba1dccbba4ac131e7b48ef2625",
        ))
        .unwrap();
        let signature = hex(
            "b4978d76ba48a0b910b72b355868ecf7edb45ffc9e02c8f930c74cdb4f25126e85981670c8feb8fececb8b37de858dbb80fcfb13ba35b341c66c449e26047c2f",
        );
        assert!(verify(&s.public(), b"hello", &signature));
        assert!(!verify(&s.public(), b"hullo", &signature));
        assert!(verify(&s.public(), b"hello", &s.sign(b"hello")));

        let sealed = hex("54e0e7e6db84e116cf10af4b1ceb0a9a03c1fe41054a460917aaed7f");
        assert_eq!(seal(&[7u8; 32], &[9u8; 12], b"aad", b"secret words").unwrap(), sealed);
        assert_eq!(open(&[7u8; 32], &[9u8; 12], b"aad", &sealed).unwrap(), b"secret words");
    }
}
