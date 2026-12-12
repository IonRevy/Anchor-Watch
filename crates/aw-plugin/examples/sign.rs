//! Signs plugins with their author's key:
//!
//!   cargo run -p aw-plugin --example sign -- <key file> <plugin.awp>...
//!
//! and the app's own releases, with the same key:
//!
//!   cargo run -p aw-plugin --example sign -- <key file> --release <version> <program.exe>
//!
//! which writes `<program.exe>.sig` beside the program, to publish with it.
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
    let files: Vec<String> = args.collect();
    if files.first().map(String::as_str) == Some("--release") {
        let [_, version, program] = files.as_slice() else {
            bail!("usage: sign <key file> --release <version> <program.exe>");
        };
        let mut hash = crypto::Sha256::new();
        let mut file = std::fs::File::open(program).with_context(|| format!("reading {program}"))?;
        let mut buffer = vec![0u8; 1 << 20];
        loop {
            let read = std::io::Read::read(&mut file, &mut buffer)?;
            if read == 0 {
                break;
            }
            hash.update(&buffer[..read]);
        }
        let hash = hash.finish();
        let signature = aw_plugin::release::sign(version, &hash, &key)?;
        if !aw_plugin::release::Signature::read(&signature)?.holds(&hash) {
            bail!("{program}: the signature did not hold");
        }
        let out = format!("{program}.sig");
        std::fs::write(&out, signature).with_context(|| format!("writing {out}"))?;
        println!("signed {program} as version {version}: {out}");
        return Ok(());
    }
    for file in files {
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
