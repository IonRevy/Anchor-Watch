//! Friends, groups, chat and presence: the app's side of `aw-social`.
//!
//! Everything between friends travels as sealed peer messages (`POST /v1/peer` on the
//! node's signaling port): only the friend it is for can open one, and it proves who sent
//! it. Each payload has a type `t`:
//! - `hi`: our node card (address and this run's code), the token their node must show
//!   ours with each request (`nodeToken`), presence and the versions of the groups we
//!   share. Answered with theirs; both link their nodes, so channels can be watched,
//!   and groups that differ are merged (`group`). Any sealed message that opens also
//!   marks its sender online at the node, whether or not our polls reach them.
//! - `friend` / `friend-ok` / `unfriend`: friend requests (with an invite's token, or not)
//!   and their answers. `join`: an invite into a group.
//! - `group`: a group's log of signed changes, played again on both sides.
//! - `presence`: online or away, the voice channel one is in, sharing or not, the
//!   picture's hash, LLMs connected.
//! - `msg`: a chat message; `history`: older messages of a room; `blob`: a piece of a
//!   file. A chat file is asked for with the `room` whose message carries it, and only
//!   a member of that room gets it; profile pictures need no room.
//! - `rtc`: voice and tunnel signaling for the page's WebRTC connections.
//!
//! An invite goes out as a link (everything in it, hundreds of characters) or as a
//! friend code (twelve characters; the invite itself waits on the DHT, sealed with a key
//! made from the code, see `aw_social::friendcode`).
//! - `fwd` / `fwd-in`: a request for a contact none of whose addresses answer, passed
//!   on by a contact who reaches both (and the answer brought back); `relay` and
//!   `relay-creds`: credentials for a contact's relay (`aw-turn`, "Help friends
//!   connect"), where media goes when no direct path works.
//!
//! Friends and group members are reached out to once when the app starts (and when this
//! PC moves to another network): every address they had, a word through whoever can
//! pass one that they should send to us now, and a look for where they are now. After
//! that nothing more goes to someone who did not answer, until the user opens their
//! chat or writes to them, or they reconnect to us (their hello, a punch a friend
//! passes on, or a note in their mailbox on the DHT, which is looked at every couple
//! of minutes). What is written to someone who cannot be reached waits (across
//! restarts) and goes when they can be.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, anyhow, bail};
use aw_proto::limit::{self, Downloads};
use aw_proto::node::{NodeCard, base64_decode, is_node_id};
use aw_proto::{Refusal, RefusalReason};
use aw_social::chat::{self, Body, ChatStore, Message};
use aw_social::crypto;
use aw_social::friendcode::{self, CodeKeys};
use aw_social::group::{Action, Event, GroupCopy, Icon};
use aw_social::identity::{Envelope, Identity, PeerKeys, UNKNOWN_SESSION, bytes_of, hex, now_ms, safety_words, with_bytes};
use aw_social::social::{
    AddressRecord, ChannelKind, Friend, Group, Invite, InviteLink, Left, Loaded, Member, Reach,
    Request, SocialData, clean_name,
};
use aw_transport::discovery::LanBrowser;
use aw_transport::node::{Node, PeerFrom, PeerHandler, Reached};
use aw_transport::route::Forward;
use aw_transport::signal::{self as sig, SignalError, SignalReply};
use aw_turn::Credentials;

use crate::dht::{self, DhtClient};
use crate::pictures::{self, Picture};
use crate::settings::{LIVE_INTERNET, NET_DHT, NET_FILE_LIMIT, NET_RELAY, NET_RELAY_CAP, Settings};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::tunnel::TunnelOffer;

const CALL_TIMEOUT: Duration = Duration::from_secs(3);
/// A call signal passed on through someone: two hops, and the page sends it again anyway.
const RTC_VIA_TIMEOUT: Duration = Duration::from_secs(4);
/// How long a call signal waits for the next signal from whom it is for, and how many do.
const RTC_WAITS: Duration = Duration::from_secs(15);
const RTC_WAITING_MOST: usize = 8;
/// Housekeeping runs this often: our record, waiting messages, relays, friend codes.
const TICK_EVERY: Duration = Duration::from_secs(3);
/// The one reconnect at launch waits this long, so the node knows its address on the
/// internet and has joined the DHT by then and the one try counts.
const LAUNCH_DELAY: Duration = Duration::from_secs(6);
/// The same contact is not tried again sooner than this (their chat opened twice, a
/// burst of messages to them).
const RECONNECT_COOLDOWN: Duration = Duration::from_secs(20);
/// Reconnects under way at once.
const MAX_RECONNECTS: usize = 8;
/// A contact we reach but who cannot reach us (their requests never arrive) is said
/// hello to this often: what they keep for us comes back in the answer, since they
/// have no other way to hand it over. Only someone who answers is ever sent these.
const ONE_WAY_HELLO_EVERY: Duration = Duration::from_secs(60);
/// What someone answers who does not count us as a contact (any more).
const NOT_A_CONTACT: &str = "You are not friends or in a group together.";
/// A waiting message that its reader keeps refusing (while they answer other things)
/// is given up after this many tries.
const MAX_REFUSALS: u32 = 3;
/// After a try that could only leave a note on the DHT (no one we both reach to pass
/// the word), our router is kept open toward the contact this long, a knock this
/// often: they look at the mailbox every [`MAILBOX_EVERY`], and their answer must
/// still find a way in when they do.
const HOLD_OPEN_FOR: Duration = Duration::from_secs(150);
const HOLD_OPEN_EVERY: Duration = Duration::from_secs(15);
/// Our record goes on the DHT again this often while nothing changed, and this soon
/// after a publish that failed.
const DHT_REPUBLISH_EVERY: Duration = aw_dht::REPUBLISH_EVERY;
const DHT_RETRY_AFTER: Duration = Duration::from_secs(30);
/// The mailboxes on the DHT of contacts who cannot be reached are looked at this
/// often: it is where their reconnect arrives when their router and ours let nothing
/// in and no one we both reach is online to pass a word.
const MAILBOX_EVERY: Duration = Duration::from_secs(120);
/// Messages kept for a member who cannot be reached yet: per member, and in all.
const MAX_QUEUED_PER_PEER: usize = 200;
const MAX_QUEUED: usize = 2000;
/// A punch between the same two contacts is passed on no more often than this.
const RELAY_PUNCH_EVERY: Duration = Duration::from_secs(10);
/// A router that gives every connection a new port often hands out the next few: a
/// punch also knocks on this many ports after the one the STUN server saw, on the
/// first public IPv4 address only, and a punch sends at most this many knocks in all.
const PORT_SPRAY: u16 = 4;
const MAX_PUNCH_WAYS: usize = 10;
/// A contact may have us punch toward it no more often than this, and have us pass on
/// no more than this many punches per [`RELAY_PUNCH_EVERY`].
const PUNCH_ACCEPT_EVERY: Duration = Duration::from_secs(10);
const RELAY_PUNCHES_PER_ASKER: usize = 3;
/// Requests passed on from one contact to another (`fwd`): per asker, at most this
/// many and this many bytes per window, none bigger than this.
const FORWARD_WINDOW: Duration = Duration::from_secs(10);
const FORWARD_PER_WINDOW: usize = 60;
const FORWARD_BYTES_PER_WINDOW: usize = 4 * 1024 * 1024;
const MAX_FORWARD_BYTES: usize = 512 * 1024;
/// A request passed on waits this long for the far side.
const FORWARD_TIMEOUT: Duration = Duration::from_secs(8);
/// A friend's relay credentials (good for two hours, see the node) are asked for again
/// after this long, no more often than this, and not used past this age.
const RELAY_CREDS_RENEW: Duration = Duration::from_secs(90 * 60);
const RELAY_CREDS_ASK_EVERY: Duration = Duration::from_secs(5 * 60);
const RELAY_CREDS_FRESH: Duration = Duration::from_secs(115 * 60);
/// An invite behind a friend code goes on the DHT again this often while the code
/// works (the DHT forgets what is not refreshed), and this soon after a try that failed.
const CODE_REPUBLISH_EVERY: Duration = aw_dht::REPUBLISH_EVERY;
const CODE_RETRY_AFTER: Duration = Duration::from_secs(60);
/// Tries of ways to contacts in flight at once, over all contacts.
const MAX_TRIES_IN_FLIGHT: usize = 64;

/// What a friend shows to others.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Presence {
    /// "online" or "away" (set by hand).
    #[serde(default)]
    pub status: String,
    /// The voice channel one is in: `<group>/<channel>`.
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub deafened: bool,
    /// Sharing a screen or camera in the voice channel.
    #[serde(default)]
    pub live: bool,
    /// An intro is chosen: joining a voice channel plays it, so those in it wait for
    /// it and do not play the join sound.
    #[serde(default)]
    pub intro: bool,
    /// The profile picture's hash.
    #[serde(default)]
    pub avatar: Option<String>,
    /// The header's hash: the picture behind their card.
    #[serde(default)]
    pub header: Option<String>,
    /// A tunnel this member offers: the group, and the game's port and protocol.
    #[serde(default)]
    pub tunnel: Option<TunnelOffer>,
}

/// One way to reach a node's signaling: its TCP port, its media socket over ours, or
/// a contact who reaches them and passes requests on.
/// Which go at a contact a round of hellos is (see [`Social::attempt`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Round {
    /// Every address of theirs.
    First,
    /// After asking for a punch: their media addresses, and friends who reach them.
    AfterPunch,
    /// A newer record of where they are turned up: every address in it, and friends.
    NewRecord,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Way {
    Tcp(SocketAddr),
    Udp(SocketAddr),
    Via(String),
}

impl Way {
    /// Puts the address that answered first in the card's list of that kind.
    fn put_first(&self, card: &mut NodeCard) {
        let (list, a) = match self {
            Way::Tcp(a) => (&mut card.addresses, a.to_string()),
            Way::Udp(a) => (&mut card.media, a.to_string()),
            Way::Via(_) => return,
        };
        list.retain(|x| *x != a);
        list.insert(0, a);
    }
}

impl std::fmt::Display for Way {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Way::Tcp(a) => write!(f, "{a}"),
            Way::Udp(a) => write!(f, "{a} (udp)"),
            Way::Via(id) => write!(f, "via {id}"),
        }
    }
}

/// The way to a contact through a friend both of us reach (`Route::Via`): the node's
/// requests to them go to the friend sealed, who passes them on and brings the answer
/// back. For a contact none of whose own addresses answers from here.
struct ViaFriend {
    social: Weak<Social>,
    through: String,
    to: String,
}

impl Forward for ViaFriend {
    fn call(
        &self,
        kind: &str,
        body: &Value,
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>), SignalError> {
        let social = self
            .social
            .upgrade()
            .ok_or_else(|| SignalError::Unreachable("closing".into()))?;
        social.forward(&self.through, &self.to, kind, body, timeout)
    }

    fn describe(&self) -> String {
        self.through.clone()
    }
}

/// Relay credentials as they travel in messages.
fn creds_json(c: &Credentials) -> Value {
    json!({ "server": c.server, "username": c.username, "password": c.password })
}

fn creds_from(v: &Value) -> Option<Credentials> {
    let text = |key: &str, max: usize| {
        v[key]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= max)
            .map(str::to_string)
    };
    Some(Credentials {
        server: text("server", 64)?,
        username: text("username", 128)?,
        password: text("password", 128)?,
    })
}

pub struct Social {
    pub me: Arc<Identity>,
    dir: PathBuf,
    data: Mutex<SocialData>,
    pub chat: Mutex<ChatStore>,
    node: Arc<Node>,
    app: AppHandle,
    presence: Mutex<HashMap<String, Presence>>,
    mine: Mutex<Presence>,
    /// When each room was last read (its newest message's time). Those of kept chats are
    /// in `reads.bin`, sealed, so what was read before a restart is not counted as new after it.
    reads: Mutex<HashMap<String, f64>>,
    reads_path: PathBuf,
    /// When a reconnect to each contact was last started.
    reconnect_tried: Mutex<HashMap<String, Instant>>,
    /// Contacts waiting for a reconnect worker, and how many workers run.
    reconnect_queue: Mutex<VecDeque<String>>,
    reconnecting: AtomicUsize,
    /// This PC's address on its network when last looked at: another one means it
    /// moved, and everyone is tried once again.
    network: Mutex<Option<IpAddr>>,
    /// Where the waiting messages are kept between runs.
    outbox_path: PathBuf,
    /// The contacts seen on our own network when last looked: one who appears is
    /// tried then.
    lan_seen: Mutex<HashSet<String>>,
    /// The contacts our router is being kept open toward right now.
    holding: Mutex<HashSet<String>>,
    /// The contacts whose waiting messages are being handed over right now.
    flushing: Mutex<HashSet<String>>,
    /// How often each waiting message was refused by a reader who answers.
    refused: Mutex<HashMap<String, u32>>,
    /// A mailbox round, or a second pass of the launch round, is under way.
    mailboxes_busy: AtomicBool,
    second_pass: AtomicBool,
    /// Tries of ways to contacts in flight right now.
    trying: AtomicUsize,
    /// Rooms whose newest messages were asked for this run.
    fetched: Mutex<HashSet<String>>,
    lan: Mutex<Option<Arc<LanBrowser>>>,
    /// Files being fetched.
    fetching: Mutex<HashSet<String>>,
    /// Files whose fetch stopped part way, by hash.
    partials: Mutex<HashMap<String, Partial>>,
    /// Fetches the user paused, by hash, and what wakes one when it is taken up again.
    paused: Mutex<HashSet<String>>,
    resumed: std::sync::Condvar,
    /// Fetches the user gave up, by hash.
    canceled: Mutex<HashSet<String>>,
    /// Downloads from this PC its user stopped: who and which file, and when. That person
    /// is refused the file's pieces for `REFUSED_FOR`, so the pieces on their way end it.
    stopped: Mutex<HashMap<(String, String), Instant>>,
    /// The biggest file this user sends, in bytes.
    send_limit: AtomicU64,
    /// Pictures that turned out unusable (too big, or not what their hash says): not
    /// asked for again this run.
    bad_pictures: Mutex<HashSet<String>>,
    /// Rooms known to carry a file: `(room, hash)`, as found, and whether it is one
    /// that is downloaded on request (see [`chat::Carried`]).
    blob_rooms: Mutex<HashMap<(String, String), bool>>,
    /// Who started downloading which file from us, and we from whom, in the last ten
    /// seconds: one download every ten seconds per person, kept to at both ends.
    downloads_out: Downloads,
    downloads_in: Downloads,
    /// Files being watched as they come (a video played from a message, before all of
    /// it is here), by their hashes.
    watching: Mutex<HashMap<String, Arc<Mutex<Watched>>>>,
    /// What each contact last took of what we show (our presence), and whom it is on its
    /// way to now. What we show is a state, not a message: a contact who missed a change
    /// (the request timed out, or they were out of reach for a moment) is told again once
    /// they answer, so nobody goes on showing us in a call we left, or not in one we joined.
    presence_told: Mutex<HashMap<String, Presence>>,
    presence_going: Mutex<HashSet<String>>,
    /// Something to tell the user once the page is ready to listen.
    notice: Mutex<Option<String>>,
    /// The IDs of messages each peer handed us with a hello answer, to tell them in
    /// our next hello that we have them.
    got_from: Mutex<HashMap<String, Vec<String>>>,
    /// When a punch was last passed on between each pair (asker, target).
    relayed_punches: Mutex<HashMap<(String, String), Instant>>,
    /// When we last punched toward each contact on someone's word.
    punches_taken: Mutex<HashMap<String, Instant>>,
    /// The Mainline DHT: where our record goes, and where contacts are looked up when
    /// nothing else reaches them.
    dht: Arc<DhtClient>,
    /// When our record last went on the DHT, and whether that worked.
    published: Mutex<Option<(Instant, bool)>>,
    /// Messages for members who could not be reached, handed over when they can be.
    outbox: Mutex<Outbox>,
    /// Requests passed on for each contact lately: since when, how many, how many bytes.
    forwarded: Mutex<HashMap<String, (Instant, usize, usize)>>,
    /// Call signals no way could be found for, by whom they are for: handed over in
    /// the answer to that person's next signal to us (they reach us; we do not reach them).
    rtc_waiting: Mutex<HashMap<String, Vec<(Instant, Value)>>>,
    /// Whom call signals to someone last went through, when not straight to them.
    rtc_via: Mutex<HashMap<String, String>>,
    /// When each member last told us they could not watch our stream, so the notice
    /// shows once per while.
    no_path_told: Mutex<HashMap<String, Instant>>,
    /// Friends who relay for us: their credentials, and when they were received.
    relays: Mutex<HashMap<String, (Credentials, Instant)>>,
    /// When each relaying friend was last asked for fresh credentials.
    relay_asked: Mutex<HashMap<String, Instant>>,
    /// The friend whose relay the node uses now.
    relay_in_use: Mutex<Option<String>>,
    /// Where our own relay was reachable last round (None: not running), so friends
    /// are told when that changes.
    relay_was: Mutex<Option<SocketAddr>>,
    /// The ICE servers the page was last told of.
    ice_sent: Mutex<Value>,
    /// The friend codes that work right now, by their invite's token: the secrets
    /// worked out of the code, when its invite last went on the DHT, and whether that
    /// worked.
    codes: Mutex<HashMap<String, LiveCode>>,
    /// Codes that stopped working, until their markers are on the DHT.
    codes_gone: Mutex<Vec<GoneCode>>,
    /// The tokens of codes whose marker was seen to this run.
    codes_retired: Mutex<HashSet<String>>,
    /// A thread is putting codes' invites on the DHT.
    codes_busy: AtomicBool,
}

/// How pressing a reconnect is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Try {
    /// The round at launch: whoever is not linked and was not tried lately, in turn.
    Launch,
    /// The user asked for them (a chat opened, a message written), or they just showed
    /// up on our network: the same, ahead of whatever waits its turn.
    Asked,
    /// A second go at those the launch round did not reach, once others are linked
    /// who can pass a word: tried lately or not.
    Again,
    /// This PC moved, woke, or got its internet back: everyone, linked or not (those
    /// who look linked hold our old address), tried lately or not.
    Everyone,
}

/// A friend code that works right now: the secrets worked out of it, when its invite
/// last went on the DHT, whether that worked, and as which number (the next is higher,
/// whatever the clock says).
struct LiveCode {
    keys: Arc<CodeKeys>,
    at: Instant,
    ok: bool,
    seq: i64,
}

/// A friend code that stopped working, whose marker has yet to reach the DHT: its
/// secrets (or the code, when they are not worked out yet), the number the marker
/// must beat, and the tries so far.
struct GoneCode {
    keys: Option<Arc<CodeKeys>>,
    code: Option<String>,
    seq: i64,
    tried: Option<Instant>,
    tries: u32,
}

/// Messages waiting for members who cannot be reached right now (their router lets
/// nothing in and ours neither, or they are away): they go when the member is linked
/// again, or in the answer to their next hello. Bounded, so a member gone for good
/// cannot fill the memory; the oldest go first.
#[derive(Default)]
struct Outbox {
    by_peer: HashMap<String, VecDeque<Value>>,
    total: usize,
    /// Changed since it was last written to disk.
    dirty: bool,
}

impl Outbox {
    /// What waited when the app last closed (nothing, if the file is missing or
    /// damaged: a waiting message also reaches its room's members with the history).
    fn load(path: &Path) -> Self {
        let by_peer: HashMap<String, VecDeque<Value>> = std::fs::read(path)
            .ok()
            .and_then(|sealed| aw_social::crypto::unprotect(&sealed).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let mut outbox = Self::default();
        for (peer, queue) in by_peer {
            if !is_node_id(&peer) {
                continue;
            }
            for payload in queue.into_iter().take(MAX_QUEUED_PER_PEER) {
                if payload["t"].as_str() == Some("msg") {
                    outbox.push(&peer, payload);
                }
            }
        }
        outbox.dirty = false;
        outbox
    }

    /// Writes it to `path` if it changed.
    fn save(&mut self, path: &Path) {
        if !self.dirty {
            return;
        }
        // Sealed for this Windows account: what waits is other people's messages.
        let written = serde_json::to_vec(&self.by_peer).ok().and_then(|bytes| aw_social::crypto::protect(&bytes).ok()).and_then(|bytes| {
            let temp = path.with_extension("tmp");
            std::fs::write(&temp, bytes).ok()?;
            std::fs::rename(&temp, path).ok()
        });
        if written.is_some() {
            self.dirty = false;
        }
    }

    /// Everything that waits: for whom, and what.
    fn all(&self) -> Vec<(String, Value)> {
        self.by_peer
            .iter()
            .flat_map(|(peer, queue)| queue.iter().map(|p| (peer.clone(), p.clone())))
            .collect()
    }

    /// The IDs of the messages of `room` that wait for `peer`.
    fn ids_in(&self, peer: &str, room: &str) -> HashSet<String> {
        self.by_peer
            .get(peer)
            .into_iter()
            .flatten()
            .filter(|p| p["message"]["room"].as_str() == Some(room))
            .filter_map(|p| p["message"]["id"].as_str().map(str::to_string))
            .collect()
    }

    fn push(&mut self, peer: &str, payload: Value) {
        self.dirty = true;
        // A message already waiting for them does not wait twice.
        if let Some(id) = payload["message"]["id"].as_str()
            && self
                .by_peer
                .get(peer)
                .is_some_and(|q| q.iter().any(|p| p["message"]["id"].as_str() == Some(id)))
        {
            return;
        }
        let queue = self.by_peer.entry(peer.to_string()).or_default();
        if queue.len() >= MAX_QUEUED_PER_PEER {
            queue.pop_front();
            self.total -= 1;
        }
        queue.push_back(payload);
        self.total += 1;
        while self.total > MAX_QUEUED {
            // The longest queue loses its oldest.
            let Some(longest) = self
                .by_peer
                .iter()
                .max_by_key(|(_, q)| q.len())
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(q) = self.by_peer.get_mut(&longest) {
                q.pop_front();
                self.total -= 1;
                if q.is_empty() {
                    self.by_peer.remove(&longest);
                }
            }
        }
    }

    /// What waits for `peer`, left in place: copies to hand over, dropped only once
    /// the peer says it got them ([`Outbox::got`]).
    fn copies(&self, peer: &str) -> Vec<Value> {
        self.by_peer
            .get(peer)
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// The peer got the messages with these IDs: they need not wait any more.
    fn got(&mut self, peer: &str, ids: &[String]) {
        let Some(queue) = self.by_peer.get_mut(peer) else {
            return;
        };
        let before = queue.len();
        queue.retain(|p| {
            !p["message"]["id"]
                .as_str()
                .is_some_and(|id| ids.iter().any(|x| x == id))
        });
        self.dirty |= before != queue.len();
        self.total -= before - queue.len();
        if queue.is_empty() {
            self.by_peer.remove(peer);
        }
    }

    /// Drops what waits for `peer` in rooms that `room_gone` says are no longer theirs
    /// (or everything, with no test).
    fn forget(&mut self, peer: &str, room_gone: Option<&dyn Fn(&str) -> bool>) {
        let Some(queue) = self.by_peer.get_mut(peer) else {
            return;
        };
        let before = queue.len();
        match room_gone {
            None => queue.clear(),
            Some(gone) => queue.retain(|p| !p["message"]["room"].as_str().is_some_and(gone)),
        }
        self.dirty |= before != queue.len();
        self.total -= before - queue.len();
        if queue.is_empty() {
            self.by_peer.remove(peer);
        }
    }

    fn waiting(&self, peer: &str) -> usize {
        self.by_peer.get(peer).map_or(0, VecDeque::len)
    }

    /// Who has messages waiting.
    fn peers(&self) -> Vec<String> {
        self.by_peer.keys().cloned().collect()
    }
}

impl Social {
    /// Opens the store in `dir` with `me`'s keys and serves peer messages on `node`.
    pub fn start(
        app: &AppHandle,
        node: Arc<Node>,
        me: Arc<Identity>,
        dir: PathBuf,
        dht_on: bool,
    ) -> Arc<Self> {
        let dht = Arc::new(DhtClient::new(me.find_seed()));
        if dht_on {
            dht.start();
        }
        let (data, loaded) = SocialData::load_checked(&dir.join("social.bin"));
        let notice = match loaded {
            Loaded::Damaged {
                kept: Some(kept), ..
            } => Some(format!(
                "Your friends and groups could not be read, so the list starts empty. A copy of the old file was kept at {}.",
                kept.display()
            )),
            Loaded::Damaged { path, kept: None } => Some(format!(
                "Your friends and groups could not be read, so the list starts empty. The old file is still at {}, but no copy of it could be made: back it up before adding friends or groups, or the next change will write over it.",
                path.display()
            )),
            Loaded::GroupsDamaged { kept, .. } => Some(format!(
                "Your groups could not be opened, so you start with none: the file was changed by something other than Anchor Watch, or comes from another Windows account. Your friends are untouched; a member of each group can add you back.{}",
                kept.map(|k| format!(" The file was kept at {}.", k.display()))
                    .unwrap_or_default()
            )),
            Loaded::Fresh | Loaded::Ok => None,
        };
        let chat = ChatStore::open(&dir);
        let mine = Presence {
            status: "online".into(),
            avatar: own_picture(&dir, Picture::Avatar),
            header: own_picture(&dir, Picture::Header),
            ..Presence::default()
        };
        let social = Arc::new(Self {
            me,
            data: Mutex::new(data),
            chat: Mutex::new(chat),
            node: node.clone(),
            app: app.clone(),
            presence: Mutex::new(HashMap::new()),
            mine: Mutex::new(mine),
            reads: Mutex::new(std::fs::read(dir.join("reads.bin")).ok().and_then(|sealed| aw_social::crypto::unprotect(&sealed).ok()).and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()),
            reads_path: dir.join("reads.bin"),
            reconnect_tried: Mutex::new(HashMap::new()),
            reconnect_queue: Mutex::new(VecDeque::new()),
            reconnecting: AtomicUsize::new(0),
            network: Mutex::new(None),
            outbox_path: dir.join("outbox.bin"),
            lan_seen: Mutex::new(HashSet::new()),
            holding: Mutex::new(HashSet::new()),
            flushing: Mutex::new(HashSet::new()),
            refused: Mutex::new(HashMap::new()),
            mailboxes_busy: AtomicBool::new(false),
            second_pass: AtomicBool::new(false),
            trying: AtomicUsize::new(0),
            fetched: Mutex::new(HashSet::new()),
            lan: Mutex::new(None),
            fetching: Mutex::new(HashSet::new()),
            partials: Mutex::new(HashMap::new()),
            paused: Mutex::new(HashSet::new()),
            resumed: std::sync::Condvar::new(),
            canceled: Mutex::new(HashSet::new()),
            stopped: Mutex::new(HashMap::new()),
            send_limit: AtomicU64::new(chat::DEFAULT_MAX_FILE),
            bad_pictures: Mutex::new(HashSet::new()),
            blob_rooms: Mutex::new(HashMap::new()),
            downloads_out: Downloads::new(),
            downloads_in: Downloads::new(),
            watching: Mutex::new(HashMap::new()),
            presence_told: Mutex::new(HashMap::new()),
            presence_going: Mutex::new(HashSet::new()),
            notice: Mutex::new(notice),
            got_from: Mutex::new(HashMap::new()),
            relayed_punches: Mutex::new(HashMap::new()),
            punches_taken: Mutex::new(HashMap::new()),
            dht,
            published: Mutex::new(None),
            outbox: Mutex::new(Outbox::load(&dir.join("outbox.bin"))),
            forwarded: Mutex::new(HashMap::new()),
            rtc_waiting: Mutex::new(HashMap::new()),
            rtc_via: Mutex::new(HashMap::new()),
            no_path_told: Mutex::new(HashMap::new()),
            relays: Mutex::new(HashMap::new()),
            relay_asked: Mutex::new(HashMap::new()),
            relay_in_use: Mutex::new(None),
            relay_was: Mutex::new(None),
            ice_sent: Mutex::new(Value::Null),
            codes: Mutex::new(HashMap::new()),
            codes_gone: Mutex::new(Vec::new()),
            codes_retired: Mutex::new(HashSet::new()),
            codes_busy: AtomicBool::new(false),
            dir,
        });
        let handler: PeerHandler = {
            let weak = Arc::downgrade(&social);
            Arc::new(move |body, from| match weak.upgrade() {
                Some(s) => s.handle(body, from),
                None => Err(refusal(RefusalReason::Ended, "closing")),
            })
        };
        node.set_peer_handler(handler);
        social.restore_waiting();
        social.update_scopes();
        {
            let s = social.clone();
            let _ = std::thread::Builder::new()
                .name("social".into())
                .spawn(move || s.run());
        }
        social
    }

    fn save(&self, data: &SocialData) {
        if let Err(e) = data.save(&self.dir.join("social.bin")) {
            eprintln!("social: could not save: {e:#}");
        }
    }

    /// Tells the page something changed, and keeps who may see which channels in step,
    /// and who may still be in our tunnel.
    fn changed(&self) {
        self.update_scopes();
        crate::tunnel::check_guests(&self.app, self);
        let _ = self.app.emit("social", json!({}));
    }

    /// Whether `id` is a member of group `gid` along with us.
    pub fn is_group_member(&self, gid: &str, id: &str) -> bool {
        let data = self.data.lock().unwrap();
        data.groups
            .get(gid)
            .is_some_and(|g| g.is_member(self.me.id()) && g.is_member(id))
    }

    fn name(&self) -> String {
        self.node.name()
    }

    fn reach(&self) -> Reach {
        let card = self.node.card();
        let mut relays: Vec<String> = self
            .relays
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, (c, at))| {
                at.elapsed() < RELAY_CREDS_FRESH && aw_turn::unexpired(&c.username)
            })
            .map(|(id, _)| id.clone())
            .collect();
        relays.sort();
        Reach {
            addresses: card.addresses,
            rendezvous: card.rendezvous,
            media: card.media,
            relays,
        }
    }

    /// The ways to try a contact, all at once: their node on our network (the LAN
    /// announcement names it), the signaling addresses they gave, and their media
    /// socket over ours, which is the way in through a router that forwards nothing.
    fn ways_to(&self, id: &str, reach: &Reach) -> Vec<Way> {
        let ipv6 = self.node.has_ipv6();
        let mut ways: Vec<Way> = self
            .lan_hosts()
            .iter()
            .filter(|h| h.node.as_deref() == Some(id))
            .map(|h| Way::Tcp(h.address))
            .collect();
        for a in reach
            .addresses
            .iter()
            .filter_map(|a| a.parse::<SocketAddr>().ok())
        {
            if a.is_ipv6() && !ipv6 {
                continue;
            }
            if !ways.contains(&Way::Tcp(a)) {
                ways.push(Way::Tcp(a));
            }
        }
        for a in reach
            .media
            .iter()
            .filter_map(|a| a.parse::<SocketAddr>().ok())
        {
            if a.is_ipv6() && !ipv6 {
                continue;
            }
            if !ways.contains(&Way::Udp(a)) {
                ways.push(Way::Udp(a));
            }
        }
        ways
    }

    fn me_as_member(&self) -> Member {
        Member {
            id: self.me.id().to_string(),
            keys: self.me.keys().clone(),
            name: self.name(),
            left: false,
            by: String::new(),
            at: 0,
            reach: self.reach(),
            // Our own address is known to be right now.
            reach_ms: now_ms(),
            record: None,
        }
    }

