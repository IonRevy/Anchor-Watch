//! Signs plugins with their author's key:
//!
//!   cargo run -p aw-plugin --example sign -- <key file> <plugin.awp>...
//!
//! The key file is made if it is not there (kept for this Windows user alone: it cannot
//! be read on another PC or by another user, so keep a copy of the PC's user or sign
//! from this one). With no plugin named, it only says the key. A plugin that had a
//! signature gets a new one. Keep the key file out of the repository: whoever has it can
//! sign as you.

use std::path::Path;

use anyhow::{Context, Result, bail};
use aw_social::crypto::{self, KeyPair};

fn key(path: &Path) -> Result<KeyPair> {
    if path.is_file() {
        let saved = crypto::unprotect(&std::fs::read(path)?).context("the key file is not this Windows user's")?;
        return KeyPair::restore_signing(&saved);
    }
    let key = KeyPair::new_signing()?;
    std::fs::write(path, crypto::protect(&key.save())?).with_context(|| format!("writing {}", path.display()))?;
    println!("made a new key: {}", path.display());
    Ok(key)
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let Some(key_file) = args.next() else {
        bail!("usage: sign <key file> <plugin.awp>...");
    };
    let key = key(Path::new(&key_file))?;
    let public = aw_plugin::sign::hex(&key.public());
    println!("key: {public}");
    println!("shown as: {}", aw_plugin::sign::short(&public));
    for file in args {
        let signed = aw_plugin::sign::sign_archive(std::fs::read(&file).with_context(|| format!("reading {file}"))?, &key)?;
        std::fs::write(&file, signed).with_context(|| format!("writing {file}"))?;
        let plugin = aw_plugin::Plugin::open(Path::new(&file)).map_err(|r| anyhow::anyhow!("{file} does not open once signed: {}", r.reason))?;
        if plugin.signer.as_deref() != Some(public.as_str()) {
            bail!("{file}: the signature did not hold");
        }
        println!("signed {file} ({} {})", plugin.id(), plugin.manifest.plugin.version);
    }
    Ok(())
}
