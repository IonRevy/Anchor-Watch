//! Getting a plugin from someone who is using it.
//!
//! **This is the temporary way, kept in one place so it can be taken out whole.** A
//! plugin can hold a program, and a program from another person's PC is a risk the user
//! takes with one click here. The way meant to stay is the plugin's own download page
//! (`[plugin] page` in its `plugin.toml`): the app says which plugin is needed and where
//! it comes from, and the user fetches it themselves. When every plugin names its page,
//! [`get_plugin`] and the two requests below go, and what is left is [`plugin_offer`]
//! (which already carries the page) for the notice to link to.
//!
//! Nothing is ever sent unasked. The one who lacks a plugin asks the one who has it on:
//! - `plugin-offer` (`id`): answered with its name, version, size, hash and page;
//! - `plugin-piece` (`id`, `offset`): answered with that piece of the `.awp` file.
//!
//! Only a plugin that is installed and on is offered, and only to someone this user
//! knows (a friend, or a member of a group they are both in). The one asking checks the
//! file against the hash it was offered (which catches a damaged transfer), installs it
//! as a file picked on the Plugins page is installed, turns it on and runs its check.
//! Installing is where a dishonest sender is caught: the plugin must be signed by its
//! author, with the key its id is known by here if it is known (`plugins.rs`), so a
//! friend can pass a plugin on and cannot change it. A plugin that cannot
//! work here stays installed and off, and the user is told why.
//!
//! One that runs programs of its own (`native_code`), or is signed by a key other than
//! Anchor Watch's, is not turned on by the fetch: what arrived is read first, and the
//! user is asked again, knowing it now (and shown who signed it), before any of it runs. A plugin in developer mode is never offered.

use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use aw_social::crypto;
use aw_social::identity::{bytes_of, hex, with_bytes};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager};

use crate::settings::Settings;
use crate::social::Social;

/// How much of the file one answer carries.
const PIECE: u64 = 256 * 1024;

/// A plugin as its holder describes it to someone who asks.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    pub id: String,
    pub name: String,
    pub version: String,
    /// The `.awp` file's size and SHA-256.
    pub size: u64,
    pub hash: String,
    /// Where its maker has it for download, when the plugin says.
    #[serde(default)]
    pub page: Option<String>,
}

/// Answers `plugin-offer` and `plugin-piece` from `peer`. The answer is the same whether
/// a plugin is not here, not on, or not theirs to ask for.
pub fn answer(social: &Social, peer: &str, kind: &str, payload: &Value) -> Result<Value> {
    let id = payload["id"].as_str().unwrap_or("");
    let shared = social.knows(peer).then(|| crate::plugins::shared(id)).flatten().ok_or_else(|| anyhow!("no such plugin here"))?;
    let bytes = std::fs::read(&shared.file)?;
    if kind == "plugin-offer" {
        return Ok(serde_json::to_value(Offer {
            id: id.to_string(),
            name: shared.name,
            version: shared.version,
            size: bytes.len() as u64,
            hash: hex(&crypto::sha256(&bytes)),
            page: shared.page,
        })?);
    }
    let offset = payload["offset"].as_u64().unwrap_or(0).min(bytes.len() as u64) as usize;
    let end = (offset + PIECE as usize).min(bytes.len());
    Ok(with_bytes(json!({}), &bytes[offset..end]))
}

fn ask_offer(social: &Social, from: &str, id: &str) -> Result<Offer> {
    let offer: Offer = serde_json::from_value(social.ask(from, &json!({ "t": "plugin-offer", "id": id }))?)?;
    if offer.id != id || offer.size == 0 || offer.size > aw_plugin::archive::MOST {
        bail!("They offered something that is not that plugin.");
    }
    Ok(offer)
}

/// What `from` offers of plugin `id`: for the notice to say what would be fetched.
#[tauri::command]
pub async fn plugin_offer(app: AppHandle, from: String, id: String) -> Result<Offer, String> {
    let social = app.state::<Arc<Social>>().inner().clone();
    tauri::async_runtime::spawn_blocking(move || ask_offer(&social, &from, &id).map_err(|e| format!("{e:#}")))
        .await
        .map_err(|e| e.to_string())?
}

/// Fetches plugin `id` from `from`, installs it, turns it on and runs its check, telling
/// the page how far the file is (`plugin-progress`). An error says which step failed; a
/// plugin that was installed but cannot work here stays installed and off. True: it is
/// on. False: it runs programs of its own, so it is installed and left off for the user
/// to turn on themselves.
#[tauri::command]
pub async fn get_plugin(app: AppHandle, from: String, id: String) -> Result<bool, String> {
    let social = app.state::<Arc<Social>>().inner().clone();
    let progress = app.clone();
    let wanted = id.clone();
    let bytes = tauri::async_runtime::spawn_blocking(move || -> Result<Vec<u8>> {
        let offer = ask_offer(&social, &from, &wanted)?;
        let mut bytes = Vec::with_capacity(offer.size as usize);
        while (bytes.len() as u64) < offer.size {
            let reply = social.ask(&from, &json!({ "t": "plugin-piece", "id": wanted, "offset": bytes.len() }))?;
            let piece = bytes_of(&reply).filter(|p| !p.is_empty()).ok_or_else(|| anyhow!("They stopped sending the plugin."))?;
            if piece.len() as u64 > PIECE || bytes.len() as u64 + piece.len() as u64 > offer.size {
                bail!("The plugin arrived damaged.");
            }
            bytes.extend_from_slice(&piece);
            let _ = progress.emit("plugin-progress", json!({ "id": wanted, "received": bytes.len(), "size": offer.size }));
        }
        if hex(&crypto::sha256(&bytes)) != offer.hash {
            bail!("The plugin arrived damaged.");
        }
        Ok(bytes)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("The plugin could not be fetched: {e:#}"))?;

    let settings = app.state::<Settings>();
    let installed = crate::plugins::install_bytes(&settings, &bytes)?;
    if installed != id {
        return Err(format!("What arrived is another plugin ({installed}). It was installed and left off."));
    }
    // Left off for the user to decide, knowing what arrived: a plugin that runs programs
    // of its own, and one signed by a key that is not Anchor Watch's (the app cannot say
    // whose it is; the user is shown the key).
    if crate::plugins::runs_programs(&id) || !crate::plugins::own(&id) {
        return Ok(false);
    }
    crate::plugins::activate(app.state::<Settings>(), &id).await.map_err(|why| format!("The plugin was installed but could not be turned on: {why}"))?;
    Ok(true)
}
