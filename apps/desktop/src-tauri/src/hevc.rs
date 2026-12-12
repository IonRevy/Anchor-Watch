//! Which shares go out in HEVC, and who is told what about it.
//!
//! HEVC is made and shown only through plugins (an encoder part with the role
//! `video.hevc-encoder`, a decoder part with `video.hevc-decoder`), so whether a share can
//! be HEVC depends on everyone watching it. Each PC says two things in the status the
//! others ask it for every two seconds (`aw_proto::node::NodeStatus`):
//! - `shows_hevc`: a decoder part is on here, so HEVC that arrives is shown (and no
//!   stream's decoder has just been given up on: `direct::gave_up`);
//! - `shares_hevc`: this user asked for their shares to be HEVC and has an encoder part
//!   on; the value is that plugin's id, which is what someone who lacks it asks them for.
//!
//! The one sharing encodes a channel in HEVC only while every PC watching it shows HEVC
//! (straight from them or by way of another viewer: each viewer's status lists what it
//! watches). The moment one does not, it is H.264 for everyone: that is also what
//! happens when someone is offered the plugin and does not take it. Before anyone
//! watches, it goes by everyone who is there. A change of mind is a new encoder on a
//! keyframe; nobody reconnects, since every connection carries either kind.
//!
//! The one watching, who lacks the decoder while the one sharing would send HEVC, is told
//! so by the page (`hevc_notice`), with the plugin to ask for.

use std::sync::atomic::{AtomicBool, Ordering};

use aw_encode::h264::Codec;
use aw_transport::node::Node;
use tauri::State;

use crate::host::HostState;
use crate::settings::Settings;

const KEY: &str = "video.shareHevc";

/// This user asked for their shares to be HEVC where everyone watching can show it.
static WANTED: AtomicBool = AtomicBool::new(false);

/// Takes in what the settings say, once, as the app starts.
pub fn init(settings: &Settings) {
    WANTED.store(settings.get::<bool>(KEY).unwrap_or(false), Ordering::Relaxed);
}

#[tauri::command]
pub fn share_hevc() -> bool {
    WANTED.load(Ordering::Relaxed)
}

/// Takes effect within a couple of seconds, on what is being shared too.
#[tauri::command]
pub fn set_share_hevc(settings: State<'_, Settings>, on: bool) {
    settings.set(KEY, &on);
    WANTED.store(on, Ordering::Relaxed);
}

fn shows() -> bool {
    // Not while a stream's decoder was given up on (it stopped and did not come back):
    // the one sharing goes back to H.264 for it.
    crate::plugins::encoder_program("video.hevc-decoder").is_some() && !crate::direct::gave_up()
}

/// The plugin this PC's shares would be encoded in HEVC with, by its id, if they would be.
fn shares() -> Option<String> {
    // A debug build can be told to share in HEVC whatever the setting says.
    if !WANTED.load(Ordering::Relaxed) && crate::dev_var("AW_SHARE_HEVC").is_none() {
        return None;
    }
    let (part, _) = crate::plugins::encoder_program("video.hevc-encoder")?;
    Some(part.split('/').next().unwrap_or(&part).to_string())
}

/// Tells the node what this PC's status is to say, as it stands now. Called every
/// couple of seconds.
pub fn refresh(node: &Node) {
    node.set_hevc(shows(), shares());
}

/// What channel `channel` of this PC's is to be encoded as, as things stand.
pub fn share_codec(node: &Node, channel: u32) -> Codec {
    if shares().is_none() {
        return Codec::H264;
    }
    let me = node.id().to_string();
    let others: Vec<_> = node.members().into_iter().filter(|m| m.online && m.card.id != me).filter_map(|m| m.status).collect();
    let watching: Vec<_> = others.iter().filter(|s| s.relays.iter().any(|r| r.streamer == me && r.channel == channel)).collect();
    // Whoever watches decides; before anyone does, whoever is there.
    let all = if watching.is_empty() { others.iter().all(|s| s.shows_hevc) } else { watching.iter().all(|s| s.shows_hevc) };
    if all { Codec::Hevc } else { Codec::H264 }
}

/// For someone watching `streamer`: the id of the plugin to ask them for, if their
/// shares would be HEVC and this PC is what keeps them in H.264 (it has no decoder on).
#[tauri::command]
pub fn hevc_notice(host: State<'_, HostState>, streamer: String) -> Option<String> {
    if shows() {
        return None;
    }
    host.node().members().into_iter().find(|m| m.card.id == streamer)?.status?.shares_hevc
}
