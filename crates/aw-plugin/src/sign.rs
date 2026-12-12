//! A plugin's signature: who made it, checked against every file in it.
//!
//! A signed plugin has a file named `SIGNATURE` at its top: the author's public key and
//! a signature, both in hex, as JSON. What is signed is a list of every other file's
//! name and SHA-256, in name order, so it does not matter how the files were packed. A
//! plugin whose files were changed after signing, or whose signature is by another key
//! than the file says, is refused. The app remembers which key a plugin's id belongs to
//! and takes no other for it (`plugins.rs`): a plugin can be passed from friend to
//! friend, and nobody on the way can change it.
//!
//! The key is the kind the app's identities use (P-256, Windows' own).

use anyhow::{Context, Result, bail};
use aw_social::crypto::{self, KeyPair, PUBLIC_LEN, SIGNATURE_LEN};
use serde::{Deserialize, Serialize};

use crate::Files;
use crate::archive::{Archive, zip};

/// The signature's file, at the plugin's top.
pub const SIGNATURE: &str = "SIGNATURE";

/// What goes before the list of files in what is signed: a signature made for anything
/// else is not one of a plugin.
const CONTEXT: &[u8] = b"Anchor Watch plugin 1\0";

#[derive(Serialize, Deserialize)]
struct Signature {
    /// The author's public key, in hex.
    key: String,
    /// The signature over the files, in hex.
    signature: String,
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != N * 2 || !text.is_ascii() {
        return None;
    }
    let mut out = [0u8; N];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// What a signature is over: every file but the signature itself, by name and hash.
fn message(mut files: Vec<(String, [u8; 32])>) -> Vec<u8> {
    files.sort();
    let mut out = CONTEXT.to_vec();
    for (name, hash) in files {
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        out.extend_from_slice(&hash);
    }
    out
}

/// Who signed these files: None if there is no signature, an error if there is one and
/// it does not hold.
pub(crate) fn signer(files: &Files) -> Result<Option<String>> {
    if !files.has(SIGNATURE) {
        return Ok(None);
    }
    let said: Signature = serde_json::from_slice(&files.read(SIGNATURE)?).context("its signature cannot be read")?;
    let key = unhex::<PUBLIC_LEN>(&said.key).filter(crypto::valid_public).context("its signature names no key")?;
    let signature = unhex::<SIGNATURE_LEN>(&said.signature).context("its signature cannot be read")?;
    let mut hashes = Vec::new();
    for name in files.names()? {
        if name != SIGNATURE {
            hashes.push((name.clone(), crypto::sha256(&files.read(&name)?)));
        }
    }
    if !crypto::verify(&key, &message(hashes), &signature) {
        bail!("its files were changed after it was signed");
    }
    Ok(Some(hex(&key)))
}

/// The `.awp` in `bytes`, signed with `key`: the same files (a signature it had is
/// replaced) and the new signature.
pub fn sign_archive(bytes: Vec<u8>, key: &KeyPair) -> Result<Vec<u8>> {
    let archive = Archive::read(bytes)?;
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for name in archive.names().filter(|n| *n != SIGNATURE && !n.ends_with('/')) {
        files.push((name.to_string(), archive.file(name)?));
    }
    let hashes = files.iter().map(|(n, b)| (n.clone(), crypto::sha256(b))).collect();
    let signature = Signature {
        key: hex(&key.public()),
        signature: hex(&key.sign(&message(hashes))),
    };
    files.push((SIGNATURE.to_string(), serde_json::to_vec(&signature)?));
    let listed: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
    Ok(zip(&listed, true))
}

/// A key as people can compare it: the first 8 bytes of its SHA-256, in groups of four.
pub fn short(key_hex: &str) -> String {
    let hash = hex(&crypto::sha256(key_hex.as_bytes())[..8]).to_uppercase();
    hash.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join(" ")
}