    /// Records our own reach on our entry in every group when it changed (a new
    /// address, the router letting friends in), so the next merge passes it on.
    fn note_my_reach(self: &Arc<Self>) {
        let reach = self.reach().sanitized();
        if reach.is_empty() {
            return;
        }
        let mut data = self.data.lock().unwrap();
        let mut changed = data.update_my_reach(self.me.id(), &reach);
        // A new signed record whenever the places or the keys changed: friends pass it
        // on, groups carry it, and it goes on the DHT, so a friend who cannot reach us
        // learns where we are from whoever can, or from the DHT.
        let find = self.dht.public();
        let dht_key = data.my_dht_key();
        let same = data.my_record.as_ref().is_some_and(|r| {
            // With what the record was made from (see below), or a reach too long for
            // the DHT would never be "the same" and a new record made at every look.
            r.reach == dht::fitting(&reach)
                && r.find_key() == Some(find)
                && r.dht_key() == Some(dht_key)
                // And one that others will believe: a record that does not verify as
                // records are signed now is made again.
                && r.is_signed_by(self.me.id(), self.me.keys())
        });
        let mut made = None;
        if !same {
            // Cut down to what fits on the DHT before it is signed, so the one record
            // is used everywhere and the copy off the DHT still verifies.
            let record = AddressRecord::make(
                &self.me,
                data.next_record_seq(),
                dht::fitting(&reach),
                find,
                Some(dht_key),
            );
            changed |= data.set_my_record(self.me.id(), record.clone());
            made = Some(record);
        }
        if changed {
            self.save(&data);
        }
        // On the DHT: when new, again every hour while nothing changed, and again soon
        // after a publish that failed (no internet yet, say).
        let due = self.published.lock().unwrap().is_none_or(|(at, ok)| {
            at.elapsed()
                >= if ok {
                    DHT_REPUBLISH_EVERY
                } else {
                    DHT_RETRY_AFTER
                }
        });
        let record = made.or_else(|| due.then(|| data.my_record.clone()).flatten());
        drop(data);
        if let Some(record) = record
            && self.dht.running()
        {
            *self.published.lock().unwrap() = Some((Instant::now(), true));
            let (s, key) = (self.clone(), dht_key);
            std::thread::spawn(move || {
                let outcome = s.dht.publish(&record, &key);
                if let Err(e) = &outcome {
                    eprintln!("dht: publishing our record: {e:#}");
                }
                *s.published.lock().unwrap() = Some((Instant::now(), outcome.is_ok()));
            });
        }
    }

    /// Looks a contact up on the DHT by the discovery key in their last record. True
    /// when a newer record was found.
    fn dht_lookup(&self, id: &str) -> bool {
        if !self.dht.running() {
            return false;
        }
        let known = self.data.lock().unwrap().record_of(id);
        let Some((find, key)) = known
            .as_ref()
            .and_then(|r| Some((r.find_key()?, r.dht_key()?)))
        else {
            return false;
        };
        let record = match self.dht.lookup(&find, &key) {
            None => return false,
            Some(None) => {
                eprintln!(
                    "dht: a record of {id} is there but the key we hold does not open it (they made a new one; it comes with their next hello)"
                );
                return false;
            }
            Some(Some(record)) => record,
        };
        // What came off the DHT has no key in it; the one we hold stays with it.
        let mut record = record;
        record.dht = known.as_ref().and_then(|r| r.dht.clone());
        let mut data = self.data.lock().unwrap();
        let learned = data.take_record(id, &record);
        if learned {
            self.save(&data);
            eprintln!("dht: found a newer record of {id}");
        }
        learned
    }

