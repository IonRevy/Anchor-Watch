//! The crypto, all Windows' own (CNG): SHA-256, ECDSA and ECDH on P-256, AES-256-GCM, and
//! DPAPI to keep the private keys on disk readable only by this Windows account.
//!
//! Public keys travel as their 64-byte point (X then Y, big-endian); signatures as the
//! 64-byte r then s.

use anyhow::{Result, anyhow, bail};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::*;
use windows::core::PCWSTR;

pub const PUBLIC_LEN: usize = 64;
pub const SIGNATURE_LEN: usize = 64;
pub const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

const ECDSA_PUBLIC_MAGIC: u32 = 0x3153_4345; // "ECS1"
const ECDSA_PRIVATE_MAGIC: u32 = 0x3253_4345; // "ECS2"
const ECDH_PUBLIC_MAGIC: u32 = 0x314B_4345; // "ECK1"
const ECDH_PRIVATE_MAGIC: u32 = 0x324B_4345; // "ECK2"

/// Bytes from the system's random number generator.
pub fn random<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    getrandom::fill(&mut out).expect("the OS random number generator failed");
    out
}

/// SHA-256 of something too large to hold in memory, a part at a time.
pub struct Sha256(BCRYPT_HASH_HANDLE);

// The handle is used by one thread at a time, and by no other afterwards.
unsafe impl Send for Sha256 {}

impl Sha256 {
    pub fn new() -> Self {
        let mut handle = BCRYPT_HASH_HANDLE::default();
        unsafe { BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut handle, None, None, 0) }
            .ok()
            .expect("SHA-256 is always available");
        Self(handle)
    }

    pub fn update(&mut self, data: &[u8]) {
        unsafe { BCryptHashData(self.0, data, 0) }
            .ok()
            .expect("hashing does not fail");
    }

    pub fn finish(self) -> [u8; 32] {
        let mut out = [0u8; 32];
        unsafe { BCryptFinishHash(self.0, &mut out, 0) }
            .ok()
            .expect("hashing does not fail");
        out
    }
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Sha256 {
    fn drop(&mut self) {
        unsafe {
            let _ = BCryptDestroyHash(self.0);
        }
    }
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) }
        .ok()
        .expect("SHA-256 is always available");
    out
}

/// PBKDF2 with HMAC-SHA256: 32 bytes worked out of `password` and `salt` in `rounds`
/// rounds, each as costly as two hashes. For secrets short enough to guess (a friend
/// code), where the rounds are what a guess costs.
pub fn pbkdf2_sha256(password: &[u8], salt: &[u8], rounds: u64) -> Result<[u8; 32]> {
    let mut out = [0u8; 32];
    unsafe {
        BCryptDeriveKeyPBKDF2(
            BCRYPT_HMAC_SHA256_ALG_HANDLE,
            Some(password),
            Some(salt),
            rounds,
            &mut out,
            0,
        )
    }
    .ok()
    .map_err(|e| anyhow!("PBKDF2 failed: {e}"))?;
    Ok(out)
}

/// Which kind of P-256 key: the same curve, but CNG keeps signing and agreeing apart.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    Sign,
    Agree,
}

impl Use {
    fn algorithm(self) -> BCRYPT_ALG_HANDLE {
        match self {
            Use::Sign => BCRYPT_ECDSA_P256_ALG_HANDLE,
            Use::Agree => BCRYPT_ECDH_P256_ALG_HANDLE,
        }
    }

    fn magic(self, private: bool) -> u32 {
        match (self, private) {
            (Use::Sign, false) => ECDSA_PUBLIC_MAGIC,
            (Use::Sign, true) => ECDSA_PRIVATE_MAGIC,
            (Use::Agree, false) => ECDH_PUBLIC_MAGIC,
            (Use::Agree, true) => ECDH_PRIVATE_MAGIC,
        }
    }
}

/// A CNG key handle, destroyed when dropped.
struct Handle(BCRYPT_KEY_HANDLE);

// CNG key handles may be used from any thread.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = BCryptDestroyKey(self.0);
        }
    }
}

fn blob(magic: u32, parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + 96);
    out.extend_from_slice(&magic.to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    for p in parts {
        out.extend_from_slice(p);
    }
    out
}

fn import(kind: Use, private: Option<&[u8; 32]>, public: &[u8; PUBLIC_LEN]) -> Result<Handle> {
    let (blob_type, data) = match private {
        Some(d) => (BCRYPT_ECCPRIVATE_BLOB, blob(kind.magic(true), &[public, d])),
        None => (BCRYPT_ECCPUBLIC_BLOB, blob(kind.magic(false), &[public])),
    };
    let mut key = BCRYPT_KEY_HANDLE::default();
    unsafe { BCryptImportKeyPair(kind.algorithm(), None, blob_type, &mut key, &data, 0) }
        .ok()
        .map_err(|e| anyhow!("that is not a valid key: {e}"))?;
    Ok(Handle(key))
}

