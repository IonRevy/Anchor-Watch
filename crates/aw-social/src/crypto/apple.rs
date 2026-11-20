//! macOS' own crypto: CommonCrypto for SHA-256, PBKDF2 and AES, the Security framework
//! for P-256 keys, and the Keychain to keep the private keys on disk readable only by
//! this account.
//!
//! What goes out is what Windows' CNG gives (`cng`), byte for byte: keys as the 64-byte
//! point, signatures as r then s (the Security framework speaks DER, turned here), and
//! the ECDH secret with its bytes reversed before it is hashed, as CNG hands it out.

#![allow(non_upper_case_globals, non_snake_case)]

use std::ffi::c_void;
use std::sync::Mutex;

use anyhow::{Result, anyhow, bail};

use super::{NONCE_LEN, PUBLIC_LEN, SIGNATURE_LEN, gcm, random};

type CFTypeRef = *const c_void;
type CFIndex = isize;

/// A structure of the system's this code only ever points at.
#[repr(C)]
struct Opaque([u8; 0]);

const kCFNumberSInt32Type: CFIndex = 3;
const kCFStringEncodingUTF8: u32 = 0x0800_0100;
const errSecSuccess: i32 = 0;
const errSecDuplicateItem: i32 = -25299;
const errSecItemNotFound: i32 = -25300;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: Opaque;
    static kCFTypeDictionaryValueCallBacks: Opaque;
    static kCFBooleanTrue: CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFDataCreate(allocator: CFTypeRef, bytes: *const u8, length: CFIndex) -> CFTypeRef;
    fn CFDataGetBytePtr(data: CFTypeRef) -> *const u8;
    fn CFDataGetLength(data: CFTypeRef) -> CFIndex;
    fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: CFIndex,
        key_callbacks: *const Opaque,
        value_callbacks: *const Opaque,
    ) -> CFTypeRef;
    fn CFNumberCreate(allocator: CFTypeRef, kind: CFIndex, value: *const c_void) -> CFTypeRef;
    fn CFStringCreateWithBytes(allocator: CFTypeRef, bytes: *const u8, count: CFIndex, encoding: u32, external: u8) -> CFTypeRef;
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecAttrKeyType: CFTypeRef;
    static kSecAttrKeyTypeECSECPrimeRandom: CFTypeRef;
    static kSecAttrKeyClass: CFTypeRef;
    static kSecAttrKeyClassPrivate: CFTypeRef;
    static kSecAttrKeyClassPublic: CFTypeRef;
    static kSecAttrKeySizeInBits: CFTypeRef;
    static kSecKeyAlgorithmECDSASignatureDigestX962SHA256: CFTypeRef;
    static kSecKeyAlgorithmECDHKeyExchangeStandard: CFTypeRef;
    static kSecClass: CFTypeRef;
    static kSecClassGenericPassword: CFTypeRef;
    static kSecAttrService: CFTypeRef;
    static kSecAttrAccount: CFTypeRef;
    static kSecValueData: CFTypeRef;
    static kSecReturnData: CFTypeRef;
    fn SecKeyCreateRandomKey(parameters: CFTypeRef, error: *mut CFTypeRef) -> CFTypeRef;
    fn SecKeyCreateWithData(data: CFTypeRef, attributes: CFTypeRef, error: *mut CFTypeRef) -> CFTypeRef;
    fn SecKeyCopyExternalRepresentation(key: CFTypeRef, error: *mut CFTypeRef) -> CFTypeRef;
    fn SecKeyCreateSignature(key: CFTypeRef, algorithm: CFTypeRef, data: CFTypeRef, error: *mut CFTypeRef) -> CFTypeRef;
    fn SecKeyVerifySignature(key: CFTypeRef, algorithm: CFTypeRef, signed: CFTypeRef, signature: CFTypeRef, error: *mut CFTypeRef) -> u8;
    fn SecKeyCopyKeyExchangeResult(
        key: CFTypeRef,
        algorithm: CFTypeRef,
        public: CFTypeRef,
        parameters: CFTypeRef,
        error: *mut CFTypeRef,
    ) -> CFTypeRef;
    fn SecItemCopyMatching(query: CFTypeRef, result: *mut CFTypeRef) -> i32;
    fn SecItemAdd(attributes: CFTypeRef, result: *mut CFTypeRef) -> i32;
}

