//! The signature of a release of the app itself, which the app checks before it puts a
//! downloaded program in its own place (`update.rs`). It is made with the key plugins
//! are signed with, by the same tool (`examples/sign.rs`), and published beside the
//! program as `<program>.sig`: the version, the public key and the signature, as JSON.
//!
//! What is signed is the version and the program's SHA-256. The version is part of it
//! so that an older program, however genuine, cannot be passed off as a newer one.

use anyhow::{Context, Result};
use aw_social::crypto::{self, KeyPair, PUBLIC_LEN, SIGNATURE_LEN};
use serde::{Deserialize, Serialize};

use crate::sign::{hex, unhex};

/// What goes before the version in what is signed: a signature made for anything else
/// is not one of a release.
const CONTEXT: &[u8] = b"Anchor Watch release 1\0";

#[derive(Serialize, Deserialize)]
pub struct Signature {
    /// The version the program is, as its release is named (`1.0.2`).
    pub version: String,
    /// The signer's public key, in hex.
    pub key: String,
    /// The signature, in hex.
    signature: String,
}

fn message(version: &str, hash: &[u8; 32]) -> Vec<u8> {
    let mut out = CONTEXT.to_vec();
    out.extend_from_slice(version.as_bytes());
    out.push(0);
    out.extend_from_slice(hash);
    out
}

/// The `.sig` file for the program with this SHA-256, released as `version`.
pub fn sign(version: &str, hash: &[u8; 32], key: &KeyPair) -> Result<Vec<u8>> {
    let signature = Signature {
        version: version.to_string(),
        key: hex(&key.public()),
        signature: hex(&key.sign(&message(version, hash))),
    };
    Ok(serde_json::to_vec(&signature)?)
}

impl Signature {
    pub fn read(bytes: &[u8]) -> Result<Self> {
        serde_json::from_slice(bytes).context("the release's signature cannot be read")
    }

    /// Whether this is its key's signature of the program with this SHA-256.
    pub fn holds(&self, hash: &[u8; 32]) -> bool {
        let Some(key) = unhex::<PUBLIC_LEN>(&self.key).filter(crypto::valid_public) else {
            return false;
        };
        let Some(signature) = unhex::<SIGNATURE_LEN>(&self.signature) else {
            return false;
        };
        crypto::verify(&key, &message(&self.version, hash), &signature)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_holds_for_its_program_and_version_only() {
        let key = KeyPair::new_signing().unwrap();
        let hash = crypto::sha256(b"the program");
        let signed = Signature::read(&sign("1.0.2", &hash, &key).unwrap()).unwrap();
        assert_eq!(signed.key, hex(&key.public()));
        assert!(signed.holds(&hash));
        // Another program.
        assert!(!signed.holds(&crypto::sha256(b"another program")));
        // The same program said to be a later version.
        let mut later = Signature::read(&sign("1.0.2", &hash, &key).unwrap()).unwrap();
        later.version = "1.0.3".into();
        assert!(!later.holds(&hash));
        // Another key named over the same signature.
        let mut other = Signature::read(&sign("1.0.2", &hash, &key).unwrap()).unwrap();
        other.key = hex(&KeyPair::new_signing().unwrap().public());
        assert!(!other.holds(&hash));
    }
}