fn export(key: &Handle, blob_type: PCWSTR) -> Result<Vec<u8>> {
    let mut len = 0u32;
    unsafe {
        BCryptExportKey(key.0, None, blob_type, None, &mut len, 0).ok()?;
        let mut out = vec![0u8; len as usize];
        BCryptExportKey(key.0, None, blob_type, Some(&mut out), &mut len, 0).ok()?;
        out.truncate(len as usize);
        Ok(out)
    }
}

/// A P-256 key pair, for signing or for agreeing on a shared secret.
pub struct KeyPair {
    kind: Use,
    handle: Handle,
    public: [u8; PUBLIC_LEN],
    private: [u8; 32],
}

impl KeyPair {
    fn generate(kind: Use) -> Result<Self> {
        let mut key = BCRYPT_KEY_HANDLE::default();
        unsafe {
            BCryptGenerateKeyPair(kind.algorithm(), &mut key, 256, 0).ok()?;
            BCryptFinalizeKeyPair(key, 0).ok()?;
        }
        let handle = Handle(key);
        let bytes = export(&handle, BCRYPT_ECCPRIVATE_BLOB)?;
        if bytes.len() < 8 + 96 {
            bail!("CNG exported a short key");
        }
        let mut public = [0u8; PUBLIC_LEN];
        public.copy_from_slice(&bytes[8..72]);
        let mut private = [0u8; 32];
        private.copy_from_slice(&bytes[72..104]);
        Ok(Self {
            kind,
            handle,
            public,
            private,
        })
    }

    fn restore(kind: Use, saved: &[u8]) -> Result<Self> {
        if saved.len() != 96 {
            bail!("a saved key is 96 bytes");
        }
        let mut public = [0u8; PUBLIC_LEN];
        public.copy_from_slice(&saved[..64]);
        let mut private = [0u8; 32];
        private.copy_from_slice(&saved[64..]);
        let handle = import(kind, Some(&private), &public)?;
        Ok(Self {
            kind,
            handle,
            public,
            private,
        })
    }

    pub fn new_signing() -> Result<Self> {
        Self::generate(Use::Sign)
    }

    pub fn new_agreeing() -> Result<Self> {
        Self::generate(Use::Agree)
    }

    pub fn restore_signing(saved: &[u8]) -> Result<Self> {
        Self::restore(Use::Sign, saved)
    }

    pub fn restore_agreeing(saved: &[u8]) -> Result<Self> {
        Self::restore(Use::Agree, saved)
    }

    pub fn public(&self) -> [u8; PUBLIC_LEN] {
        self.public
    }

    /// The public point then the private scalar: what [`Self::restore_signing`] or
    /// [`Self::restore_agreeing`] takes back.
    pub fn save(&self) -> Vec<u8> {
        [&self.public[..], &self.private[..]].concat()
    }

    /// Signs SHA-256 of `message`.
    pub fn sign(&self, message: &[u8]) -> [u8; SIGNATURE_LEN] {
        assert!(self.kind == Use::Sign, "an agreeing key cannot sign");
        let hash = sha256(message);
        let mut out = [0u8; SIGNATURE_LEN];
        let mut len = 0u32;
        unsafe {
            BCryptSignHash(
                self.handle.0,
                None,
                &hash,
                Some(&mut out),
                &mut len,
                BCRYPT_FLAGS(0),
            )
        }
        .ok()
        .expect("signing with a valid key works");
        out
    }

    /// A secret only this key's owner and the owner of `peer` can work out: SHA-256 of
    /// the ECDH secret and `context`.
    ///
    /// The ECDH secret is what CNG gives for `BCRYPT_KDF_RAW_SECRET`: the shared point's
    /// X coordinate with its bytes in little-endian order, the reverse of what most other
    /// ECDH libraries give. Every node today is a Windows node, so both sides agree. A
    /// node written on another platform would have to reverse those 32 bytes before
    /// hashing to work out the same secret.
    pub fn agree(&self, peer: &[u8; PUBLIC_LEN], context: &[u8]) -> Result<[u8; 32]> {
        assert!(self.kind == Use::Agree, "a signing key cannot agree");
        let peer = import(Use::Agree, None, peer)?;
        let mut secret = BCRYPT_SECRET_HANDLE::default();
        let mut raw = [0u8; 32];
        unsafe {
            BCryptSecretAgreement(self.handle.0, peer.0, &mut secret, 0).ok()?;
            let mut len = 0u32;
            let derived = BCryptDeriveKey(
                secret,
                BCRYPT_KDF_RAW_SECRET,
                None,
                Some(&mut raw),
                &mut len,
                0,
            );
            let _ = BCryptDestroySecret(secret);
            derived.ok()?;
            if len != 32 {
                bail!("ECDH gave a {len}-byte secret");
            }
        }
        Ok(sha256(&[&raw[..], context].concat()))
    }
}