    /// Leaves a note for `id` in our mailbox on the DHT: send to us now. Whether it
    /// is there.
    fn dht_leave_note(&self, id: &str) -> bool {
        if !self.dht.running() {
            return false;
        }
        let (record, key) = {
            let mut data = self.data.lock().unwrap();
            (data.my_record.clone(), data.my_dht_key())
        };
        let Some(record) = record else {
            return false;
        };
        match self.dht.leave_note(id, &record, &key) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("dht: leaving a note for {id}: {e:#}");
                false
            }
        }
    }

    /// Reads the note `id` may have left for us, and punches toward them if it is
    /// fresh.
    fn dht_read_note(self: &Arc<Self>, id: &str) {
        if !self.dht.running() {
            return;
        }
        let (known, keys) = {
            let data = self.data.lock().unwrap();
            (data.record_of(id), data.keys_of(id))
        };
        let (Some(known), Some(keys)) = (known, keys) else {
            return;
        };
        let (Some(find), Some(key)) = (known.find_key(), known.dht_key()) else {
            return;
        };
        let Some(mut record) = self.dht.read_note(&find, &key, self.me.id()) else {
            return;
        };
        record.dht = known.dht.clone();
        if !record.is_signed_by(id, &keys) {
            return;
        }
        {
            let mut data = self.data.lock().unwrap();
            if data.take_record(id, &record) {
                self.save(&data);
            }
        }
        eprintln!("dht: {id} left a note for us; punching toward them");
        self.punch_toward(id, &keys, &record);
    }

    /// Sends hello to a contact's media sockets at once, on word that they are trying
    /// to reach us right now: both routers open together.
    fn punch_toward(self: &Arc<Self>, from: &str, keys: &PeerKeys, record: &AddressRecord) {
        if self.node.online(from) {
            return;
        }
        {
            let mut taken = self.punches_taken.lock().unwrap();
            taken.retain(|_, at| at.elapsed() < PUNCH_ACCEPT_EVERY);
            if taken.contains_key(from) {
                return;
            }
            taken.insert(from.to_string(), Instant::now());
        }
        let ways = spray(&record.reach, self.node.has_ipv6());
        if self.trying.load(Ordering::Relaxed) + ways.len() > MAX_TRIES_IN_FLIGHT {
            return;
        }
        eprintln!("social: punching toward {from}: {} knocks", ways.len());
        let done = Arc::new(AtomicBool::new(false));
        for way in ways {
            let (s, id, keys, done) = (self.clone(), from.to_string(), keys.clone(), done.clone());
            self.trying.fetch_add(1, Ordering::Relaxed);
            std::thread::spawn(move || {
                let _ = s.hello_at(&id, &keys, way, Some(&done));
                s.trying.fetch_sub(1, Ordering::Relaxed);
            });
        }
    }

    /// Whether friends are also found through the DHT.
    pub fn dht_enabled(&self) -> bool {
        self.dht.running()
    }

    /// Switches finding friends through the DHT on or off.
    pub fn set_dht_enabled(&self, on: bool) {
        if on {
            self.dht.start();
            *self.published.lock().unwrap() = None;
        } else {
            self.dht.stop();
        }
    }

    /// Takes in the signed record a message from `peer` carried, if any.
    fn take_record_from(&self, peer: &str, payload: &Value) {
        let Ok(record) = serde_json::from_value::<AddressRecord>(payload["record"].clone()) else {
            return;
        };
        let mut data = self.data.lock().unwrap();
        if data.take_record(peer, &record) {
            self.save(&data);
        }
    }

    /// Hands a member the messages that waited for them, now that they can be reached.
    /// Each stays in the queue until they have taken it, so nothing is lost if the app
    /// closes or they go away half way. One that is no longer theirs to get (they left
    /// the room), or that they keep refusing while they answer, is given up.
    fn flush_outbox(self: &Arc<Self>, peer: &str) {
        if self.keys_of(peer).is_none() {
            // No longer someone we know: nothing to deliver to.
            self.outbox.lock().unwrap().forget(peer, None);
            return;
        }
        let queued = self.outbox.lock().unwrap().copies(peer);
        if queued.is_empty() || !self.flushing.lock().unwrap().insert(peer.to_string()) {
            return;
        }
        let (s, peer) = (self.clone(), peer.to_string());
        std::thread::spawn(move || {
            for payload in queued {
                let mid = payload["message"]["id"].as_str().unwrap_or("").to_string();
                let room = payload["message"]["room"].as_str().unwrap_or("");
                let theirs = s
                    .room_members(room)
                    .is_some_and(|members| members.contains(&peer));
                let done = if !theirs {
                    true
                } else {
                    match s.request(&peer, &payload) {
                        Ok(_) => true,
                        Err(e) => {
                            eprintln!("social: handing a waiting message to {peer}: {e:#}");
                            if !s.node.online(&peer) {
                                // They went away again: the rest waits.
                                break;
                            }
                            let mut refused = s.refused.lock().unwrap();
                            let times = refused.entry(mid.clone()).or_insert(0);
                            *times += 1;
                            *times >= MAX_REFUSALS
                        }
                    }
                };
                if done {
                    s.refused.lock().unwrap().remove(&mid);
                    s.outbox.lock().unwrap().got(&peer, &[mid]);
                }
            }
            s.flushing.lock().unwrap().remove(&peer);
            s.waiting_changed();
        });
    }

    /// Tells the page that what waits to be sent changed (a message went, or waits now).
    fn waiting_changed(&self) {
        let _ = self.app.emit("chat-waiting", json!({}));
    }

    /// The messages in `room` that have reached no one yet (they wait for every other
    /// member), and, for a chat with one friend, that friend's name: what the page
    /// marks as waiting to be sent.
    pub fn waiting(&self, room: &str) -> Value {
        let Some(members) = self.room_members(room) else {
            return json!({ "ids": [], "who": null });
        };
        let others: Vec<&String> = members.iter().filter(|m| *m != self.me.id()).collect();
        let ids: Vec<String> = {
            let outbox = self.outbox.lock().unwrap();
            let mut per = others.iter().map(|id| outbox.ids_in(id, room));
            match per.next() {
                Some(first) => {
                    let rest: Vec<HashSet<String>> = per.collect();
                    first
                        .into_iter()
                        .filter(|id| rest.iter().all(|r| r.contains(id)))
                        .collect()
                }
                None => Vec::new(),
            }
        };
        let who = match (room.starts_with("dm/"), others.first()) {
            (true, Some(friend)) => self.names().get(*friend).cloned(),
            _ => None,
        };
        json!({ "ids": ids, "who": who })
    }

    /// Hands over what waits for anyone we reach right now (a member linked by a poll
    /// rather than by our hello, say).
    fn flush_outboxes(self: &Arc<Self>) {
        let peers = self.outbox.lock().unwrap().peers();
        for peer in peers {
            if self.node.online(&peer) {
                self.flush_outbox(&peer);
            }
        }
    }

    /// Asks the contacts we can reach where `id` is, and takes the latest record any
    /// of them has. True when something new was learned.
    fn ask_around(self: &Arc<Self>, id: &str) -> bool {
        let others: Vec<String> = self
            .data
            .lock()
            .unwrap()
            .contacts(self.me.id())
            .into_keys()
            .filter(|c| c != id && self.node.online(c))
            .take(5)
            .collect();
        let mut learned = false;
        for other in others {
            let Ok(reply) = self.request(&other, &json!({ "t": "where", "id": id })) else {
                continue;
            };
            if let Ok(record) = serde_json::from_value::<AddressRecord>(reply["record"].clone()) {
                let mut data = self.data.lock().unwrap();
                if data.take_record(id, &record) {
                    self.save(&data);
                    learned = true;
                }
            }
        }
        learned
    }

    /// Whether `a` and `b` are in a group with us (so what one asks about the other
    /// is between members, not strangers).
    fn mutual(data: &SocialData, me: &str, a: &str, b: &str) -> bool {
        a != b
            && data
                .groups
                .values()
                .any(|g| g.is_member(me) && g.is_member(a) && g.is_member(b))
    }

    /// Contacts we reach who also know `id` and are not themselves reached through
    /// someone: who can pass a word, or requests, on to `id`. At most three.
    fn go_betweens(&self, id: &str) -> Vec<String> {
        let data = self.data.lock().unwrap();
        let me = self.me.id();
        let mut list: Vec<String> = data
            .contacts(me)
            .into_keys()
            .filter(|c| {
                Self::mutual(&data, me, c, id)
                    && self.node.online(c)
                    && !self.node.route_of(c).is_some_and(|r| r.starts_with("via "))
            })
            .collect();
        list.sort();
        list.truncate(3);
        list
    }

    /// Asks the contacts we reach, who also know `id`, to tell `id` to send to us now:
    /// both routers then open at once (a punch). Our signed record goes along, so `id`
    /// knows where to send.
    fn ask_punch(self: &Arc<Self>, id: &str) -> bool {
        let others = self.go_betweens(id);
        let record = self.data.lock().unwrap().my_record.clone();
        let Some(record) = record else {
            return false;
        };
        let mut passed = false;
        for other in others {
            if let Ok(answer) = self.request(
                &other,
                &json!({ "t": "relay-punch", "to": id, "record": record }),
            ) {
                passed |= answer["passed"].as_bool().unwrap_or(true);
            }
        }
        if passed {
            return false;
        }
        // Nobody could pass it on: a note in our mailbox on the DHT, where they look
        // now and then while they cannot reach us. True when the note is there.
        self.dht_leave_note(id)
    }

    /// Keeps our router open toward `id`'s media sockets on the internet for a while
    /// after a try that left them a note on the DHT: a small datagram now and then,
    /// until they are linked or the time is up. Their answer to the note, whenever
    /// they read it, then finds a way in.
    fn hold_open(self: &Arc<Self>, id: &str, reach: &Reach) {
        let targets: Vec<SocketAddr> = reach
            .media
            .iter()
            .filter_map(|a| a.parse::<SocketAddr>().ok())
            .filter(|a| !aw_transport::nat::is_local_network(a.ip()))
            .collect();
        if targets.is_empty() || !self.holding.lock().unwrap().insert(id.to_string()) {
            return;
        }
        let (s, id) = (self.clone(), id.to_string());
        std::thread::spawn(move || {
            let until = Instant::now() + HOLD_OPEN_FOR;
            while Instant::now() < until && !s.node.online(&id) {
                for to in &targets {
                    s.node.knock(*to);
                }
                std::thread::sleep(HOLD_OPEN_EVERY);
            }
            s.holding.lock().unwrap().remove(&id);
        });
    }

    /// A contact asks us to tell another, whom we both know and we reach, to send to
    /// them now. Passed on with the asker's own signed record, which the other side
    /// checks; no more than once in a while per pair.
    fn on_relay_punch(
        self: &Arc<Self>,
        peer: &str,
        payload: &Value,
        from: PeerFrom,
    ) -> Result<Value> {
        let to = payload["to"].as_str().unwrap_or("").to_string();
        let record: AddressRecord = serde_json::from_value(payload["record"].clone())?;
        {
            let data = self.data.lock().unwrap();
            let keys = data.keys_of(peer).ok_or_else(|| anyhow!("unknown"))?;
            if !Self::mutual(&data, self.me.id(), peer, &to) {
                bail!("not someone you both know");
            }
            if !record.is_signed_by(peer, &keys) {
                bail!("that record is not yours");
            }
        }
        // The asker's public addresses must be its own: the one its request came from
        // (a router gives every PC behind it the same one), or ours when it is on our
        // own network. Otherwise a member could have the whole group knock on some
        // other PC's door.
        let ours: Vec<IpAddr> = self
            .node
            .card()
            .media
            .iter()
            .filter_map(|a| a.parse::<SocketAddr>().ok())
            .map(|a| a.ip())
            .collect();
        if !public_addresses_are_own(&record.reach, from.ip, &ours) {
            bail!("that record names addresses that are not yours");
        }
        if !self.node.online(&to) {
            return Ok(json!({ "passed": false }));
        }
        {
            let mut recent = self.relayed_punches.lock().unwrap();
            recent.retain(|_, at| at.elapsed() < RELAY_PUNCH_EVERY);
            let key = (peer.to_string(), to.clone());
            let from_asker = recent.keys().filter(|(a, _)| a == peer).count();
            if recent.contains_key(&key) || from_asker >= RELAY_PUNCHES_PER_ASKER {
                return Ok(json!({ "passed": false }));
            }
            recent.insert(key, Instant::now());
        }
        // We keep the asker's latest word too.
        {
            let mut data = self.data.lock().unwrap();
            if data.take_record(peer, &record) {
                self.save(&data);
            }
        }
        eprintln!("social: passing a punch from {peer} on to {to}");
        let (s, from) = (self.clone(), peer.to_string());
        std::thread::spawn(move || {
            let _ = s.request(
                &to,
                &json!({ "t": "punch", "from": from, "record": record }),
            );
        });
        Ok(json!({ "passed": true }))
    }

    /// A contact we both know says `from` is trying to reach us right now: we send to
    /// them at once, so our router opens toward theirs while theirs is open toward ours.
    fn on_punch(self: &Arc<Self>, peer: &str, payload: &Value) -> Result<Value> {
        let from = payload["from"].as_str().unwrap_or("").to_string();
        let record: AddressRecord = serde_json::from_value(payload["record"].clone())?;
        let keys = {
            let data = self.data.lock().unwrap();
            if !Self::mutual(&data, self.me.id(), peer, &from) {
                bail!("not someone we both know");
            }
            data.keys_of(&from).ok_or_else(|| anyhow!("unknown"))?
        };
        if !record.is_signed_by(&from, &keys) {
            bail!("that record is not theirs");
        }
        {
            let mut data = self.data.lock().unwrap();
            if data.take_record(&from, &record) {
                self.save(&data);
            }
        }
        eprintln!("social: {peer} says {from} is trying to reach us");
        self.punch_toward(&from, &keys, &record);
        Ok(json!({}))
    }

    /// Sends a request of `kind` for `to` to `through`, a contact who reaches them,
    /// and brings back the answer. The way to a contact none of whose addresses
    /// answers from here (`Route::Via`, `Way::Via`).
    fn forward(
        &self,
        through: &str,
        to: &str,
        kind: &str,
        body: &Value,
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>), SignalError> {
        let reply = self
            .request_within(
                through,
                &json!({ "t": "fwd", "to": to, "kind": kind, "body": body }),
                timeout + Duration::from_secs(2),
            )
            .map_err(|e| SignalError::Unreachable(format!("through {through}: {e:#}")))?;
        let status = reply["status"]
            .as_u64()
            .filter(|s| (100..600).contains(s))
            .ok_or_else(|| SignalError::Protocol("no status came back".into()))?
            as u16;
        let body =
            serde_json::to_vec(&reply["body"]).map_err(|e| SignalError::Protocol(e.to_string()))?;
        Ok((status, body))
    }

    /// Whether `peer` may have one more request of `size` bytes passed on now (the
    /// answer's bytes are charged afterwards with a size of their own and no request).
    fn forward_budget(&self, peer: &str, size: usize) -> bool {
        let mut all = self.forwarded.lock().unwrap();
        let now = Instant::now();
        all.retain(|_, (since, _, _)| now.duration_since(*since) < FORWARD_WINDOW);
        let (_, count, bytes) = all.entry(peer.to_string()).or_insert((now, 0, 0));
        *count += 1;
        *bytes += size;
        *count <= FORWARD_PER_WINDOW && *bytes <= FORWARD_BYTES_PER_WINDOW
    }

    /// A contact asks us to pass a request on to someone we both know and we reach,
    /// and to bring back the answer: they cannot reach them themselves. Only so many,
    /// and so much, per contact per while; never on to someone we only reach through
    /// a third, so nothing goes round in circles.
    fn on_fwd(self: &Arc<Self>, peer: &str, payload: &Value) -> Result<Value> {
        let to = payload["to"].as_str().unwrap_or("").to_string();
        let kind = payload["kind"].as_str().unwrap_or("").to_string();
        if to == self.me.id() || !is_node_id(&to) {
            bail!("not someone to pass this on to");
        }
        if !matches!(
            kind.as_str(),
            "peer" | "info" | "join" | "leave" | "node" | "thumb" | "sound" | "bite"
        ) {
            bail!("not a request to pass on");
        }
        {
            let data = self.data.lock().unwrap();
            if !Self::mutual(&data, self.me.id(), peer, &to) {
                bail!("not someone you both know");
            }
        }
        if !self.node.online(&to) {
            bail!("they cannot be reached from here either");
        }
        if self
            .node
            .route_of(&to)
            .is_some_and(|r| r.starts_with("via "))
        {
            bail!("they are reached through someone else from here too");
        }
        let size = serde_json::to_vec(&payload["body"]).map_or(usize::MAX, |b| b.len());
        if size > MAX_FORWARD_BYTES {
            bail!("too big to pass on");
        }
        if !self.forward_budget(peer, size) {
            bail!("too many requests to pass on just now");
        }
        let reply = self.request_within(
            &to,
            &json!({ "t": "fwd-in", "from": peer, "kind": kind, "body": payload["body"] }),
            FORWARD_TIMEOUT,
        )?;
        // What comes back is upload of ours for them too (a thumbnail, a sound).
        let answered = serde_json::to_vec(&reply["body"]).map_or(0, |b| b.len());
        {
            let mut all = self.forwarded.lock().unwrap();
            if let Some((_, _, bytes)) = all.get_mut(peer) {
                *bytes += answered;
            }
        }
        Ok(json!({ "status": reply["status"], "body": reply["body"] }))
    }

    /// A request passed on by a contact for someone we both know who cannot reach us:
    /// a sealed message is opened as theirs (the seal says who); anything else goes to
    /// the node as the rendezvous server's requests do. The answer goes back the same
    /// way.
    fn on_fwd_in(self: &Arc<Self>, peer: &str, payload: &Value) -> Result<Value> {
        let from = payload["from"].as_str().unwrap_or("").to_string();
        let kind = payload["kind"].as_str().unwrap_or("").to_string();
        if from == self.me.id() || !is_node_id(&from) {
            bail!("not someone to take this from");
        }
        {
            let data = self.data.lock().unwrap();
            if !Self::mutual(&data, self.me.id(), peer, &from) {
                bail!("not someone you both know");
            }
        }
        let body = payload["body"].clone();
        let (status, body) = if kind == "peer" {
            // The seal says who sent it; the friend's label must agree, or they could
            // have us link someone back through a friend who never offered.
            if body["from"].as_str() != Some(from.as_str()) {
                bail!("the sealed message is not from whom it is said to be");
            }
            let from = PeerFrom {
                ip: None,
                rendezvous: false,
                via: Some(peer.to_string()),
                udp: None,
            };
            match self.handle(body, from) {
                Ok(v) => (200, v),
                Err(r) => sig::reply_parts(SignalReply::Refused(r)),
            }
        } else {
            self.node.carried_in(&kind, body)
        };
        Ok(json!({ "status": status, "body": body }))
    }

    /// Credentials for our relay, for `to`, when it runs and they may use it.
    fn relay_offer(&self, to: &str, trusted: bool) -> Value {
        if !trusted {
            return Value::Null;
        }
        self.node
            .relay_credentials_for(to)
            .map_or(Value::Null, |c| creds_json(&c))
    }

    /// What a contact says about relaying for us: credentials for their relay, or
    /// that they no longer relay (null). A message without the key says nothing.
    fn take_relay_from(self: &Arc<Self>, peer: &str, payload: &Value) {
        let Some(given) = payload.get("relay") else {
            return;
        };
        {
            let mut relays = self.relays.lock().unwrap();
            match creds_from(given) {
                Some(c) => {
                    if !relays.contains_key(peer) {
                        eprintln!("social: {peer} relays for us at {}", c.server);
                    }
                    relays.insert(peer.to_string(), (c, Instant::now()));
                }
                None => {
                    if relays.remove(peer).is_some() {
                        eprintln!("social: {peer} no longer relays for us");
                    }
                }
            }
        }
        self.pick_relay();
    }

    /// The relaying friends whose credentials are fresh and who are online now.
    fn usable_relays(&self) -> Vec<(String, Credentials, Instant)> {
        self.relays
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, (c, at))| {
                at.elapsed() < RELAY_CREDS_FRESH
                    && aw_turn::unexpired(&c.username)
                    && self.node.online(id)
            })
            .map(|(id, (c, at))| (id.clone(), c.clone(), *at))
            .collect()
    }

    /// Gives the node the relay to use: the one in use while its friend is online and
    /// its credentials fresh, else the freshest other, else none. Tells the page when
    /// the servers its calls may use changed.
    fn pick_relay(self: &Arc<Self>) {
        let usable = self.usable_relays();
        let creds = {
            let mut in_use = self.relay_in_use.lock().unwrap();
            let chosen = in_use
                .as_ref()
                .filter(|id| usable.iter().any(|(u, ..)| u == *id))
                .cloned()
                .or_else(|| {
                    usable
                        .iter()
                        .max_by_key(|(_, _, at)| *at)
                        .map(|(id, ..)| id.clone())
                });
            if *in_use != chosen {
                match &chosen {
                    Some(id) => eprintln!("social: using {id}'s relay for media"),
                    None => eprintln!("social: no friend's relay to use"),
                }
                *in_use = chosen.clone();
            }
            chosen.and_then(|id| {
                usable
                    .into_iter()
                    .find(|(u, ..)| *u == id)
                    .map(|(_, c, _)| c)
            })
        };
        self.node.set_friend_relay(creds.as_ref());
        let servers = self.ice_servers();
        let mut sent = self.ice_sent.lock().unwrap();
        if *sent != servers {
            *sent = servers.clone();
            let _ = self.app.emit("ice-servers", servers);
        }
    }

    /// The servers the page's own WebRTC connections (voice, the tunnel) may use: the
    /// public STUN servers, and every friend's relay we hold fresh credentials for.
    pub fn ice_servers(&self) -> Value {
        let stun: Vec<String> = aw_transport::nat::stun::DEFAULT_SERVERS
            .iter()
            .map(|s| format!("stun:{s}"))
            .collect();
        let mut servers = vec![json!({ "urls": stun })];
        for (_, c, _) in self.usable_relays() {
            servers.push(json!({
                "urls": [format!("turn:{}?transport=udp", c.server)],
                "username": c.username,
                "credential": c.password,
            }));
        }
        Value::Array(servers)
    }

    /// Keeps the relays in order: fresh credentials asked for before the old ones run
    /// out, the node's choice looked at again (a relaying friend may have gone), and
    /// friends told when our own relay comes up or goes.
    fn refresh_relays(self: &Arc<Self>) {
        let due: Vec<String> = {
            let relays = self.relays.lock().unwrap();
            let mut asked = self.relay_asked.lock().unwrap();
            let due: Vec<String> = relays
                .iter()
                .filter(|(id, (_, at))| at.elapsed() >= RELAY_CREDS_RENEW && self.node.online(id))
                .filter(|(id, _)| {
                    asked
                        .get(*id)
                        .is_none_or(|t| t.elapsed() >= RELAY_CREDS_ASK_EVERY)
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in &due {
                asked.insert(id.clone(), Instant::now());
            }
            due
        };
        for id in due {
            let s = self.clone();
            std::thread::spawn(
                move || match s.request(&id, &json!({ "t": "relay-creds" })) {
                    Ok(reply) => s.take_relay_from(&id, &reply),
                    Err(e) => eprintln!("social: asking {id} for relay credentials: {e:#}"),
                },
            );
        }
        self.pick_relay();
        let now_at = self.node.relay_address();
        let changed = {
            let mut was = self.relay_was.lock().unwrap();
            let changed = *was != now_at;
            *was = now_at;
            changed
        };
        if changed {
            match now_at {
                Some(a) => eprintln!("relay: helping friends connect at {a}"),
                None => eprintln!("relay: not relaying for friends"),
            }
            // Contacts include people we asked to be friends who have not said yes:
            // they get nothing.
            let ids: Vec<String> = {
                let data = self.data.lock().unwrap();
                let me = self.me.id();
                data.contacts(me)
                    .into_keys()
                    .filter(|id| data.trusted(id, me) && self.node.online(id))
                    .collect()
            };
            for id in ids {
                let s = self.clone();
                std::thread::spawn(move || {
                    let offer = json!({ "t": "relay", "relay": s.relay_offer(&id, true) });
                    match s.request(&id, &offer) {
                        Ok(reply) => s.take_relay_from(&id, &reply),
                        Err(e) => eprintln!("social: telling {id} about our relay: {e:#}"),
                    }
                });
            }
        }
    }

    /// "Help friends connect": whether this PC relays for friends, as the user set it.
    pub fn set_help_friends(&self, on: bool) {
        self.node.set_help_friends(on);
    }

    pub fn set_relay_cap(&self, mbps: u32) {
        self.node
            .set_relay_cap(u64::from(mbps.clamp(1, 100)) * 1_000_000 / 8);
    }

    /// What the Settings page shows under "Help friends connect".
    pub fn relay_status(&self, on: bool) -> Value {
        let status = self.node.relay_status();
        let names = self.names();
        let users: Vec<Value> = status
            .users
            .iter()
            .map(|u| {
                json!({
                    "id": u.tag,
                    "name": names.get(&u.tag).cloned().unwrap_or_else(|| u.tag.clone()),
                    "rateMbps": u.rate * 8.0 / 1e6,
                    "totalMb": u.bytes as f64 / 1e6,
                    "expiresInS": u.expires_in.as_secs(),
                })
            })
            .collect();
        json!({
            "on": on,
            "eligible": status.eligible,
            "why": status.why,
            "address": status.address.map(|a| a.to_string()),
            "capMbps": (status.cap_bytes_per_second as f64 * 8.0 / 1e6).round() as u64,
            "slots": status.slots,
            "users": users,
        })
    }

    /// Answers where a contact of ours is, with the latest signed record we hold: only
    /// about someone both of us know, and only ever what they signed themselves.
    fn on_where(&self, peer: &str, payload: &Value) -> Result<Value> {
        let id = payload["id"].as_str().unwrap_or("");
        let data = self.data.lock().unwrap();
        let me = self.me.id();
        // Someone in a group with both of us; a friend of ours the asker is not in a
        // group with has not agreed to be found by the asker. Nothing is said either
        // way otherwise, so the asker cannot tell whom we know.
        let mutual = id != peer
            && data
                .groups
                .values()
                .any(|g| g.is_member(me) && g.is_member(peer) && g.is_member(id));
        let record = if mutual { data.record_of(id) } else { None };
        Ok(json!({ "record": record }))
    }

    /// Who may see the channels shared with each group: its members. The whole table
    /// each time, so a group that was left or a friend that was removed is no scope any
    /// more.
    fn update_scopes(&self) {
        let data = self.data.lock().unwrap();
        let mut scopes: HashMap<String, HashSet<String>> = HashMap::new();
        for g in data.groups.values() {
            scopes.insert(
                g.id.clone(),
                g.live_members().map(|m| m.id.clone()).collect(),
            );
        }
        // A call between two friends shares with that friend only.
        for f in data.friends.values() {
            scopes.insert(
                chat::dm_room(self.me.id(), &f.id),
                HashSet::from([f.id.clone()]),
            );
        }
        drop(data);
        self.node.set_scopes(scopes);
        self.update_rooms();
    }

    /// Who is in each voice channel and call now, by what they say of themselves: what
    /// is shared in one goes only to them, and a viewer that leaves is sent away. Only a
    /// group's members count for its voice channels, and only the friend for a call.
    fn update_rooms(&self) {
        let said: Vec<(String, String)> = self
            .presence
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, p)| Some((id.clone(), p.voice.clone()?)))
            .collect();
        let data = self.data.lock().unwrap();
        let mut rooms: HashMap<String, HashSet<String>> = HashMap::new();
        for (id, room) in said {
            let belongs = if room.starts_with("dm/") {
                data.friends.contains_key(&id) && room == chat::dm_room(self.me.id(), &id)
            } else {
                room.split_once('/')
                    .and_then(|(group, _)| data.groups.get(group))
                    .is_some_and(|g| g.live_members().any(|m| m.id == id))
            };
            if belongs {
                rooms.entry(room).or_default().insert(id);
            }
        }
        drop(data);
        self.node.set_rooms(rooms);
    }

    // ---- sending -------------------------------------------------------------------

    fn keys_of(&self, id: &str) -> Option<PeerKeys> {
        self.data.lock().unwrap().keys_of(id)
    }

    fn seal(&self, to: &str, keys: &PeerKeys, payload: &Value, introduce: bool) -> Result<Value> {
        Ok(serde_json::to_value(
            self.me.seal(to, keys, payload, introduce)?,
        )?)
    }

    /// Opens a sealed answer from `from`.
    fn open_reply(&self, from: &str, keys: &PeerKeys, reply: Value) -> Result<Value> {
        let env: Envelope = serde_json::from_value(reply).context("a malformed answer")?;
        if env.from != from {
            bail!("the answer came from someone else");
        }
        let (_, _, payload) = self
            .me
            .open(&env, |_| Some(keys.clone()))
            .inspect_err(|e| {
                // An answer under a session we do not have: ours and theirs differ, so
                // ours goes, and the next request starts afresh.
                if Identity::is_unknown_session(e) {
                    self.me.forget_session(from, env.sid.as_deref());
                }
            })?;
        Ok(payload)
    }

    /// Sends `payload` to a linked member and returns its answer.
    fn request(&self, to: &str, payload: &Value) -> Result<Value> {
        self.request_within(to, payload, CALL_TIMEOUT)
    }

    /// [`Social::request`] with its own timeout (a request passed on through someone
    /// takes two hops).
    fn request_within(&self, to: &str, payload: &Value, timeout: Duration) -> Result<Value> {
        let keys = self
            .keys_of(to)
            .ok_or_else(|| anyhow!("not someone we know"))?;
        self.exchange(to, &keys, payload, false, |sealed| {
            self.node.peer_send(to, sealed, timeout)
        })
    }

    /// Seals `payload` for `to`, sends it with `send` and opens the answer. A peer that
    /// lost the session the message was sealed under (it restarted) says so: the
    /// session is forgotten and the message goes once more under the long-lived
    /// secret, which starts a new session.
    fn exchange(
        &self,
        to: &str,
        keys: &PeerKeys,
        payload: &Value,
        introduce: bool,
        send: impl Fn(&Value) -> Result<Value, SignalError>,
    ) -> Result<Value> {
        let envelope = self.me.seal(to, keys, payload, introduce)?;
        let reply = match send(&serde_json::to_value(&envelope)?) {
            Err(SignalError::Refused(r))
                if r.reason == RefusalReason::BadRequest && r.message == UNKNOWN_SESSION =>
            {
                self.me.forget_session(to, envelope.sid.as_deref());
                let again = self.me.seal(to, keys, payload, introduce)?;
                send(&serde_json::to_value(&again)?)
            }
            other => other,
        }
        .map_err(|e| anyhow!("{e}"))?;
        self.open_reply(to, keys, reply)
    }

    /// Sends `payload` to an address (someone we may not be linked to yet).
    fn request_at(
        &self,
        to: &str,
        keys: &PeerKeys,
        way: Way,
        payload: &Value,
        introduce: bool,
        timeout: Duration,
    ) -> Result<Value> {
        self.exchange(to, keys, payload, introduce, |sealed| match &way {
            Way::Tcp(address) => self.node.peer_call(*address, sealed, timeout),
            Way::Udp(address) => self.node.peer_call_udp(*address, sealed, timeout),
            Way::Via(through) => self
                .forward(through, to, "peer", sealed, timeout)
                .and_then(|(status, body)| sig::decode::<Value>(status, &body)),
        })
    }

    /// Sends to each of `ids` that is online, each on its own thread. With `keep` (a
    /// chat message), it waits for whoever is not online, or did not take it, and goes
    /// when they are linked again or in the answer to their next hello.
    fn broadcast(self: &Arc<Self>, ids: Vec<String>, payload: Value, keep: bool) {
        let mut waits = false;
        for id in ids {
            if id == self.me.id() {
                continue;
            }
            if !self.node.online(&id) {
                if keep {
                    self.outbox.lock().unwrap().push(&id, payload.clone());
                    waits = true;
                }
                continue;
            }
            let (s, payload) = (self.clone(), payload.clone());
            std::thread::spawn(move || {
                if let Err(e) = s.request(&id, &payload) {
                    eprintln!("social: to {id}: {e:#}");
                    if keep {
                        s.outbox.lock().unwrap().push(&id, payload);
                        s.waiting_changed();
                    }
                }
            });
        }
        if waits {
            self.waiting_changed();
        }
    }

    fn hi_payload(&self, to: &str) -> Value {
        let got: Vec<String> = self
            .got_from
            .lock()
            .unwrap()
            .get(to)
            .cloned()
            .unwrap_or_default();
        let data = self.data.lock().unwrap();
        let groups: BTreeMap<String, String> = data
            .shared_groups(self.me.id(), to)
            .into_iter()
            .filter_map(|g| data.groups.get(&g).map(|grp| (g, grp.version())))
            .collect();
        let trusted = data.trusted(to, self.me.id());
        json!({
            "t": "hi",
            "card": self.node.card(),
            // What they show our node with each request from now on; this message is
            // sealed, so only they learn it.
            "nodeToken": self.node.token_for(to),
            "presence": *self.mine.lock().unwrap(),
            "groups": groups,
            // Where we are, signed, for them to pass on.
            // Where we are, signed. The key to our record on the DHT only to someone
            // who is a friend or in a group with us, not to whoever got a request.
            "record": data.my_record.as_ref().map(|r| {
                if data.trusted(to, self.me.id()) { r.clone() } else { r.for_dht() }
            }),
            // Messages they kept for us that we have now.
            "got": got,
            // Our relay, for them, when it runs (null: it does not).
            "relay": self.relay_offer(to, trusted),
        })
    }

    /// The token a peer's sealed message gave us for its node, if it carried one.
    fn node_token(payload: &Value) -> Option<String> {
        payload["nodeToken"].as_str().map(str::to_string)
    }

    // ---- receiving -----------------------------------------------------------------

    fn handle(self: &Arc<Self>, body: Value, from: PeerFrom) -> Result<Value, Refusal> {
        let env: Envelope = serde_json::from_value(body)
            .map_err(|_| refusal(RefusalReason::BadRequest, "malformed message"))?;
        let opened = {
            let data = self.data.lock().unwrap();
            if data.blocked.contains(&env.from) {
                return Err(refusal(RefusalReason::WrongCode, "No."));
            }
            self.me.open(&env, |id| data.keys_of(id))
        };
        let (keys, _, payload) = opened.map_err(|e| {
            // Sealed under a session we lost (we restarted): told apart, so the sender
            // forgets it and starts another, rather than counting us as gone.
            if Identity::is_unknown_session(&e) {
                refusal(RefusalReason::BadRequest, UNKNOWN_SESSION)
            } else if Identity::is_too_old(&e) {
                // From who it says, only late (or our clocks differ): not a guess at
                // being someone, so not `WrongCode`, which the node counts as one.
                refusal(RefusalReason::BadRequest, &e.to_string())
            } else {
                refusal(RefusalReason::WrongCode, &e.to_string())
            }
        })?;
        let peer = env.from.clone();
        // Only they could have sealed it, so they are online, even when our polls do not
        // reach them (the node does nothing for someone it is not linked to).
        self.node.heard_from(&peer);
        let t = payload["t"].as_str().unwrap_or("");
        let first_contact = matches!(t, "friend" | "join" | "friend-ok");
        let trusted = self.data.lock().unwrap().trusted(&peer, self.me.id());
        // Someone who was taken out of a group while away, or who has not heard that
        // we left one, is no contact of ours any more but still has the group and
        // sends it: that one message is answered, with the event that says so.
        let about_a_group = t == "group" && self.may_ask_about_group(&peer, &payload);
        if !trusted && !first_contact && !about_a_group {
            return Err(refusal(RefusalReason::WrongCode, NOT_A_CONTACT));
        }
        // What a contact passed on is not passed on again: no chains.
        if from.via.is_some() && matches!(t, "fwd" | "fwd-in") {
            return Err(refusal(RefusalReason::BadRequest, "not passed on twice"));
        }
        let answer = match t {
            "hi" => self.on_hi(&peer, &payload, from),
            "friend" => self.on_friend(&peer, &keys, &payload),
            "friend-ok" => self.on_friend_ok(&peer, &keys, &payload),
            "unfriend" => {
                let mut data = self.data.lock().unwrap();
                data.friends.remove(&peer);
                data.requests.remove(&peer);
                // As when we remove them: they had the key to our record on the DHT.
                if !data.tied_to(self.me.id(), &peer) {
                    data.rotate_dht_key();
                }
                self.save(&data);
                drop(data);
                self.unlink_strangers([peer.clone()]);
                self.changed();
                Ok(json!({}))
            }
            "join" => self.on_join(&peer, &keys, &payload),
            "group" => self.on_group(&peer, &payload),
            "group-key" => self.on_group_key(&peer, &payload),
            "group-key?" => self.on_group_key_wanted(&peer, &payload),
            "presence" => {
                if let Ok(p) = serde_json::from_value::<Presence>(payload["presence"].clone()) {
                    self.take_presence(&peer, p);
                }
                Ok(json!({}))
            }
            "msg" => self.on_message(&peer, &payload),
            "where" => self.on_where(&peer, &payload),
            "relay-punch" => self.on_relay_punch(&peer, &payload, from),
            "punch" => self.on_punch(&peer, &payload),
            // They have these messages of ours now (they came with our answer to
            // their hello): they need not wait any more.
            "got" => {
                let ids: Vec<String> = payload["ids"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .take(MAX_QUEUED_PER_PEER)
                            .collect()
                    })
                    .unwrap_or_default();
                self.outbox.lock().unwrap().got(&peer, &ids);
                if !ids.is_empty() {
                    self.waiting_changed();
                }
                Ok(json!({}))
            }
            "fwd" => self.on_fwd(&peer, &payload),
            "fwd-in" => self.on_fwd_in(&peer, &payload),
            // Their relay for us (or none), answered with ours for them.
            "relay" | "relay-creds" => {
                self.take_relay_from(&peer, &payload);
                Ok(json!({ "relay": self.relay_offer(&peer, true) }))
            }
            "history" => self.on_history(&peer, &payload),
            "blob" => self.on_blob(&peer, &payload),
            "blob-map" => self.on_blob_map(&peer, &payload),
            "blob-note" => self.on_blob_note(&peer, &payload),
            // A plugin this user has on, asked for by someone they know (`plugin_exchange`).
            kind @ ("plugin-offer" | "plugin-piece") => crate::plugin_exchange::answer(self, &peer, kind, &payload),
            "rtc" => {
                // A call signal names the room it is for: only someone who belongs in
                // that room may send one, and one that names no room is from no one who
                // may.
                let allowed = payload["data"]["room"].as_str().is_some_and(|room| {
                    let data = self.data.lock().unwrap();
                    rtc_room_allowed(&data.groups, self.me.id(), &peer, room)
                });
                if !allowed {
                    return Err(refusal(
                        RefusalReason::BadRequest,
                        "You are not in that room.",
                    ));
                }
                let _ = self
                    .app
                    .emit("rtc", json!({ "from": peer, "data": payload["data"] }));
                // What we could not get to them goes back with the answer.
                Ok(json!({ "rtc": self.rtc_waiting_for(&peer) }))
            }
            "no-path" => {
                self.on_no_path(&peer);
                Ok(json!({}))
            }
            other => Err(anyhow!("unknown message '{other}'")),
        };
        let answer = answer.map_err(|e| refusal(RefusalReason::BadRequest, &e.to_string()))?;
        let mut answer = answer;
        if answer.get("t").is_none() {
            answer["t"] = Value::from("ok");
        }
        self.seal(&peer, &keys, &answer, false)
            .map_err(|e| refusal(RefusalReason::BadRequest, &e.to_string()))
    }

    /// A card as we see it: the address the request came from first.
    fn fix_card(card: &mut NodeCard, from: &PeerFrom) {
        // Through a server or a friend, the address it came from is theirs, not the
        // sender's.
        if from.rendezvous || from.via.is_some() {
            return;
        }
        if let Some(ip) = from.ip
            && let Some(port) = card
                .addresses
                .first()
                .and_then(|a| a.parse::<SocketAddr>().ok())
                .map(|a| a.port())
        {
            let seen = SocketAddr::new(ip, port).to_string();
            card.addresses.retain(|a| *a != seen);
            card.addresses.insert(0, seen);
        }
    }

    /// A way to `to`, as the node takes it: through a friend, that friend passes the
    /// node's requests on (see [`ViaFriend`]).
    fn reached(self: &Arc<Self>, to: &str, way: &Way) -> Reached {
        match way {
            Way::Tcp(a) => Reached::Tcp(*a),
            Way::Udp(a) => Reached::Udp(*a),
            Way::Via(through) => Reached::Via(Arc::new(ViaFriend {
                social: Arc::downgrade(self),
                through: through.clone(),
                to: to.to_string(),
            })),
        }
    }

    /// Links `peer`'s node and remembers how to reach them. `token` is what their node
    /// gave us to show with our requests to it, when their message carried one.
    fn take_card(
        self: &Arc<Self>,
        peer: &str,
        card: NodeCard,
        token: Option<String>,
        reached: Option<Way>,
    ) {
        if card.id != peer {
            return;
        }
        // A card says nothing about who relays for them: what their record said stays.
        let relays = self
            .data
            .lock()
            .unwrap()
            .record_of(peer)
            .map(|r| r.reach.relays)
            .unwrap_or_default();
        let reach = Reach {
            addresses: card.addresses.clone(),
            rendezvous: card.rendezvous.clone(),
            media: card.media.clone(),
            relays,
        }
        .sanitized();
        let name = card.name.clone();
        let reached = reached.map(|w| self.reached(peer, &w));
        self.node.link_peer_reached(card, token, reached);
        let mut data = self.data.lock().unwrap();
        let a = data.remember_reach(peer, &reach);
        let b = data.remember_name(peer, &name);
        if a || b {
            self.save(&data);
        }
        drop(data);
    }

    fn take_presence(&self, peer: &str, mut p: Presence) {
        p.tunnel = p.tunnel.take().and_then(TunnelOffer::cleaned);
        // A picture is named by its hash, or it is not a picture we would fetch.
        p.avatar = p.avatar.filter(|h| chat::is_hash(h));
        p.header = p.header.filter(|h| chat::is_hash(h));
        let pictures = [
            (Picture::Avatar, p.avatar.clone()),
            (Picture::Header, p.header.clone()),
        ];
        let changed = self
            .presence
            .lock()
            .unwrap()
            .insert(peer.to_string(), p.clone())
            != Some(p);
        for (kind, hash) in pictures {
            let Some(hash) = hash else { continue };
            let key = format!("{}/{hash}", kind.name());
            if self
                .dir
                .join(kind.contacts_folder())
                .join(pictures::file_name(&hash))
                .exists()
                || self.bad_pictures.lock().unwrap().contains(&hash)
                || !self.fetching.lock().unwrap().insert(key.clone())
            {
                continue;
            }
            let (app, peer) = (self.app.clone(), peer.to_string());
            std::thread::spawn(move || {
                if let Some(s) = app.try_state::<Arc<Social>>() {
                    let ok = s.fetch_picture(&peer, kind, &hash).is_ok();
                    s.fetching.lock().unwrap().remove(&key);
                    if ok {
                        s.changed();
                    }
                }
            });
        }
        self.want_group_icons(peer);
        if changed {
            self.changed();
        }
    }

    fn on_hi(self: &Arc<Self>, peer: &str, payload: &Value, from: PeerFrom) -> Result<Value> {
        let mut card: NodeCard = serde_json::from_value(payload["card"].clone())?;
        eprintln!(
            "social: {} ({peer}) said hello from {}{}",
            card.name,
            from.ip
                .map_or("an unknown address".to_string(), |ip| ip.to_string()),
            match (&from.via, from.rendezvous) {
                (Some(via), _) => format!(" (through {via})"),
                (None, true) => " (through the rendezvous server)".to_string(),
                (None, false) => String::new(),
            }
        );
        Self::fix_card(&mut card, &from);
        // Reached through a friend: that is a way back to them too, for as long as
        // none of their own addresses answers.
        // From another network over the media socket: the address it came from is the
        // way back, through their router, which their hello has just opened to us. (The
        // addresses on their card are for a router that forwards; theirs may not, and
        // every message to one of those would wait out a timeout.)
        let reached = from.via.clone().map(Way::Via).or_else(|| {
            from.udp
                .filter(|a| !aw_transport::nat::is_local_network(a.ip()))
                .map(Way::Udp)
        });
        self.take_card(peer, card, Self::node_token(payload), reached);
        self.take_record_from(peer, payload);
        self.take_relay_from(peer, payload);
        if let Ok(p) = serde_json::from_value::<Presence>(payload["presence"].clone()) {
            self.take_presence(peer, p);
        }
        // They said hello: their app may have started again and know nothing of us. They are told afresh.
        self.presence_told.lock().unwrap().remove(peer);
        let theirs: BTreeMap<String, String> =
            serde_json::from_value(payload["groups"].clone()).unwrap_or_default();
        self.sync_differing(peer, &theirs);
        self.changed();
        // They reached us; we may not be able to reach them. Copies of whatever waited
        // for them go back with this answer; they stay in the queue until a hello of
        // theirs says they got them (an answer can get lost on the way).
        if let Some(got) = payload["got"].as_array() {
            let ids: Vec<String> = got
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
            self.outbox.lock().unwrap().got(peer, &ids);
            if !ids.is_empty() {
                self.waiting_changed();
            }
        }
        let mut answer = self.hi_payload(peer);
        let copies = self.outbox.lock().unwrap().copies(peer);
        if !copies.is_empty() {
            answer["queued"] = Value::Array(copies);
        }
        Ok(answer)
    }

    /// Merges, with `peer`, every group we share whose version differs from theirs.
    fn sync_differing(self: &Arc<Self>, peer: &str, theirs: &BTreeMap<String, String>) {
        let differing: Vec<String> = {
            let data = self.data.lock().unwrap();
            data.shared_groups(self.me.id(), peer)
                .into_iter()
                .filter(|g| theirs.get(g) != data.groups.get(g).map(|x| x.version()).as_ref())
                .collect()
        };
        // A group whose log we have in full but whose key never reached us: ask.
        let keyless: Vec<String> = {
            let data = self.data.lock().unwrap();
            data.shared_groups(self.me.id(), peer)
                .into_iter()
                .filter(|g| !differing.contains(g))
                .filter(|g| {
                    data.groups
                        .get(g)
                        .is_some_and(|x| x.missing_key().is_some())
                })
                .collect()
        };
        for g in keyless {
            self.fetch_group_key_soon(peer, &g);
        }
        for g in differing {
            let (s, peer) = (self.clone(), peer.to_string());
            std::thread::spawn(move || {
                // Give the other side a moment to link back.
                std::thread::sleep(Duration::from_millis(300));
                if let Err(e) = s.sync_group(&peer, &g) {
                    eprintln!("social: group sync with {peer}: {e:#}");
                }
            });
        }
    }

    fn sync_group(self: &Arc<Self>, peer: &str, gid: &str) -> Result<()> {
        let copy = self
            .data
            .lock()
            .unwrap()
            .groups
            .get(gid)
            .map(Group::copy)
            .ok_or_else(|| anyhow!("no such group"))?;
        let reply = self.request(peer, &json!({ "t": "group", "group": copy }))?;
        self.take_group_reply(peer, gid, &reply);
        Ok(())
    }

    /// What a member answered to our copy of a group: theirs, or, if they left, the
    /// event that says so.
    fn take_group_reply(self: &Arc<Self>, peer: &str, gid: &str, reply: &Value) {
        if let Ok(theirs) = serde_json::from_value::<GroupCopy>(reply["group"].clone()) {
            self.merge_group(peer, &theirs);
        }
        if let Ok(event) = serde_json::from_value::<Event>(reply["gone"].clone()) {
            let lone = GroupCopy {
                id: gid.to_string(),
                events: vec![event],
                seen: BTreeMap::new(),
            };
            self.merge_group(peer, &lone);
        }
    }

    /// Someone we hold a group with says we are no contact of theirs: our copy is
    /// behind. Either we were taken out while away, or they left. They are shown our
    /// copy over the way that just reached them, and answer with the event that
    /// settles it.
    fn ask_about_groups(self: &Arc<Self>, id: &str, keys: &PeerKeys, way: &Way) {
        let copies: Vec<GroupCopy> = {
            let data = self.data.lock().unwrap();
            data.shared_groups(self.me.id(), id)
                .iter()
                .filter_map(|g| data.groups.get(g).map(Group::copy))
                .collect()
        };
        for copy in copies {
            let gid = copy.id.clone();
            let asked = self.request_at(
                id,
                keys,
                way.clone(),
                &json!({ "t": "group", "group": copy }),
                false,
                Duration::from_millis(2500),
            );
            match asked {
                Ok(reply) => self.take_group_reply(id, &gid, &reply),
                Err(e) => eprintln!("social: asking {id} about a group: {e:#}"),
            }
        }
    }

    /// Takes in a member's copy of a group: the events of its log that ours lacks.
    /// Every event is checked on its own (who signed it, what it names, when), so a
    /// copy cannot say anything its events do not prove. Still, a group we have takes
    /// events only from someone our own log says is in it, so that someone taken out
    /// cannot fill the log; and a group new to us is taken only if its log, replayed
    /// here, has both the sender and us in it.
    fn merge_group(self: &Arc<Self>, peer: &str, theirs: &GroupCopy) -> bool {
        let me = self.me.id().to_string();
        let mut data = self.data.lock().unwrap();
        let mut removed: Option<(String, bool)> = None;
        let live = |g: Option<&Group>| -> BTreeSet<String> {
            g.map(|g| g.live_members().map(|m| m.id.clone()).collect())
                .unwrap_or_default()
        };
        let before = live(data.groups.get(&theirs.id));
        let changed = match data.groups.get_mut(&theirs.id) {
            Some(mine) => {
                if !mine.is_member(peer) {
                    return false;
                }
                let was_member = mine.is_member(&me);
                let changed = mine.merge(theirs);
                if was_member && !mine.is_member(&me) {
                    removed = Some((mine.name.clone(), mine.was_kicked(&me)));
                }
                changed
            }
            None => {
                let Some(g) = Group::from_copy(theirs) else {
                    return false;
                };
                if !g.is_member(&me) || !g.is_member(peer) {
                    return false;
                }
                // A group we left or were taken out of comes back only from a copy
                // that knows it: someone added us again after seeing us go. A copy
                // without that event is just an old one.
                if let Some(gone) = data.left.get(&theirs.id) {
                    if !g.has_event(&gone.event.id()) {
                        return false;
                    }
                    data.left.remove(&theirs.id);
                }
                data.groups.insert(g.id.clone(), g);
                true
            }
        };
        if let Some((name, kicked)) = removed {
            drop(data);
            self.forget_group(&theirs.id);
            if kicked {
                let _ = self
                    .app
                    .emit("toast", format!("You were removed from {name}."));
            }
            return true;
        }
        if changed {
            self.save(&data);
        }
        // Members we had not met: one hello each, so that they and we are linked both
        // ways and what either changes reaches the other without being asked for.
        let fresh: Vec<String> = live(data.groups.get(&theirs.id))
            .difference(&before)
            .filter(|id| **id != me)
            .cloned()
            .collect();
        drop(data);
        if changed {
            self.update_scopes();
            self.changed();
        }
        if !fresh.is_empty() {
            self.reconnect_with(&fresh, Try::Asked);
        }
        self.tend_group_key(peer, &theirs.id);
        self.want_group_icons(peer);
        changed
    }

    /// Whether someone who is no contact of ours may still send us the group their
    /// message names: they were taken out of it (and we are in it), or we left it
    /// with nobody around to hear, and they are one of those who have not heard.
    fn may_ask_about_group(&self, peer: &str, payload: &Value) -> bool {
        let Some(gid) = payload["group"]["id"].as_str() else {
            return false;
        };
        let data = self.data.lock().unwrap();
        let taken_out = data
            .groups
            .get(gid)
            .is_some_and(|g| g.is_member(self.me.id()) && g.removal_of(peer).is_some());
        taken_out
            || data
                .left
                .get(gid)
                .is_some_and(|l| l.unheard.contains_key(peer))
    }

    fn on_group(self: &Arc<Self>, peer: &str, payload: &Value) -> Result<Value> {
        let theirs: GroupCopy = serde_json::from_value(payload["group"].clone())?;
        self.merge_group(peer, &theirs);
        let mut data = self.data.lock().unwrap();
        // We are out ourselves: the one event that says so is all we kept. Once a
        // member has it, the others get it from them, and nobody is left to tell.
        if !data.groups.contains_key(&theirs.id) {
            let Some(left) = data.left.get_mut(&theirs.id) else {
                return Ok(json!({}));
            };
            let gone = left.event.clone();
            if !left.unheard.is_empty() {
                left.unheard.clear();
                self.save(&data);
            }
            return Ok(json!({ "gone": gone }));
        }
        Ok(match data.groups.get(&theirs.id) {
            Some(mine) if mine.is_member(peer) => json!({ "group": mine.copy() }),
            // Someone who is out is shown the log up to the event that took them out,
            // so their copy learns it, and nothing that came after.
            Some(mine) => match mine.removal_of(peer) {
                Some(removal) => json!({ "group": mine.copy_until(removal) }),
                None => json!({}),
            },
            None => json!({}),
        })
    }

    // ---- group keys -----------------------------------------------------------------

    /// After a merge with `peer`: names a new key if one is owed and it falls to us,
    /// and asks `peer` for the current key if we do not hold it.
    fn tend_group_key(self: &Arc<Self>, peer: &str, gid: &str) {
        let me = self.me.id().to_string();
        let (due, mine, others, wanted) = {
            let data = self.data.lock().unwrap();
            let Some(g) = data.groups.get(gid).filter(|g| g.is_member(&me)) else {
                return;
            };
            let others: Vec<(String, usize)> = g
                .live_members()
                .filter(|m| m.id != me)
                .map(|m| (m.id.clone(), g.seniority(&m.id)))
                .collect();
            let wanted = g.missing_key().is_some() && g.is_member(peer);
            (g.rekey_due(), g.seniority(&me), others, wanted)
        };
        // Someone left: the longest-standing member who is around names the next key.
        // Two who each think it is them both name one; the log settles which counts.
        let senior_around = others
            .iter()
            .any(|(id, standing)| *standing < mine && self.node.online(id));
        if due && !senior_around {
            let rekeyed = {
                let mut data = self.data.lock().unwrap();
                let rekeyed = data
                    .groups
                    .get_mut(gid)
                    .is_some_and(|g| g.rekey_if_due(&self.me));
                if rekeyed {
                    self.save(&data);
                }
                rekeyed
            };
            if rekeyed {
                self.share_group(gid);
                self.send_group_key(gid, None);
            }
        }
        if wanted {
            self.fetch_group_key_soon(peer, gid);
        }
    }

    fn fetch_group_key_soon(self: &Arc<Self>, peer: &str, gid: &str) {
        let (s, peer, gid) = (self.clone(), peer.to_string(), gid.to_string());
        std::thread::spawn(move || {
            if let Err(e) = s.fetch_group_key(&peer, &gid) {
                eprintln!("social: group key from {peer}: {e:#}");
            }
        });
    }

    /// Sends our copy of a group to its members who are online.
    fn share_group(self: &Arc<Self>, gid: &str) {
        let (copy, members) = {
            let data = self.data.lock().unwrap();
            let Some(g) = data.groups.get(gid) else {
                return;
            };
            let members: Vec<String> = g.live_members().map(|m| m.id.clone()).collect();
            (g.copy(), members)
        };
        self.broadcast(members, json!({ "t": "group", "group": copy }), false);
    }

    /// Hands the group's current key to its members who are online (or to `only`).
    /// Sealed for each, like every message; never kept waiting for someone who is
    /// away, since what waits is written to disk: they ask when they are back.
    ///
    /// The key is not used for anything yet: it is handed on so every member has it when
    /// a use is built (`aw_social::group`, "Keys"). Membership is the log's alone.
    fn send_group_key(self: &Arc<Self>, gid: &str, only: Option<&str>) {
        let (key, members) = {
            let data = self.data.lock().unwrap();
            let Some(g) = data.groups.get(gid) else {
                return;
            };
            let Some(key) = g.key() else {
                return;
            };
            let members: Vec<String> = g
                .live_members()
                .map(|m| m.id.clone())
                .filter(|id| only.is_none_or(|o| o == id))
                .collect();
            (key.key.clone(), members)
        };
        self.broadcast(
            members,
            json!({ "t": "group-key", "group": gid, "key": key }),
            false,
        );
    }

    /// Asks `peer` for the current key of a group.
    fn fetch_group_key(self: &Arc<Self>, peer: &str, gid: &str) -> Result<()> {
        let reply = self.request(peer, &json!({ "t": "group-key?", "group": gid }))?;
        self.take_group_key(peer, gid, reply["key"].as_str().unwrap_or(""));
        Ok(())
    }

    /// Keeps a key `peer` sent, if `peer` is in the group and the key is the one the
    /// log names (`Group::take_key` checks its fingerprint).
    fn take_group_key(&self, peer: &str, gid: &str, key: &str) -> bool {
        let mut data = self.data.lock().unwrap();
        let taken = data
            .groups
            .get_mut(gid)
            .is_some_and(|g| g.is_member(peer) && g.take_key(key));
        if taken {
            self.save(&data);
        }
        taken
    }

    fn on_group_key(&self, peer: &str, payload: &Value) -> Result<Value> {
        let gid = payload["group"].as_str().unwrap_or("");
        self.take_group_key(peer, gid, payload["key"].as_str().unwrap_or(""));
        Ok(json!({}))
    }

    /// A member asks for the current key: given only to someone our log says is in.
    fn on_group_key_wanted(&self, peer: &str, payload: &Value) -> Result<Value> {
        let gid = payload["group"].as_str().unwrap_or("");
        let data = self.data.lock().unwrap();
        let key = data
            .groups
            .get(gid)
            .filter(|g| g.is_member(self.me.id()) && g.is_member(peer))
            .and_then(|g| g.key())
            .ok_or_else(|| anyhow!("no key for you here"))?;
        Ok(json!({ "key": key.key }))
    }

    /// The reach a message says its sender has, as far as it can be believed.
    fn reach_in(payload: &Value) -> Reach {
        serde_json::from_value::<Reach>(payload["reach"].clone())
            .unwrap_or_default()
            .sanitized()
    }

    /// Makes `peer` a friend (or keeps them one, with the nickname they had), and
    /// notes where they said they can be reached.
    fn befriend(
        &self,
        data: &mut SocialData,
        peer: &str,
        keys: &PeerKeys,
        name: String,
        reach: Reach,
    ) {
        data.requests.remove(peer);
        let before = data.friends.get(peer);
        let nickname = before.and_then(|f| f.nickname.clone());
        let record = before.and_then(|f| f.record.clone());
        data.friends.insert(
            peer.to_string(),
            Friend {
                id: peer.to_string(),
                keys: keys.clone(),
                name,
                nickname,
                reach: reach.clone(),
                record,
                added_ms: now_ms(),
                safety: safety_words(self.me.keys(), keys),
            },
        );
        data.remember_reach(peer, &reach);
    }

    /// A friend request. Answered `friend-ok` (with `accepted: true`) when they used a
    /// friend invite of ours, we had asked them, or they are a friend already; else
    /// `pending`, and the request waits for the user, but only from someone we at
    /// least share a group with: a stranger cannot fill the list from an old link.
    fn on_friend(self: &Arc<Self>, peer: &str, keys: &PeerKeys, payload: &Value) -> Result<Value> {
        let name = clean_name(payload["name"].as_str().unwrap_or("Someone"));
        let reach = Self::reach_in(payload);
        let token = payload["token"].as_str();
        let me = self.me.id().to_string();
        let mut data = self.data.lock().unwrap();
        let invited = token.is_some_and(|t| data.redeem_invite(t, false, peer).is_some());
        let they_asked_back = data.requests.get(peer).is_some_and(|r| r.outgoing);
        let answer = if invited || they_asked_back || data.friends.contains_key(peer) {
            self.befriend(&mut data, peer, keys, name, reach);
            json!({ "t": "friend-ok", "name": self.name(), "reach": self.reach() })
        } else {
            if data.shared_groups(&me, peer).is_empty() {
                bail!("That invite has expired. Ask for a new one.");
            }
            let kept = data.add_request(Request {
                id: peer.to_string(),
                keys: keys.clone(),
                name,
                reach,
                at_ms: now_ms(),
                outgoing: false,
            });
            if !kept {
                bail!("Too many people are waiting to be accepted. Try again later.");
            }
            json!({ "t": "pending" })
        };
        self.save(&data);
        drop(data);
        self.changed();
        Ok(answer)
    }

    fn on_friend_ok(
        self: &Arc<Self>,
        peer: &str,
        keys: &PeerKeys,
        payload: &Value,
    ) -> Result<Value> {
        let mut data = self.data.lock().unwrap();
        if !data.requests.get(peer).is_some_and(|r| r.outgoing) && !data.friends.contains_key(peer)
        {
            bail!("we did not ask to be friends");
        }
        let name = clean_name(payload["name"].as_str().unwrap_or("Friend"));
        let reach = Self::reach_in(payload);
        self.befriend(&mut data, peer, keys, name, reach);
        self.save(&data);
        drop(data);
        self.changed();
        Ok(json!({}))
    }

    /// Someone using an invite link into one of our groups. Not for one who was taken
    /// out of the group (a member has to add them back), nor once we have left it; a
    /// use of the link counts only when they get in.
    fn on_join(self: &Arc<Self>, peer: &str, keys: &PeerKeys, payload: &Value) -> Result<Value> {
        let token = payload["token"].as_str().unwrap_or("");
        let name = clean_name(payload["name"].as_str().unwrap_or("Someone"));
        let reach = Self::reach_in(payload);
        let me = self.me.id().to_string();
        let mut data = self.data.lock().unwrap();
        let gid = data
            .invite(token)
            .and_then(|i| i.group.clone())
            .ok_or_else(|| anyhow!("That invite has expired. Ask for a new one."))?;
        let group = data
            .groups
            .get_mut(&gid)
            .ok_or_else(|| anyhow!("That group no longer exists."))?;
        if !group.is_member(&me) {
            bail!("The person who made that invite is no longer in the group.");
        }
        if group.was_kicked(peer) {
            bail!("You were removed from this group. A member has to add you back.");
        }
        // The same for someone who left: an invite does not undo it, a member does.
        if group.has_left(peer) {
            bail!("You left this group. A member has to add you back.");
        }
        let added = group.add_member(
            &Member {
                id: peer.to_string(),
                keys: keys.clone(),
                name,
                left: false,
                by: String::new(),
                at: 0,
                reach: reach.clone(),
                reach_ms: now_ms(),
                record: None,
            },
            &self.me,
        );
        if !added && !group.is_member(peer) {
            bail!("That group is full.");
        }
        let copy = group.copy();
        let key = group.key().map(|k| k.key.clone());
        let members: Vec<String> = group.live_members().map(|m| m.id.clone()).collect();
        data.redeem_invite(token, true, peer);
        data.remember_reach(peer, &reach);
        self.save(&data);
        drop(data);
        self.update_scopes();
        self.broadcast(members, json!({ "t": "group", "group": copy }), false);
        self.changed();
        Ok(json!({
            "group": copy,
            "key": key,
            "card": self.node.card(),
            "nodeToken": self.node.token_for(peer),
        }))
    }

    /// Whether `peer` is someone this user knows: a friend, or a member of a group they
    /// are both in.
    pub(crate) fn knows(&self, peer: &str) -> bool {
        let data = self.data.lock().unwrap();
        let me = self.me.id();
        !data.blocked.contains(peer) && (data.friends.contains_key(peer) || data.groups.values().any(|g| g.is_member(me) && g.is_member(peer)))
    }

    /// Asks `to` something and waits for the answer, for the parts of the app that are
    /// not this file.
    pub(crate) fn ask(&self, to: &str, payload: &Value) -> Result<Value> {
        self.request(to, payload)
    }

    /// Who may read and write in a room: a group's members, or the two friends. None
    /// for a room we are not in ourselves: nothing is kept or served for those.
    fn room_members(&self, room: &str) -> Option<Vec<String>> {
        let data = self.data.lock().unwrap();
        let me = self.me.id();
        if let Some(pair) = room.strip_prefix("dm/") {
            let (a, b) = pair.split_once('-')?;
            if chat::dm_room(a, b) != room || (a != me && b != me) {
                return None;
            }
            return Some(vec![a.to_string(), b.to_string()]);
        }
        let (g, c) = room.split_once('/')?;
        let group = data.groups.get(g)?;
        let channel = group.channels.get(c)?;
        if channel.deleted || channel.kind != ChannelKind::Text || !group.is_member(me) {
            return None;
        }
        Some(group.live_members().map(|m| m.id.clone()).collect())
    }

    fn on_message(self: &Arc<Self>, peer: &str, payload: &Value) -> Result<Value> {
        let m: Message = serde_json::from_value(payload["message"].clone())?;
        let members = self
            .room_members(&m.room)
            .ok_or_else(|| anyhow!("no such room"))?;
        if !members.iter().any(|x| x == peer) || !members.contains(&m.author) {
            bail!("not a member of that room");
        }
        self.take_message(m, false)?;
        Ok(json!({}))
    }

    /// Checks and stores a message from anyone; tells the page about a new one.
    /// `old`: it comes with a room's history, not as it was written, and the page is told
    /// so (nothing sounds for it).
    fn take_message(self: &Arc<Self>, m: Message, old: bool) -> Result<bool> {
        let keys = self
            .keys_of(&m.author)
            .ok_or_else(|| anyhow!("unknown author"))?;
        if !m.verify(&keys) {
            bail!("that message was not signed by its author");
        }
        if self.data.lock().unwrap().blocked.contains(&m.author) {
            return Ok(false);
        }
        if let Body::Delete { target } = &m.body
            && self
                .chat
                .lock()
                .unwrap()
                .get(&m.room, target)
                .is_some_and(|t| t.author != m.author)
        {
            bail!("only the author can take a message back");
        }
        let room = m.room.clone();
        let files: Vec<(String, u64, bool)> = m
            .body
            .carried()
            .iter()
            .map(|f| (f.hash.to_string(), f.size, f.download))
            .collect();
        let memo = matches!(m.body, Body::Memo { .. });
        let added = self.chat.lock().unwrap().add(m.clone());
        if added {
            for (hash, _, download) in &files {
                self.blob_rooms
                    .lock()
                    .unwrap()
                    .insert((room.clone(), hash.clone()), *download);
            }
            let _ = self
                .app
                .emit("chat", json!({ "room": room, "message": for_page(m), "old": old }));
            // Voice memos are small: fetched at once, so they play straight away.
            if memo && let Some((hash, size, _)) = files.into_iter().next() {
                let s = self.clone();
                std::thread::spawn(move || {
                    let _ = s.fetch_file(&room, &hash, size);
                });
            }
        }
        Ok(added)
    }

    fn on_history(&self, peer: &str, payload: &Value) -> Result<Value> {
        let room = payload["room"].as_str().unwrap_or("");
        let members = self
            .room_members(room)
            .ok_or_else(|| anyhow!("no such room"))?;
        if !members.iter().any(|x| x == peer) {
            bail!("not a member of that room");
        }
        let limit = (payload["limit"].as_u64().unwrap_or(chat::PAGE as u64) as usize).min(100);
        let chat = self.chat.lock().unwrap();
        let messages = match payload["before"].as_str() {
            Some(before) => chat.before(
                room,
                before,
                payload["beforeTs"].as_f64().unwrap_or(0.0),
                limit,
            ),
            None => chat.latest(room, limit),
        };
        Ok(json!({ "messages": messages }))
    }

    fn on_blob(&self, peer: &str, payload: &Value) -> Result<Value> {
        let hash = payload["hash"].as_str().unwrap_or("");
        let (path, download) = self
            .blob_for(peer, payload["room"].as_str(), hash)
            .ok_or_else(|| anyhow!("no such file here"))?;
        // A file someone asks to download: one every ten seconds each. Its pieces, and a
        // download taken up again, are the same download.
        if download && let Err(wait) = self.downloads_out.begin(peer, hash) {
            bail!("{}", limit::wait_text(wait));
        }
        self.not_refused(peer, hash)?;
        let offset = payload["offset"].as_u64().unwrap_or(0);
        let len = payload["len"]
            .as_u64()
            .unwrap_or(chat::PIECE)
            .min(chat::PIECE);
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(&path)?;
        let size = f.metadata()?.len();
        f.seek(SeekFrom::Start(offset.min(size)))?;
        let mut buf = vec![0u8; len.min(size.saturating_sub(offset)) as usize];
        f.read_exact(&mut buf)?;
        // A download says how much of the file it has with each piece it asks for: what
        // this PC's user is shown of it, under the file in the chat.
        if download && let Some(have) = payload["have"].as_u64() {
            self.sending(peer, hash, have, size, "going");
        }
        Ok(with_bytes(json!({ "size": size }), &buf))
    }

    /// A word from someone downloading a file from here: the download was paused, is
    /// done, or stopped. Only shown to this PC's user; nothing is sent for it.
    fn on_blob_note(&self, peer: &str, payload: &Value) -> Result<Value> {
        let hash = payload["hash"].as_str().unwrap_or("");
        let (path, download) = self
            .blob_for(peer, payload["room"].as_str(), hash)
            .ok_or_else(|| anyhow!("no such file here"))?;
        let state = match payload["state"].as_str() {
            Some("paused") => "paused",
            Some("done") => "done",
            _ => "stopped",
        };
        if download {
            let size = std::fs::metadata(&path)?.len();
            self.sending(peer, hash, payload["have"].as_u64().unwrap_or(0), size, state);
        }
        Ok(json!({}))
    }

    fn sending(&self, peer: &str, hash: &str, have: u64, size: u64, state: &str) {
        let _ = self.app.emit("file-sending", json!({ "hash": hash, "peer": peer, "have": have.min(size), "size": size, "state": state }));
    }

    /// Fails for someone whose download of this file was just stopped here.
    fn not_refused(&self, peer: &str, hash: &str) -> Result<()> {
        let mut refused = self.stopped.lock().unwrap();
        if refused.is_empty() {
            return Ok(());
        }
        refused.retain(|_, at| at.elapsed() < REFUSED_FOR);
        if refused.contains_key(&(peer.to_string(), hash.to_string())) {
            bail!("{STOPPED_BY_SENDER}");
        }
        Ok(())
    }

    /// Stops someone's download of a file from this PC: the pieces they ask for next are
    /// refused, which ends it there. They may start it again later.
    pub fn stop_sending(&self, peer: &str, hash: &str) {
        self.stopped.lock().unwrap().insert((peer.to_string(), hash.to_string()), Instant::now());
        self.sending(peer, hash, 0, 0, "stopped");
    }

    /// Gives a fetch under way up: what came of the file is thrown away.
    pub fn cancel_file(&self, hash: &str) {
        if self.fetching.lock().unwrap().contains(hash) {
            self.canceled.lock().unwrap().insert(hash.to_string());
            self.resume_file(hash);
        }
    }

    /// Pauses a fetch under way: the pieces asked for still come, no more are asked for.
    pub fn pause_file(&self, hash: &str) {
        if self.fetching.lock().unwrap().contains(hash) {
            self.paused.lock().unwrap().insert(hash.to_string());
        }
    }

    /// Takes a paused fetch up again.
    pub fn resume_file(&self, hash: &str) {
        self.paused.lock().unwrap().remove(hash);
        self.resumed.notify_all();
    }

    /// Tells the members a file was coming from what became of the download.
    fn note_sources(self: &Arc<Self>, sources: &[String], room: &str, hash: &str, have: u64, state: &str) {
        let payload = json!({ "t": "blob-note", "room": room, "hash": hash, "have": have, "state": state });
        for from in sources {
            let (social, from, payload) = (self.clone(), from.clone(), payload.clone());
            std::thread::spawn(move || {
                let _ = social.request(&from, &payload);
            });
        }
    }

    /// The hashes of a file's pieces, `count` of them from piece `from`: what the one who
    /// fetches it checks each piece against, so a piece that arrived wrong is asked for
    /// again alone, a fetch that stopped carries on, and pieces can come from several
    /// members. Who may ask, and how often, is as for the pieces themselves.
    fn on_blob_map(&self, peer: &str, payload: &Value) -> Result<Value> {
        let hash = payload["hash"].as_str().unwrap_or("");
        let (path, download) = self
            .blob_for(peer, payload["room"].as_str(), hash)
            .ok_or_else(|| anyhow!("no such file here"))?;
        if download && let Err(wait) = self.downloads_out.begin(peer, hash) {
            bail!("{}", limit::wait_text(wait));
        }
        self.not_refused(peer, hash)?;
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(&path)?;
        let size = f.metadata()?.len();
        let pieces = size.div_ceil(chat::PIECE);
        let from = payload["from"].as_u64().unwrap_or(0).min(pieces);
        let count = payload["count"].as_u64().unwrap_or(MAP_PAGE).min(MAP_PAGE).min(pieces - from);
        f.seek(SeekFrom::Start(from * chat::PIECE))?;
        let mut hashes = Vec::with_capacity(count as usize * 32);
        let mut buf = vec![0u8; chat::PIECE as usize];
        for i in from..from + count {
            let len = (size - i * chat::PIECE).min(chat::PIECE) as usize;
            f.read_exact(&mut buf[..len])?;
            hashes.extend_from_slice(&crypto::sha256(&buf[..len]));
        }
        Ok(with_bytes(json!({ "size": size }), &hashes))
    }

    /// Where a file (or picture) with this hash is kept here.
    pub(crate) fn blob_path(&self, hash: &str) -> Option<PathBuf> {
        if !chat::is_hash(hash) {
            return None;
        }
        if let Some(p) = self.chat.lock().unwrap().file_path(hash) {
            return Some(p);
        }
        self.picture_path(hash)
    }

    /// Where a profile picture or header with this hash is kept here (ours, or a
    /// contact's).
    fn picture_path(&self, hash: &str) -> Option<PathBuf> {
        Picture::ALL
            .into_iter()
            .flat_map(|kind| [kind.own_folder(), kind.contacts_folder()])
            .map(|folder| self.dir.join(folder).join(pictures::file_name(hash)))
            .find(|p| p.exists())
    }

    /// Where a file a member asks for is, if they may have it: a chat file only for a
    /// room they and we are both in, and whose messages carry that file; a profile
    /// picture or header for any contact. The answer is the same whether a file is not here or
    /// not theirs to ask for, so nothing can be learnt by asking. With it, whether the
    /// file is one that is downloaded on request, which is limited to one every ten seconds.
    fn blob_for(&self, peer: &str, room: Option<&str>, hash: &str) -> Option<(PathBuf, bool)> {
        if !chat::is_hash(hash) {
            return None;
        }
        let chat_file = self.chat.lock().unwrap().file_path(hash);
        if let Some(p) = chat_file {
            let room = room?;
            let members = self.room_members(room)?;
            if !members.iter().any(|m| m == peer) {
                return None;
            }
            return Some((p, self.room_carries(room, hash)?));
        }
        Some((self.picture_path(hash)?, false))
    }

    /// Whether a message of `room` carries the file `hash` (None: it does not), and if
    /// so, whether as a download on request. Found once, remembered.
    fn room_carries(&self, room: &str, hash: &str) -> Option<bool> {
        let key = (room.to_string(), hash.to_string());
        if let Some(download) = self.blob_rooms.lock().unwrap().get(&key) {
            return Some(*download);
        }
        // Shown by itself in any message of the room: not counted as a download.
        let found = self
            .chat
            .lock()
            .unwrap()
            .latest(room, usize::MAX)
            .iter()
            .flat_map(|m| m.body.carried())
            .filter(|f| f.hash == hash)
            .map(|f| f.download)
            .reduce(|a, b| a && b)?;
        self.blob_rooms.lock().unwrap().insert(key, found);
        Some(found)
    }

    // ---- reaching friends ---------------------------------------------------------

    fn run(self: Arc<Self>) {
        let started = Instant::now();
        let mut launched = false;
        let mut last_expire = Instant::now();
        let mut last_mailboxes = Instant::now();
        let mut last_one_way = Instant::now();
        let mut last_tick = SystemTime::now();
        // The internet was seen to be gone since the last round at everyone.
        let mut internet_lost = false;
        // Looking for nodes on our own network starts now, so the reconnect at launch
        // knows who is here.
        let _ = self.lan_hosts();
        loop {
            std::thread::sleep(TICK_EVERY);
            // Whoever missed what we show now is told, if they answer now.
            self.tell_presence();
            if self.app.try_state::<Arc<Social>>().is_none() {
                continue;
            }
            self.note_my_reach();
            // Everyone is tried once when the app starts. After that, only when
            // something happened to this PC's own connection: it moved to another
            // network (its address there changed), it woke from sleep (the clock
            // jumped), or the internet came back after being gone (the STUN server,
            // which is asked every 20 s anyway, answers again). Between those, only
            // what the user does (a chat opened, a message written) tries anyone.
            let here = self.node.address().ip();
            let moved = {
                let mut network = self.network.lock().unwrap();
                let moved = network.is_some_and(|was| was != here);
                *network = Some(here);
                moved
            };
            let woke = last_tick
                .elapsed()
                .is_ok_and(|gap| gap > Duration::from_secs(30));
            last_tick = SystemTime::now();
            let internet = self
                .node
                .internet_heard()
                .is_some_and(|at| at.elapsed() < Duration::from_secs(45));
            if !launched && started.elapsed() >= LAUNCH_DELAY {
                launched = true;
                internet_lost = !internet;
                self.reconnect_all(false);
            } else if launched {
                let back = internet && internet_lost;
                internet_lost = !internet;
                if moved || woke || back {
                    eprintln!(
                        "social: {}",
                        if moved {
                            "this PC moved to another network"
                        } else if woke {
                            "this PC woke"
                        } else {
                            "the internet is back"
                        }
                    );
                    self.reconnect_all(true);
                }
            }
            if last_one_way.elapsed() >= ONE_WAY_HELLO_EVERY {
                last_one_way = Instant::now();
                self.hello_one_way();
            }
            // A contact whose node shows up on our own network (it announces itself
            // there) is tried right then: they just started, or just joined it.
            if launched {
                let here: HashSet<String> = self
                    .lan_hosts()
                    .into_iter()
                    .filter_map(|h| h.node)
                    .collect();
                let appeared: Vec<String> = {
                    let mut seen = self.lan_seen.lock().unwrap();
                    let appeared = here.difference(&seen).cloned().collect();
                    *seen = here;
                    appeared
                };
                let known: Vec<String> = {
                    let data = self.data.lock().unwrap();
                    let contacts = data.contacts(self.me.id());
                    appeared
                        .into_iter()
                        .filter(|id| contacts.contains_key(id))
                        .collect()
                };
                if !known.is_empty() {
                    self.reconnect_with(&known, Try::Asked);
                }
            }
            if last_mailboxes.elapsed() >= MAILBOX_EVERY {
                last_mailboxes = Instant::now();
                self.read_mailboxes();
            }
            self.flush_outboxes();
            {
                let mut outbox = self.outbox.lock().unwrap();
                outbox.save(&self.outbox_path);
            }
            self.refresh_relays();
            self.refresh_codes();
            if last_expire.elapsed() > Duration::from_secs(60) {
                last_expire = Instant::now();
                let gone = self.chat.lock().unwrap().expire();
                if !gone.is_empty() {
                    self.changed();
                }
            }
        }
    }

    fn lan_hosts(&self) -> Vec<aw_transport::discovery::LanHost> {
        let mut lan = self.lan.lock().unwrap();
        if lan.is_none() {
            match LanBrowser::start() {
                Ok(b) => *lan = Some(Arc::new(b)),
                Err(e) => {
                    eprintln!("social: LAN discovery: {e:#}");
                    return Vec::new();
                }
            }
        }
        lan.as_ref().map(|b| b.hosts()).unwrap_or_default()
    }

    /// One try at every friend and group member: at launch, whoever is not linked; when
    /// this PC moved, woke or got its internet back (`everyone`), all of them, since
    /// those who still look linked hold our old address. Once the round is through,
    /// those it did not reach get one more go if someone is linked by then who can
    /// pass them a word (the first go came before anyone was).
    fn reconnect_all(self: &Arc<Self>, everyone: bool) {
        let ids: Vec<String> = self
            .data
            .lock()
            .unwrap()
            .contacts(self.me.id())
            .into_keys()
            .collect();
        eprintln!("social: reconnecting to {} contacts, once", ids.len());
        self.reconnect_with(&ids, if everyone { Try::Everyone } else { Try::Launch });
        if self.second_pass.swap(true, Ordering::Relaxed) {
            return;
        }
        let s = self.clone();
        std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(180);
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let idle = s.reconnect_queue.lock().unwrap().is_empty()
                    && s.reconnecting.load(Ordering::Relaxed) == 0;
                if idle || Instant::now() >= until {
                    break;
                }
            }
            let left: Vec<String> = ids
                .into_iter()
                .filter(|id| !s.node.online(id) && !s.go_betweens(id).is_empty())
                .collect();
            if !left.is_empty() {
                s.reconnect_with(&left, Try::Again);
            }
            s.second_pass.store(false, Ordering::Relaxed);
        });
    }

    /// The user opened a chat or wrote in it: one try at whoever in it cannot be
    /// reached, ahead of anything waiting its turn. A chat with one friend: that
    /// friend. A group: its members, when none of them is reachable (with someone
    /// online, the rest get what was said from them, or when they come back).
    fn reconnect_room(self: &Arc<Self>, members: &[String]) {
        let others: Vec<String> = members
            .iter()
            .filter(|m| *m != self.me.id())
            .cloned()
            .collect();
        if others.len() == 1 || !others.iter().any(|id| self.node.online(id)) {
            self.reconnect_with(&others, Try::Asked);
        }
    }

    /// Starts one try ([`Social::attempt`]) at each of `ids` as `how` says (see
    /// [`Try`]). A few run at once; the rest wait their turn.
    fn reconnect_with(self: &Arc<Self>, ids: &[String], how: Try) {
        let mut queue = self.reconnect_queue.lock().unwrap();
        {
            let mut tried = self.reconnect_tried.lock().unwrap();
            tried.retain(|_, at| at.elapsed() < Duration::from_secs(600));
            for id in ids {
                if id == self.me.id() {
                    continue;
                }
                let through_a_friend = self
                    .node
                    .route_of(id)
                    .is_some_and(|r| r.starts_with("via "));
                let linked = self.node.online(id) && !through_a_friend;
                let lately = tried
                    .get(id)
                    .is_some_and(|at| at.elapsed() < RECONNECT_COOLDOWN);
                let skip = match how {
                    Try::Launch | Try::Asked => linked || lately,
                    Try::Again => linked,
                    Try::Everyone => false,
                };
                if skip {
                    continue;
                }
                let waiting = queue.iter().position(|q| q == id);
                match (how, waiting) {
                    // Asked for: to the front, wherever it stood.
                    (Try::Asked, Some(at)) => {
                        if let Some(id) = queue.remove(at) {
                            queue.push_front(id);
                        }
                    }
                    (_, Some(_)) => {}
                    (Try::Asked, None) => {
                        tried.insert(id.clone(), Instant::now());
                        queue.push_front(id.clone());
                    }
                    (_, None) => {
                        tried.insert(id.clone(), Instant::now());
                        queue.push_back(id.clone());
                    }
                }
            }
        }
        // Workers take from the queue until it is empty; one leaves (and is counted
        // out) under the queue's lock, so nothing queued here is left without one.
        let mut wanted = queue.len();
        while wanted > 0 && self.reconnecting.load(Ordering::Relaxed) < MAX_RECONNECTS {
            wanted -= 1;
            self.reconnecting.fetch_add(1, Ordering::Relaxed);
            let s = self.clone();
            std::thread::spawn(move || {
                loop {
                    let next = {
                        let mut queue = s.reconnect_queue.lock().unwrap();
                        let next = queue.pop_front();
                        if next.is_none() {
                            s.reconnecting.fetch_sub(1, Ordering::Relaxed);
                        }
                        next
                    };
                    let Some(id) = next else { break };
                    // A try that panics takes neither the worker nor its count with it.
                    let linked =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.attempt(&id)));
                    match linked {
                        Ok(true) => s.changed(),
                        Ok(false) => {}
                        Err(_) => eprintln!("social: a reconnect to {id} failed unexpectedly"),
                    }
                }
            });
        }
    }

    /// One try at a contact, all of it. Every address of theirs at once. If none
    /// answers: a word, through a contact we both reach or a note on the DHT, that they
    /// should send to us now (both routers then open together), and a second round,
    /// through friends who reach them too. If still nothing: a look for a newer record
    /// of where they are (contacts we both know, then the DHT), and a last round if one
    /// turns up. Then it is their turn: nothing more goes to them until the user opens
    /// their chat or writes to them, or they reconnect to us. Whether they are linked.
    fn attempt(self: &Arc<Self>, id: &str) -> bool {
        let contact = || {
            self.data
                .lock()
                .unwrap()
                .contacts(self.me.id())
                .remove(id)
                .map(|(keys, _, reach)| (keys, reach))
        };
        let Some((keys, reach)) = contact() else {
            return false;
        };
        self.reconnect_tried
            .lock()
            .unwrap()
            .insert(id.to_string(), Instant::now());
        if self.node.online(id) {
            // Linked already (through a friend, or we moved and they hold our old
            // address): one hello at their own addresses, so a way of our own takes
            // over when there is one, and they get our card as it is now. When our own
            // way to them answers, the hello goes that way alone: their other
            // addresses have nothing to add, and each would wait out a timeout.
            let ours = self.node.direct_route(id).filter(|_| {
                self.node
                    .reachability(id)
                    .is_some_and(|(answers, _)| answers)
            });
            if let Some((address, udp)) = ours {
                let way = if udp {
                    Way::Udp(address)
                } else {
                    Way::Tcp(address)
                };
                if self.hello_at(id, &keys, way, None).is_ok() {
                    return true;
                }
            }
            self.hello_round(id, &keys, &reach, Round::First);
            return true;
        }
        if self.hello_round(id, &keys, &reach, Round::First) {
            return true;
        }
        let mut noted = false;
        if !reach.media.is_empty() {
            eprintln!("social: asking for a punch toward {id}");
            noted = self.ask_punch(id);
            std::thread::sleep(Duration::from_secs(2));
        }
        if self.node.online(id) || self.hello_round(id, &keys, &reach, Round::AfterPunch) {
            return true;
        }
        let mut reach = reach;
        if (self.ask_around(id) || self.dht_lookup(id))
            && let Some((keys, newer)) = contact()
        {
            if self.hello_round(id, &keys, &newer, Round::NewRecord) {
                return true;
            }
            reach = newer;
        }
        if self.node.online(id) {
            return true;
        }
        if noted {
            // The word waits in a mailbox they look at every couple of minutes: the
            // way in for their answer is kept open that long.
            self.hold_open(id, &reach);
        }
        false
    }

    /// Says hello to `id` every way at once (their node on our network, the addresses
    /// they gave, their media socket; with `through_friends`, friends who reach them
    /// too) and waits for the answers. Whether they are linked afterwards.
    fn hello_round(
        self: &Arc<Self>,
        id: &str,
        keys: &PeerKeys,
        reach: &Reach,
        round: Round,
    ) -> bool {
        let mut ways = self.ways_to(id, reach);
        // A punch opens routers to the media socket only: the addresses that just
        // timed out over TCP are not asked a second time.
        if round == Round::AfterPunch {
            ways.retain(|w| matches!(w, Way::Udp(_)));
        }
        if round != Round::First {
            for c in self.go_betweens(id).into_iter().take(2) {
                ways.push(Way::Via(c));
            }
        }
        if ways.is_empty() {
            return false;
        }
        // The first to answer links them; the rest are ignored.
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for way in ways {
                let done = &done;
                scope.spawn(move || {
                    if let Err(e) = self.hello_at(id, keys, way.clone(), Some(done)) {
                        eprintln!("social: {id} by {way}: {e:#}");
                    }
                });
            }
        });
        self.node.online(id)
    }

    /// Looks in the mailboxes on the DHT of the contacts who cannot be reached: one of
    /// them may be trying to reach us right now, and that is where their word arrives
    /// when nothing else gets through. One lookup at a time, on one thread.
    fn read_mailboxes(self: &Arc<Self>) {
        if !self.dht.running() {
            return;
        }
        let ids: Vec<String> = self
            .data
            .lock()
            .unwrap()
            .contacts(self.me.id())
            .into_iter()
            .filter(|(id, (_, _, reach))| !reach.media.is_empty() && !self.node.online(id))
            .map(|(id, _)| id)
            .collect();
        if ids.is_empty() || self.mailboxes_busy.swap(true, Ordering::Relaxed) {
            return;
        }
        let s = self.clone();
        std::thread::spawn(move || {
            for id in ids {
                s.dht_read_note(&id);
            }
            s.mailboxes_busy.store(false, Ordering::Relaxed);
        });
    }

    /// Says hello to the contacts we reach who cannot reach us (their requests never
    /// arrive here, though they answer ours): the answer brings what they keep for
    /// us, which they have no other way to hand over. Only to someone who answers.
    fn hello_one_way(self: &Arc<Self>) {
        let ids: Vec<String> = self
            .data
            .lock()
            .unwrap()
            .contacts(self.me.id())
            .into_keys()
            .filter(|id| self.node.reachability(id) == Some((true, false)))
            .collect();
        if !ids.is_empty() {
            self.reconnect_with(&ids, Try::Everyone);
        }
    }

    /// Our own messages that reached no one before the app closed go back into their
    /// chats (a chat that is not saved starts each run empty), so they can be seen, and
    /// taken back, while they wait: the ones the page marks as waiting (`waiting`). A
    /// message that reached someone is not put back. It was said, and like the rest of
    /// an unsaved chat it is gone with the run it was said in, here as for the members
    /// who got it; it still waits, unseen, for the members who were away. One whose file
    /// went with the cache cannot be sent any more and is dropped.
    fn restore_waiting(&self) {
        let waiting = self.outbox.lock().unwrap().all();
        // Each of our messages once, with the members it waits for.
        let mut ours: Vec<(Message, Vec<String>)> = Vec::new();
        for (peer, payload) in waiting {
            let Ok(m) = serde_json::from_value::<Message>(payload["message"].clone()) else {
                continue;
            };
            if m.author != self.me.id() {
                continue;
            }
            match ours.iter_mut().find(|(known, _)| known.id == m.id) {
                Some((_, peers)) => peers.push(peer),
                None => ours.push((m, vec![peer])),
            }
        }
        let mut lost: Vec<(String, String)> = Vec::new();
        for (m, peers) in ours {
            // A message whose file (any of them) is no longer here cannot be sent on.
            let gone = {
                let chat = self.chat.lock().unwrap();
                m.body.carried().iter().any(|f| chat.file_path(f.hash).is_none())
            };
            if gone {
                lost.extend(peers.into_iter().map(|peer| (peer, m.id.clone())));
                continue;
            }
            let reached_no_one = self.room_members(&m.room).is_some_and(|members| {
                let mut others = members.iter().filter(|id| *id != self.me.id()).peekable();
                others.peek().is_some() && others.all(|id| peers.contains(id))
            });
            if reached_no_one {
                self.chat.lock().unwrap().add(m);
            }
        }
        let mut outbox = self.outbox.lock().unwrap();
        for (peer, id) in lost {
            outbox.got(&peer, &[id]);
        }
    }

    /// Says hi to `id` by `way` and links them from the answer. With `first`, only the
    /// first of several tries at once takes the answer in; the others' are ignored.
    fn hello_at(
        self: &Arc<Self>,
        id: &str,
        keys: &PeerKeys,
        way: Way,
        first: Option<&AtomicBool>,
    ) -> Result<()> {
        let reply = self
            .request_at(
                id,
                keys,
                way.clone(),
                &self.hi_payload(id),
                false,
                Duration::from_millis(2500),
            )
            .inspect_err(|e| {
                if format!("{e:#}").contains(NOT_A_CONTACT) {
                    self.ask_about_groups(id, keys, &way);
                }
            })?;
        let mut card: NodeCard = serde_json::from_value(reply["card"].clone())?;
        if card.id != id {
            bail!("someone else answered");
        }
        // Messages they kept for us while they could not reach us: taken from every
        // answer (a second answer to a try made at the same time may carry them too;
        // a message already here is not kept twice), and their IDs go in our next
        // hello, so they stop waiting there.
        if let Some(queued) = reply["queued"].as_array() {
            let mut got = Vec::new();
            for payload in queued {
                if payload["t"].as_str() != Some("msg") {
                    continue;
                }
                match self.on_message(id, payload) {
                    Ok(_) => {
                        if let Some(mid) = payload["message"]["id"].as_str() {
                            got.push(mid.to_string());
                        }
                    }
                    Err(e) => eprintln!("social: a message {id} kept for us: {e:#}"),
                }
            }
            if !got.is_empty() {
                let mut all = self.got_from.lock().unwrap();
                let list = all.entry(id.to_string()).or_default();
                for mid in got {
                    if !list.contains(&mid) {
                        list.push(mid);
                    }
                }
                // The newest are kept, should there ever be more than they hold for us.
                let over = list.len().saturating_sub(MAX_QUEUED_PER_PEER);
                list.drain(..over);
            }
        }
        if first.is_some_and(|f| f.swap(true, Ordering::Relaxed)) {
            return Ok(());
        }
        // The way that answered goes first.
        way.put_first(&mut card);
        eprintln!("social: linked {} ({id}) by {way}", card.name);
        self.take_card(id, card, Self::node_token(&reply), Some(way));
        self.take_record_from(id, &reply);
        self.take_relay_from(id, &reply);
        if let Ok(p) = serde_json::from_value::<Presence>(reply["presence"].clone()) {
            self.take_presence(id, p);
        }
        self.presence_told.lock().unwrap().remove(id);
        let theirs: BTreeMap<String, String> =
            serde_json::from_value(reply["groups"].clone()).unwrap_or_default();
        self.sync_differing(id, &theirs);
        // And what we kept for them, now that we reach them.
        self.flush_outbox(id);
        // What their answer handed us: said at once, so it stops waiting on their side
        // (and stops showing as waiting to them), not only with our next hello.
        let got: Vec<String> = self
            .got_from
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .unwrap_or_default();
        if !got.is_empty() {
            let (s, id) = (self.clone(), id.to_string());
            std::thread::spawn(move || {
                if s.request(&id, &json!({ "t": "got", "ids": got })).is_ok()
                    && let Some(list) = s.got_from.lock().unwrap().get_mut(&id)
                {
                    list.retain(|mid| !got.contains(mid));
                }
            });
        }
        self.changed();
        Ok(())
    }

    /// Tells everyone online what we show now.
    fn share_presence(self: &Arc<Self>) {
        self.tell_presence();
        self.changed();
    }

    /// Tells every contact who is online, and has not taken what we show now, what it is.
    /// Called when it changes and on every tick: one who did not answer is told on a
    /// later tick, while they are online. Nobody out of reach is tried.
    fn tell_presence(self: &Arc<Self>) {
        let ids: Vec<String> = self
            .data
            .lock()
            .unwrap()
            .contacts(self.me.id())
            .into_keys()
            .collect();
        let p = self.mine.lock().unwrap().clone();
        for id in ids {
            if id == self.me.id()
                || !self.node.online(&id)
                || self.presence_told.lock().unwrap().get(&id) == Some(&p)
                || !self.presence_going.lock().unwrap().insert(id.clone())
            {
                continue;
            }
            let (s, p) = (self.clone(), p.clone());
            std::thread::spawn(move || {
                let told = s.request(&id, &json!({ "t": "presence", "presence": p }));
                let taken = told.is_ok();
                match told {
                    Ok(_) => {
                        s.presence_told.lock().unwrap().insert(id.clone(), p.clone());
                    }
                    Err(e) => eprintln!("social: presence to {id}: {e:#}"),
                }
                s.presence_going.lock().unwrap().remove(&id);
                // It changed again while this was on its way: they are told the newer one
                // now, not on the next tick. (Only after an answer: one who does not
                // answer waits for the tick as before.)
                if taken && *s.mine.lock().unwrap() != p {
                    s.tell_presence();
                }
            });
        }
    }

    pub fn set_presence(self: &Arc<Self>, change: impl FnOnce(&mut Presence)) {
        let changed = {
            let mut p = self.mine.lock().unwrap();
            let before = p.clone();
            change(&mut p);
            *p != before
        };
        if changed {
            self.share_presence();
        }
    }


    pub fn presence_of(&self, id: &str) -> Option<Presence> {
        self.presence.lock().unwrap().get(id).cloned()
    }

    // ---- invites and friends --------------------------------------------------------

    pub fn invite_link(&self, group: Option<String>) -> Result<String> {
        let mut data = self.data.lock().unwrap();
        let group_name = match &group {
            Some(g) => Some(
                data.groups
                    .get(g)
                    .ok_or_else(|| anyhow!("no such group"))?
                    .name
                    .clone(),
            ),
            None => None,
        };
        let invite = data.new_invite(group);
        self.save(&data);
        Ok(InviteLink {
            id: self.me.id().to_string(),
            keys: self.me.keys().clone(),
            name: self.name(),
            reach: self.reach(),
            token: invite.token,
            group: group_name,
            expires_ms: None,
        }
        .encode())
    }

    /// A new invite given out as a friend code: twelve characters someone types instead
    /// of pasting a link. The invite itself goes on the DHT, sealed with a key made
    /// from the code, and this waits until it is there (a few seconds), so the code
    /// works the moment it is shown. A code works once, for a day.
    pub fn invite_code(self: &Arc<Self>, group: Option<String>) -> Result<Value> {
        if !self.dht.running() {
            bail!(
                "Friend codes travel over the BitTorrent network, which this copy has not joined (it takes a few seconds after starting, and Settings → Network has the switch). Try again in a moment, or use an invite link."
            );
        }
        let invite = {
            let mut data = self.data.lock().unwrap();
            if let Some(g) = &group
                && !data.groups.contains_key(g)
            {
                bail!("no such group");
            }
            let invite = data.new_code_invite(group);
            self.save(&data);
            invite
        };
        let code = invite.code.clone().expect("a code invite has a code");
        let seq = (now_ms() / 1000.0) as i64;
        let published = friendcode::derive(&code).map(Arc::new).and_then(|keys| {
            self.publish_code_invite(&invite, &keys, seq)?;
            Ok(keys)
        });
        match published {
            Ok(keys) => {
                self.codes.lock().unwrap().insert(
                    invite.token.clone(),
                    LiveCode {
                        keys,
                        at: Instant::now(),
                        ok: true,
                        seq,
                    },
                );
                Ok(json!({
                    "code": friendcode::display(&code),
                    "token": invite.token,
                    "expiresMs": invite.created_ms + invite.lifetime_ms(),
                }))
            }
            Err(e) => {
                // A code nobody can look up is no code: take the invite back.
                let mut data = self.data.lock().unwrap();
                data.revoke_invite(&invite.token);
                self.save(&data);
                bail!(
                    "The code could not be put on the network ({e:#}). Try again in a moment, or use an invite link."
                )
            }
        }
    }

    /// Puts `invite` on the DHT behind its code's keys as number `seq`, as it stands
    /// now (our name and where we are reached, cut down to what the DHT takes), with
    /// the time it runs out.
    fn publish_code_invite(&self, invite: &Invite, keys: &CodeKeys, seq: i64) -> Result<()> {
        let group = match &invite.group {
            Some(g) => Some(
                self.data
                    .lock()
                    .unwrap()
                    .groups
                    .get(g)
                    .ok_or_else(|| anyhow!("no such group"))?
                    .name
                    .clone(),
            ),
            None => None,
        };
        let link = InviteLink {
            id: self.me.id().to_string(),
            keys: self.me.keys().clone(),
            name: self.name(),
            reach: self.reach(),
            token: invite.token.clone(),
            group,
            expires_ms: Some(invite.created_ms + invite.lifetime_ms()),
        };
        let bytes = link
            .to_bytes_within(dht::CODE_INVITE_MAX)
            .ok_or_else(|| anyhow!("the invite is too long for the DHT"))?;
        self.dht.publish_code(keys, Some(&bytes), seq)
    }

    /// Keeps the friend codes' invites on the DHT while the codes work (again every
    /// hour, and when the app starts with codes from before), and puts a marker in
    /// their place once a code is used up, taken back or past its day, trying again
    /// until the marker is there. Before an invite is refreshed, what is behind the
    /// code is looked at: if it is no longer ours, someone who had the code changed
    /// it, and the code is taken back. On a thread of its own, one at a time: working
    /// a code's secrets out is slow on purpose.
    fn refresh_codes(self: &Arc<Self>) {
        if !self.dht.running() {
            return;
        }
        let now = Instant::now();
        let (live, spent): (Vec<Invite>, Vec<Invite>) = {
            let data = self.data.lock().unwrap();
            let coded = data.invites.iter().filter(|i| i.code.is_some());
            (
                coded.clone().filter(|i| i.usable()).cloned().collect(),
                coded
                    .filter(|i| !i.usable() && !i.expired())
                    .cloned()
                    .collect(),
            )
        };
        let (due, markers_due) = {
            let mut codes = self.codes.lock().unwrap();
            let mut gone = self.codes_gone.lock().unwrap();
            // Codes that stopped working this run: a marker goes where the invite was.
            let dead: Vec<String> = codes
                .keys()
                .filter(|t| !live.iter().any(|i| i.token == **t))
                .cloned()
                .collect();
            for token in dead {
                if let Some(c) = codes.remove(&token) {
                    gone.push(GoneCode {
                        keys: Some(c.keys),
                        code: None,
                        seq: c.seq + 1,
                        tried: None,
                        tries: 0,
                    });
                    self.codes_retired.lock().unwrap().insert(token);
                }
            }
            // Codes used up while the app was closed: their markers too, once.
            for invite in &spent {
                if self
                    .codes_retired
                    .lock()
                    .unwrap()
                    .insert(invite.token.clone())
                {
                    gone.push(GoneCode {
                        keys: None,
                        code: invite.code.clone(),
                        seq: 0,
                        tried: None,
                        tries: 0,
                    });
                }
            }
            let markers_due = gone.iter().any(|g| {
                g.tried
                    .is_none_or(|t| now.duration_since(t) >= CODE_RETRY_AFTER)
            });
            let due: Vec<Invite> = live
                .into_iter()
                .filter(|i| match codes.get(&i.token) {
                    Some(c) => {
                        c.at.elapsed()
                            >= if c.ok {
                                CODE_REPUBLISH_EVERY
                            } else {
                                CODE_RETRY_AFTER
                            }
                    }
                    // One being made right now is its maker's to publish.
                    None => now_ms() - i.created_ms > 30_000.0,
                })
                .collect();
            (due, markers_due)
        };
        if (due.is_empty() && !markers_due) || self.codes_busy.swap(true, Ordering::Relaxed) {
            return;
        }
        let s = self.clone();
        std::thread::spawn(move || {
            // Not busy any more when this ends, however it ends.
            struct Busy(Arc<Social>);
            impl Drop for Busy {
                fn drop(&mut self) {
                    self.0.codes_busy.store(false, Ordering::Relaxed);
                }
            }
            let _busy = Busy(s.clone());
            let now_secs = || (now_ms() / 1000.0) as i64;

            let markers: Vec<GoneCode> = std::mem::take(&mut *s.codes_gone.lock().unwrap());
            for mut g in markers {
                if g.tried.is_some_and(|t| t.elapsed() < CODE_RETRY_AFTER) {
                    s.codes_gone.lock().unwrap().push(g);
                    continue;
                }
                let keys = match (&g.keys, &g.code) {
                    (Some(keys), _) => keys.clone(),
                    (None, Some(code)) => match friendcode::derive(code) {
                        Ok(keys) => Arc::new(keys),
                        Err(_) => continue,
                    },
                    (None, None) => continue,
                };
                // Above whatever is there now, and above the clock.
                let mut seq = g.seq.max(now_secs());
                if let Some((found, value)) = s.dht.lookup_code(&keys) {
                    if value.is_none() {
                        // The marker is there already.
                        continue;
                    }
                    seq = seq.max(found.saturating_add(1));
                }
                if let Err(e) = s.dht.publish_code(&keys, None, seq) {
                    eprintln!("codes: taking a friend code off the network: {e:#}");
                    g.keys = Some(keys);
                    g.seq = seq;
                    g.tried = Some(Instant::now());
                    g.tries += 1;
                    if g.tries < 10 {
                        s.codes_gone.lock().unwrap().push(g);
                    }
                }
            }

            for invite in due {
                let Some(code) = invite.code.as_deref() else {
                    continue;
                };
                // Used up or taken back since the round began: its marker is on its way.
                if s.data.lock().unwrap().invite(&invite.token).is_none() {
                    continue;
                }
                let known = s
                    .codes
                    .lock()
                    .unwrap()
                    .get(&invite.token)
                    .map(|c| (c.keys.clone(), c.seq));
                let (keys, last) = match known {
                    Some(known) => known,
                    None => match friendcode::derive(code) {
                        Ok(keys) => (Arc::new(keys), 0),
                        Err(e) => {
                            eprintln!("codes: {e:#}");
                            continue;
                        }
                    },
                };
                let mut seq = now_secs().max(last + 1);
                if let Some((found, value)) = s.dht.lookup_code(&keys) {
                    seq = seq.max(found.saturating_add(1));
                    let ours = value
                        .as_deref()
                        .and_then(|b| InviteLink::from_bytes(b).ok())
                        .is_some_and(|l| l.id == s.me.id() && l.token == invite.token);
                    if !ours {
                        // Whoever holds a code can write behind it. What is there is
                        // not our invite, so the code leads somewhere else now: done.
                        eprintln!(
                            "codes: what is behind a friend code is no longer ours; taking the code back"
                        );
                        {
                            let mut data = s.data.lock().unwrap();
                            data.revoke_invite(&invite.token);
                            s.save(&data);
                        }
                        s.codes.lock().unwrap().remove(&invite.token);
                        s.codes_retired.lock().unwrap().insert(invite.token.clone());
                        s.codes_gone.lock().unwrap().push(GoneCode {
                            keys: Some(keys),
                            code: None,
                            seq,
                            tried: None,
                            tries: 0,
                        });
                        let _ = s.app.emit(
                            "toast",
                            "One of your friend codes was changed by someone who had it, so it was taken back. Make a new one for whoever still needs it.",
                        );
                        continue;
                    }
                }
                let outcome = s.publish_code_invite(&invite, &keys, seq);
                if let Err(e) = &outcome {
                    eprintln!("codes: keeping a friend code on the network: {e:#}");
                }
                s.codes.lock().unwrap().insert(
                    invite.token.clone(),
                    LiveCode {
                        keys,
                        at: Instant::now(),
                        ok: outcome.is_ok(),
                        seq,
                    },
                );
            }
        });
    }

    /// The invite behind a friend code someone typed: looked up on the DHT and opened
    /// with the key made from the code.
    fn link_behind(&self, code: &str) -> Result<InviteLink> {
        if !self.dht.running() {
            bail!(
                "Friend codes are looked up on the BitTorrent network, which this copy has not joined (it takes a few seconds after starting, and Settings → Network has the switch). Try again in a moment, or ask for an invite link."
            );
        }
        let keys = friendcode::derive(code)?;
        // A lookup can miss while the invite is still spreading: a few tries.
        for attempt in 0..3 {
            match self.dht.lookup_code(&keys) {
                Some((_, Some(bytes))) => {
                    let link = InviteLink::from_bytes(&bytes)?;
                    if link.expires_ms.is_some_and(|at| at < now_ms()) {
                        bail!("That code has run out (a code works for a day). Ask for a new one.");
                    }
                    return Ok(link);
                }
                Some((_, None)) => {
                    bail!("That code was already used, or was taken back. Ask for a new one.")
                }
                None if attempt < 2 => std::thread::sleep(Duration::from_secs(1)),
                None => {}
            }
        }
        bail!(
            "Nothing was found behind that code. Check it against what your friend sees (a code works once, for a day), and that their Anchor Watch is open."
        )
    }

    /// Takes an invite link back: it stops working at once. Whether there was one.
    pub fn revoke_invite(&self, token: &str) -> bool {
        let mut data = self.data.lock().unwrap();
        let gone = data.revoke_invite(token);
        if gone {
            self.save(&data);
        }
        gone
    }

    /// The invites still good, for the page: token, group (if into one), when made,
    /// how often used and by whom.
    pub fn invites(&self) -> Vec<Value> {
        let data = self.data.lock().unwrap();
        data.invites
            .iter()
            .filter(|i| i.usable())
            .map(|i| {
                json!({
                    "token": i.token,
                    "group": i.group,
                    "groupName": i.group.as_ref().and_then(|g| data.groups.get(g)).map(|g| g.name.clone()),
                    "createdMs": i.created_ms,
                    "expiresMs": i.created_ms + i.lifetime_ms(),
                    "code": i.code.as_deref().map(friendcode::display),
                    // Whether a code's invite is on the network right now, as far as
                    // this copy knows (a link needs no network).
                    "codeLive": i.code.is_some()
                        && self.dht.running()
                        && self.codes.lock().unwrap().get(&i.token).is_some_and(|c| c.ok),
                    "uses": i.uses,
                    "maxUses": i.max_uses,
                    "redeemedBy": i.redeemed_by,
                })
            })
            .collect()
    }

    /// Uses someone's invite, a friend code or a link: becomes their friend, or joins
    /// their group.
    pub fn redeem(self: &Arc<Self>, text: &str) -> Result<String> {
        let link = match friendcode::normalize(text) {
            Some(code) => self.link_behind(&code)?,
            None => InviteLink::decode(text).map_err(|e| {
                anyhow!("{e} A friend code is twelve letters and digits; a link starts with anchorwatch://invite/.")
            })?,
        };
        if link.id == self.me.id() {
            bail!("That is your own invite.");
        }
        let ways = self.ways_to(&link.id, &link.reach);
        let payload = json!({
            "t": if link.group.is_some() { "join" } else { "friend" },
            "token": link.token,
            "name": self.name(),
            "reach": self.reach(),
        });
        let mut last = anyhow!("{} gave no address to reach them at.", link.name);
        for way in ways {
            match self.request_at(
                &link.id,
                &link.keys,
                way.clone(),
                &payload,
                true,
                CALL_TIMEOUT,
            ) {
                Ok(reply) => {
                    if link.group.is_some() {
                        let group: GroupCopy = serde_json::from_value(reply["group"].clone())
                            .context("their answer had no group")?;
                        if let Ok(mut card) =
                            serde_json::from_value::<NodeCard>(reply["card"].clone())
                            && card.id == link.id
                        {
                            // The way that answered goes first, and is used from now.
                            way.put_first(&mut card);
                            let reached = self.reached(&link.id, &way);
                            self.node.link_peer_reached(
                                card,
                                Self::node_token(&reply),
                                Some(reached),
                            );
                        }
                        self.merge_group(&link.id, &group);
                        let joined = self
                            .data
                            .lock()
                            .unwrap()
                            .groups
                            .get(&group.id)
                            .filter(|g| g.is_member(self.me.id()))
                            .map(|g| g.name.clone());
                        let Some(name) = joined else {
                            bail!("{} sent a group that could not be taken in.", link.name);
                        };
                        if let Some(key) = reply["key"].as_str() {
                            self.take_group_key(&link.id, &group.id, key);
                        }
                        // Their answer linked us to them; a hello links them to us, so
                        // that what changes in the group from now on is sent our way.
                        let _ = self.hello_at(&link.id, &link.keys, way, None);
                        return Ok(format!("You joined {name}."));
                    }
                    // Only an answer that says yes makes a friend: an expired link gets
                    // a `pending` answer, and then the request waits on their side.
                    let accepted = reply["t"].as_str() == Some("friend-ok");
                    if !accepted {
                        if reply["t"].as_str() != Some("pending") {
                            bail!("{} gave an unexpected answer.", link.name);
                        }
                        let mut data = self.data.lock().unwrap();
                        data.add_request(Request {
                            id: link.id.clone(),
                            keys: link.keys.clone(),
                            name: clean_name(&link.name),
                            reach: link.reach.clone().sanitized(),
                            at_ms: now_ms(),
                            outgoing: true,
                        });
                        self.save(&data);
                        drop(data);
                        self.changed();
                        return Ok(format!(
                            "That invite has expired, so {} was asked instead. They'll see your request.",
                            link.name
                        ));
                    }
                    self.on_friend_ok_direct(&link, &reply);
                    let _ = self.hello_at(&link.id, &link.keys, way, None);
                    return Ok(format!("You and {} are friends now.", link.name));
                }
                Err(e) => {
                    // They answered, and said no: another way to them says the same.
                    if !format!("{e:#}").contains("could not reach the host") {
                        bail!("{} answered: {e:#}", link.name);
                    }
                    last = e;
                }
            }
        }
        Err(anyhow!(
            "Could not reach {}: {last}. They need Anchor Watch open, on your network or with their router letting friends in.",
            link.name
        ))
    }

    fn on_friend_ok_direct(&self, link: &InviteLink, reply: &Value) {
        let mut data = self.data.lock().unwrap();
        let name = clean_name(reply["name"].as_str().unwrap_or(&link.name));
        let reach = serde_json::from_value::<Reach>(reply["reach"].clone())
            .unwrap_or_else(|_| link.reach.clone())
            .sanitized();
        self.befriend(&mut data, &link.id, &link.keys, name, reach);
        self.save(&data);
        drop(data);
        self.changed();
    }

    /// Asks a group member to be friends.
    pub fn ask_friend(self: &Arc<Self>, id: &str) -> Result<String> {
        let keys = self
            .keys_of(id)
            .ok_or_else(|| anyhow!("not someone we know"))?;
        let name = {
            let mut data = self.data.lock().unwrap();
            let name = data
                .groups
                .values()
                .find_map(|g| g.members.get(id).map(|m| m.name.clone()))
                .unwrap_or_else(|| "them".into());
            data.requests.insert(
                id.to_string(),
                Request {
                    id: id.to_string(),
                    keys,
                    name: name.clone(),
                    reach: Reach::default(),
                    at_ms: now_ms(),
                    outgoing: true,
                },
            );
            self.save(&data);
            name
        };
        self.changed();
        let reply = self.request(
            id,
            &json!({ "t": "friend", "name": self.name(), "reach": self.reach() }),
        )?;
        if reply["t"] == "friend-ok" {
            let link = InviteLink {
                id: id.to_string(),
                keys: self
                    .keys_of(id)
                    .ok_or_else(|| anyhow!("they are not known here any more"))?,
                name: name.clone(),
                reach: Reach::default(),
                token: String::new(),
                group: None,
                expires_ms: None,
            };
            self.on_friend_ok_direct(&link, &reply);
            return Ok(format!("You and {name} are friends now."));
        }
        Ok(format!("Asked {name}. They'll see your request."))
    }

    pub fn accept_friend(self: &Arc<Self>, id: &str) -> Result<()> {
        let request = self
            .data
            .lock()
            .unwrap()
            .requests
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("no such request"))?;
        {
            let mut data = self.data.lock().unwrap();
            self.befriend(
                &mut data,
                id,
                &request.keys,
                request.name.clone(),
                request.reach.clone(),
            );
            self.save(&data);
        }
        self.changed();
        let s = self.clone();
        let id = id.to_string();
        std::thread::spawn(move || {
            let payload = json!({ "t": "friend-ok", "name": s.name(), "reach": s.reach() });
            if s.request(&id, &payload).is_err() {
                for way in s.ways_to(&id, &request.reach) {
                    if s.request_at(&id, &request.keys, way, &payload, true, CALL_TIMEOUT)
                        .is_ok()
                    {
                        break;
                    }
                }
            }
        });
        Ok(())
    }

    pub fn decline_friend(&self, id: &str) {
        let mut data = self.data.lock().unwrap();
        data.requests.remove(id);
        self.save(&data);
        drop(data);
        self.changed();
    }

    pub fn remove_friend(self: &Arc<Self>, id: &str) {
        let _ = self.request(id, &json!({ "t": "unfriend" }));
        self.outbox.lock().unwrap().forget(id, None);
        let mut data = self.data.lock().unwrap();
        data.friends.remove(id);
        data.requests.remove(id);
        // They had the key to our record on the DHT, unless they are still in a group
        // with us: a new one then, for the rest.
        let still = data
            .groups
            .values()
            .any(|g| g.is_member(self.me.id()) && g.is_member(id));
        if !still {
            data.rotate_dht_key();
        }
        self.save(&data);
        drop(data);
        self.unlink_strangers([id.to_string()]);
        self.changed();
    }

    /// Stops linking to whoever of `ids` is no longer a friend or in a group with us:
    /// they are not asked how they are any more, the token they had from us stops
    /// working, and what they were watching here ends.
    fn unlink_strangers(&self, ids: impl IntoIterator<Item = String>) {
        let contacts = self.data.lock().unwrap().contacts(self.me.id());
        for id in ids {
            if !contacts.contains_key(&id) {
                self.node.forget(&id);
            }
        }
    }

    pub fn block(self: &Arc<Self>, id: &str) {
        let _ = self.request(id, &json!({ "t": "unfriend" }));
        self.outbox.lock().unwrap().forget(id, None);
        let mut data = self.data.lock().unwrap();
        // They had the key to our record on the DHT: a new one, for the rest.
        data.rotate_dht_key();
        data.friends.remove(id);
        data.requests.remove(id);
        data.blocked.insert(id.to_string());
        self.save(&data);
        drop(data);
        self.node.forget(id);
        self.changed();
    }

    pub fn unblock(&self, id: &str) {
        let mut data = self.data.lock().unwrap();
        data.blocked.remove(id);
        self.save(&data);
        drop(data);
        self.changed();
    }

    pub fn set_nickname(&self, id: &str, nickname: Option<String>) {
        let mut data = self.data.lock().unwrap();
        if let Some(f) = data.friends.get_mut(id) {
            f.nickname = nickname.map(|n| clean_name(&n)).filter(|n| n != "Unnamed");
        }
        self.save(&data);
        drop(data);
        self.changed();
    }

    // ---- groups -------------------------------------------------------------------

    pub fn create_group(self: &Arc<Self>, name: &str) -> String {
        let g = Group::new(name, &self.me, &self.me_as_member());
        let id = g.id.clone();
        let mut data = self.data.lock().unwrap();
        data.groups.insert(id.clone(), g);
        data.group_order.push(id.clone());
        self.save(&data);
        drop(data);
        self.update_scopes();
        self.changed();
        id
    }

    /// Changes a group (each change is an event we sign) and passes the new copy to
    /// its members.
    pub fn edit_group(
        self: &Arc<Self>,
        gid: &str,
        change: impl FnOnce(&mut Group, &Identity) -> bool,
    ) -> Result<()> {
        {
            let mut data = self.data.lock().unwrap();
            let g = data
                .groups
                .get_mut(gid)
                .ok_or_else(|| anyhow!("no such group"))?;
            if !g.is_member(self.me.id()) {
                bail!("you are not in that group");
            }
            if !change(g, &self.me) {
                return Ok(());
            }
            self.save(&data);
        }
        self.update_scopes();
        self.share_group(gid);
        self.changed();
        Ok(())
    }

    /// Adds a friend to a group: they get the group the next time they are online.
    pub fn add_to_group(self: &Arc<Self>, gid: &str, friend: &str) -> Result<()> {
        let f = self
            .data
            .lock()
            .unwrap()
            .friends
            .get(friend)
            .cloned()
            .ok_or_else(|| anyhow!("only friends can be added"))?;
        self.edit_group(gid, |g, me| {
            g.add_member(
                &Member {
                    id: f.id.clone(),
                    keys: f.keys.clone(),
                    name: f.name.clone(),
                    left: false,
                    by: String::new(),
                    at: 0,
                    reach: f.reach.clone(),
                    // The friend entry does not say when this was last seen right.
                    reach_ms: 0.0,
                    record: None,
                },
                me,
            )
        })?;
        self.send_group_key(gid, Some(friend));
        Ok(())
    }

    /// Leaves a group. The event that says so goes to the members who are online, and
    /// is all that is kept of the group here: its log, its keys and its chats go. A
    /// member who was away hears it from the others, or from us when their copy next
    /// reaches for ours.
    pub fn leave_group(self: &Arc<Self>, gid: &str) -> Result<()> {
        let me = self.me.id().to_string();
        let (event, copy, members) = {
            let mut data = self.data.lock().unwrap();
            let g = data
                .groups
                .get_mut(gid)
                .ok_or_else(|| anyhow!("no such group"))?;
            if !g.leave(&self.me) {
                bail!("you are not in that group");
            }
            let event = g
                .removal_of(&me)
                .cloned()
                .ok_or_else(|| anyhow!("the group did not take the change"))?;
            let members: Vec<(String, PeerKeys)> = g
                .live_members()
                .map(|m| (m.id.clone(), m.keys.clone()))
                .collect();
            let copy = g.copy();
            self.save(&data);
            (event, copy, members)
        };
        // Told before the group is forgotten: forgetting it drops our link to its
        // members, and nothing more could be sent to them.
        let payload = json!({ "t": "group", "group": copy });
        let told = std::thread::scope(|scope| {
            let sends: Vec<_> = members
                .iter()
                .filter(|(id, _)| self.node.online(id))
                .map(|(id, _)| {
                    let payload = &payload;
                    scope.spawn(move || {
                        self.request(id, payload)
                            .inspect_err(|e| eprintln!("social: telling {id} we left: {e:#}"))
                            .is_ok()
                    })
                })
                .collect();
            sends
                .into_iter()
                .filter_map(|send| send.join().ok())
                .filter(|told| *told)
                .count()
        });
        {
            // With nobody to hear it, the members are remembered until one of them
            // reaches for us and can be told.
            let unheard = match told {
                0 => members.into_iter().collect(),
                _ => BTreeMap::new(),
            };
            let mut data = self.data.lock().unwrap();
            data.left.insert(gid.to_string(), Left { event, unheard });
            self.save(&data);
        }
        self.forget_group(gid);
        Ok(())
    }

    /// Takes a member out of a group, and names a new key for those who stay. The one
    /// taken out is sent the log up to their removal, so the group leaves their PC;
    /// the new key goes to everyone else.
    pub fn kick_from_group(self: &Arc<Self>, gid: &str, member: &str) -> Result<()> {
        let prefix = format!("{gid}/");
        self.outbox
            .lock()
            .unwrap()
            .forget(member, Some(&|room: &str| room.starts_with(&prefix)));
        let shown = {
            let mut data = self.data.lock().unwrap();
            let g = data
                .groups
                .get_mut(gid)
                .ok_or_else(|| anyhow!("no such group"))?;
            if !g.is_member(self.me.id()) {
                bail!("you are not in that group");
            }
            if !g.kick(member, &self.me) {
                return Ok(());
            }
            let shown = g.removal_of(member).map(|removal| g.copy_until(removal));
            // They had the key to our record on the DHT, unless they are still a friend
            // or in another group with us: a new one then, for the rest.
            if !data.tied_to(self.me.id(), member) {
                data.rotate_dht_key();
            }
            self.save(&data);
            shown
        };
        // Told first, while the node still sends to them: once the group's members
        // change there, it no longer does. If this does not reach them, they learn it
        // from the first member their copy reaches for.
        if let Some(shown) = shown
            && self.node.online(member)
            && let Err(e) = self.request(member, &json!({ "t": "group", "group": shown }))
        {
            eprintln!("social: telling {member} they were removed: {e:#}");
        }
        self.update_scopes();
        self.share_group(gid);
        self.send_group_key(gid, None);
        self.changed();
        self.unlink_strangers([member.to_string()]);
        Ok(())
    }

    /// Removes a group from this PC: its chats, its place in the list, and our voice
    /// channel if it was one of its.
    fn forget_group(self: &Arc<Self>, gid: &str) {
        {
            let prefix = format!("{gid}/");
            let mut outbox = self.outbox.lock().unwrap();
            for peer in outbox.peers() {
                outbox.forget(&peer, Some(&|room: &str| room.starts_with(&prefix)));
            }
        }
        let (rooms, members): (Vec<String>, Vec<String>) = {
            let mut data = self.data.lock().unwrap();
            let rooms = data
                .groups
                .get(gid)
                .map(|g| {
                    g.channels
                        .keys()
                        .map(|c| chat::group_room(gid, c))
                        .collect()
                })
                .unwrap_or_default();
            let me = self.me.id();
            let members: Vec<String> = data
                .groups
                .get(gid)
                .map(|g| {
                    g.live_members()
                        .map(|m| m.id.clone())
                        .filter(|id| id != me)
                        .collect()
                })
                .unwrap_or_default();
            // The log and the keys go; the event that took us out is kept, to show a
            // member who has not heard.
            if let Some(event) = data.groups.get(gid).and_then(|g| g.removal_of(me).cloned()) {
                data.left.entry(gid.to_string()).or_insert(Left {
                    event,
                    unheard: BTreeMap::new(),
                });
            }
            data.groups.remove(gid);
            data.group_order.retain(|g| g != gid);
            // Its members had the key to our record on the DHT: a new one, unless each
            // of them is still a friend or in another group with us.
            if members.iter().any(|id| !data.tied_to(me, id)) {
                data.rotate_dht_key();
            }
            self.save(&data);
            (rooms, members)
        };
        for r in rooms {
            self.chat.lock().unwrap().remove(&r);
        }
        self.unlink_strangers(members);
        self.update_scopes();
        self.set_presence(|p| {
            if p.voice.as_deref().is_some_and(|v| v.starts_with(gid)) {
                p.voice = None;
            }
        });
        self.changed();
    }

    /// The group's log in words, newest last.
    pub fn group_log(&self, gid: &str) -> Result<Value> {
        let data = self.data.lock().unwrap();
        let g = data
            .groups
            .get(gid)
            .ok_or_else(|| anyhow!("no such group"))?;
        let me = self.me.id();
        let name = |id: &str| -> String {
            if id == me {
                return "You".into();
            }
            let nick = data.friends.get(id).and_then(|f| f.nickname.clone());
            nick.or_else(|| g.members.get(id).map(|m| m.name.clone()))
                .unwrap_or_else(|| id.to_string())
        };
        // Channels are named in the log only when made or renamed: follow them, so a
        // deletion can say which one went.
        let mut channels: HashMap<&str, String> = HashMap::new();
        let entries: Vec<Value> = g
            .history()
            .iter()
            .map(|entry| {
                let e = &entry.event;
                let who = name(&e.by);
                let (kind, text) = match &e.action {
                    Action::Create { name, .. } => {
                        ("create", format!("{who} made the group \u{201c}{}\u{201d}.", clean_name(name)))
                    }
                    Action::Add { id, name: joined, .. } => {
                        let shown = if id == me { "you".to_string() } else { name(id) };
                        let shown = if shown == *id { clean_name(joined) } else { shown };
                        ("add", format!("{who} added {shown}."))
                    }
                    Action::Remove { id, .. } if *id == e.by => ("leave", format!("{who} left.")),
                    Action::Remove { id, key } => {
                        let shown = if id == me { "you".to_string() } else { name(id) };
                        let rekeyed = if key.is_some() { " A new group key was set." } else { "" };
                        ("remove", format!("{who} removed {shown}.{rekeyed}"))
                    }
                    Action::Rekey { .. } => ("key", format!("{who} set a new group key.")),
                    Action::Rename { name } => (
                        "rename",
                        format!("{who} renamed the group to \u{201c}{}\u{201d}.", clean_name(name)),
                    ),
                    Action::SetIcon { icon: Some(_) } => ("rename", format!("{who} changed the group's picture.")),
                    Action::SetIcon { icon: None } => ("rename", format!("{who} took the group's picture away.")),
                    Action::AddChannel { id, name, kind } => {
                        let name = clean_name(name);
                        if entry.applied {
                            channels.insert(id.as_str(), name.clone());
                        }
                        let what = if *kind == ChannelKind::Voice { "voice" } else { "text" };
                        ("channel", format!("{who} added the {what} channel \u{201c}{name}\u{201d}."))
                    }
                    Action::RenameChannel { id, name } => {
                        let name = clean_name(name);
                        let old = channels.get(id.as_str()).cloned();
                        if entry.applied {
                            channels.insert(id.as_str(), name.clone());
                        }
                        let text = match old {
                            Some(old) => format!(
                                "{who} renamed the channel \u{201c}{old}\u{201d} to \u{201c}{name}\u{201d}."
                            ),
                            None => format!("{who} renamed a channel to \u{201c}{name}\u{201d}."),
                        };
                        ("channel", text)
                    }
                    Action::DeleteChannel { id } => {
                        let text = match channels.get(id.as_str()) {
                            Some(old) => format!("{who} deleted the channel \u{201c}{old}\u{201d}."),
                            None => format!("{who} deleted a channel."),
                        };
                        ("channel", text)
                    }
                };
                json!({
                    "id": e.id()[..16],
                    "at": e.at,
                    "kind": kind,
                    "text": text,
                    // An event that lost to a removal, or whose author was no longer
                    // in: it stays in the log but changed nothing.
                    "counted": entry.applied,
                })
            })
            .collect();
        Ok(json!({
            "entries": entries,
            "key": g.key_id().map(|k| &k[..12]),
            "keyHeld": g.key().is_some(),
            "members": g.live_members().count(),
        }))
    }

    pub fn set_group_order(&self, order: Vec<String>) {
        let mut data = self.data.lock().unwrap();
        data.group_order = order;
        self.save(&data);
    }

    // ---- chat -----------------------------------------------------------------------

    /// Posts a message to a room: kept here and sent to every member online.
    pub fn post(
        self: &Arc<Self>,
        room: &str,
        body: Body,
        reply_to: Option<String>,
    ) -> Result<Message> {
        let members = self
            .room_members(room)
            .ok_or_else(|| anyhow!("no such room"))?;
        if !members.iter().any(|m| m == self.me.id()) {
            bail!("you are not in that room");
        }
        let m = Message::new(&self.me, room, body, reply_to);
        m.check()?;
        self.chat.lock().unwrap().add(m.clone());
        self.mark_read(room);
        let _ = self.app.emit("chat", json!({ "room": room, "message": m }));
        // Whoever cannot be reached is tried once now; what is written waits for them
        // meanwhile and goes the moment they are linked.
        self.reconnect_room(&members);
        self.broadcast(members, json!({ "t": "msg", "message": m }), true);
        Ok(m)
    }

    pub fn mark_read(&self, room: &str) {
        let ts = self.chat.lock().unwrap().newest_ts(room);
        let reads = {
            let mut reads = self.reads.lock().unwrap();
            if reads.insert(room.to_string(), ts) == Some(ts) {
                return;
            }
            reads.clone()
        };
        // Only kept chats have messages after a restart, so only their marks are written.
        let kept: HashMap<String, f64> = {
            let chat = self.chat.lock().unwrap();
            if chat.saved(room).is_none() {
                return;
            }
            reads.into_iter().filter(|(room, _)| chat.saved(room).is_some()).collect()
        };
        let temp = self.reads_path.with_extension("tmp");
        let written = serde_json::to_vec(&kept).ok().and_then(|bytes| aw_social::crypto::protect(&bytes).ok()).and_then(|bytes| std::fs::write(&temp, bytes).ok()).and_then(|_| std::fs::rename(&temp, &self.reads_path).ok());
        if written.is_none() {
            eprintln!("social: could not write {}", self.reads_path.display());
        }
    }

    fn unread(&self, room: &str) -> usize {
        let since = self.reads.lock().unwrap().get(room).copied().unwrap_or(0.0);
        self.chat
            .lock()
            .unwrap()
            .unread_since(room, since, self.me.id())
    }

    /// The newest messages of a room here; the first time this run, the members online
    /// are asked for theirs too (the page hears `chat-history` when they come in).
    pub fn open_room(self: &Arc<Self>, room: &str) -> Result<Vec<Message>> {
        let members = self
            .room_members(room)
            .ok_or_else(|| anyhow!("no such room"))?;
        // Opening a chat is asking for the people in it: one try at whoever cannot be
        // reached.
        self.reconnect_room(&members);
        let first = self.fetched.lock().unwrap().insert(room.to_string());
        if first {
            let (s, room) = (self.clone(), room.to_string());
            std::thread::spawn(move || {
                let mut added = 0;
                for id in members
                    .iter()
                    .filter(|m| *m != s.me.id() && s.node.online(m))
                {
                    added += s.ask_history(id, &room, None).unwrap_or(0);
                }
                if added > 0 {
                    let _ = s.app.emit("chat-history", json!({ "room": room }));
                }
            });
        }
        self.mark_read(room);
        let latest = self.chat.lock().unwrap().latest(room, chat::FIRST_PAGE);
        Ok(latest.into_iter().map(for_page).collect())
    }

    fn ask_history(
        self: &Arc<Self>,
        id: &str,
        room: &str,
        before: Option<&Message>,
    ) -> Result<usize> {
        let mut payload = json!({ "t": "history", "room": room, "limit": chat::PAGE });
        if let Some(b) = before {
            payload["before"] = Value::from(b.id.clone());
            payload["beforeTs"] = Value::from(b.ts);
        }
        let reply = self.request(id, &payload)?;
        let messages: Vec<Message> =
            serde_json::from_value(reply["messages"].clone()).unwrap_or_default();
        let mut added = 0;
        for m in messages.into_iter().filter(|m| m.room == room) {
            if self.take_message(m, true).unwrap_or(false) {
                added += 1;
            }
        }
        Ok(added)
    }

    /// Older messages: those before the oldest here, from here and from members online.
    pub fn older(self: &Arc<Self>, room: &str, before: &str) -> Result<(Vec<Message>, bool)> {
        let members = self
            .room_members(room)
            .ok_or_else(|| anyhow!("no such room"))?;
        let anchor = self.chat.lock().unwrap().get(room, before).cloned();
        let local = self.chat.lock().unwrap().before(
            room,
            before,
            anchor.as_ref().map_or(0.0, |m| m.ts),
            chat::PAGE,
        );
        if local.len() < chat::PAGE {
            let oldest = local.first().cloned().or(anchor.clone());
            let mut got = 0;
            for id in members
                .iter()
                .filter(|m| *m != self.me.id() && self.node.online(m))
            {
                got += self.ask_history(id, room, oldest.as_ref()).unwrap_or(0);
            }
            if got == 0 {
                self.chat.lock().unwrap().mark_complete(room);
            }
        }
        let chat = self.chat.lock().unwrap();
        let ts = anchor.as_ref().map_or(0.0, |m| m.ts);
        let page = chat.before(room, before, ts, chat::PAGE);
        let complete = chat.complete(room) && page.len() < chat::PAGE;
        Ok((page.into_iter().map(for_page).collect(), complete))
    }

    /// The biggest file this user sends.
    pub fn send_limit(&self) -> u64 {
        self.send_limit.load(Ordering::Relaxed)
    }

    pub fn set_send_limit(&self, bytes: u64) -> u64 {
        let bytes = bytes.clamp(chat::MIN_MAX_FILE, chat::MAX_FILE_CLAIM);
        self.send_limit.store(bytes, Ordering::Relaxed);
        bytes
    }

    /// Takes a file on disk in for sending: copied into the cache under its hash, read
    /// a part at a time (it may be larger than memory). Gives its hash and its size.
    pub fn stage_path(&self, path: &Path) -> Result<(String, u64)> {
        use std::io::Read;
        let mut file = std::fs::File::open(path)?;
        let mut hasher = crypto::Sha256::new();
        let mut part = vec![0u8; 1 << 20];
        let mut size = 0u64;
        loop {
            let n = file.read(&mut part)?;
            if n == 0 {
                break;
            }
            hasher.update(&part[..n]);
            size += n as u64;
        }
        let hash = hex(&hasher.finish());
        let dir = self.chat.lock().unwrap().blob_dir().to_path_buf();
        std::fs::create_dir_all(&dir)?;
        let kept = dir.join(&hash);
        if !kept.exists() {
            // Copied under another name first: a copy cut short is not taken for the file.
            let partial = dir.join(format!("{hash}.staging"));
            std::fs::copy(path, &partial)?;
            std::fs::rename(&partial, &kept)?;
        }
        Ok((hash, size))
    }

    /// Takes a file in for sending: copied into the cache under its hash.
    pub fn stage_file(&self, bytes: &[u8]) -> Result<String> {
        let hash = hex(&crypto::sha256(bytes));
        let dir = self.chat.lock().unwrap().blob_dir().to_path_buf();
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(&hash);
        if !path.exists() {
            std::fs::write(&path, bytes)?;
        }
        Ok(hash)
    }

    /// Fetches a file a message carries, piece by piece, from the members online.
    pub fn fetch_file(self: &Arc<Self>, room: &str, hash: &str, size: u64) -> Result<PathBuf> {
        if let Some(p) = self.blob_path(hash) {
            return Ok(p);
        }
        if !self.fetching.lock().unwrap().insert(hash.to_string()) {
            bail!("already being fetched");
        }
        let result = self.fetch_pieces(room, hash, size);
        self.fetching.lock().unwrap().remove(hash);
        if result.is_ok() {
            self.chat.lock().unwrap().keep_file(room, hash);
        }
        result
    }

    /// The pieces of a file, from the room's members online, into one whole. The size
    /// comes from the message, that is from another member, so nothing is set aside
    /// for it beforehand: the file is refused when bigger than this PC accepts, and
    /// the pieces are kept as they come, never more than was announced.
    fn fetch_pieces(self: &Arc<Self>, room: &str, hash: &str, size: u64) -> Result<PathBuf> {
        if !chat::is_hash(hash) {
            bail!("That is not a file.");
        }
        let max = chat::MAX_FILE_CLAIM.max(chat::MAX_MEMO_BYTES);
        if size == 0 || size > max {
            bail!(
                "That file is bigger than this PC accepts ({} GB).",
                max >> 30
            );
        }
        let members = self
            .room_members(room)
            .ok_or_else(|| anyhow!("no such room"))?;
        let sources: Vec<String> = members
            .into_iter()
            .filter(|m| m != self.me.id() && self.node.online(m))
            .collect();
        if sources.is_empty() {
            bail!("No one who has that file is online.");
        }
        let (partial, target) = {
            let chat = self.chat.lock().unwrap();
            (chat.partial_path(hash), chat.blob_dir().join(hash))
        };
        // A file downloaded on request: one every ten seconds from each person, so a member
        // we took one from in the last ten seconds is not asked (they would refuse). A
        // download taken up again is the same download.
        let download = self.room_carries(room, hash).unwrap_or(true);
        let mut wait: Option<Duration> = None;
        let sources: Vec<String> = sources
            .into_iter()
            .filter(|from| match download.then(|| self.downloads_in.begin(from, hash)) {
                Some(Err(left)) => {
                    wait = Some(wait.map_or(left, |w| w.min(left)));
                    false
                }
                _ => true,
            })
            .collect();
        if sources.is_empty() {
            bail!("{}", wait.map_or("No one who has that file is online.".to_string(), limit::wait_text));
        }
        let progress = |received: u64, size: u64| {
            let _ = self.app.emit("file-progress", json!({ "hash": hash, "received": received, "size": size, "paused": false }));
        };
        self.paused.lock().unwrap().remove(hash);
        self.canceled.lock().unwrap().remove(hash);
        progress(0, size);
        let pieces = size.div_ceil(chat::PIECE) as usize;
        let piece_len = |i: usize| (size - i as u64 * chat::PIECE).min(chat::PIECE);

        // What arrived of it before, when a fetch of it stopped part way: carried on from
        // there. Otherwise the hashes of its pieces are asked for first, from whoever answers.
        let kept = self.partials.lock().unwrap().remove(hash).filter(|k| k.hashes.len() == pieces * 32 && partial.metadata().is_ok_and(|m| m.len() == size));
        let (hashes, have) = match kept {
            Some(kept) => (kept.hashes, kept.have),
            None => {
                let map = sources.iter().find_map(|from| {
                    let mut hashes: Vec<u8> = Vec::with_capacity(pieces * 32);
                    while hashes.len() < pieces * 32 {
                        let reply = self
                            .request_within(from, &json!({ "t": "blob-map", "room": room, "hash": hash, "from": hashes.len() / 32, "count": MAP_PAGE }), PIECE_TIMEOUT)
                            .inspect_err(|e| {
                                if let Some(left) = limit::wait_from(&format!("{e:#}")) {
                                    wait = Some(wait.map_or(left, |w| w.min(left)));
                                }
                            })
                            .ok()?;
                        let page = bytes_of(&reply).filter(|p| !p.is_empty() && p.len() % 32 == 0 && hashes.len() + p.len() <= pieces * 32)?;
                        if reply["size"].as_u64() != Some(size) {
                            return None;
                        }
                        hashes.extend_from_slice(&page);
                    }
                    Some(hashes)
                });
                let Some(hashes) = map else {
                    progress(0, 0);
                    bail!("{}", wait.map_or("No one online could send that file.".to_string(), limit::wait_text));
                };
                if let Some(dir) = partial.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                // The size comes from another member: the file is made as long as that
                // only as pieces come (a sparse end), never written out beforehand.
                std::fs::File::create(&partial)?.set_len(size)?;
                (hashes, vec![false; pieces])
            }
        };

        // The pieces still to come, asked for from every source at once, a few at a time
        // from each and without waiting for one another: as one comes the next is asked
        // for. Each is checked against its hash and written in its place; one that does
        // not come or is wrong goes back for another try, by this source or the next.
        let out = std::fs::OpenOptions::new().write(true).open(&partial)?;
        let received: u64 = (0..pieces).filter(|i| have[*i]).map(piece_len).sum();
        progress(received, size);
        let state = Mutex::new(Fetching {
            todo: (0..pieces).filter(|i| !have[*i]).collect(),
            have,
            received,
            out,
            asked: 0,
            wait,
            failed: None,
            refused: false,
        });
        // Paused, the pieces asked for still come and this waits to be taken up again;
        // then they are asked for anew, from the same members.
        loop {
            // In a call the voice comes first: one piece at a time from each.
            let at_once = if self.mine.lock().unwrap().voice.is_some() { 1 } else { PIECES_AT_ONCE };
            let workers = (sources.len() * at_once).min(MOST_AT_ONCE).max(1);
            std::thread::scope(|s| {
                for w in 0..workers {
                    let from = &sources[w % sources.len()];
                    let (state, hashes, progress) = (&state, &hashes, &progress);
                    s.spawn(move || {
                        use std::io::{Seek, SeekFrom, Write};
                        let mut misses = 0;
                        loop {
                            if self.paused.lock().unwrap().contains(hash) || self.canceled.lock().unwrap().contains(hash) {
                                return;
                            }
                            let (i, so_far) = {
                                let mut st = state.lock().unwrap();
                                if st.failed.is_some() {
                                    return;
                                }
                                match st.todo.pop_front() {
                                    Some(i) => {
                                        st.asked += 1;
                                        (i, st.received)
                                    }
                                    // Nothing left to ask for; a piece another is waiting on may still come back.
                                    None if st.asked == 0 => return,
                                    None => {
                                        drop(st);
                                        std::thread::sleep(Duration::from_millis(20));
                                        continue;
                                    }
                                }
                            };
                            let reply = self.request_within(from, &json!({ "t": "blob", "room": room, "hash": hash, "offset": i as u64 * chat::PIECE, "len": chat::PIECE, "have": so_far }), PIECE_TIMEOUT);
                            let left = reply.as_ref().err().and_then(|e| limit::wait_from(&format!("{e:#}")));
                            let refused = reply.as_ref().err().is_some_and(|e| format!("{e:#}").contains(STOPPED_BY_SENDER));
                            let piece = reply.ok().and_then(|r| bytes_of(&r)).filter(|p| p.len() as u64 == piece_len(i) && crypto::sha256(p)[..] == hashes[i * 32..i * 32 + 32]);
                            let mut st = state.lock().unwrap();
                            st.asked -= 1;
                            match piece {
                                Some(piece) => {
                                    let wrote = st.out.seek(SeekFrom::Start(i as u64 * chat::PIECE)).and_then(|_| st.out.write_all(&piece));
                                    if let Err(e) = wrote {
                                        st.failed = Some(format!("The file could not be written: {e}"));
                                        return;
                                    }
                                    st.have[i] = true;
                                    st.received += piece.len() as u64;
                                    misses = 0;
                                    progress(st.received, size);
                                }
                                None => {
                                    st.todo.push_front(i);
                                    if let Some(left) = left {
                                        st.wait = Some(st.wait.map_or(left, |w| w.min(left)));
                                    }
                                    misses += 1;
                                    st.refused |= refused;
                                    // This source does not send it (it went offline, or refuses): the others carry on.
                                    if misses >= SOURCE_MISSES || left.is_some() || refused {
                                        return;
                                    }
                                }
                            }
                        }
                    });
                }
            });
            let (left, so_far) = {
                let st = state.lock().unwrap();
                (!st.todo.is_empty() && st.failed.is_none(), st.received)
            };
            if !left || !self.paused.lock().unwrap().contains(hash) {
                break;
            }
            self.note_sources(&sources, room, hash, so_far, "paused");
            let _ = self.app.emit("file-progress", json!({ "hash": hash, "received": so_far, "size": size, "paused": true }));
            let mut paused = self.paused.lock().unwrap();
            while paused.contains(hash) {
                paused = self.resumed.wait(paused).unwrap();
            }
            drop(paused);
            // The members it came from may have had enough of waiting: each gets its tries again.
            progress(so_far, size);
        }
        self.paused.lock().unwrap().remove(hash);
        let Fetching { have, todo, received, out, wait, failed, refused, .. } = state.into_inner().unwrap();
        drop(out);
        if self.canceled.lock().unwrap().remove(hash) && !todo.is_empty() {
            let _ = std::fs::remove_file(&partial);
            self.note_sources(&sources, room, hash, received, "stopped");
            progress(0, 0);
            bail!("{CANCELED}");
        }
        if !todo.is_empty() || failed.is_some() {
            // What arrived is kept (until the app closes), and the next try carries on from it.
            self.partials.lock().unwrap().insert(hash.to_string(), Partial { hashes, have });
            self.note_sources(&sources, room, hash, received, "stopped");
            progress(0, 0);
            if let Some(why) = failed {
                bail!("{why}");
            }
            let so_far = received * 100 / size;
            match wait {
                Some(left) if received == 0 => bail!("{}", limit::wait_text(left)),
                _ if refused => bail!("{STOPPED_BY_SENDER}"),
                _ => bail!("The file stopped coming at {so_far}%. Try again to carry on from there."),
            }
        }
        // Every piece matched the hash its sender gave for it; the whole is what says the
        // file is the one the message names.
        let whole = (|| -> Result<PathBuf> {
            use std::io::Read;
            let mut f = std::fs::File::open(&partial)?;
            let mut hasher = crypto::Sha256::new();
            let mut buf = vec![0u8; 1 << 20];
            loop {
                let n = f.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            if hex(&hasher.finish()) != hash {
                bail!("The file arrived damaged.");
            }
            drop(f);
            std::fs::rename(&partial, &target)?;
            Ok(target)
        })();
        self.note_sources(&sources, room, hash, if whole.is_ok() { size } else { 0 }, if whole.is_ok() { "done" } else { "stopped" });
        if whole.is_err() {
            let _ = std::fs::remove_file(&partial);
            // The page's bar goes: nothing is on its way any more.
            progress(0, 0);
        }
        whole
    }

    /// One piece of a file a message carries, from a member online who has it: the piece
    /// that starts at `offset`.
    fn fetch_piece(&self, room: &str, hash: &str, size: u64, offset: u64) -> Result<Vec<u8>> {
        let members = self.room_members(room).ok_or_else(|| anyhow!("no such room"))?;
        let sources: Vec<String> = members.into_iter().filter(|m| m != self.me.id() && self.node.online(m)).collect();
        if sources.is_empty() {
            bail!("No one who has that file is online.");
        }
        let download = self.room_carries(room, hash).unwrap_or(true);
        // Twice: when everyone who could send it is within the ten seconds between
        // downloads, the wait is sat out here and they are asked again. Whoever watches
        // a clip right after another from the same person waits those seconds, and is
        // not told the clip cannot be played (which is what the player made of the
        // refusal: Chris's users reported it as a compatibility error, 2026-11-30).
        for round in 0..2 {
            let mut wait: Option<Duration> = None;
            // Each member is asked twice at most: one who does not have the file says so at once.
            for from in sources.iter().chain(sources.iter()) {
                // Watching a file is a download like saving it: one every ten seconds from
                // each person, and its pieces are the same download.
                if download && let Err(left) = self.downloads_in.begin(from, hash) {
                    wait = Some(wait.map_or(left, |w| w.min(left)));
                    continue;
                }
                let reply = self.request(from, &json!({ "t": "blob", "room": room, "hash": hash, "offset": offset, "len": chat::PIECE }));
                if let Err(e) = &reply
                    && let Some(left) = limit::wait_from(&format!("{e:#}"))
                {
                    wait = Some(wait.map_or(left, |w| w.min(left)));
                }
                if let Some(piece) = reply.ok().and_then(|r| bytes_of(&r))
                    && !piece.is_empty()
                    && piece.len() as u64 <= chat::PIECE
                    && offset + piece.len() as u64 <= size
                {
                    return Ok(piece);
                }
            }
            match wait {
                Some(left) if round == 0 => std::thread::sleep(left + Duration::from_millis(300)),
                Some(left) => bail!("{}", limit::wait_text(left)),
                None => bail!("No one online could send that file."),
            }
        }
        bail!("No one online could send that file.")
    }

    /// `len` bytes of a file a message carries, from `start`, for a player that shows it
    /// as it comes: from the file if it is here, else from its pieces, fetched now if
    /// they have not been. Fewer bytes come back than asked for when that is more than
    /// one answer carries. Once every piece is here the file is checked against its hash
    /// and kept like one that was downloaded.
    pub fn watch_file(self: &Arc<Self>, room: &str, hash: &str, size: u64, start: u64, len: u64) -> Result<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom, Write};
        if !chat::is_hash(hash) {
            bail!("That is not a file.");
        }
        let read = |path: &Path, size: u64| -> Result<Vec<u8>> {
            let mut file = std::fs::File::open(path)?;
            let mut bytes = vec![0u8; len.min(WATCH_ANSWER).min(size.saturating_sub(start)) as usize];
            file.seek(SeekFrom::Start(start))?;
            file.read_exact(&mut bytes)?;
            Ok(bytes)
        };
        if let Some(path) = self.blob_path(hash) {
            let size = std::fs::metadata(&path)?.len();
            return read(&path, size);
        }
        if size == 0 || size > chat::MAX_FILE_CLAIM || start >= size {
            bail!("That part of the file is not there.");
        }
        let watched = {
            let mut watching = self.watching.lock().unwrap();
            match watching.get(hash) {
                Some(w) => w.clone(),
                None => {
                    let path = self.chat.lock().unwrap().blob_dir().join(format!("{hash}.watch"));
                    if let Some(dir) = path.parent() {
                        std::fs::create_dir_all(dir)?;
                    }
                    // The size is the sender's word, and the whole of it is set aside on the
                    // disk at once: not when that would leave the disk without room.
                    if free_space(&path).is_some_and(|free| size.saturating_add(DISK_MARGIN) > free) {
                        bail!("There is not enough room on the disk to play that file.");
                    }
                    std::fs::File::create(&path)?.set_len(size)?;
                    let made = Arc::new(Mutex::new(Watched {
                        path,
                        size,
                        have: vec![false; size.div_ceil(chat::PIECE) as usize],
                    }));
                    watching.insert(hash.to_string(), made.clone());
                    made
                }
            }
        };
        // A piece is fetched with the file's lock let go: whoever reads a part that is
        // here already does not wait for one that is on its way (a converter reads
        // while its pieces are fetched ahead of it). Two that want the same missing
        // piece at once may both fetch it; it is the same piece.
        if watched.lock().unwrap().size != size {
            bail!("That file is another size than the message says.");
        }
        let end = (start + len.min(WATCH_ANSWER)).min(size);
        for piece in (start / chat::PIECE)..=((end - 1) / chat::PIECE) {
            if watched.lock().unwrap().have[piece as usize] {
                continue;
            }
            let bytes = self.fetch_piece(room, hash, size, piece * chat::PIECE)?;
            // Every piece but the last is a whole one.
            let whole = (size - piece * chat::PIECE).min(chat::PIECE);
            if bytes.len() as u64 != whole {
                bail!("The file arrived damaged.");
            }
            let mut w = watched.lock().unwrap();
            if !w.have[piece as usize] {
                // Kept under another name once it is whole: then it is read from there.
                let Ok(mut file) = std::fs::OpenOptions::new().write(true).open(&w.path) else {
                    break;
                };
                file.seek(SeekFrom::Start(piece * chat::PIECE))?;
                file.write_all(&bytes)?;
                w.have[piece as usize] = true;
            }
        }
        if let Some(path) = self.blob_path(hash) {
            let size = std::fs::metadata(&path)?.len();
            return read(&path, size);
        }
        let w = watched.lock().unwrap();
        let bytes = read(&w.path, size)?;
        if w.have.iter().all(|have| *have) && self.watching.lock().unwrap().remove(hash).is_some() {
            // All of it is here: it is the file its hash says, or it is thrown away.
            let mut hasher = crypto::Sha256::new();
            let mut file = std::fs::File::open(&w.path)?;
            let mut part = vec![0u8; 1 << 20];
            loop {
                let n = file.read(&mut part)?;
                if n == 0 {
                    break;
                }
                hasher.update(&part[..n]);
            }
            drop(file);
            if hex(&hasher.finish()) == hash {
                let target = self.chat.lock().unwrap().blob_dir().join(hash);
                if std::fs::rename(&w.path, &target).is_ok() {
                    self.chat.lock().unwrap().keep_file(room, hash);
                }
            } else {
                let _ = std::fs::remove_file(&w.path);
                bail!("The file arrived damaged.");
            }
        }
        Ok(bytes)
    }

    /// A contact's profile picture or header, piece by piece like any file (a picture
    /// may be bigger than one piece). One that turns out unusable (too big, not what
    /// its hash says, not a picture of its kind) is not asked for again this run; one
    /// that merely could not be fetched (they went offline) is, on their next presence.
    fn fetch_picture(self: &Arc<Self>, peer: &str, kind: Picture, hash: &str) -> Result<()> {
        let unusable = |why: &str| {
            self.bad_pictures.lock().unwrap().insert(hash.to_string());
            anyhow!("{why}")
        };
        let mut bytes: Vec<u8> = Vec::new();
        let mut size: Option<u64> = None;
        loop {
            let reply = self.request(
                peer,
                &json!({ "t": "blob", "hash": hash, "offset": bytes.len(), "len": chat::PIECE }),
            )?;
            let total = *size.get_or_insert_with(|| reply["size"].as_u64().unwrap_or(0));
            if total == 0 || total > kind.max_bytes() as u64 {
                return Err(unusable("a picture too large"));
            }
            let piece = bytes_of(&reply).ok_or_else(|| anyhow!("malformed"))?;
            if piece.is_empty() || (bytes.len() + piece.len()) as u64 > total {
                bail!("a damaged picture");
            }
            bytes.extend_from_slice(&piece);
            if bytes.len() as u64 >= total {
                break;
            }
        }
        if hex(&crypto::sha256(&bytes)) != hash {
            return Err(unusable("a damaged picture"));
        }
        if let Err(e) = kind.check(&bytes) {
            return Err(unusable(&e.to_string()));
        }
        let dir = self.dir.join(kind.contacts_folder());
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(pictures::file_name(hash)), bytes)?;
        Ok(())
    }

    /// The profile picture or header of `id` (or ours) as WebP bytes, if it is here.
    pub fn picture(&self, kind: Picture, id: &str) -> Option<Vec<u8>> {
        let of = |p: &Presence| match kind {
            Picture::Avatar => p.avatar.clone(),
            Picture::Header => p.header.clone(),
            // Not a person's: see `group_icon`.
            Picture::Group => None,
        };
        let hash = if id == self.me.id() {
            of(&self.mine.lock().unwrap())?
        } else {
            of(self.presence.lock().unwrap().get(id)?)?
        };
        std::fs::read(self.picture_path(&hash)?).ok()
    }

    /// Sets our profile picture or header (None: takes it away), and tells everyone.
    pub fn set_picture(self: &Arc<Self>, kind: Picture, webp: Option<Vec<u8>>) -> Result<()> {
        let dir = self.dir.join(kind.own_folder());
        // The new picture is checked and written before the old one goes: one that is
        // refused, or cannot be written, leaves the picture there was.
        let hash = match webp {
            Some(bytes) => {
                kind.check(&bytes)?;
                std::fs::create_dir_all(&dir)?;
                let hash = hex(&crypto::sha256(&bytes));
                std::fs::write(dir.join(pictures::file_name(&hash)), bytes)?;
                Some(hash)
            }
            None => None,
        };
        let keep = hash.as_deref().map(pictures::file_name);
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if Some(entry.file_name().to_string_lossy().as_ref()) != keep.as_deref() {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        self.set_presence(|p| match kind {
            Picture::Avatar => p.avatar = hash,
            Picture::Header => p.header = hash,
            Picture::Group => {}
        });
        Ok(())
    }

    /// Gives a group a picture (two colors, or a WebP that is kept here and named in the
    /// group's log by its hash), or takes it away. The other members get the change with
    /// the log, and a picture they do not have from one of us who does.
    pub fn set_group_icon(self: &Arc<Self>, gid: &str, icon: Option<GroupIcon>) -> Result<()> {
        let icon = match icon {
            None => None,
            Some(GroupIcon::Gradient { from, to }) => Some(Icon::Gradient { from, to }),
            Some(GroupIcon::Picture { base64 }) => {
                let bytes = base64_decode(&base64).ok_or_else(|| anyhow!("That is not a picture."))?;
                Picture::Group.check(&bytes)?;
                let dir = self.dir.join(Picture::Group.own_folder());
                std::fs::create_dir_all(&dir)?;
                let hash = hex(&crypto::sha256(&bytes));
                std::fs::write(dir.join(pictures::file_name(&hash)), bytes)?;
                Some(Icon::Picture { hash })
            }
        };
        self.edit_group(gid, |g, me| g.set_icon(icon, me))
    }

    /// A group's picture as WebP bytes, if it has one and it is here.
    pub fn group_icon(&self, gid: &str) -> Option<Vec<u8>> {
        let hash = match self.data.lock().unwrap().groups.get(gid)?.icon.clone()? {
            Icon::Picture { hash } => hash,
            Icon::Gradient { .. } => return None,
        };
        std::fs::read(self.group_icon_path(&hash)).ok()
    }

    fn group_icon_path(&self, hash: &str) -> PathBuf {
        self.dir
            .join(Picture::Group.own_folder())
            .join(pictures::file_name(hash))
    }

    /// Asks `peer` for the pictures of the groups they are in with us that are not here
    /// yet: called when their copy of a group came in, and when they come online. A
    /// picture is fetched like a contact's profile picture, and checked the same.
    fn want_group_icons(&self, peer: &str) {
        let wanted: Vec<String> = {
            let data = self.data.lock().unwrap();
            data.groups
                .values()
                .filter(|g| g.is_member(peer))
                .filter_map(|g| match &g.icon {
                    Some(Icon::Picture { hash }) => Some(hash.clone()),
                    _ => None,
                })
                .collect()
        };
        for hash in wanted {
            let key = format!("{}/{hash}", Picture::Group.name());
            if self.group_icon_path(&hash).exists()
                || self.bad_pictures.lock().unwrap().contains(&hash)
                || !self.fetching.lock().unwrap().insert(key.clone())
            {
                continue;
            }
            let (app, peer) = (self.app.clone(), peer.to_string());
            std::thread::spawn(move || {
                if let Some(s) = app.try_state::<Arc<Social>>() {
                    let ok = s.fetch_picture(&peer, Picture::Group, &hash).is_ok();
                    s.fetching.lock().unwrap().remove(&key);
                    if ok {
                        s.changed();
                    }
                }
            });
        }
    }

    pub fn set_saved(
        self: &Arc<Self>,
        room: &str,
        keep: bool,
        until_ms: Option<f64>,
    ) -> Result<()> {
        self.chat.lock().unwrap().set_saved(room, keep, until_ms)?;
        self.changed();
        Ok(())
    }

    /// Sends voice or tunnel signaling to a member's page: straight to them, else
    /// through someone we both know who reaches them (as the last signal went, first).
    /// With no way at all it waits here a short while for their next signal to us, and
    /// goes back in the answer to that: someone we cannot reach may well reach us.
    ///
    /// The page numbers its signals and sends them until the other page says it has
    /// them, so one that arrives twice, or by two ways, does no harm.
    pub fn rtc(&self, to: &str, data: Value) -> Result<()> {
        let payload = json!({ "t": "rtc", "data": data });
        let through = self.rtc_via.lock().unwrap().get(to).cloned();
        if let Some(through) = &through
            && self.rtc_through(through, to, &payload)
        {
            return Ok(());
        }
        match self.request(to, &payload) {
            Ok(reply) => {
                self.rtc_via.lock().unwrap().remove(to);
                self.rtc_handed_back(to, &reply);
                return Ok(());
            }
            Err(e) => eprintln!("social: a call signal to {to} did not go straight: {e:#}"),
        }
        // Everyone who could pass it on is asked at once: the first to do so is the way from now on.
        let found = std::thread::scope(|scope| {
            let asked: Vec<_> = self
                .go_betweens(to)
                .into_iter()
                .filter(|g| Some(g) != through.as_ref())
                .map(|g| {
                    let payload = &payload;
                    scope.spawn(move || self.rtc_through(&g, to, payload).then_some(g))
                })
                .collect();
            asked.into_iter().filter_map(|a| a.join().ok().flatten()).next()
        });
        if let Some(through) = found {
            self.rtc_via.lock().unwrap().insert(to.to_string(), through);
            return Ok(());
        }
        self.rtc_via.lock().unwrap().remove(to);
        self.rtc_wait(to, payload["data"].clone());
        Ok(())
    }

    /// Tells `to`, whose stream we joined but never got a picture from, that we cannot
    /// watch it: they are the one who can change that. Straight, else through someone
    /// we both know.
    pub fn stream_no_path(&self, to: &str) -> Result<()> {
        let payload = json!({ "t": "no-path" });
        if self.request(to, &payload).is_ok() {
            return Ok(());
        }
        let keys = self.keys_of(to).ok_or_else(|| anyhow!("not someone we know"))?;
        for through in self.go_betweens(to) {
            if self
                .request_at(to, &keys, Way::Via(through), &payload, false, RTC_VIA_TIMEOUT)
                .is_ok()
            {
                return Ok(());
            }
        }
        bail!("they could not be told")
    }

    /// A member joined our stream and no connection for it could be made: said here,
    /// once per member per while, with what would let them in.
    fn on_no_path(&self, peer: &str) {
        {
            let mut told = self.no_path_told.lock().unwrap();
            let now = Instant::now();
            told.retain(|_, at| now.duration_since(*at) < NO_PATH_NOTICE_EVERY);
            if told.contains_key(peer) {
                return;
            }
            told.insert(peer.to_string(), now);
        }
        let name = self.names().get(peer).cloned().unwrap_or_else(|| "Someone".into());
        let open = self.app.state::<Settings>().get::<bool>(LIVE_INTERNET).unwrap_or(false);
        let _ = self.app.emit("toast", no_path_notice(&name, open));
    }

    /// Sends a call signal for `to` through `through`. Whether it got there.
    fn rtc_through(&self, through: &str, to: &str, payload: &Value) -> bool {
        let Some(keys) = self.keys_of(to) else {
            return false;
        };
        match self.request_at(to, &keys, Way::Via(through.to_string()), payload, false, RTC_VIA_TIMEOUT) {
            Ok(reply) => {
                self.rtc_handed_back(to, &reply);
                true
            }
            Err(e) => {
                eprintln!("social: a call signal to {to} did not go through {through}: {e:#}");
                false
            }
        }
    }

    /// Keeps a call signal for `to` until their next signal to us. Only the newest from
    /// each of the page's connections is kept (it repeats what the ones before it said).
    fn rtc_wait(&self, to: &str, data: Value) {
        let mut all = self.rtc_waiting.lock().unwrap();
        let now = Instant::now();
        all.retain(|_, list| {
            list.retain(|(at, _)| now.duration_since(*at) < RTC_WAITS);
            !list.is_empty()
        });
        let list = all.entry(to.to_string()).or_default();
        let same = |d: &Value| d["kind"] == data["kind"] && d["room"] == data["room"] && d["link"] == data["link"] && d["want"] == data["want"];
        list.retain(|(_, d)| !same(d));
        if list.len() >= RTC_WAITING_MOST {
            list.remove(0);
        }
        list.push((now, data));
    }

    /// What waits here for `peer`, to go back in the answer to a signal of theirs.
    fn rtc_waiting_for(&self, peer: &str) -> Vec<Value> {
        let now = Instant::now();
        self.rtc_waiting
            .lock()
            .unwrap()
            .remove(peer)
            .unwrap_or_default()
            .into_iter()
            .filter(|(at, _)| now.duration_since(*at) < RTC_WAITS)
            .map(|(_, data)| data)
            .collect()
    }

    /// The answer to a signal of ours carried signals of theirs that waited for us:
    /// they go to the page as any signal from them does.
    fn rtc_handed_back(&self, from: &str, reply: &Value) {
        let Some(list) = reply["rtc"].as_array() else {
            return;
        };
        for data in list.iter().take(RTC_WAITING_MOST) {
            let allowed = data["room"].as_str().is_some_and(|room| {
                let all = self.data.lock().unwrap();
                rtc_room_allowed(&all.groups, self.me.id(), from, room)
            });
            if allowed {
                let _ = self.app.emit("rtc", json!({ "from": from, "data": data }));
            }
        }
    }

    // ---- what the page shows --------------------------------------------------------

    fn state_of(&self, id: &str) -> &'static str {
        if !self.node.online(id) {
            return "offline";
        }
        match self.presence.lock().unwrap().get(id) {
            Some(p) if p.status == "away" => "away",
            _ => "online",
        }
    }

    fn person(&self, id: &str, name: &str, nickname: Option<&str>) -> Value {
        let p = self.presence_of(id).unwrap_or_default();
        // Who reaches whom: "both", "ours" (we reach them, they do not reach us),
        // "theirs" (they reach us, we cannot reach them), or "none".
        let reach = match self.node.reachability(id) {
            Some((true, true)) => "both",
            Some((true, false)) => "ours",
            Some((false, true)) => "theirs",
            _ => "none",
        };
        let waiting = self.outbox.lock().unwrap().waiting(id);
        let route = self.node.route_of(id);
        let path = route.as_deref().map(path_name);
        // Through a friend: the friend's name, for the card.
        let via = route
            .as_deref()
            .and_then(|r| r.strip_prefix("via "))
            .map(|c| {
                self.names()
                    .get(c)
                    .cloned()
                    .unwrap_or_else(|| c.to_string())
            });
        json!({
            "id": id,
            "name": name,
            "nickname": nickname,
            "state": self.state_of(id),
            "reach": reach,
            "waiting": waiting,
            "path": path,
            "via": via,
            // Whether messages with them go under a session key (forward secrecy).
            "session": self.me.has_session(id),
            "voice": p.voice,
            "muted": p.muted,
            "deafened": p.deafened,
            "live": p.live,
            "intro": p.intro,
            "avatar": p.avatar,
            "header": p.header,
            "tunnel": p.tunnel,
        })
    }

    pub fn snapshot(&self) -> Value {
        // The page asks for this once it listens: time for anything kept to say.
        if let Some(notice) = self.notice.lock().unwrap().take() {
            let _ = self.app.emit("toast", notice);
        }
        let data = self.data.lock().unwrap().clone();
        let me = self.me.id();
        let mine = self.mine.lock().unwrap().clone();
        let chat_sizes = |room: &str| {
            let chat = self.chat.lock().unwrap();
            (
                chat.size(room),
                chat.saved(room).map(|s| json!({ "untilMs": s.until_ms })),
                chat.newest_ts(room),
            )
        };
        let groups: Vec<Value> = data
            .ordered_groups()
            .iter()
            .filter_map(|gid| data.groups.get(gid))
            .map(|g| {
                let mut channels: Vec<_> = g.live_channels().cloned().collect();
                channels.sort_by_key(|c| (c.kind == ChannelKind::Voice, c.position));
                let channels: Vec<Value> = channels
                    .iter()
                    .map(|c| {
                        let room = chat::group_room(&g.id, &c.id);
                        let (size, saved, _) = chat_sizes(&room);
                        json!({
                            "id": c.id,
                            "name": c.name,
                            "kind": c.kind,
                            "room": room,
                            "unread": if c.kind == ChannelKind::Text { self.unread(&room) } else { 0 },
                            "size": size,
                            "saved": saved,
                        })
                    })
                    .collect();
                let unread: u64 = channels.iter().map(|c| c["unread"].as_u64().unwrap_or(0)).sum();
                let members: Vec<Value> = g
                    .live_members()
                    .map(|m| {
                        if m.id == me {
                            let mut v = json!({ "id": me, "name": self.name(), "state": mine.status });
                            v["voice"] = json!(mine.voice);
                            v["muted"] = json!(mine.muted);
                            v["deafened"] = json!(mine.deafened);
                            v["live"] = json!(mine.live);
                            v["avatar"] = json!(mine.avatar);
                            v["header"] = json!(mine.header);
                            v["me"] = json!(true);
                            v
                        } else {
                            let nick = data.friends.get(&m.id).and_then(|f| f.nickname.clone());
                            let mut v = self.person(&m.id, &m.name, nick.as_deref());
                            v["friend"] = json!(data.friends.contains_key(&m.id));
                            v
                        }
                    })
                    .collect();
                // A picture is told by its hash, which changes when the picture does, and
                // whether it is here yet (it is asked for from a member who has it).
                let icon = match &g.icon {
                    Some(Icon::Gradient { from, to }) => json!({ "kind": "gradient", "from": from, "to": to }),
                    Some(Icon::Picture { hash }) => {
                        json!({ "kind": "picture", "hash": hash, "here": self.group_icon_path(hash).exists() })
                    }
                    None => Value::Null,
                };
                json!({
                    "id": g.id,
                    "name": g.name,
                    "icon": icon,
                    "unread": unread,
                    "channels": channels,
                    "members": members,
                })
            })
            .collect();
        let friends: Vec<Value> = data
            .friends
            .values()
            .map(|f| {
                let mut v = self.person(&f.id, &f.name, f.nickname.as_deref());
                v["safety"] = json!(f.safety);
                v["room"] = json!(chat::dm_room(me, &f.id));
                v
            })
            .collect();
        let dms: Vec<Value> = data
            .friends
            .values()
            .filter_map(|f| {
                let room = chat::dm_room(me, &f.id);
                let count = self.chat.lock().unwrap().count(&room);
                if count == 0 {
                    return None;
                }
                let (size, saved, last) = chat_sizes(&room);
                Some(json!({
                    "room": room,
                    "peer": f.id,
                    "name": f.nickname.clone().unwrap_or_else(|| f.name.clone()),
                    "unread": self.unread(&room),
                    "size": size,
                    "saved": saved,
                    "lastMs": last,
                }))
            })
            .collect();
        let requests: Vec<Value> = data
            .requests
            .values()
            .map(|r| json!({ "id": r.id, "name": r.name, "outgoing": r.outgoing }))
            .collect();
        let blocked: Vec<Value> = data.blocked.iter().map(|id| json!({ "id": id })).collect();
        json!({
            "me": {
                "id": me,
                "name": self.name(),
                "status": mine.status,
                "voice": mine.voice,
                "muted": mine.muted,
                "deafened": mine.deafened,
                "live": mine.live,
                "avatar": mine.avatar,
                "header": mine.header,
                "tunnel": mine.tunnel,
            },
            "groups": groups,
            "friends": friends,
            "dms": dms,
            "requests": requests,
            "blocked": blocked,
        })
    }

    /// Clears the chat cache: the app is closing.
    pub fn close(&self) {
        self.chat.lock().unwrap().close();
        self.outbox.lock().unwrap().save(&self.outbox_path);
    }

    /// The names of a room's members, for an LLM's context.
    pub fn names(&self) -> HashMap<String, String> {
        let data = self.data.lock().unwrap();
        let mut out = HashMap::new();
        for g in data.groups.values() {
            for m in g.members.values() {
                out.insert(m.id.clone(), m.name.clone());
            }
        }
        for f in data.friends.values() {
            out.insert(
                f.id.clone(),
                f.nickname.clone().unwrap_or_else(|| f.name.clone()),
            );
        }
        out.insert(self.me.id().to_string(), self.name());
        out
    }

    /// The group a room or voice channel belongs to, and its name.
    pub fn group_name(&self, gid: &str) -> Option<String> {
        self.data
            .lock()
            .unwrap()
            .groups
            .get(gid)
            .map(|g| g.name.clone())
    }

    /// Every group's ID and name, in the order of the icons on the left.
    pub fn group_names(&self) -> Vec<(String, String)> {
        let data = self.data.lock().unwrap();
        data.ordered_groups()
            .iter()
            .filter_map(|id| data.groups.get(id))
            .map(|g| (g.id.clone(), g.name.clone()))
            .collect()
    }
}

