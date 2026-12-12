//! Messages between nodes: every running Anchor Watch is one, both a server and a client.
//!
//! The app keeps friends and groups, and links a node to each member it reached with a
//! sealed message; a code alone links no one, and no member learns of another through a
//! node. Each node polls each member's [`NodeStatus`] every couple of seconds, which
//! carries its channels, the channels it passes on (relays) and its sound board. The
//! poll's round trip is also the latency estimate between the two.
//!
//! Over HTTP on a node's signaling port, as `POST /v1/<name>` with a JSON body (and
//! through the rendezvous server by the same names):
//! - `node` [`NodeAsk`] → [`NodeStatus`]
//! - `thumb` [`ThumbAsk`] → [`Blob`] (a channel's thumbnail, JPEG)
//! - `sound` [`SoundPlay`] → `{}`
//! - `bite` [`BiteAsk`] → [`Blob`] (one sound board bite, Ogg Opus)
//! - `peer`: a message sealed for one friend (`aw-social`), answered by the app
//!
//! Who is asking: a node's ID is public (it is in its LAN announcement), so a request
//! that says it is from a member also carries a token. Each node makes up a token for
//! every member it links to and hands it over inside a sealed message, which only that
//! member can read; the member shows it with each request, and the node checks it
//! against what it handed out. A request naming a member without that member's token is
//! turned away; one naming nobody is a stranger who knows the code, and sees only what
//! is shared with everyone.
//!
//! Binary bodies travel as base64 in JSON so that the rendezvous server, which passes
//! JSON on, can carry them too.

use serde::{Deserialize, Serialize};

use crate::StreamState;

/// The most a node lets in straight from itself per channel unless asked for a
/// dedicated stream: the rest get it through those viewers (relays).
pub const DEFAULT_DIRECT_SLOTS: u32 = 1;
/// How many others a viewer passes a channel it watches on to.
pub const DEFAULT_RELAY_SLOTS: u32 = 2;
/// Channel numbers at or above this are another node's channel passed on by this one.
pub const RELAY_KEY_BASE: u32 = 1_000_000;

/// A node as the members it is linked to know it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeCard {
    /// Random, kept across restarts (16 hex digits).
    pub id: String,
    pub name: String,
    /// Its join code this run, without the dash. Knowing it is what lets a node in.
    pub code: String,
    /// Where its signaling server answers: its LAN address, and its address on the
    /// internet while the router forwards the port.
    pub addresses: Vec<String>,
    /// The rendezvous server its code is registered on, if any.
    pub rendezvous: Option<String>,
    /// Where its media socket is: its LAN address, and its address on the internet as
    /// a STUN server saw it (and the forwarded one, while the router forwards it). The
    /// group's requests and sealed messages can go there too, as UDP datagrams, which
    /// gets through routers that forward nothing once both sides have sent.
    pub media: Vec<String>,
}

/// What kind of source a channel shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChannelKind {
    Display,
    Window,
    Camera,
    /// A stream coming in from a device or another PC (GoPro, IP camera, a streaming program).
    External,
}

/// One of a node's channels that it makes available.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelInfo {
    /// Its number at this node: 1, 2, 3...
    pub id: u32,
    /// Named after its source: "Monitor 1", "Fortnite", "HERO13 Black".
    pub name: String,
    pub kind: ChannelKind,
    /// Its tracks, and its picture while it is being encoded (None while nobody watches).
    pub state: StreamState,
    /// The thumbnail's version: bumped every time a new one is taken. 0: none yet.
    pub thumb: u32,
    /// How many get it straight from this node now, dedicated streams included.
    pub direct: u32,
    /// How many may get it straight from this node without asking for a dedicated
    /// stream.
    pub direct_slots: u32,
    /// Of `direct`, how many are dedicated streams.
    pub dedicated: u32,
    /// The group it is shared with (None: every member who can reach it).
    pub scope: Option<String>,
}

/// Another node's channel this node receives and can pass on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayInfo {
    /// The node whose channel it is.
    pub streamer: String,
    pub channel: u32,
    /// Where this node gets it from (the streamer, or another relay).
    pub parent: String,
    /// From the streamer's capture to this node, median of the last few seconds.
    pub latency_ms: f64,
    /// How many get it from this node now.
    pub children: u32,
    /// How many more this node takes.
    pub free: u32,
}

/// One button on a node's sound board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundCard {
    /// `UserName_000`.
    pub id: String,
    /// A random two-digit number given when the bite was made: a new bite that reuses a
    /// deleted one's ID has another age, so friends who muted the old one hear it.
    pub age: u8,
    pub name: String,
    pub icon: String,
    /// 0 to 2, applied when it plays.
    pub gain: f32,
    pub duration_ms: u32,
    /// A check of the file's bytes, from the node whose button it is: a copy a friend
    /// kept that has another is an older cut, name or look of it.
    pub mark: u32,
}

/// The answer to `node` (`POST /v1/node` with a [`NodeAsk`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeStatus {
    pub version: u32,
    pub node: NodeCard,
    pub channels: Vec<ChannelInfo>,
    pub relays: Vec<RelayInfo>,
    /// HEVC that arrives here is shown (a decoder for it is on): the ones sharing with
    /// this node send HEVC only while everyone watching says so.
    pub shows_hevc: bool,
    /// This node's shares go out in HEVC where everyone watching shows it; the value
    /// names what it encodes with, for someone who lacks it to ask for.
    pub shares_hevc: Option<String>,
    pub sounds: Vec<SoundCard>,
    /// Its wall clock when it answered (ms since the Unix epoch), for the clock offset.
    pub host_time_ms: f64,
}

