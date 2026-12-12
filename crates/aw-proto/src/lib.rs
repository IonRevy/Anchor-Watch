//! Messages shared between the Tauri front end and the Rust core, and the messages two
//! copies of the app exchange. Every copy is a node ([`node`]): it shares channels of its
//! own and watches other nodes'. [`h264`] and [`hevc`] hold the basics of the two video
//! formats that clips, outputs, encoders and decoders share, [`bits`] the bit reader
//! under them, and [`limit`] the limits on what a node takes from another.
//!
//! For one channel, the node that shares it is the host and a node that watches it a
//! viewer. They talk over two paths. Before WebRTC is up, the viewer uses HTTP on the
//! host's signaling port: `GET /v1/info` returns [`HostInfo`], `POST /v1/join` sends a
//! [`JoinRequest`] and gets a [`JoinResponse`] or a [`Refusal`], and `POST /v1/leave`
//! sends [`LeaveRequest`]. Once connected, the host sends [`Control`] messages as JSON
//! text over the WebRTC data channel labelled [`CONTROL_CHANNEL`].

use serde::{Deserialize, Serialize};

pub mod bits;
pub mod h264;
pub mod hevc;
pub mod limit;
pub mod node;

/// What two copies of the app must agree on to talk: a node of another version is
/// refused (joins, status polls, LAN announcements). Bumped with every change to what
/// goes over the wire.
pub const PROTOCOL_VERSION: u32 = 3;

/// The mDNS service nodes announce. TXT keys: `v` (protocol version), `name` (display
/// name), `code` (join code) and `node` (node ID).
pub const SERVICE_TYPE: &str = "_anchorwatch._tcp.local.";

/// The data channel the viewer opens and the host writes [`Control`] messages to.
pub const CONTROL_CHANNEL: &str = "control";

/// One audio track as viewers see it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackInfo {
    pub name: String,
    /// The host is sending this track. When false, the track stays silent.
    pub sending: bool,
    /// False when the source is missing on the host, e.g. no microphone.
    pub available: bool,
    /// The host means it for clips, or for another channel: the viewer leaves it silent
    /// unless they turn it up. It is still sent, so a clip has every sound.
    pub muted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoDesc {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

/// What the host is streaming right now. Sent on join and whenever it changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamState {
    /// The host's display name, shown to every viewer.
    pub name: String,
    /// In WebRTC order: the viewer's offer has one audio section per track, in this order.
    pub tracks: Vec<TrackInfo>,
    /// None while the host's video is restarting.
    pub video: Option<VideoDesc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostInfo {
    pub version: u32,
    pub state: StreamState,
    /// The host's wall clock when it answered, in ms since the Unix epoch. The viewer
    /// uses it to estimate the clock offset between the two machines.
    pub host_time_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinRequest {
    pub version: u32,
    /// The code as the viewer entered it, normalized (no dash, upper case).
    pub code: String,
    pub viewer_name: String,
    /// SDP offer (JSON form used by str0m and browsers).
    pub offer: serde_json::Value,
    /// Set when rejoining after a dropped connection: the host gives the viewer back its
    /// seat (same viewer id and name) instead of counting a new viewer.
    pub session_token: Option<String>,
    /// Which channel: its number at `streamer`.
    pub channel: u32,
    /// The node whose channel it is, when the node asked passes it on (relays it). None:
    /// the channel is the asked node's own.
    pub streamer: Option<String>,
    /// Straight from the streamer, even when its direct slots are taken.
    pub dedicated: bool,
    /// The viewer's node ID, so relays know who is downstream of whom, and so a channel
    /// shared with a group knows the viewer is in it. None for a stranger, who has the
    /// code and nothing more.
    pub node: Option<String>,
    /// The token that node gave us, proving `node` is ours.
    pub token: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinResponse {
    pub viewer_id: u64,
    pub answer: serde_json::Value,
    pub state: StreamState,
    /// Keep it and send it when rejoining. The host holds the seat for a while after
    /// the connection drops.
    pub session_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaveRequest {
    pub viewer_id: u64,
    /// The viewer's session token, so nobody else can make it leave.
    pub session_token: String,
}

/// Why the host turned a viewer away. Sent with a non-2xx status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RefusalReason {
    WrongCode,
    Full,
    Ended,
    TooOld,
    BadRequest,
    Busy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Refusal {
    pub reason: RefusalReason,
    pub message: String,
}

/// Host → viewer messages on the control channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Control {
    State {
        state: StreamState,
    },
    /// The host ended the stream on purpose; the viewer should not try to reconnect.
    Ended,
    /// The host is moving to a new address (its network changed): rejoin now rather
    /// than wait for the connection to fall silent.
    Moved,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_messages_are_tagged() {
        let state = StreamState {
            name: "Chris".into(),
            tracks: vec![TrackInfo {
                name: "Desktop".into(),
                sending: true,
                available: true,
                muted: false,
            }],
            video: Some(VideoDesc {
                width: 1920,
                height: 1080,
                fps: 60,
            }),
        };
        let json = serde_json::to_string(&Control::State {
            state: state.clone(),
        })
        .unwrap();
        assert!(json.starts_with(r#"{"type":"state","state":{"name":"Chris""#));
        assert_eq!(
            serde_json::from_str::<Control>(r#"{"type":"ended"}"#).unwrap(),
            Control::Ended
        );
    }
}