/// The hash of our own picture of this kind, from its file's name.
fn own_picture(dir: &Path, kind: Picture) -> Option<String> {
    std::fs::read_dir(dir.join(kind.own_folder()))
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .find_map(|n| n.strip_suffix(".webp").map(str::to_string))
        .filter(|h| chat::is_hash(h))
}

/// Whether `peer` may send us a call signal for `room`: a group's room (`<group>/<channel>`)
/// only from someone in that group with us, a private room (`dm/<a>-<b>`) only from the
/// other of the two, and a tunnel room (`tunnel:<id>`) only from someone who shares a
/// group with us.
/// What a file played from a chat leaves free on the disk at the least.
const DISK_MARGIN: u64 = 2 << 30;

/// How many bytes this user may still write on the disk `path` is on.
fn free_space(path: &Path) -> Option<u64> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let dir = windows::core::HSTRING::from(path.parent()?.as_os_str());
    let mut free = 0u64;
    unsafe { GetDiskFreeSpaceExW(&dir, Some(&mut free), None, None) }.ok()?;
    Some(free)
}

fn rtc_room_allowed(groups: &BTreeMap<String, Group>, me: &str, peer: &str, room: &str) -> bool {
    if peer == me {
        return false;
    }
    let shares_group = || {
        groups
            .values()
            .any(|g| g.is_member(me) && g.is_member(peer))
    };
    if let Some(pair) = room.strip_prefix("dm/") {
        let Some((a, b)) = pair.split_once('-') else {
            return false;
        };
        return chat::dm_room(a, b) == room && ((a == me && b == peer) || (a == peer && b == me));
    }
    if room.starts_with("tunnel:") {
        return shares_group();
    }
    let Some((g, _channel)) = room.split_once('/') else {
        return false;
    };
    groups
        .get(g)
        .is_some_and(|g| g.is_member(me) && g.is_member(peer))
}