/// `node`: a member asking for a node's status.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeAsk {
    /// The code of the node asked.
    pub code: String,
    /// The node asking. None: a stranger, who has the code and nothing more.
    pub from: Option<String>,
    /// The token the node asked gave `from` when they linked (see the module's docs).
    pub token: Option<String>,
}

/// `thumb`: a channel's thumbnail. A channel shared with a group shows its picture to
/// that group's members only, so the asker says who it is, with its token.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThumbAsk {
    pub code: String,
    pub channel: u32,
    /// The node asking. None: a stranger, who has the code and nothing more.
    pub from: Option<String>,
    /// The token the node asked gave `from` when they linked.
    pub token: Option<String>,
}

/// `bite`: one sound board bite's file, for members (who say who they are, with their
/// token).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BiteAsk {
    pub code: String,
    pub id: String,
    /// The node asking. None: a stranger, who has the code and nothing more.
    pub from: Option<String>,
    /// The token the node asked gave `from` when they linked.
    pub token: Option<String>,
    /// The bite is asked for to keep as a button of the asker's own, not to play it
    /// when its owner does: one every ten seconds per member ([`crate::limit`]).
    #[serde(default)]
    pub copy: bool,
}

/// `sound`: play this bite now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundPlay {
    /// The code of the node it is sent to.
    pub code: String,
    /// The node playing it (whose bite it is).
    pub from: String,
    /// The token the node it is sent to gave `from` when they linked: without it, anyone
    /// who knew a member's ID could make its bites play.
    pub token: String,
    pub id: String,
    pub age: u8,
    /// Played as the member's intro (it joined a voice channel), not by a press.
    #[serde(default)]
    pub intro: bool,
}

/// Bytes in JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Blob {
    pub mime: String,
    pub base64: String,
}

impl Blob {
    pub fn new(mime: &str, bytes: &[u8]) -> Self {
        Self {
            mime: mime.into(),
            base64: base64_encode(bytes),
        }
    }

    pub fn bytes(&self) -> Option<Vec<u8>> {
        base64_decode(&self.base64)
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding.
pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Reads standard base64 (padding optional); None if it is not base64.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes() {
        if c == b'=' {
            break;
        }
        let v = ALPHABET.iter().position(|&a| a == c)? as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// A node ID as nodes make them: 16 lowercase hex digits.
pub fn is_node_id(id: &str) -> bool {
    id.len() == 16
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// A member token as nodes make them: 16 random bytes as 32 lowercase hex digits.
pub fn is_node_token(token: &str) -> bool {
    token.len() == 32
        && token
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips_every_length() {
        for len in 0..40 {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 5) as u8).collect();
            let text = base64_encode(&bytes);
            assert_eq!(text.len() % 4, 0);
            assert_eq!(base64_decode(&text).unwrap(), bytes, "{len}");
        }
        assert_eq!(base64_encode(b"Man"), "TWFu");
        assert_eq!(base64_encode(b"Ma"), "TWE=");
        assert_eq!(base64_decode("TWE").unwrap(), b"Ma");
        assert!(base64_decode("TW!u").is_none());
    }

    #[test]
    fn node_ids_are_sixteen_lowercase_hex_digits() {
        assert!(is_node_id("0123456789abcdef"));
        assert!(!is_node_id("0123456789ABCDEF"));
        assert!(!is_node_id("0123456789abcde"));
        assert!(!is_node_id("0123456789abcdeg"));
        assert!(is_node_token(&"0123456789abcdef".repeat(2)));
        assert!(!is_node_token("0123456789abcdef"));
        assert!(!is_node_token(&"0123456789ABCDEF".repeat(2)));
    }

    /// A stranger with the code names nobody and shows no token: such requests parse.
    /// A sound is always played as a member, so it does not parse without the token.
    #[test]
    fn a_strangers_requests_name_nobody() {
        let ask: NodeAsk = serde_json::from_str(r#"{"code":"K7Q4MZ"}"#).unwrap();
        assert_eq!((ask.from, ask.token), (None, None));
        let thumb: ThumbAsk = serde_json::from_str(r#"{"code":"K7Q4MZ","channel":1}"#).unwrap();
        assert_eq!((thumb.from, thumb.token), (None, None));
        let bite: BiteAsk = serde_json::from_str(r#"{"code":"K7Q4MZ","id":"Sam_000"}"#).unwrap();
        assert_eq!((bite.from, bite.token), (None, None));
        assert!(
            serde_json::from_str::<SoundPlay>(
                r#"{"code":"K7Q4MZ","from":"0123456789abcdef","id":"Sam_000","age":4}"#,
            )
            .is_err()
        );
        let json = serde_json::to_string(&NodeAsk {
            code: "K7Q4MZ".into(),
            from: Some("0123456789abcdef".into()),
            token: Some("ab".repeat(16)),
        })
        .unwrap();
        assert!(json.contains(r#""token":"abab"#), "{json}");
    }
}