/// Whether `signature` is `public`'s signature of `message`.
pub fn verify(public: &[u8; PUBLIC_LEN], message: &[u8], signature: &[u8]) -> bool {
    if signature.len() != SIGNATURE_LEN {
        return false;
    }
    let Ok(key) = import(Use::Sign, None, public) else {
        return false;
    };
    let hash = sha256(message);
    unsafe { BCryptVerifySignature(key.0, None, &hash, signature, BCRYPT_FLAGS(0)) }.is_ok()
}

/// Whether `public` is a point on P-256 (a key someone could hold).
pub fn valid_public(public: &[u8; PUBLIC_LEN]) -> bool {
    import(Use::Sign, None, public).is_ok()
}

fn aes_key(key: &[u8; 32]) -> Result<Handle> {
    let mut handle = BCRYPT_KEY_HANDLE::default();
    unsafe { BCryptGenerateSymmetricKey(BCRYPT_AES_GCM_ALG_HANDLE, &mut handle, None, key, 0) }
        .ok()?;
    Ok(Handle(handle))
}

fn mode_info(
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    tag: &mut [u8; TAG_LEN],
) -> BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO {
    BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO {
        cbSize: size_of::<BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO>() as u32,
        dwInfoVersion: BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO_VERSION,
        pbNonce: nonce.as_ptr() as *mut u8,
        cbNonce: NONCE_LEN as u32,
        pbAuthData: if aad.is_empty() {
            std::ptr::null_mut()
        } else {
            aad.as_ptr() as *mut u8
        },
        cbAuthData: aad.len() as u32,
        pbTag: tag.as_mut_ptr(),
        cbTag: TAG_LEN as u32,
        ..Default::default()
    }
}

/// AES-256-GCM: the ciphertext with the 16-byte tag after it. An error only if Windows'
/// crypto itself fails, which a caller answering a network request reports instead of
/// crashing.
pub fn seal(key: &[u8; 32], nonce: &[u8; NONCE_LEN], aad: &[u8], plain: &[u8]) -> Result<Vec<u8>> {
    let handle = aes_key(key).map_err(|e| anyhow!("AES-GCM is not available: {e}"))?;
    let mut tag = [0u8; TAG_LEN];
    let info = mode_info(nonce, aad, &mut tag);
    let mut out = vec![0u8; plain.len()];
    let mut len = 0u32;
    unsafe {
        BCryptEncrypt(
            handle.0,
            (!plain.is_empty()).then_some(plain),
            Some(&info as *const _ as *const core::ffi::c_void),
            None,
            (!plain.is_empty()).then_some(&mut out[..]),
            &mut len,
            BCRYPT_FLAGS(0),
        )
    }
    .ok()
    .map_err(|e| anyhow!("AES-GCM encryption failed: {e}"))?;
    out.extend_from_slice(&tag);
    Ok(out)
}

/// Opens what [`seal`] made; None if it was changed or the key is wrong.
pub fn open(key: &[u8; 32], nonce: &[u8; NONCE_LEN], aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    if sealed.len() < TAG_LEN {
        return None;
    }
    let (body, tag_bytes) = sealed.split_at(sealed.len() - TAG_LEN);
    let mut tag = [0u8; TAG_LEN];
    tag.copy_from_slice(tag_bytes);
    let handle = aes_key(key).ok()?;
    let info = mode_info(nonce, aad, &mut tag);
    let mut out = vec![0u8; body.len()];
    let mut len = 0u32;
    unsafe {
        BCryptDecrypt(
            handle.0,
            (!body.is_empty()).then_some(body),
            Some(&info as *const _ as *const core::ffi::c_void),
            None,
            (!body.is_empty()).then_some(&mut out[..]),
            &mut len,
            BCRYPT_FLAGS(0),
        )
    }
    .ok()
    .ok()?;
    Some(out)
}

/// Encrypts `data` so only this Windows account on this PC can read it back (DPAPI).
pub fn protect(data: &[u8]) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &input,
            windows::core::w!("Anchor Watch keys"),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )?;
        let out = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData as _)));
        Ok(out)
    }
}

/// Reads back what [`protect`] made.
pub fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )?;
        let out = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData as _)));
        Ok(out)
    }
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
}