fn refusal(reason: RefusalReason, message: &str) -> Refusal {
    Refusal {
        reason,
        message: message.to_string(),
    }
}

/// Where this copy of the app keeps its keys, friends, groups and saved chats: the app
/// data folder, or, in debug mode only, `profiles\<n>` for a second copy open at the same
/// time (it is another person, as far as friends can tell).
pub fn profile_dir(app: &AppHandle) -> Result<PathBuf> {
    if let Some(dir) = crate::dev_var("AW_DATA_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let base = crate::folders::data().map_err(std::io::Error::other)?;
    if claim("profile-0") {
        come_forward_when_asked(app.clone());
        return Ok(base);
    }
    // `second_copy_refused` let this one through, or the first copy started in the same moment.
    if !crate::debuglog::debug_mode() {
        bail!("Anchor Watch is already open.")
    }
    for n in 1..8u32 {
        if claim(&format!("profile-{n}")) {
            return Ok(base.join("profiles").join(n.to_string()));
        }
    }
    bail!("too many copies of Anchor Watch are open")
}

/// How long a copy that finds another one open waits for it to close before giving up: an
/// app that restarts itself (a reset) starts the new copy while the old one is closing.
const CLOSING_WAIT: Duration = Duration::from_secs(3);

/// At the very start of a run: whether this copy may not open, because the app is open
/// already and debug mode is off. The open copy's window is then asked to the front. In
/// debug mode a second copy opens as another person (`profile_dir`); a test copy with a
/// folder of its own (`AW_DATA_DIR`) is never refused.
pub fn second_copy_refused() -> bool {
    if crate::dev_var("AW_DATA_DIR").is_some() || crate::debuglog::debug_mode() {
        return false;
    }
    let until = Instant::now() + CLOSING_WAIT;
    // Asked at once, so the window comes forward without a wait. This copy still waits
    // before it gives up: a copy that is closing holds its names until it is gone, and
    // then this one is the app starting again.
    if held(0) {
        ask_forward();
    }
    while held(0) {
        if Instant::now() >= until {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// The event a second copy sets to have the open one show its window.
const FORWARD: &str = "AnchorWatch-come-forward";

fn wide(name: &str) -> Vec<u16> {
    format!(r"Local\{name}").encode_utf16().chain(Some(0)).collect()
}

/// Asks the open copy to bring its window to the front.
fn ask_forward() {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW, SetEvent};
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    let name = wide(FORWARD);
    let Ok(event) = (unsafe { OpenEventW(EVENT_MODIFY_STATE, false, windows::core::PCWSTR(name.as_ptr())) }) else {
        return;
    };
    // Windows lets a window come to the front only when the program in front allows it:
    // this copy, just started by the user, is that program.
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    let _ = unsafe { SetEvent(event) };
    let _ = unsafe { CloseHandle(event) };
}

/// The first copy: shows its main window (out of the taskbar too) whenever a copy that was
/// refused asks.
fn come_forward_when_asked(app: AppHandle) {
    use windows::Win32::Foundation::WAIT_OBJECT_0;
    use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
    let name = wide(FORWARD);
    let Ok(event) = (unsafe { CreateEventW(None, false, false, windows::core::PCWSTR(name.as_ptr())) }) else {
        return;
    };
    // A handle is not `Send` by its type; the event is this thread's from here on.
    let event = event.0 as usize;
    let _ = std::thread::Builder::new().name("come forward".into()).spawn(move || {
        let event = windows::Win32::Foundation::HANDLE(event as _);
        while unsafe { WaitForSingleObject(event, INFINITE) } == WAIT_OBJECT_0 {
            let Some(window) = app.get_webview_window("main") else { continue };
            let _ = window.show();
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
    });
}

/// Whether a copy of the app holds profile `n` in this Windows session (the mutex
/// `profile_dir` claimed for it).
fn held(n: u32) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    let wide: Vec<u16> = format!(r"Local\AnchorWatch-profile-{n}")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, windows::core::PCWSTR(wide.as_ptr())) } {
        Ok(handle) => {
            let _ = unsafe { CloseHandle(handle) };
            true
        }
        Err(_) => false,
    }
}

/// How many copies of the app have a profile open in this Windows session, this one
/// included.
pub fn copies_open() -> usize {
    (0..8u32).filter(|n| held(*n)).count()
}

/// Claims a name for this process (a named mutex in this Windows session).
fn claim(name: &str) -> bool {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    let wide: Vec<u16> = format!(r"Local\AnchorWatch-{name}")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    match unsafe { CreateMutexW(None, false, windows::core::PCWSTR(wide.as_ptr())) } {
        Ok(_) => (unsafe { GetLastError() }) != ERROR_ALREADY_EXISTS,
        Err(_) => true,
    }
}

// ---- commands ----------------------------------------------------------------------

type S<'a> = State<'a, Arc<Social>>;

/// How long before the same member's "cannot watch your stream" is shown again.
const NO_PATH_NOTICE_EVERY: Duration = Duration::from_secs(120);

/// What the one sharing reads when `name` could not connect to the stream. `open`:
/// whether "Let friends reach me from other networks" is on here.
fn no_path_notice(name: &str, open: bool) -> String {
    if open {
        format!("{name} cannot watch your stream: no connection could be made between your router and theirs.")
    } else {
        format!("{name} cannot watch your stream: screen sharing over the internet is disabled. To enable it, toggle \"Let friends reach me from other networks\" on (Settings, System, Network).")
    }
}

fn blocking<T: Send + 'static>(
    app: &AppHandle,
    f: impl FnOnce(Arc<Social>) -> Result<T> + Send + 'static,
) -> impl std::future::Future<Output = Result<T, String>> {
    let s = app.state::<Arc<Social>>().inner().clone();
    async move {
        tauri::async_runtime::spawn_blocking(move || f(s))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("{e:#}"))
    }
}

