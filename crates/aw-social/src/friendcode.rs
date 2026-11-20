//! Friend codes: twelve characters to read out or type, in place of an invite link that
//! runs to hundreds.
//!
//! The link has to be long because it carries the inviter's keys and addresses. A code
//! carries nothing: both sides work the same two secrets out of it, a seed for a key
//! pair and a sealing key. The inviter puts the invite on the Mainline DHT, sealed
//! with the sealing key, under the key pair's public half; whoever types the code
//! finds it there and opens it. The app does the publishing and the looking up
//! (`dht.rs`); this module is the code itself and what is worked out of it.
//!
//! A code is the whole secret, so it is made to be hard to guess and slow to try: 60
//! random bits, and a key derivation that takes a good part of a second for each
//! guess (PBKDF2, many rounds). Someone who watches the DHT sees only a public key and
//! sealed bytes, and would have to run that derivation for every code there could be.
//! On top of that the app lets a code be used once and keeps it for a day.
//!
//! Whoever holds a code holds the key pair too, so they could put another invite in
//! its place. That is why a code is for one person and one use, why the invite carries
//! the time it runs out, and why the inviter looks at what is behind its code before
//! refreshing it and takes the code back if it is no longer its own.

use anyhow::Result;

use crate::crypto;

/// Characters in a code. It is shown in groups of [`GROUP`] with dashes between.
pub const CODE_LEN: usize = 12;
const GROUP: usize = 4;
/// How long a code works for.
pub const CODE_HOURS: f64 = 24.0;
/// Crockford's base 32: no I, L, O or U, so nothing in a code can be read two ways.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// Rounds of PBKDF2-HMAC-SHA256 between a code and its secrets: what makes each guess
/// cost. A change here makes old and new copies of the app deaf to each other's codes.
const ROUNDS: u64 = 300_000;
const SALT: &[u8] = b"anchor-watch friend code v1";
/// What may stand between a code's two halves: a hyphen, or whatever dash a chat
/// program turned it into.
const DASHES: [char; 8] = [
    '-', '\u{2010}', '\u{2011}', '\u{2012}', '\u{2013}', '\u{2014}', '\u{2015}', '\u{2212}',
];

/// What both sides work out of a code.
pub struct CodeKeys {
    /// The seed of the key pair the invite is published under (ed25519, on the DHT).
    pub seed: [u8; 32],
    /// What the invite is sealed with.
    pub key: [u8; 32],
}

/// A new code, as it is kept and typed: twelve characters, no dashes.
pub fn new_code() -> String {
    // Eight random bytes; twelve characters take 60 of their bits.
    let random = crypto::random::<8>();
    let mut bits = u64::from_be_bytes(random);
    (0..CODE_LEN)
        .map(|_| {
            let c = ALPHABET[(bits & 31) as usize] as char;
            bits >>= 5;
            c
        })
        .collect()
}

/// A code as people write it, made plain: upper case, no dashes or spaces, and the
/// letters that look like digits read as those digits (O as 0, I and L as 1). None when
/// what is left is not a code.
pub fn normalize(text: &str) -> Option<String> {
    let code: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && !DASHES.contains(c))
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect();
    (code.len() == CODE_LEN && code.bytes().all(|b| ALPHABET.contains(&b))).then_some(code)
}

/// A code as it is shown: `K7Q4-MZ2P-8XAB`.
pub fn display(code: &str) -> String {
    if code.len() != CODE_LEN || !code.is_ascii() {
        return code.to_string();
    }
    code.as_bytes()
        .chunks(GROUP)
        .map(|group| String::from_utf8_lossy(group))
        .collect::<Vec<_>>()
        .join("-")
}

/// The secrets of a code (one [`normalize`] gave). Slow on purpose: a good part of a
/// second.
pub fn derive(code: &str) -> Result<CodeKeys> {
    let root = crypto::pbkdf2_sha256(code.as_bytes(), SALT, ROUNDS)?;
    let part = |label: &[u8]| crypto::sha256(&[label, &root[..]].concat());
    Ok(CodeKeys {
        seed: part(b"anchor-watch friend code seed"),
        key: part(b"anchor-watch friend code key"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_twelve_plain_characters_and_read_back_however_typed() {
        for _ in 0..200 {
            let code = new_code();
            assert_eq!(code.len(), CODE_LEN);
            assert_eq!(normalize(&code).as_deref(), Some(code.as_str()));
            let shown = display(&code);
            assert_eq!(shown.len(), CODE_LEN + 2);
            assert_eq!(shown.matches('-').count(), 2);
            assert_eq!(normalize(&shown).as_deref(), Some(code.as_str()));
            assert_eq!(
                normalize(&shown.replace('-', "\u{2013}")).as_deref(),
                Some(code.as_str())
            );
            assert_eq!(
                normalize(&format!("  {} ", shown.to_lowercase())).as_deref(),
                Some(code.as_str())
            );
        }
        // Letters that look like digits are read as the digits.
        assert_eq!(normalize("oil0-O11i-Ll0o").as_deref(), Some("011001111100"));
        // Not codes: too short, too long, a character outside the alphabet, a link.
        for not in [
            "",
            "K7Q4-MZ2P-8XA",
            "K7Q4-MZ2P-8XABC",
            "K7Q4-MZ2P-8XAU",
            "K7Q4_MZ2P_8XAB",
            "K7Q4M-Z2P8X",
            "anchorwatch://invite/eyJzYW1wbGUiOnRydWV9",
        ] {
            assert_eq!(normalize(not), None, "{not}");
        }
        // Two codes are not the same code.
        assert_ne!(new_code(), new_code());
    }

    #[test]
    fn both_sides_work_the_same_secrets_out_of_a_code() {
        let a = derive("K7Q4MZ2P8XAB").unwrap();
        let b = derive(&normalize("k7q4-mz2p-8xab").unwrap()).unwrap();
        assert_eq!(a.seed, b.seed);
        assert_eq!(a.key, b.key);
        assert_ne!(a.seed, a.key);
        let other = derive("K7Q4MZ2P8XAC").unwrap();
        assert_ne!(a.seed, other.seed);
        assert_ne!(a.key, other.key);
    }
}