/// CommonCrypto's SHA-256 state (`CC_SHA256_CTX`).
#[repr(C)]
struct ShaState {
    count: [u32; 2],
    hash: [u32; 8],
    buffer: [u32; 16],
}

const kCCEncrypt: u32 = 0;
const kCCAlgorithmAES: u32 = 0;
const kCCOptionECBMode: u32 = 2;
const kCCPBKDF2: u32 = 2;
const kCCPRFHmacAlgSHA256: u32 = 3;

// CommonCrypto is part of the system library every program is linked with.
unsafe extern "C" {
    fn CC_SHA256_Init(state: *mut ShaState) -> i32;
    fn CC_SHA256_Update(state: *mut ShaState, data: *const u8, len: u32) -> i32;
    fn CC_SHA256_Final(out: *mut u8, state: *mut ShaState) -> i32;
    fn CCKeyDerivationPBKDF(
        algorithm: u32,
        password: *const u8,
        password_len: usize,
        salt: *const u8,
        salt_len: usize,
        prf: u32,
        rounds: u32,
        out: *mut u8,
        out_len: usize,
    ) -> i32;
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

/// Something of Core Foundation's this code owns, released when dropped.
struct Cf(CFTypeRef);

// What is kept in one (keys, data, dictionaries) is never changed once made, and the
// Security framework's keys may be used from any thread.
unsafe impl Send for Cf {}
unsafe impl Sync for Cf {}

impl Cf {
    fn new(made: CFTypeRef) -> Option<Self> {
        (!made.is_null()).then_some(Self(made))
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

/// Lets go of the error a call may have left.
fn forget(error: CFTypeRef) {
    drop(Cf::new(error));
}

fn data(bytes: &[u8]) -> Cf {
    Cf::new(unsafe { CFDataCreate(std::ptr::null(), bytes.as_ptr(), bytes.len() as CFIndex) }).expect("out of memory")
}

fn bytes(data: &Cf) -> Vec<u8> {
    unsafe {
        let len = CFDataGetLength(data.0) as usize;
        if len == 0 {
            return Vec::new();
        }
        std::slice::from_raw_parts(CFDataGetBytePtr(data.0), len).to_vec()
    }
}

fn text(text: &str) -> Cf {
    Cf::new(unsafe { CFStringCreateWithBytes(std::ptr::null(), text.as_ptr(), text.len() as CFIndex, kCFStringEncodingUTF8, 0) })
        .expect("out of memory")
}

fn number(value: i32) -> Cf {
    Cf::new(unsafe { CFNumberCreate(std::ptr::null(), kCFNumberSInt32Type, (&raw const value).cast()) }).expect("out of memory")
}

/// A dictionary of what `pairs` point at; it keeps them alive for as long as it lives.
fn dictionary(pairs: &[(CFTypeRef, CFTypeRef)]) -> Cf {
    let keys: Vec<CFTypeRef> = pairs.iter().map(|p| p.0).collect();
    let values: Vec<CFTypeRef> = pairs.iter().map(|p| p.1).collect();
    Cf::new(unsafe {
        CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            pairs.len() as CFIndex,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        )
    })
    .expect("out of memory")
}

/// SHA-256 of something too large to hold in memory, a part at a time.
pub struct Sha256(ShaState);

impl Sha256 {
    pub fn new() -> Self {
        let mut state = ShaState { count: [0; 2], hash: [0; 8], buffer: [0; 16] };
        unsafe { CC_SHA256_Init(&mut state) };
        Self(state)
    }

    pub fn update(&mut self, data: &[u8]) {
        // CommonCrypto counts a part's bytes in 32 bits.
        for part in data.chunks(1 << 30) {
            unsafe { CC_SHA256_Update(&mut self.0, part.as_ptr(), part.len() as u32) };
        }
    }

    pub fn finish(mut self) -> [u8; 32] {
        let mut out = [0u8; 32];
        unsafe { CC_SHA256_Final(out.as_mut_ptr(), &mut self.0) };
        out
    }
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(data);
    hash.finish()
}

/// PBKDF2 with HMAC-SHA256: 32 bytes worked out of `password` and `salt` in `rounds`
/// rounds, each as costly as two hashes. For secrets short enough to guess (a friend
/// code), where the rounds are what a guess costs.
pub fn pbkdf2_sha256(password: &[u8], salt: &[u8], rounds: u64) -> Result<[u8; 32]> {
    let Ok(rounds) = u32::try_from(rounds) else {
        bail!("PBKDF2 failed: too many rounds");
    };
    let mut out = [0u8; 32];
    let status = unsafe {
        CCKeyDerivationPBKDF(
            kCCPBKDF2,
            password.as_ptr(),
            password.len(),
            salt.as_ptr(),
            salt.len(),
            kCCPRFHmacAlgSHA256,
            rounds,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    if status != 0 {
        bail!("PBKDF2 failed: {status}");
    }
    Ok(out)
}

/// Which kind of P-256 key. The Security framework's keys do both; the app's do one, as
/// on Windows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    Sign,
    Agree,
}

/// A key from its bytes: the point, with the private number after it for a key pair.
fn import(private: Option<&[u8; 32]>, public: &[u8; PUBLIC_LEN]) -> Result<Cf> {
    // The Security framework's form (X9.63): 04, X, Y, then the private number.
    let mut raw = Vec::with_capacity(1 + PUBLIC_LEN + 32);
    raw.push(4);
    raw.extend_from_slice(public);
    if let Some(private) = private {
        raw.extend_from_slice(private);
    }
    let raw = data(&raw);
    let bits = number(256);
    let mut error = std::ptr::null();
    let key = unsafe {
        let class = if private.is_some() { kSecAttrKeyClassPrivate } else { kSecAttrKeyClassPublic };
        let attributes = dictionary(&[
            (kSecAttrKeyType, kSecAttrKeyTypeECSECPrimeRandom),
            (kSecAttrKeyClass, class),
            (kSecAttrKeySizeInBits, bits.0),
        ]);
        SecKeyCreateWithData(raw.0, attributes.0, &mut error)
    };
    forget(error);
    Cf::new(key).ok_or_else(|| anyhow!("that is not a valid key"))
}

/// A P-256 key pair, for signing or for agreeing on a shared secret.
pub struct KeyPair {
    kind: Use,
    key: Cf,
    public: [u8; PUBLIC_LEN],
    private: [u8; 32],
}

impl KeyPair {
    fn generate(kind: Use) -> Result<Self> {
        let bits = number(256);
        let mut error = std::ptr::null();
        // Not asked to be permanent, so the Keychain never hears of it.
        let key = unsafe {
            let parameters = dictionary(&[(kSecAttrKeyType, kSecAttrKeyTypeECSECPrimeRandom), (kSecAttrKeySizeInBits, bits.0)]);
            SecKeyCreateRandomKey(parameters.0, &mut error)
        };
        forget(error);
        let key = Cf::new(key).ok_or_else(|| anyhow!("macOS could not make a key"))?;
        let mut error = std::ptr::null();
        let exported = unsafe { SecKeyCopyExternalRepresentation(key.0, &mut error) };
        forget(error);
        let exported = bytes(&Cf::new(exported).ok_or_else(|| anyhow!("macOS would not hand out the key it made"))?);
        if exported.len() != 1 + PUBLIC_LEN + 32 || exported[0] != 4 {
            bail!("macOS exported a key in a form not known");
        }
        let mut public = [0u8; PUBLIC_LEN];
        public.copy_from_slice(&exported[1..65]);
        let mut private = [0u8; 32];
        private.copy_from_slice(&exported[65..]);
        Ok(Self { kind, key, public, private })
    }

    fn restore(kind: Use, saved: &[u8]) -> Result<Self> {
        if saved.len() != 96 {
            bail!("a saved key is 96 bytes");
        }
        let mut public = [0u8; PUBLIC_LEN];
        public.copy_from_slice(&saved[..64]);
        let mut private = [0u8; 32];
        private.copy_from_slice(&saved[64..]);
        let key = import(Some(&private), &public)?;
        Ok(Self { kind, key, public, private })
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
        let hash = data(&sha256(message));
        let mut error = std::ptr::null();
        let signature = unsafe { SecKeyCreateSignature(self.key.0, kSecKeyAlgorithmECDSASignatureDigestX962SHA256, hash.0, &mut error) };
        forget(error);
        let signature = Cf::new(signature).expect("signing with a valid key works");
        from_der(&bytes(&signature)).expect("macOS signs in DER")
    }

    /// A secret only this key's owner and the owner of `peer` can work out: SHA-256 of
    /// the ECDH secret and `context`.
    ///
    /// The ECDH secret is the shared point's X coordinate with its bytes in little-endian
    /// order: what Windows' CNG gives, and so what every node hashes. The Security
    /// framework gives it big-endian, so it is reversed here.
    pub fn agree(&self, peer: &[u8; PUBLIC_LEN], context: &[u8]) -> Result<[u8; 32]> {
        assert!(self.kind == Use::Agree, "a signing key cannot agree");
        let peer = import(None, peer)?;
        let parameters = dictionary(&[]);
        let mut error = std::ptr::null();
        let secret =
            unsafe { SecKeyCopyKeyExchangeResult(self.key.0, kSecKeyAlgorithmECDHKeyExchangeStandard, peer.0, parameters.0, &mut error) };
        forget(error);
        let mut raw = bytes(&Cf::new(secret).ok_or_else(|| anyhow!("the keys could not agree"))?);
        if raw.len() != 32 {
            bail!("ECDH gave a {}-byte secret", raw.len());
        }
        raw.reverse();
        raw.extend_from_slice(context);
        Ok(sha256(&raw))
    }
}

/// One of a signature's two numbers as DER has it: no more bytes than it needs, and a
/// zero in front when its first bit is set (it would read as negative otherwise).
fn der_number(out: &mut Vec<u8>, number: &[u8]) {
    let number = &number[number.iter().take_while(|b| **b == 0).count().min(number.len() - 1)..];
    let pad = number[0] & 0x80 != 0;
    out.push(2);
    out.push(number.len() as u8 + pad as u8);
    if pad {
        out.push(0);
    }
    out.extend_from_slice(number);
}

/// r then s, as the DER the Security framework takes.
fn to_der(signature: &[u8; SIGNATURE_LEN]) -> Vec<u8> {
    let mut numbers = Vec::with_capacity(70);
    der_number(&mut numbers, &signature[..32]);
    der_number(&mut numbers, &signature[32..]);
    let mut out = vec![0x30, numbers.len() as u8];
    out.extend(numbers);
    out
}

/// The DER the Security framework signs in, as r then s.
fn from_der(der: &[u8]) -> Option<[u8; SIGNATURE_LEN]> {
    let [0x30, len, rest @ ..] = der else { return None };
    if *len as usize != rest.len() || *len >= 0x80 {
        return None;
    }
    let mut out = [0u8; SIGNATURE_LEN];
    let mut rest = rest;
    for half in out.chunks_mut(32) {
        let [2, len, after @ ..] = rest else { return None };
        let len = *len as usize;
        if len == 0 || len > after.len() {
            return None;
        }
        let (number, after) = after.split_at(len);
        let number = &number[number.iter().take_while(|b| **b == 0).count()..];
        if number.len() > 32 {
            return None;
        }
        half[32 - number.len()..].copy_from_slice(number);
        rest = after;
    }
    rest.is_empty().then_some(out)
}

/// Whether `signature` is `public`'s signature of `message`.
pub fn verify(public: &[u8; PUBLIC_LEN], message: &[u8], signature: &[u8]) -> bool {
    let Ok(signature) = <&[u8; SIGNATURE_LEN]>::try_from(signature) else {
        return false;
    };
    let Ok(key) = import(None, public) else {
        return false;
    };
    let hash = data(&sha256(message));
    let signature = data(&to_der(signature));
    let mut error = std::ptr::null();
    let good = unsafe { SecKeyVerifySignature(key.0, kSecKeyAlgorithmECDSASignatureDigestX962SHA256, hash.0, signature.0, &mut error) };
    forget(error);
    good != 0
}

/// Whether `public` is a point on P-256 (a key someone could hold).
pub fn valid_public(public: &[u8; PUBLIC_LEN]) -> bool {
    import(None, public).is_ok()
}

/// macOS' AES-256 over whole blocks, in place, each on its own (ECB).
fn aes(key: &[u8; 32], blocks: &mut [u8]) {
    debug_assert!(blocks.len().is_multiple_of(16));
    let mut written = 0usize;
    let status = unsafe {
        CCCrypt(
            kCCEncrypt,
            kCCAlgorithmAES,
            kCCOptionECBMode,
            key.as_ptr(),
            key.len(),
            std::ptr::null(),
            blocks.as_ptr(),
            blocks.len(),
            blocks.as_mut_ptr(),
            blocks.len(),
            &mut written,
        )
    };
    assert!(status == 0 && written == blocks.len(), "AES with a 32-byte key over whole blocks does not fail");
}

/// AES-256-GCM: the ciphertext with the 16-byte tag after it. It cannot fail here; the
/// result is for Windows, whose crypto can.
pub fn seal(key: &[u8; 32], nonce: &[u8; NONCE_LEN], aad: &[u8], plain: &[u8]) -> Result<Vec<u8>> {
    Ok(gcm::seal(&|blocks| aes(key, blocks), nonce, aad, plain))
}

/// Opens what [`seal`] made; None if it was changed or the key is wrong.
pub fn open(key: &[u8; 32], nonce: &[u8; NONCE_LEN], aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    gcm::open(&|blocks| aes(key, blocks), nonce, aad, sealed)
}

/// What [`protect`] seals under.
const PROTECT_AAD: &[u8] = b"Anchor Watch keys";

/// The key [`protect`] seals with: 32 random bytes kept in this account's Keychain (a
/// password named "Anchor Watch keys"), made the first time one is asked for. Asked of
/// the Keychain once a run.
fn keychain_key() -> Result<[u8; 32]> {
    static KEY: Mutex<Option<[u8; 32]>> = Mutex::new(None);
    let mut kept = KEY.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(key) = *kept {
        return Ok(key);
    }
    let service = text("Anchor Watch keys");
    let account = text("key file");
    let read = || -> Result<Option<[u8; 32]>> {
        let mut found = std::ptr::null();
        let status = unsafe {
            let query = dictionary(&[
                (kSecClass, kSecClassGenericPassword),
                (kSecAttrService, service.0),
                (kSecAttrAccount, account.0),
                (kSecReturnData, kCFBooleanTrue),
            ]);
            SecItemCopyMatching(query.0, &mut found)
        };
        let found = Cf::new(found);
        match status {
            errSecSuccess => {
                let found = found.map(|f| bytes(&f)).unwrap_or_default();
                let key = <[u8; 32]>::try_from(&found[..]).map_err(|_| anyhow!("the key in the Keychain is not one of ours"))?;
                Ok(Some(key))
            }
            errSecItemNotFound => Ok(None),
            status => bail!("the Keychain would not give the key (error {status})"),
        }
    };
    let key = match read()? {
        Some(key) => key,
        None => {
            let key = random::<32>();
            let value = data(&key);
            let status = unsafe {
                let item = dictionary(&[
                    (kSecClass, kSecClassGenericPassword),
                    (kSecAttrService, service.0),
                    (kSecAttrAccount, account.0),
                    (kSecValueData, value.0),
                ]);
                SecItemAdd(item.0, std::ptr::null_mut())
            };
            match status {
                errSecSuccess => key,
                // Another copy of the app made one in the meantime: theirs it is.
                errSecDuplicateItem => read()?.ok_or_else(|| anyhow!("the Keychain lost the key it said it had"))?,
                status => bail!("the Keychain would not keep the key (error {status})"),
            }
        }
    };
    *kept = Some(key);
    Ok(key)
}

/// Encrypts `data` so only this account on this Mac can read it back: sealed with a key
/// that is kept in the account's Keychain. The nonce, then what [`seal`] gives.
pub fn protect(data: &[u8]) -> Result<Vec<u8>> {
    let key = keychain_key()?;
    let nonce = random::<NONCE_LEN>();
    let mut out = nonce.to_vec();
    out.extend(seal(&key, &nonce, PROTECT_AAD, data)?);
    Ok(out)
}

/// Reads back what [`protect`] made.
pub fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
    let Some((nonce, sealed)) = data.split_first_chunk::<NONCE_LEN>() else {
        bail!("that was not protected by this app");
    };
    open(&keychain_key()?, nonce, PROTECT_AAD, sealed).ok_or_else(|| anyhow!("that was protected by another account, or changed since"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_turn_into_der_and_back() {
        let mut raw = [0u8; SIGNATURE_LEN];
        // r with its first bit set (padded in DER), s with leading zeros (shortened).
        raw[0] = 0x80;
        raw[31] = 1;
        raw[63] = 7;
        let der = to_der(&raw);
        assert_eq!(der[..5], [0x30, 38, 2, 33, 0]);
        assert_eq!(der[der.len() - 3..], [2, 1, 7]);
        assert_eq!(from_der(&der), Some(raw));
        assert_eq!(from_der(&to_der(&[0u8; SIGNATURE_LEN])), Some([0u8; SIGNATURE_LEN]));
        assert_eq!(from_der(&der[..der.len() - 1]), None);
        assert_eq!(from_der(&[]), None);
    }
}