#[tauri::command]
pub fn social_state(social: S<'_>) -> Value {
    social.snapshot()
}

#[tauri::command]
pub fn invite_link(social: S<'_>, group: Option<String>) -> Result<String, String> {
    social.invite_link(group).map_err(|e| e.to_string())
}

/// A new friend code (into `group`, or for a friend): `{code, token, expiresMs}`.
#[tauri::command]
pub async fn invite_code(app: AppHandle, group: Option<String>) -> Result<Value, String> {
    blocking(&app, move |s| s.invite_code(group)).await
}

#[tauri::command]
pub async fn redeem_invite(app: AppHandle, link: String) -> Result<String, String> {
    blocking(&app, move |s| s.redeem(&link)).await
}

#[tauri::command]
pub async fn ask_friend(app: AppHandle, id: String) -> Result<String, String> {
    blocking(&app, move |s| s.ask_friend(&id)).await
}

#[tauri::command]
pub fn accept_friend(social: S<'_>, id: String) -> Result<(), String> {
    social.accept_friend(&id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn decline_friend(social: S<'_>, id: String) {
    social.decline_friend(&id);
}

#[tauri::command]
pub async fn remove_friend(app: AppHandle, id: String) -> Result<(), String> {
    blocking(&app, move |s| {
        s.remove_friend(&id);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn block_person(app: AppHandle, id: String) -> Result<(), String> {
    blocking(&app, move |s| {
        s.block(&id);
        Ok(())
    })
    .await
}

#[tauri::command]
pub fn unblock_person(social: S<'_>, id: String) {
    social.unblock(&id);
}

#[tauri::command]
pub fn set_nickname(social: S<'_>, id: String, nickname: Option<String>) {
    social.set_nickname(&id, nickname);
}

#[tauri::command]
pub fn create_group(social: S<'_>, name: String) -> String {
    social.create_group(&name)
}

/// The picture a group is given: two colors (`#rrggbb`), or a WebP of at most 64x64.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum GroupIcon {
    Gradient { from: String, to: String },
    Picture { base64: String },
}

/// Gives a group a picture, or (None) takes it away. Every member sees it.
#[tauri::command]
pub fn set_group_icon(social: S<'_>, group: String, icon: Option<GroupIcon>) -> Result<(), String> {
    social.set_group_icon(&group, icon).map_err(|e| e.to_string())
}

/// A group's picture (WebP bytes), if it has one and it is here.
#[tauri::command]
pub fn group_icon(social: S<'_>, group: String) -> Result<tauri::ipc::Response, String> {
    social
        .group_icon(&group)
        .map(tauri::ipc::Response::new)
        .ok_or_else(|| "no picture".into())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum GroupEdit {
    Rename { name: String },
    AddChannel { name: String, voice: bool },
    RenameChannel { channel: String, name: String },
    DeleteChannel { channel: String },
}

#[tauri::command]
pub fn edit_group(social: S<'_>, group: String, edit: GroupEdit) -> Result<(), String> {
    social
        .edit_group(&group, |g, me| match &edit {
            GroupEdit::Rename { name } => g.rename(name, me),
            GroupEdit::AddChannel { name, voice } => g
                .add_channel(
                    name,
                    if *voice {
                        ChannelKind::Voice
                    } else {
                        ChannelKind::Text
                    },
                    me,
                )
                .is_some(),
            GroupEdit::RenameChannel { channel, name } => g.rename_channel(channel, name, me),
            GroupEdit::DeleteChannel { channel } => g.delete_channel(channel, me),
        })
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn add_to_group(social: S<'_>, group: String, friend: String) -> Result<(), String> {
    social
        .add_to_group(&group, &friend)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn leave_group(app: AppHandle, group: String) -> Result<(), String> {
    blocking(&app, move |s| s.leave_group(&group)).await
}

#[tauri::command]
pub async fn kick_from_group(app: AppHandle, group: String, member: String) -> Result<(), String> {
    blocking(&app, move |s| s.kick_from_group(&group, &member)).await
}

/// A group's log as its members see it: who did what and when, in the order the
/// events were replayed, and which key is current.
#[tauri::command]
pub fn group_log(social: S<'_>, group: String) -> Result<Value, String> {
    social.group_log(&group).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_group_order(social: S<'_>, order: Vec<String>) {
    social.set_group_order(order);
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresenceChange {
    status: Option<String>,
    /// Some(None) leaves the voice channel.
    #[serde(default, deserialize_with = "double_option")]
    voice: Option<Option<String>>,
    muted: Option<bool>,
    deafened: Option<bool>,
    live: Option<bool>,
    intro: Option<bool>,
}

fn double_option<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<String>>, D::Error> {
    Ok(Some(Option::deserialize(d)?))
}

#[tauri::command]
pub fn set_presence(social: S<'_>, change: PresenceChange) {
    social.set_presence(|p| {
        if let Some(s) = change.status.filter(|s| s == "online" || s == "away") {
            p.status = s;
        }
        if let Some(v) = change.voice {
            p.voice = v;
        }
        if let Some(m) = change.muted {
            p.muted = m;
        }
        if let Some(d) = change.deafened {
            p.deafened = d;
        }
        if let Some(l) = change.live {
            p.live = l;
        }
        if let Some(i) = change.intro {
            p.intro = i;
        }
    });
}

#[tauri::command]
pub async fn open_room(app: AppHandle, room: String) -> Result<Vec<Message>, String> {
    blocking(&app, move |s| s.open_room(&room)).await
}

#[tauri::command]
pub fn read_room(social: S<'_>, room: String) {
    social.mark_read(&room);
    social.changed();
}

#[tauri::command]
pub async fn older_messages(app: AppHandle, room: String, before: String) -> Result<Value, String> {
    blocking(&app, move |s| {
        let (messages, complete) = s.older(&room, &before)?;
        Ok(json!({ "messages": messages, "complete": complete }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum Outgoing {
    Text {
        text: String,
    },
    Poll {
        title: String,
        options: Vec<String>,
    },
    Vote {
        poll: String,
        choice: Option<u32>,
    },
    /// Files taken in already (`stage_chat_file`, `stage_chat_path`), by their hashes,
    /// with a note that may be empty.
    Files {
        #[serde(default)]
        text: String,
        files: Vec<Staged>,
    },
    /// One of this PC's stickers, by name: sent as its picture file.
    Sticker {
        name: String,
    },
    Memo {
        base64: String,
        #[serde(rename = "durationMs")]
        duration_ms: u32,
        peaks: Vec<u8>,
    },
    Delete {
        target: String,
    },
    /// This user started a call in a chat between two people.
    Call,
}

/// A file the page names in a message: one taken in before, by its hash.
#[derive(Deserialize)]
pub struct Staged {
    name: String,
    mime: String,
    hash: String,
    /// For a video: the thumbnail the page made of it and had taken in the same way.
    #[serde(default)]
    thumb: Option<StagedThumb>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StagedThumb {
    hash: String,
    width: u32,
    height: u32,
    duration_ms: u32,
}

/// A file being watched as it comes: kept in a file of its full size, whose pieces are
/// filled in as the player asks for them, in whatever order that is (a player reads the
/// end of an MP4 first, where its index is, and jumps when the viewer does).
struct Watched {
    path: PathBuf,
    size: u64,
    have: Vec<bool>,
}

/// The most of a file one answer to the player carries.
const WATCH_ANSWER: u64 = 4 * chat::PIECE;
/// Pieces of a file asked for at once from the member it is downloaded from.
const PIECES_AT_ONCE: usize = 4;
/// And over all the members it comes from.
const MOST_AT_ONCE: usize = 12;
/// A member that fails to send this many pieces in a row is not asked for more.
const SOURCE_MISSES: usize = 2;
/// A piece, or a page of piece hashes, may take this long: the line is shared with the
/// other pieces on their way.
const PIECE_TIMEOUT: Duration = Duration::from_secs(20);
/// The hashes of this many pieces are asked for at once (64 MB of file, 8 KB of hashes).
const MAP_PAGE: u64 = 256;
/// What a fetch the user gave up ends with: the page says nothing for it.
const CANCELED: &str = "Download canceled.";
/// What someone is told whose download this PC's user stopped.
const STOPPED_BY_SENDER: &str = "The sender stopped this download.";
/// How long they are told so; after it they may ask anew.
const REFUSED_FOR: Duration = Duration::from_secs(30);

/// A file whose fetch stopped part way: the hashes of its pieces and which of them are
/// in its partial file. Kept while the app runs (the partial file goes when it closes).
struct Partial {
    hashes: Vec<u8>,
    have: Vec<bool>,
}

/// A fetch under way, shared by the threads that ask for its pieces.
struct Fetching {
    /// The pieces still to ask for.
    todo: VecDeque<usize>,
    have: Vec<bool>,
    received: u64,
    out: std::fs::File,
    /// Pieces asked for and not yet answered.
    asked: usize,
    /// How long a member said to wait before it sends more.
    wait: Option<Duration>,
    failed: Option<String>,
    /// A member's user stopped this download.
    refused: bool,
}

fn too_big(size: u64, max_file: u64) -> anyhow::Error {
    anyhow!(
        "That file is {}, and you send files of at most {} (Settings > System > Network).",
        size_text(size),
        size_text(max_file)
    )
}

impl Social {
    /// Takes a file on disk in for a message: checked against the biggest file this user
    /// sends, copied into the cache, and named as the message will name it.
    fn attach_path(&self, path: &Path) -> Result<chat::Attached> {
        let max_file = self.send_limit();
        let size = std::fs::metadata(path)?.len();
        if size > max_file {
            return Err(too_big(size, max_file));
        }
        let (hash, size) = self.stage_path(path)?;
        if size > max_file {
            return Err(too_big(size, max_file));
        }
        let name = clean_file_name(
            &path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
        );
        Ok(chat::Attached {
            mime: mime_of(&name),
            name,
            size,
            hash,
            thumb: None,
        })
    }

    /// The same for a file the page holds (picked, or pasted from the clipboard).
    fn attach_bytes(&self, name: &str, mime: &str, bytes: &[u8]) -> Result<chat::Attached> {
        let max_file = self.send_limit();
        if bytes.len() as u64 > max_file {
            return Err(too_big(bytes.len() as u64, max_file));
        }
        let hash = self.stage_file(bytes)?;
        let name = clean_file_name(name);
        Ok(chat::Attached {
            mime: clean_mime(mime, &name),
            name,
            size: bytes.len() as u64,
            hash,
            thumb: None,
        })
    }

    /// A file taken in for a message that was not sent after all: gone from the cache,
    /// unless a message carries the same file.
    fn unstage(&self, hash: &str) {
        if !chat::is_hash(hash) {
            return;
        }
        let chat = self.chat.lock().unwrap();
        if !chat.carries(hash) {
            let _ = std::fs::remove_file(chat.blob_dir().join(hash));
        }
    }
}

/// Takes a file the page holds in for the message being written: a file picked in the
/// Send File window, or pasted from the clipboard. Gives what the message will carry.
#[tauri::command]
pub async fn stage_chat_file(
    app: AppHandle,
    name: String,
    mime: String,
    base64: String,
) -> Result<chat::Attached, String> {
    blocking(&app, move |s| {
        let bytes = base64_decode(&base64).ok_or_else(|| anyhow!("malformed file"))?;
        s.attach_bytes(&name, &mime, &bytes)
    })
    .await
}

/// The same for a file dropped on the window, by its path. Only a file the user dropped
/// can be taken in: the page names nothing else on disk.
#[tauri::command]
pub async fn stage_chat_path(app: AppHandle, path: String) -> Result<chat::Attached, String> {
    blocking(&app, move |s| {
        let path = PathBuf::from(path);
        crate::dropped::chosen(&path).map_err(|e| anyhow!("{e}"))?;
        s.attach_path(&path)
    })
    .await
}

/// The same for a clip in the clip library, by its id: shared in a chat from the clip
/// browser.
#[tauri::command]
pub async fn stage_clip(app: AppHandle, id: i64) -> Result<chat::Attached, String> {
    let path = crate::clips::clip_file(&app.state::<Settings>(), id)?;
    blocking(&app, move |s| s.attach_path(&path)).await
}

/// Answers the page's player, which asks for a video a message carries a part at a time
/// (`http://clip.localhost/<room in hex>/<hash>/<size>`, with a `Range`): each part is
/// read from the file if it is here, or fetched from a member who has it. The player
/// starts as soon as it has the parts it needs, and a jump fetches from there.
pub fn clip_response(app: &AppHandle, request: &tauri::http::Request<Vec<u8>>) -> tauri::http::Response<Vec<u8>> {
    use tauri::http::{Response, StatusCode, header};
    let refuse = |status: StatusCode, why: String| {
        Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .body(why.into_bytes())
            .unwrap_or_default()
    };
    let parts: Vec<&str> = request.uri().path().trim_matches('/').split('/').collect();
    let asked = match parts.as_slice() {
        [room, hash, size] => (|| {
            let room = String::from_utf8(unhex(room)?).ok()?;
            Some((room, hash.to_string(), size.parse::<u64>().ok().filter(|s| *s > 0)?))
        })(),
        _ => None,
    };
    let Some((room, hash, size)) = asked else {
        return refuse(StatusCode::BAD_REQUEST, "That is not a file of a message.".into());
    };
    // `bytes=a-b`, or `bytes=a-`: to the end, of which one answer carries the first part.
    let range = request.headers().get(header::RANGE).and_then(|v| v.to_str().ok()).and_then(|v| {
        let (from, to) = v.trim().strip_prefix("bytes=")?.split_once('-')?;
        let from = from.trim().parse::<u64>().ok()?;
        let to = to.trim().parse::<u64>().ok().map_or(size, |t| t.saturating_add(1)).min(size);
        (from < to).then_some((from, to))
    });
    let (from, to) = range.unwrap_or((0, size));
    let social = app.state::<Arc<Social>>().inner().clone();
    match social.watch_file(&room, &hash, size, from, to - from) {
        Ok(bytes) if !bytes.is_empty() => Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_TYPE, "video/mp4")
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_RANGE, format!("bytes {from}-{}/{size}", from + bytes.len() as u64 - 1))
            .header(header::CONTENT_LENGTH, bytes.len())
            .header(header::CACHE_CONTROL, "no-store")
            // The page draws a picture of the video (the thumbnail it sends with one).
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .body(bytes)
            .unwrap_or_default(),
        Ok(_) => refuse(StatusCode::RANGE_NOT_SATISFIABLE, "That part of the file is not there.".into()),
        Err(e) => refuse(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

/// The bytes a string of hex digits stands for.
fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || text.len() > 512 || !text.is_ascii() {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

/// Why a video a message carries cannot be fetched now, in words (no one who has it is
/// online, say); nothing when its start can be. Asked when the player gave up on it: the
/// player only knows that it got no video, and takes that for a video it cannot show.
#[tauri::command]
pub async fn clip_problem(app: AppHandle, room: String, hash: String, size: u64) -> Result<Option<String>, String> {
    blocking(&app, move |s| Ok(s.watch_file(&room, &hash, size, 0, 1).err().map(|e| format!("{e:#}")))).await
}

/// Pauses a download under way.
#[tauri::command]
pub async fn pause_file(app: AppHandle, hash: String) -> Result<(), String> {
    blocking(&app, move |s| {
        s.pause_file(&hash);
        Ok(())
    })
    .await
}

/// Gives a download under way up.
#[tauri::command]
pub async fn cancel_file(app: AppHandle, hash: String) -> Result<(), String> {
    blocking(&app, move |s| {
        s.cancel_file(&hash);
        Ok(())
    })
    .await
}

/// Stops someone's download of a file from this PC.
#[tauri::command]
pub async fn stop_sending(app: AppHandle, peer: String, hash: String) -> Result<(), String> {
    blocking(&app, move |s| {
        s.stop_sending(&peer, &hash);
        Ok(())
    })
    .await
}

/// Takes a paused download up again.
#[tauri::command]
pub async fn resume_file(app: AppHandle, hash: String) -> Result<(), String> {
    blocking(&app, move |s| {
        s.resume_file(&hash);
        Ok(())
    })
    .await
}

/// A file taken in for a message is not sent after all (taken off the message, or the
/// chat was left).
#[tauri::command]
pub async fn unstage_chat_file(app: AppHandle, hash: String) -> Result<(), String> {
    blocking(&app, move |s| {
        s.unstage(&hash);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn send_message(
    app: AppHandle,
    room: String,
    message: Outgoing,
    reply_to: Option<String>,
) -> Result<Message, String> {
    let app2 = app.clone();
    blocking(&app, move |s| {
        let max_file = s.send_limit();
        let body = match message {
            Outgoing::Text { text } => {
                let text = text.trim().to_string();
                if text.chars().count() > chat::MAX_TEXT {
                    bail!("Messages are at most {} characters.", chat::MAX_TEXT);
                }
                Body::Text { text }
            }
            Outgoing::Poll { title, options } => Body::Poll {
                title: title.trim().chars().take(300).collect(),
                options: options
                    .into_iter()
                    .map(|o| o.trim().chars().take(100).collect::<String>())
                    .filter(|o| !o.is_empty())
                    .collect(),
            },
            Outgoing::Vote { poll, choice } => Body::Vote { poll, choice },
            Outgoing::Files { text, files } => {
                let text = text.trim().to_string();
                if text.chars().count() > chat::MAX_TEXT {
                    bail!("Messages are at most {} characters.", chat::MAX_TEXT);
                }
                if files.is_empty() || files.len() > chat::MAX_FILES {
                    bail!("A message carries up to {} files.", chat::MAX_FILES);
                }
                // Each is a file taken in before: here, and as big as it is on disk.
                let files = files
                    .into_iter()
                    .map(|f| {
                        let path = Some(f.hash.as_str())
                            .filter(|h| chat::is_hash(h))
                            .and_then(|h| s.chat.lock().unwrap().file_path(h))
                            .ok_or_else(|| anyhow!("{} is no longer here to send. Add it again.", clean_file_name(&f.name)))?;
                        let size = std::fs::metadata(path)?.len();
                        if size > max_file {
                            return Err(too_big(size, max_file));
                        }
                        let name = clean_file_name(&f.name);
                        // A thumbnail is a small file taken in before as well; one
                        // that is not here, or too big, is left out.
                        let thumb = f.thumb.and_then(|t| {
                            let path = Some(t.hash.as_str()).filter(|h| chat::is_hash(h)).and_then(|h| s.chat.lock().unwrap().file_path(h))?;
                            let size = std::fs::metadata(path).ok()?.len();
                            (1..=chat::MAX_THUMB).contains(&size).then_some(chat::Thumb {
                                hash: t.hash,
                                size,
                                width: t.width.min(16384),
                                height: t.height.min(16384),
                                duration_ms: t.duration_ms,
                            })
                        });
                        Ok(chat::Attached {
                            mime: clean_mime(&f.mime, &name),
                            name,
                            size,
                            hash: f.hash,
                            thumb,
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                Body::Files { text, files }
            }
            // A sticker is the app's own file, found by its name: nothing to choose.
            Outgoing::Sticker { name } => {
                let path = crate::stickers::path(&name).map_err(|e| anyhow!("{e}"))?;
                Body::Files {
                    text: String::new(),
                    files: vec![s.attach_path(&path)?],
                }
            }
            Outgoing::Memo {
                base64,
                duration_ms,
                peaks,
            } => {
                let bytes = base64_decode(&base64).ok_or_else(|| anyhow!("malformed memo"))?;
                let max_memo = max_file.min(chat::MAX_MEMO_BYTES);
                if bytes.len() as u64 > max_memo {
                    bail!("Voice memos are at most {} MB.", max_memo >> 20);
                }
                let hash = s.stage_file(&bytes)?;
                Body::Memo {
                    size: bytes.len() as u64,
                    hash,
                    duration_ms: duration_ms.min(chat::MAX_MEMO_MS),
                    peaks: peaks.into_iter().take(256).collect(),
                }
            }
            Outgoing::Delete { target } => Body::Delete { target },
            Outgoing::Call => Body::Call,
        };
        let llm = match &body {
            Body::Text { text } | Body::Files { text, .. } => crate::llm::asked(&s, &room, text, reply_to.as_deref()),
            _ => None,
        };
        let thread = reply_to.clone();
        // Pictures in quick succession: only so many, then a wait.
        let wait = s.chat.lock().unwrap().picture_wait(&room, s.me.id(), body.pictures(), now_ms());
        if let Some(wait) = wait {
            bail!(
                "You can send {} pictures in {} seconds here. Try again in {} s.",
                chat::PICTURE_BURST,
                (chat::PICTURE_BURST_MS / 1000.0) as u64,
                (wait / 1000.0).ceil() as u64
            );
        }
        let m = s.post(&room, body, reply_to)?;
        if let Some((provider, prompt)) = llm {
            crate::llm::answer(
                &app2,
                s.clone(),
                room.clone(),
                m.id.clone(),
                provider,
                prompt,
                thread,
            );
        }
        Ok(m)
    })
    .await
}

#[tauri::command]
pub fn poll_tally(social: S<'_>, room: String, poll: String) -> Option<chat::Tally> {
    social
        .chat
        .lock()
        .unwrap()
        .tally(&room, &poll, social.me.id())
}

/// A file a message carries: fetched if need be. Its path here.
#[tauri::command]
pub async fn fetch_file(
    app: AppHandle,
    room: String,
    hash: String,
    size: u64,
) -> Result<String, String> {
    blocking(&app, move |s| {
        Ok(s.fetch_file(&room, &hash, size)?.display().to_string())
    })
    .await
}

/// A file's bytes (voice memos and pictures shown in the chat).
#[tauri::command]
pub fn file_bytes(social: S<'_>, hash: String) -> Result<tauri::ipc::Response, String> {
    let path = social
        .blob_path(&hash)
        .ok_or("That file is not here yet.")?;
    std::fs::read(path)
        .map(tauri::ipc::Response::new)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn revoke_invite(social: S<'_>, token: String) -> bool {
    social.revoke_invite(&token)
}

#[tauri::command]
pub fn invites(social: S<'_>) -> Vec<Value> {
    social.invites()
}

#[tauri::command]
pub fn set_saved(social: S<'_>, room: String, days: Option<f64>, keep: bool) -> Result<(), String> {
    let until = days.map(|d| now_ms() + d * 86_400_000.0);
    social
        .set_saved(&room, keep, until)
        .map_err(|e| e.to_string())
}

fn picture_bytes(social: &Social, kind: Picture, id: &str) -> Result<tauri::ipc::Response, String> {
    social
        .picture(kind, id)
        .map(tauri::ipc::Response::new)
        .ok_or_else(|| "no picture".into())
}

fn set_picture(social: &Arc<Social>, kind: Picture, base64: Option<String>) -> Result<(), String> {
    let bytes = match base64 {
        Some(b) => Some(base64_decode(&b).ok_or("That is not a picture.")?),
        None => None,
    };
    social.set_picture(kind, bytes).map_err(|e| e.to_string())
}

/// The profile picture of `id` (WebP bytes).
#[tauri::command]
pub fn avatar(social: S<'_>, id: String) -> Result<tauri::ipc::Response, String> {
    picture_bytes(&social, Picture::Avatar, &id)
}

/// Sets the profile picture: a WebP of at most 256x256, or None to take it away.
#[tauri::command]
pub fn set_avatar(social: S<'_>, base64: Option<String>) -> Result<(), String> {
    set_picture(&social, Picture::Avatar, base64)
}

/// The header of `id`: the picture behind their card (WebP bytes).
#[tauri::command]
pub fn header(social: S<'_>, id: String) -> Result<tauri::ipc::Response, String> {
    picture_bytes(&social, Picture::Header, &id)
}

/// Sets the header: a WebP of at most 1028x1028, or None to take it away.
#[tauri::command]
pub fn set_header(social: S<'_>, base64: Option<String>) -> Result<(), String> {
    set_picture(&social, Picture::Header, base64)
}

#[tauri::command]
pub async fn rtc_send(app: AppHandle, to: String, data: Value) -> Result<(), String> {
    blocking(&app, move |s| s.rtc(&to, data)).await
}

/// Tells the one whose stream could not be connected to that it could not.
#[tauri::command]
pub async fn stream_no_path(app: AppHandle, to: String) -> Result<(), String> {
    blocking(&app, move |s| s.stream_no_path(&to)).await
}

/// Whether friends are also found through the Mainline DHT.
#[tauri::command]
pub fn dht_enabled(social: S<'_>, settings: State<'_, Settings>) -> bool {
    settings.get::<bool>(NET_DHT).unwrap_or(true) || social.dht_enabled()
}

/// Switches finding friends through the Mainline DHT on or off; remembered.
#[tauri::command]
pub fn set_dht_enabled(social: S<'_>, settings: State<'_, Settings>, on: bool) -> bool {
    settings.set(NET_DHT, &on);
    social.set_dht_enabled(on);
    on
}

/// What the page shows under "Help friends connect".
#[tauri::command]
pub fn relay_status(social: S<'_>, settings: State<'_, Settings>) -> Value {
    social.relay_status(settings.get::<bool>(NET_RELAY).unwrap_or(false))
}

/// Switches relaying for friends on or off; remembered.
#[tauri::command]
pub fn set_help_friends(social: S<'_>, settings: State<'_, Settings>, on: bool) -> Value {
    settings.set(NET_RELAY, &on);
    social.set_help_friends(on);
    social.relay_status(on)
}

/// The biggest file this user sends in a chat, in bytes.
#[tauri::command]
pub fn file_limit(social: S<'_>) -> u64 {
    social.send_limit()
}

/// Sets it (1 KB to 64 GB); remembered. What others send is not limited by it.
#[tauri::command]
pub fn set_file_limit(social: S<'_>, settings: State<'_, Settings>, bytes: u64) -> u64 {
    let bytes = social.set_send_limit(bytes);
    settings.set(NET_FILE_LIMIT, &bytes);
    bytes
}

/// Saves a copy of a message's file where the user says: Windows' Save dialog asks,
/// starting at the file's name (in Downloads the first time, after that where the last
/// one went). Then the file is fetched if it is not here yet (the page is told how far
/// it is: `file-progress`) and copied there. Gives where it went, or None if the user
/// cancelled. The copy never passes through the page, so a file of any size is saved.
#[tauri::command]
pub async fn save_file_as(
    window: tauri::WebviewWindow,
    app: AppHandle,
    room: String,
    hash: String,
    size: u64,
    name: String,
) -> Result<Option<String>, String> {
    let name = clean_file_name(&name);
    let kind = Path::new(&name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|ext| (format!("{} file", ext.to_uppercase()), ext.to_string()));
    let downloads = app.path().download_dir().ok();
    let owner = window.hwnd().map(|h| h.0 as isize).unwrap_or(0);
    let picked = tauri::async_runtime::spawn_blocking(move || {
        crate::themes::save_dialog(owner, "Save a copy", &name, kind, downloads)
    })
    .await
    .map_err(|e| e.to_string())??;
    let Some(to) = picked else {
        return Ok(None);
    };
    blocking(&app, move |s| {
        let from = s.fetch_file(&room, &hash, size)?;
        std::fs::copy(&from, &to).with_context(|| format!("Could not save to {}", to.display()))?;
        Ok(Some(to.display().to_string()))
    })
    .await
}

/// A size as people write it: "850 KB", "1.5 GB".
fn size_text(bytes: u64) -> String {
    const UNITS: [(&str, u64); 3] = [("GB", 1 << 30), ("MB", 1 << 20), ("KB", 1 << 10)];
    for (unit, size) in UNITS {
        if bytes >= size {
            let n = bytes as f64 / size as f64;
            let text = format!("{n:.1}");
            return format!("{} {unit}", text.trim_end_matches(".0"));
        }
    }
    format!("{bytes} bytes")
}

/// How many Mbit/s the relay may use in all; remembered.
#[tauri::command]
pub fn set_relay_cap(social: S<'_>, settings: State<'_, Settings>, mbps: u32) -> Value {
    let mbps = mbps.clamp(1, 100);
    settings.set(NET_RELAY_CAP, &mbps);
    social.set_relay_cap(mbps);
    social.relay_status(settings.get::<bool>(NET_RELAY).unwrap_or(false))
}

/// The servers the page's own WebRTC connections may use.
#[tauri::command]
pub fn ice_servers(social: S<'_>) -> Value {
    social.ice_servers()
}

/// The messages in `room` that wait to be sent (no one has them yet), and whom a chat
/// with one friend waits for: `{ids, who}`.
#[tauri::command]
pub fn waiting_messages(social: S<'_>, room: String) -> Value {
    social.waiting(&room)
}

fn clean_file_name(name: &str) -> String {
    let n: String = name
        .chars()
        .filter(|c| !c.is_control() && !"\\/:*?\"<>|".contains(*c))
        .take(120)
        .collect();
    if n.trim().is_empty() {
        "file".into()
    } else {
        n
    }
}

/// A file's type as the page may use it: `kind/subtype` in plain letters, digits and
/// `.+-`, lower case; anything else is guessed from the name instead.
fn clean_mime(mime: &str, name: &str) -> String {
    let plain = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || ".+-".contains(c))
    };
    match mime.split_once('/') {
        Some((kind, sub)) if mime.len() <= chat::MAX_MIME && plain(kind) && plain(sub) => {
            mime.to_ascii_lowercase()
        }
        _ => mime_of(name),
    }
}

/// A message as the page gets it: a file's name and type from another member are
/// cleaned the way our own are before sending. The stored copy stays as it was
/// signed, so it still checks out when passed on.
fn for_page(mut m: Message) -> Message {
    if let Body::Files { files, .. } = &mut m.body {
        for f in files {
            f.name = clean_file_name(&f.name);
            f.mime = clean_mime(&f.mime, &f.name);
        }
    }
    m
}

fn mime_of(name: &str) -> String {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        "ogg" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "txt" => "text/plain",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
    .into()
}

/// The ways to knock on a contact's media sockets for a punch: each address it gave
/// (IPv6 ones only when we have IPv6 too), and for the first one on the internet over
/// IPv4 the next few ports as well, in case its router gives every connection a new
/// port and handed out the next one. At most [`MAX_PUNCH_WAYS`].
fn spray(reach: &Reach, ipv6: bool) -> Vec<Way> {
    let mut ways: Vec<Way> = Vec::new();
    let push = |ways: &mut Vec<Way>, w: Way| {
        if !ways.contains(&w) && ways.len() < MAX_PUNCH_WAYS {
            ways.push(w);
        }
    };
    let mut sprayed = false;
    for a in reach
        .media
        .iter()
        .filter_map(|a| a.parse::<SocketAddr>().ok())
    {
        if a.is_ipv6() && !ipv6 {
            continue;
        }
        push(&mut ways, Way::Udp(a));
        if !sprayed && a.is_ipv4() && !aw_transport::nat::is_local_network(a.ip()) {
            sprayed = true;
            for step in 1..=PORT_SPRAY {
                if let Some(port) = a.port().checked_add(step) {
                    push(&mut ways, Way::Udp(SocketAddr::new(a.ip(), port)));
                }
            }
        }
    }
    ways
}

/// Whether every public IPv4 address a record names is the node's own: the address
/// its request came from (`source`), or one of ours when it came from our own network
/// (then it sits behind the same router). A record that names some other PC's address
/// is not passed on, so nobody can have a group knock on a stranger's door.
fn public_addresses_are_own(reach: &Reach, source: Option<IpAddr>, ours: &[IpAddr]) -> bool {
    let public = reach
        .media
        .iter()
        .chain(reach.addresses.iter())
        .filter_map(|a| a.parse::<SocketAddr>().ok())
        .map(|a| a.ip())
        .filter(|ip| ip.is_ipv4() && !aw_transport::nat::is_local_network(*ip));
    for ip in public {
        let own = match source {
            Some(s) if !aw_transport::nat::is_local_network(s) => ip == s,
            Some(_) => ours.contains(&ip),
            // Through the rendezvous server the source is unknown: nothing passes.
            None => false,
        };
        if !own {
            return false;
        }
    }
    true
}

/// The path to a member in a word, from how the node describes its route: on our
/// network, straight to its address, over the media socket, or through the rendezvous
/// server.
fn path_name(route: &str) -> &'static str {
    if route.ends_with("(rendezvous)") {
        return "rendezvous";
    }
    if route.starts_with("via ") {
        return "via";
    }
    let (address, udp) = match route.strip_suffix(" (udp)") {
        Some(a) => (a, true),
        None => (route, false),
    };
    match address.parse::<SocketAddr>() {
        Ok(a) if aw_transport::nat::is_local_network(a.ip()) => "lan",
        // Over IPv6 there is no router in the way: straight there, whatever the socket.
        Ok(a) if udp && a.is_ipv4() => "udp",
        Ok(_) => "direct",
        Err(_) => "direct",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Messages that wait for someone are kept between runs, wait once however often
    /// they are put in, and are told apart by room.
    #[test]
    fn waiting_messages_are_kept_between_runs_and_told_apart_by_room() {
        let dir = std::env::temp_dir().join(format!("aw-outbox-{}", hex(&crypto::random::<8>())));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("outbox.bin");
        let (ana, kai) = ("0123456789abcdef", "fedcba9876543210");
        let msg =
            |id: &str, room: &str| json!({ "t": "msg", "message": { "id": id, "room": room } });
        let mut outbox = Outbox::load(&path);
        assert!(outbox.peers().is_empty());
        outbox.push(ana, msg("m1", "g1/t1"));
        outbox.push(ana, msg("m1", "g1/t1"));
        outbox.push(ana, msg("m2", "dm/x-y"));
        outbox.push(kai, msg("m1", "g1/t1"));
        assert_eq!(outbox.waiting(ana), 2, "the same message waits once");
        assert_eq!(
            outbox.ids_in(ana, "g1/t1"),
            HashSet::from(["m1".to_string()])
        );
        assert_eq!(
            outbox.ids_in(ana, "dm/x-y"),
            HashSet::from(["m2".to_string()])
        );
        assert!(outbox.ids_in(kai, "dm/x-y").is_empty());
        outbox.save(&path);
        // The next run finds them again; what is not a chat message, or is filed
        // under something that is no ID, is left out.
        let mut again = Outbox::load(&path);
        assert_eq!(again.waiting(ana), 2);
        assert_eq!(again.waiting(kai), 1);
        again.got(ana, &["m1".to_string()]);
        assert_eq!(again.waiting(ana), 1);
        again.save(&path);
        assert_eq!(Outbox::load(&path).waiting(ana), 1);
        std::fs::write(
            &path,
            aw_social::crypto::protect(&serde_json::to_vec(&json!({ "not an id": [msg("m9", "g1/t1")], ana: [{ "t": "presence" }, msg("m3", "g1/t1")] })).unwrap()).unwrap(),
        )
        .unwrap();
        let odd = Outbox::load(&path);
        assert_eq!(odd.peers(), vec![ana.to_string()]);
        assert_eq!(odd.waiting(ana), 1);
        std::fs::write(&path, b"not json").unwrap();
        assert!(Outbox::load(&path).peers().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_punch_knocks_on_the_next_ports_only_on_the_internet() {
        let reach = Reach {
            addresses: Vec::new(),
            rendezvous: None,
            media: vec!["192.168.1.5:47800".into(), "203.0.113.7:47800".into()],
            relays: Vec::new(),
        };
        let ways = spray(&reach, false);
        assert_eq!(ways.len(), 1 + 1 + PORT_SPRAY as usize);
        assert_eq!(ways[0], Way::Udp("192.168.1.5:47800".parse().unwrap()));
        assert_eq!(ways[1], Way::Udp("203.0.113.7:47800".parse().unwrap()));
        assert_eq!(ways[2], Way::Udp("203.0.113.7:47801".parse().unwrap()));
        assert_eq!(
            ways.last(),
            Some(&Way::Udp(
                format!("203.0.113.7:{}", 47800 + PORT_SPRAY)
                    .parse()
                    .unwrap()
            ))
        );
        // Only the first public IPv4 address is sprayed, nothing twice, IPv6 only with
        // IPv6 of our own, and never more than the limit.
        let many = Reach {
            addresses: Vec::new(),
            rendezvous: None,
            media: vec![
                "203.0.113.7:47800".into(),
                "203.0.113.7:47802".into(),
                "[2001:db8::1]:47800".into(),
                "198.51.100.2:1".into(),
            ],
            relays: Vec::new(),
        };
        let ways = spray(&many, false);
        assert!(ways.len() <= MAX_PUNCH_WAYS, "{ways:?}");
        assert!(!ways.iter().any(|w| matches!(w, Way::Udp(a) if a.is_ipv6())));
        let mut seen = ways.clone();
        seen.sort_by_key(|w| w.to_string());
        seen.dedup();
        assert_eq!(seen.len(), ways.len(), "nothing twice");
        assert!(
            spray(&many, true)
                .iter()
                .any(|w| matches!(w, Way::Udp(a) if a.is_ipv6()))
        );
    }

    #[test]
    fn a_punch_is_passed_on_only_for_the_askers_own_addresses() {
        let own: Vec<IpAddr> = vec!["203.0.113.7".parse().unwrap()];
        let mine = Reach {
            addresses: vec!["192.168.1.5:47800".into()],
            rendezvous: None,
            media: vec!["192.168.1.5:47800".into(), "203.0.113.7:47800".into()],
            relays: Vec::new(),
        };
        let from_outside: Option<IpAddr> = Some("203.0.113.7".parse().unwrap());
        let from_lan: Option<IpAddr> = Some("192.168.1.9".parse().unwrap());
        assert!(public_addresses_are_own(&mine, from_outside, &[]));
        assert!(public_addresses_are_own(&mine, from_lan, &own));
        assert!(!public_addresses_are_own(&mine, from_lan, &[]));
        assert!(!public_addresses_are_own(&mine, None, &own));
        let victim = Reach {
            addresses: Vec::new(),
            rendezvous: None,
            media: vec!["198.51.100.2:47800".into()],
            relays: Vec::new(),
        };
        assert!(!public_addresses_are_own(&victim, from_outside, &own));
        // IPv6 and private addresses are not what this guards.
        let v6 = Reach {
            addresses: Vec::new(),
            rendezvous: None,
            media: vec!["[2001:db8::1]:47800".into(), "10.0.0.5:47800".into()],
            relays: Vec::new(),
        };
        assert!(public_addresses_are_own(&v6, from_outside, &[]));
    }

    #[test]
    fn the_path_to_a_member_is_named_from_its_route() {
        assert_eq!(path_name("192.168.1.5:47800"), "lan");
        assert_eq!(path_name("192.168.1.5:47800 (udp)"), "lan");
        assert_eq!(path_name("203.0.113.7:47800"), "direct");
        assert_eq!(path_name("203.0.113.7:47800 (udp)"), "udp");
        assert_eq!(path_name("rdv.example.com (rendezvous)"), "rendezvous");
        assert_eq!(path_name("via 0123456789abcdef"), "via");
        assert_eq!(path_name("[2001:db8::1]:47800"), "direct");
        assert_eq!(path_name("[2001:db8::1]:47800 (udp)"), "direct");
    }

    /// A second copy of the app gets the next profile: the first is claimed for this run.
    #[test]
    fn a_profile_is_claimed_by_one_copy_only() {
        let name = format!("test-{}", aw_social::identity::random_id());
        assert!(claim(&name));
        assert!(!claim(&name));
    }

    /// A call signal is passed to the page only from someone who belongs in the room it
    /// names: a group's room from that group's members, a private room from the other
    /// friend, a tunnel room from anyone in a group with us.
    #[test]
    fn call_signals_are_taken_only_from_those_in_the_room() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let c = Identity::generate().unwrap();
        let member = |id: &Identity| Member {
            id: id.id().to_string(),
            keys: id.keys().clone(),
            name: "Someone".into(),
            left: false,
            by: String::new(),
            at: 0,
            reach: Reach::default(),
            reach_ms: 0.0,
            record: None,
        };
        let mut g = Group::new("Crew", &a, &member(&a));
        assert!(g.add_member(&member(&b), &a));
        assert!(g.add_member(&member(&c), &a));
        assert!(g.kick(c.id(), &a));
        let mut groups = BTreeMap::new();
        groups.insert(g.id.clone(), g.clone());
        let (me, peer, gone) = (a.id(), b.id(), c.id());
        let room = format!("{}/general", g.id);
        assert!(rtc_room_allowed(&groups, me, peer, &room));
        assert!(
            !rtc_room_allowed(&groups, me, gone, &room),
            "left the group"
        );
        assert!(!rtc_room_allowed(&groups, me, peer, "other/general"));
        assert!(!rtc_room_allowed(&groups, me, me, &room));
        let dm = chat::dm_room(me, peer);
        assert!(rtc_room_allowed(&groups, me, peer, &dm));
        assert!(!rtc_room_allowed(&groups, me, gone, &dm), "not their room");
        assert!(!rtc_room_allowed(
            &groups,
            me,
            peer,
            &chat::dm_room(peer, gone)
        ));
        assert!(!rtc_room_allowed(&groups, me, peer, "dm/nonsense"));
        assert!(rtc_room_allowed(&groups, me, peer, "tunnel:abc"));
        assert!(
            !rtc_room_allowed(&groups, me, gone, "tunnel:abc"),
            "no group in common"
        );
        assert!(!rtc_room_allowed(&groups, me, peer, "nonsense"));
    }

    #[test]
    fn llm_commands_are_found_only_at_the_start() {
        assert_eq!(chat::dm_room("b", "a"), "dm/a-b");
        assert!(crate::llm::command_in("hello /claude hi").is_none());
    }

    /// What another member says a file is called and is gets cleaned for the page,
    /// while the message itself stays as it was signed.
    #[test]
    fn files_from_others_are_shown_with_clean_names_and_types() {
        assert_eq!(clean_mime("image/PNG", "x"), "image/png");
        assert_eq!(clean_mime("text/html; charset=x", "a.txt"), "text/plain");
        assert_eq!(clean_mime("", "a.zip"), "application/zip");
        assert_eq!(clean_mime("no-slash", "a.bin"), "application/octet-stream");
        let me = Identity::generate().unwrap();
        let m = Message::new(
            &me,
            "dm/a-b",
            Body::Files {
                text: String::new(),
                files: vec![chat::Attached {
                    name: "evil\u{7}\\..\\x".repeat(20),
                    size: 1,
                    mime: "<script>".into(),
                    hash: "a".repeat(64),
                    thumb: None,
                }],
            },
            None,
        );
        let keys = me.keys().clone();
        let shown = for_page(m.clone());
        if let Body::Files { files, .. } = &shown.body {
            let (name, mime) = (&files[0].name, &files[0].mime);
            assert!(name.chars().count() <= 120 && !name.contains('\\') && !name.contains('\u{7}'));
            assert_eq!(mime, "application/octet-stream");
        } else {
            panic!("still a file");
        }
        // The shown copy no longer matches its signature; the stored one does.
        assert!(m.verify(&keys));
        assert!(!shown.verify(&keys));
    }
}
