//! Join codes and links.
//!
//! A code is six characters from an alphabet without look-alikes (no 0/O, 1/I/L, U),
//! shown as `K7Q-4MZ`. A node makes up a new one each time it starts; requests to it
//! carry it, and from outside its network nothing is answered without it. A link
//! carries the code and the node's address:
//! `anchorwatch://join/K7Q4MZ?at=192.168.1.20:47800`.

use std::fmt;
use std::net::SocketAddr;
use std::str::FromStr;

use anyhow::{Result, bail};

const ALPHABET: &[u8; 30] = b"23456789ABCDEFGHJKMNPQRSTVWXYZ";
const LEN: usize = 6;
const SCHEME: &str = "anchorwatch://";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JoinCode([u8; LEN]);

impl JoinCode {
    pub fn random() -> Self {
        let mut bytes = [0u8; LEN];
        // 30 does not divide 256, so redraw the few values that would bias the result.
        let mut filled = 0;
        while filled < LEN {
            let mut buf = [0u8; 16];
            getrandom::fill(&mut buf).expect("the OS random number generator failed");
            for b in buf {
                if filled < LEN && b < 240 {
                    bytes[filled] = ALPHABET[(b % 30) as usize];
                    filled += 1;
                }
            }
        }
        Self(bytes)
    }

    /// The code without the dash, as sent on the wire and in mDNS: `K7Q4MZ`.
    pub fn compact(&self) -> String {
        String::from_utf8_lossy(&self.0).into_owned()
    }
}

/// Shown to people with a dash in the middle: `K7Q-4MZ`.
impl fmt::Display for JoinCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = self.compact();
        write!(f, "{}-{}", &s[..3], &s[3..])
    }
}

impl FromStr for JoinCode {
    type Err = anyhow::Error;

    /// Accepts any case, with or without the dash and spaces.
    fn from_str(s: &str) -> Result<Self> {
        let chars: Vec<u8> = s
            .bytes()
            .filter(|b| !matches!(b, b'-' | b' ' | b'\t'))
            .map(|b| b.to_ascii_uppercase())
            .collect();
        if chars.len() != LEN || !chars.iter().all(|c| ALPHABET.contains(c)) {
            bail!("codes have six letters and digits, like K7Q-4MZ");
        }
        let mut bytes = [0u8; LEN];
        bytes.copy_from_slice(&chars);
        Ok(Self(bytes))
    }
}

/// The link for the node with `code` whose signaling server answers at `address`.
pub fn link(code: &JoinCode, address: SocketAddr) -> String {
    format!("{SCHEME}join/{}?at={address}", code.compact())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_codes_use_the_alphabet_and_round_trip() {
        for _ in 0..200 {
            let code = JoinCode::random();
            let shown = code.to_string();
            assert_eq!(shown.len(), 7);
            assert_eq!(&shown[3..4], "-");
            assert_eq!(shown.parse::<JoinCode>().unwrap(), code);
            assert_eq!(code.compact().parse::<JoinCode>().unwrap(), code);
        }
    }

    #[test]
    fn codes_are_forgiving_about_case_and_dashes() {
        let code: JoinCode = "K7Q-4MZ".parse().unwrap();
        assert_eq!(" k7q 4mz ".parse::<JoinCode>().unwrap(), code);
        assert_eq!("k7q4mz".parse::<JoinCode>().unwrap(), code);
    }

    #[test]
    fn look_alikes_and_wrong_lengths_are_rejected() {
        for bad in [
            "K7Q-4M", "K7Q-4MZZ", "K0Q-4MZ", "K7Q-4MO", "K1Q-4MZ", "KIQ-4MZ", "",
        ] {
            assert!(bad.parse::<JoinCode>().is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn links_carry_the_address() {
        let code: JoinCode = "K7Q4MZ".parse().unwrap();
        let address: SocketAddr = "192.168.1.20:47800".parse().unwrap();
        assert_eq!(
            link(&code, address),
            "anchorwatch://join/K7Q4MZ?at=192.168.1.20:47800"
        );
        let v6: SocketAddr = "[2001:db8::1]:47800".parse().unwrap();
        assert_eq!(
            link(&code, v6),
            "anchorwatch://join/K7Q4MZ?at=[2001:db8::1]:47800"
        );
    }
}
