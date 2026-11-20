//! AES-GCM's own part (NIST SP 800-38D), over an AES the caller brings: counter mode for
//! the secrecy, and GHASH for the tag. For systems whose crypto has no AES-GCM an app may
//! call (macOS); on Windows the tests hold it against CNG's.
//!
//! Only 12-byte nonces and 16-byte tags, which is all the app uses. Nothing here depends
//! on the data it works on: GHASH's multiplication takes the same steps whatever the bits
//! are, and tags are compared without stopping at the first difference.

use super::{NONCE_LEN, TAG_LEN};

/// Encrypts whole 16-byte blocks in place, each on its own (ECB).
pub(super) type Blocks<'a> = &'a dyn Fn(&mut [u8]);

/// How much keystream is made at a time.
const STRIDE: usize = 64 * 1024;

/// The product of `x` and `y` in GCM's field, both as blocks read big-endian.
fn multiply(x: u128, y: u128) -> u128 {
    let mut z = 0u128;
    let mut v = y;
    for i in 0..128 {
        let bit = (x >> (127 - i)) & 1;
        z ^= v & bit.wrapping_neg();
        let carry = v & 1;
        v = (v >> 1) ^ ((0xE1u128 << 120) & carry.wrapping_neg());
    }
    z
}

fn ghash(h: u128, aad: &[u8], cipher: &[u8]) -> u128 {
    let mut y = 0u128;
    for part in [aad, cipher] {
        for chunk in part.chunks(16) {
            let mut block = [0u8; 16];
            block[..chunk.len()].copy_from_slice(chunk);
            y = multiply(y ^ u128::from_be_bytes(block), h);
        }
    }
    let lengths = ((aad.len() as u128 * 8) << 64) | (cipher.len() as u128 * 8);
    multiply(y ^ lengths, h)
}

fn counter_block(nonce: &[u8; NONCE_LEN], counter: u32) -> [u8; 16] {
    let mut block = [0u8; 16];
    block[..NONCE_LEN].copy_from_slice(nonce);
    block[NONCE_LEN..].copy_from_slice(&counter.to_be_bytes());
    block
}

/// Counter mode over `data`, in place. The first block of data takes counter 2: 1 is the
/// tag's.
fn keystream(aes: Blocks, nonce: &[u8; NONCE_LEN], data: &mut [u8]) {
    let mut counter = 2u32;
    let mut stream = Vec::with_capacity(STRIDE.min(data.len().next_multiple_of(16)));
    for part in data.chunks_mut(STRIDE) {
        stream.clear();
        for _ in 0..part.len().div_ceil(16) {
            stream.extend_from_slice(&counter_block(nonce, counter));
            counter = counter.wrapping_add(1);
        }
        aes(&mut stream);
        for (byte, key) in part.iter_mut().zip(&stream) {
            *byte ^= key;
        }
    }
}

fn tag(aes: Blocks, nonce: &[u8; NONCE_LEN], aad: &[u8], cipher: &[u8]) -> [u8; TAG_LEN] {
    let mut h = [0u8; 16];
    aes(&mut h);
    let mut mask = counter_block(nonce, 1);
    aes(&mut mask);
    (ghash(u128::from_be_bytes(h), aad, cipher) ^ u128::from_be_bytes(mask)).to_be_bytes()
}

/// The ciphertext with the 16-byte tag after it.
pub(super) fn seal(aes: Blocks, nonce: &[u8; NONCE_LEN], aad: &[u8], plain: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(plain.len() + TAG_LEN);
    out.extend_from_slice(plain);
    keystream(aes, nonce, &mut out);
    let tag = tag(aes, nonce, aad, &out);
    out.extend_from_slice(&tag);
    out
}

/// Opens what [`seal`] made; None if it was changed or the key is wrong.
pub(super) fn open(aes: Blocks, nonce: &[u8; NONCE_LEN], aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    if sealed.len() < TAG_LEN {
        return None;
    }
    let (body, theirs) = sealed.split_at(sealed.len() - TAG_LEN);
    let ours = tag(aes, nonce, aad, body);
    let difference = ours.iter().zip(theirs).fold(0u8, |d, (a, b)| d | (a ^ b));
    if difference != 0 {
        return None;
    }
    let mut out = body.to_vec();
    keystream(aes, nonce, &mut out);
    Some(out)
}

#[cfg(all(test, windows))]
mod tests {
    use windows::Win32::Security::Cryptography::*;

    use super::super::random;
    use super::*;

    /// Windows' AES, a block at a time.
    fn aes(key: &[u8; 32]) -> impl Fn(&mut [u8]) {
        let mut handle = BCRYPT_KEY_HANDLE::default();
        unsafe { BCryptGenerateSymmetricKey(BCRYPT_AES_ECB_ALG_HANDLE, &mut handle, None, key, 0) }
            .ok()
            .unwrap();
        move |blocks: &mut [u8]| {
            let input = blocks.to_vec();
            let mut written = 0u32;
            unsafe { BCryptEncrypt(handle, Some(&input), None, None, Some(blocks), &mut written, BCRYPT_FLAGS(0)) }
                .ok()
                .unwrap();
        }
    }

    /// Test case 16 of the GCM specification's own (AES-256, 96-bit nonce, with AAD).
    #[test]
    fn the_specifications_test_case() {
        fn hex(text: &str) -> Vec<u8> {
            (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
        }
        let key: [u8; 32] = hex("feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308").try_into().unwrap();
        let nonce: [u8; 12] = hex("cafebabefacedbaddecaf888").try_into().unwrap();
        let aad = hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
        let plain = hex(
            "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39",
        );
        let sealed = seal(&aes(&key), &nonce, &aad, &plain);
        assert_eq!(
            sealed,
            hex(
                "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662\
                 76fc6ece0f4e1768cddf8853bb2d551b"
            )
        );
        assert_eq!(open(&aes(&key), &nonce, &aad, &sealed).unwrap(), plain);
    }

    /// Ours and Windows' give the same bytes, and each opens the other's, at every length
    /// round a block's edge and past one stride of keystream.
    #[test]
    fn ours_is_windows_own() {
        for len in (0..70).chain([4095, 4096, 4097, STRIDE - 1, STRIDE, STRIDE + 17, 3 * STRIDE + 5]) {
            let key = random::<32>();
            let nonce = random::<12>();
            let plain: Vec<u8> = (0..len).map(|i| (i * 31 + len) as u8).collect();
            let aad = &plain[..len.min(23)];
            let ours = seal(&aes(&key), &nonce, aad, &plain);
            let windows = super::super::seal(&key, &nonce, aad, &plain).unwrap();
            assert_eq!(ours, windows, "length {len}");
            assert_eq!(open(&aes(&key), &nonce, aad, &windows).unwrap(), plain);
            let mut changed = windows.clone();
            *changed.last_mut().unwrap() ^= 0x80;
            assert!(open(&aes(&key), &nonce, aad, &changed).is_none());
        }
    }
}
