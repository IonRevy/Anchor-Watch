//! A node: every running Anchor Watch is one, a server and a client at once.
//!
//! It serves its own channels (each source its owner makes available) and passes on
//! channels it watches for the other members of its group (relaying), all from one
//! WebRTC host ([`RtcHost`]) on one media socket. Its signaling server answers channel
//! joins and the group's requests (`aw_proto::node`).
//!
//! Members: the app keeps friends and groups (`aw-social`) and tells the node whom to
//! link ([`Node::link_peer_reached`]), each one it reached with a sealed message. No
//! member learns of another through this node, and a code alone links no one. Every
//! member is polled every [`POLL_EVERY`]; the poll's round trip says how far away it
//! is, its status what it offers.
//!
//! Watching ([`Node::watch`]): a channel comes from its streamer while the streamer has a
//! free direct slot, or from a member already watching it, whichever is nearer to the
//! streamer's capture (the member's own latency from it plus half the way to the member).
//! What a node receives it hands on to its own viewers of that channel unchanged, so the
//! streamer sends each channel fewer times. A dedicated stream comes from the streamer
//! whatever its slots.
//!
//! Internet: the router can be asked to forward the ports (`nat`) and the code
//! registered on a rendezvous server (`route`); signaling answers requests from outside
//! the LAN only with the code, and an address that keeps guessing codes is turned away
//! for a while.
//!
//! Who is asking: a node ID is public (it is announced on the LAN), so a member's
//! requests carry a token as well. The node makes one up for each member the app links
//! ([`Node::token_for`]); the app hands it over inside a sealed message only that member
//! can read, and takes the member's token for us the same way
//! ([`Node::link_peer_reached`]). Each request a member sends names the member and
//! shows the token it was given; a request naming a member without its token is turned
//! away, and one naming nobody is a stranger who knows the code, who sees only what is
//! shared with everyone.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use aw_proto::node::{
    BiteAsk, Blob, ChannelInfo, ChannelKind, NodeAsk, NodeCard, NodeStatus, RELAY_KEY_BASE,
    RelayInfo, SoundCard, SoundPlay, ThumbAsk, is_node_id, is_node_token,
};
use aw_proto::{
    Control, HostInfo, JoinResponse, PROTOCOL_VERSION, Refusal, RefusalReason, StreamState,
};
use serde::Serialize;
use str0m::change::SdpOffer;

use crate::code::{self, JoinCode};
use crate::discovery::Advertiser;
use crate::host::{
    AudioFrame, ChannelLimit, Joining, MediaSender, RtcHost, VideoFrame, ViewerStatus,
};
use crate::nat::{self, PortMap, Routers, Verdict};
use crate::relay::RelayConfig;
use crate::route::{Forward, Rendezvous, RendezvousHost, RendezvousStatus, Route};
use crate::rtc;
use crate::signal::{self, SignalError, SignalReply, SignalRequest, SignalServer, epoch_ms};
use crate::viewer::{
    ChannelTarget, EndReason, Joined, Reroute, WatchConfig, WatchEvent, WatchSession, WatchStats,
};
use aw_turn::embedded;
use aw_turn::server::PeerPolicy;

/// How often each member is asked for its status.
pub const POLL_EVERY: Duration = Duration::from_secs(2);
/// Every this many polls, a knock goes to every member's media socket on the internet
/// (about every 14 s: routers forget a UDP mapping after half a minute or so).
const KNOCK_EVERY_ROUNDS: u32 = 7;
const POLL_TIMEOUT: Duration = Duration::from_millis(1500);
/// A member not heard from this long shows as away.
const AWAY_AFTER: Duration = Duration::from_secs(10);
/// And this long, it is left alone: no more polls and no more knocks go to it until the
/// app reaches it again ([`Node::link_peer_reached`], with the way that answered) or a
/// request of its own arrives.
const QUIET_AFTER: Duration = Duration::from_secs(120);
/// The relay run for friends ("Help friends connect"): this many friends at once (one
/// forwarded UDP port each), credentials good for this long, and this many bytes per
/// second in all unless the user set otherwise (8 Mbit/s).
const RELAY_POOL: usize = 8;
const RELAY_CREDENTIALS_TTL: Duration = Duration::from_secs(2 * 3600);
const RELAY_REALM: &str = "anchorwatch";
const DEFAULT_RELAY_CAP: u64 = 1_000_000;

/// A relay at most this much further away than the streamer still wins, so the streamer
/// sends fewer copies.
const PREFER_RELAY_MS: f64 = 2.0;
/// The most addresses (of each kind) kept from the card a member tells in its status.
const MAX_CARD_ADDRESSES: usize = 8;
/// How many joins may wait for that word at once; the rest are answered at once.
const MAX_ROOM_WAITERS: usize = 4;
/// How long a join waits for word that the joiner is in the voice channel: it says so
/// to everyone as it comes in and asks to watch right after, and the two can cross.
const ROOM_WORD_WAIT: Duration = Duration::from_millis(1500);
/// The waits before each try of a first watch (see [`Node::watch`]).
const FIRST_TRIES: [Duration; 4] = [
    Duration::ZERO,
    Duration::from_millis(600),
    Duration::from_millis(1300),
    Duration::from_millis(2500),
];

/// How long a burst of rejoins goes on before a dedicated stream is asked for.
const DEDICATED_AFTER: Duration = Duration::from_secs(4);

/// What a member's round trip counts as while it has not been measured: far away.
const UNKNOWN_RTT_MS: f64 = 1000.0;

/// How long a node that passes a channel on may be without it before its own viewers are
/// told to find another way. Shorter, and a blip scatters them; longer, and they look at
/// a still picture while others could serve them.
const SEND_ON_AFTER: Duration = Duration::from_secs(2);

/// Moving to a nearer node while watching (see [`Reorder`]): another node has to be at
/// least this much nearer to the capture than the one the channel comes from now. A move
/// is a short break in the picture, so a few milliseconds are not worth one, and two
/// nodes about as near as each other never trade places.
pub const REORDER_GAIN_MS: f64 = 25.0;
/// ...and has to have been that much nearer for this long, on every look in between.
const REORDER_HOLD: Duration = Duration::from_secs(20);
/// No such move for this long after the watch began, moved, or lost its way and found it
/// again: what is measured needs the time to settle, and so does the picture.
const REORDER_REST: Duration = Duration::from_secs(60);

/// The owner's event handler, shared by every try of a first watch.
type SharedSink = Arc<Mutex<Box<dyn FnMut(WatchEvent) + Send>>>;

pub struct NodeConfig {
    /// Random, kept across restarts: 16 lowercase hex digits ([`new_node_id`]).
    pub id: String,
    pub name: String,
    pub code: JoinCode,
    /// Tried first for signaling and media; any free port is used if it is taken.
    pub preferred_port: u16,
    /// Sessions straight from this node, over all channels it serves.
    pub max_viewers: usize,
    /// Announce on the LAN with mDNS.
    pub advertise: bool,
    /// Let members on the internet in from the start (see [`Node::set_internet`]).
    pub internet: bool,
    /// With `internet`, ask the router to forward our ports. Tests turn it off.
    pub forward_ports: bool,
    /// With `internet`, register the code on this rendezvous server, and use its relay.
    pub rendezvous: Option<String>,
    /// Offer viewers from other networks only the relayed address (testing the relay).
    pub relay_only: bool,
    /// Asked for the address the internet sees (`nat::stun::DEFAULT_SERVERS`).
    pub stun_servers: Vec<String>,
    /// How many others it passes each channel it watches on to.
    pub relay_slots: u32,
    /// Also open the media socket, and answer signaling, on this PC's IPv6 address on
    /// the internet, when it has one: two such PCs reach each other with no router in
    /// the way. Off in tests.
    pub ipv6: bool,
}

/// How the app reached a member: over its signaling port (TCP) or its media socket
/// (UDP), at this address, or through a friend both reach (see [`Forward`]).
#[derive(Clone)]
pub enum Reached {
    Tcp(SocketAddr),
    Udp(SocketAddr),
    Via(Arc<dyn Forward>),
}

impl std::fmt::Debug for Reached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Reached::Tcp(a) => write!(f, "Tcp({a})"),
            Reached::Udp(a) => write!(f, "Udp({a})"),
            Reached::Via(v) => write!(f, "Via({})", v.describe()),
        }
    }
}

/// The relay run for friends: whether it runs, and who uses it.
#[derive(Debug, Clone)]
pub struct RelayStatus {
    /// Whether it runs right now.
    pub eligible: bool,
    /// Why not, in a sentence, when "Help friends connect" is on and it does not run.
    pub why: String,
    /// Where friends reach it (the media socket's address on the internet).
    pub address: Option<SocketAddr>,
    /// How many friends can use it at once.
    pub slots: usize,
    pub cap_bytes_per_second: u64,
    pub users: Vec<embedded::Usage>,
}

/// Where a sealed peer message came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerFrom {
    pub ip: Option<IpAddr>,
    /// Passed on by the rendezvous server.
    pub rendezvous: bool,
    /// Passed on by this friend (its ID), who reaches both sides: the sender could not
    /// reach us any other way, and the address it came from is the friend's.
    pub via: Option<String>,
    /// It came over the media socket, from this address: answers to it get back through
    /// the sender's router, and so do requests of ours for as long as the sender keeps
    /// that way open.
    pub udp: Option<SocketAddr>,
}

/// The app's answer to a sealed peer message (`aw-social` opens it).
pub type PeerHandler =
    Arc<dyn Fn(serde_json::Value, PeerFrom) -> Result<serde_json::Value, Refusal> + Send + Sync>;

/// A new node ID: 16 random lowercase hex digits.
pub fn new_node_id() -> String {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("the OS random number generator failed");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// One of this node's own channels, as its owner describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct OwnChannel {
    pub id: u32,
    pub name: String,
    pub kind: ChannelKind,
    pub state: StreamState,
    /// How many may get it straight from this node without asking for a dedicated
    /// stream; the rest get it through them.
    pub direct_slots: u32,
    /// The group it is shared with: only that group's members see and join it (see
    /// [`Node::set_scopes`]). None: every member.
    pub scope: Option<String>,
}

/// What the node tells its owner, on the poller's or the signaling server's thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeEvent {
    /// The group's members, or what they offer, changed.
    Members,
    /// A member played one of its sound bites.
    /// `intro`: as its intro, on joining a voice channel.
    Sound { from: String, id: String, age: u8, intro: bool },
}

/// A member of the group as the node sees it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberView {
    pub card: NodeCard,
    /// Heard from within the last few seconds.
    pub online: bool,
    /// The quickest of the last few polls: about two network round trips (connecting,
    /// then asking).
    pub rtt_ms: Option<f64>,
    pub status: Option<NodeStatus>,
    /// How it is reached: its address, or the rendezvous server.
    pub route: Option<String>,
    /// Our requests to it are answered (we reach it).
    pub answers: bool,
    /// Its sealed messages reach us (it reaches us). One without the other means a
    /// router in the way on one side.
    pub heard: bool,
}

/// Which channel to watch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchRequest {
    pub streamer: String,
    pub channel: u32,
    /// Straight from the streamer, whatever its slots.
    pub dedicated: bool,
}

/// Where a signaling request came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// The node's own signaling server: the LAN, a link, a forwarded port.
    Direct,
    /// Passed on by the rendezvous server.
    Rendezvous,
    /// Over the media socket (`udpsig`): from the LAN or from the internet, as the
    /// address says.
    Udp,
    /// Passed on by a friend of the sender's and ours (the app's forwarding): from the
    /// internet, from an address nobody knows.
    Forwarded,
}

/// Whether members on the internet can reach the node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InternetStatus {
    Off,
    /// Asking the router and a STUN server: a few seconds.
    Opening,
    Done(Verdict),
}

/// What turning the internet off leaves to remove: the forwards and the registration.
type Teardown = (Option<PortMap>, Option<RendezvousHost>);

struct Internet {
    on: bool,
    /// Of the port forwards.
    status: InternetStatus,
    rendezvous: Option<RendezvousHost>,
    /// The router's forwards, kept while viewers may use them.
    ports: Option<PortMap>,
    /// Bumped by every switch on or off, so a slow answer for an old switch is dropped.
    generation: u64,
}

/// Codes guessed wrong from one address outside the LAN, within `GUESS_WINDOW`. With 729
/// million codes, ten tries per ten minutes makes guessing one hopeless. Requests that
/// arrive without an address (a rendezvous server that does not pass it on) share one
/// count with a limit ten times higher: a guesser is still stopped, but a few wrong codes
/// from strangers do not shut every member out.
const MAX_GUESSES: u32 = 10;
const MAX_GUESSES_WITHOUT_ADDRESS: u32 = 100;
const GUESS_WINDOW: Duration = Duration::from_secs(600);
/// Addresses remembered for guessing at once.
const MAX_GUESSERS: usize = 4096;
/// Requests from one address on the internet answered per [`REQUEST_WINDOW`], with and
/// without an address: a stop for a flood from one source, member or stranger, high
/// enough that a file's pieces (256 KB each, one request per piece) and several
/// friends behind one shared address stay under it. What fails to prove itself (a
/// wrong token, a sealed message that is not from who it says) counts as a wrong code
/// instead, which stops much sooner.
const MAX_REQUESTS: u32 = 2000;
const MAX_REQUESTS_WITHOUT_ADDRESS: u32 = 5000;
const REQUEST_WINDOW: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Guesses {
    /// By address; None for requests that came without one.
    by_address: HashMap<Option<IpAddr>, (u32, Instant)>,
    /// Requests from each address in its current window, and when the window began.
    requests: HashMap<Option<IpAddr>, (u32, Instant)>,
}

impl Guesses {
    /// What guesses are counted by: the address, or for IPv6 its /64, since one home
    /// has a whole /64 to pick addresses from.
    fn key(ip: Option<IpAddr>) -> Option<IpAddr> {
        match ip {
            Some(IpAddr::V6(v6)) => {
                let s = v6.segments();
                Some(IpAddr::V6(std::net::Ipv6Addr::new(
                    s[0], s[1], s[2], s[3], 0, 0, 0, 0,
                )))
            }
            other => other,
        }
    }

    fn blocked(&mut self, ip: Option<IpAddr>) -> bool {
        let ip = Self::key(ip);
        self.by_address
            .retain(|_, (_, since)| since.elapsed() < GUESS_WINDOW);
        let limit = if ip.is_some() {
            MAX_GUESSES
        } else {
            MAX_GUESSES_WITHOUT_ADDRESS
        };
        self.by_address
            .get(&ip)
            .is_some_and(|(count, _)| *count >= limit)
    }

    /// Counts one more request from `ip` and says whether it is over its budget.
    fn too_many(&mut self, ip: Option<IpAddr>) -> bool {
        let ip = Self::key(ip);
        let now = Instant::now();
        if self.requests.len() >= MAX_GUESSERS {
            self.requests
                .retain(|_, (_, since)| now.duration_since(*since) < REQUEST_WINDOW);
            if self.requests.len() >= MAX_GUESSERS
                && let Some(oldest) = self
                    .requests
                    .iter()
                    .min_by_key(|(_, (_, since))| *since)
                    .map(|(ip, _)| *ip)
            {
                self.requests.remove(&oldest);
            }
        }
        let entry = self.requests.entry(ip).or_insert((0, now));
        if now.duration_since(entry.1) >= REQUEST_WINDOW {
            *entry = (0, now);
        }
        entry.0 += 1;
        let limit = if ip.is_some() {
            MAX_REQUESTS
        } else {
            MAX_REQUESTS_WITHOUT_ADDRESS
        };
        entry.0 > limit
    }

    fn wrong(&mut self, ip: Option<IpAddr>) {
        let ip = Self::key(ip);
        // Over UDP a wrong code can come with any return address, so the table is
        // bounded: past the limit the oldest entry goes.
        if self.by_address.len() >= MAX_GUESSERS
            && let Some(oldest) = self
                .by_address
                .iter()
                .min_by_key(|(_, (_, since))| *since)
                .map(|(ip, _)| *ip)
        {
            self.by_address.remove(&oldest);
        }
        let entry = self.by_address.entry(ip).or_insert((0, Instant::now()));
        entry.0 += 1;
    }
}

struct ChannelEntry {
    own: OwnChannel,
    thumb: Option<Arc<Vec<u8>>>,
    thumb_version: u32,
}

/// A channel this node receives for another and can pass on.
struct RelayEntry {
    streamer: String,
    channel: u32,
    /// The streamer's group for it: passed on only to that group's members.
    scope: Option<String>,
    parent: String,
    state: StreamState,
    /// Capture to arrival here, recent frames.
    latency: VecDeque<f64>,
    /// Our own way to it dropped and is being made again: since when. Nobody is told we
    /// have room for them meanwhile.
    down: Option<Instant>,
    /// Our viewers were told to find another way, this time it is down.
    sent_on: bool,
}

impl RelayEntry {
    fn latency_ms(&self) -> f64 {
        let mut v: Vec<f64> = self.latency.iter().copied().collect();
        if v.is_empty() {
            return 0.0;
        }
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    }
}

struct Member {
    card: NodeCard,
    /// The route that answered last.
    route: Option<Route>,
    status: Option<NodeStatus>,
    rtt: VecDeque<f64>,
    last_ok: Option<Instant>,
    /// When our poll of it last answered, and when a sealed message from it last
    /// arrived: together they say who can reach whom.
    answered: Option<Instant>,
    heard: Option<Instant>,
    added: Instant,
    /// The token it gave us, shown with every request we send it. (The one we gave it is
    /// in `Shared::issued`.)
    token: Option<String>,
}

impl Member {
    fn new(card: NodeCard) -> Self {
        Self {
            card,
            route: None,
            status: None,
            rtt: VecDeque::new(),
            last_ok: None,
            answered: None,
            heard: None,
            added: Instant::now(),
            token: None,
        }
    }

    fn online(&self) -> bool {
        self.last_ok.is_some_and(|t| t.elapsed() < AWAY_AFTER)
    }

    /// Not heard from for a long while: left alone (see [`QUIET_AFTER`]).
    fn stale(&self) -> bool {
        self.last_ok.unwrap_or(self.added).elapsed() >= QUIET_AFTER
    }

    fn rtt_ms(&self) -> Option<f64> {
        self.rtt.iter().copied().reduce(f64::min)
    }
}

type OnEvent = Arc<dyn Fn(NodeEvent) + Send + Sync>;

/// Who a request is from, once what it says about itself is checked.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asker {
    /// A linked member that showed the token we gave it.
    Member(String),
    /// Nobody we know: someone who has the code, and nothing more.
    Stranger,
    /// A linked member that showed no token. Every request needs the token, so this is
    /// turned away like an impostor, with a message that says what to do about it.
    Unproven(String),
    /// Named a member, or this node itself, with a wrong token or one we never gave.
    Impostor,
}

/// A new member token: 16 random bytes as hex.
fn new_token() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the OS random number generator failed");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether two tokens are the same, taking the same time whether they differ in the
/// first character or the last, so timing a request gives nothing away.
fn same_token(given: &str, ours: &str) -> bool {
    let (a, b) = (given.as_bytes(), ours.as_bytes());
    let mut differs = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (
            a.get(i).copied().unwrap_or(0),
            b.get(i).copied().unwrap_or(0),
        );
        differs |= (x ^ y) as usize;
    }
    differs == 0
}

/// What the signaling handlers, the poller and the watchers share.
struct Shared {
    id: String,
    name: Mutex<String>,
    /// What the status says of HEVC: shown here, and shared from here with what.
    hevc: Mutex<(bool, Option<String>)>,
    code: JoinCode,
    rtc: Arc<RtcHost>,
    relay_slots: u32,
    /// Where the signaling server answers on the LAN.
    address: Mutex<SocketAddr>,
    /// And on IPv6, when the PC has an address on the internet (no router in the way).
    address6: Mutex<Option<SocketAddr>>,
    /// And on the internet, while the router forwards it (or where a forward made by
    /// hand on the router would reach it, when the router would not).
    public_signal: Mutex<Option<SocketAddr>>,
    /// The rendezvous server's URL and client, when one is set.
    rendezvous: Mutex<Option<(String, Arc<Rendezvous>)>>,
    /// The rendezvous server's relay, while the code is registered there, and a
    /// friend's relay the app holds credentials for: the host and our viewers take a
    /// relayed address on the first of them that is set.
    rendezvous_relay: Mutex<Option<RelayConfig>>,
    friend_relay: Mutex<Option<RelayConfig>>,
    /// Offer viewers nothing but the relayed address (testing a relay).
    relay_only: bool,
    /// The relay run for friends: what signs its credentials, its cap, and where it is
    /// reached while it runs.
    relay_secret: Vec<u8>,
    relay_cap: AtomicU64,
    relay_address: Mutex<Option<SocketAddr>>,
    channels: Mutex<Vec<ChannelEntry>>,
    relays: Mutex<HashMap<u32, RelayEntry>>,
    sounds: Mutex<Vec<(SoundCard, Arc<Vec<u8>>)>>,
    /// Who took a copy of one of our bites in the last ten seconds.
    copies: aw_proto::limit::Downloads,
    members: Mutex<HashMap<String, Member>>,
    /// The token we gave each peer the app introduced us to, by its ID: what it must show
    /// with its requests. Made when the app first asks for it, kept for this run.
    issued: Mutex<HashMap<String, String>>,
    on_event: OnEvent,
    ended: AtomicBool,
    next_key: AtomicU32,
    /// What is being watched here, by its key: looked at after every round of polls, to
    /// move a watch to a nearer node when one has been nearer for a while.
    watches: Mutex<HashMap<u32, Reorder>>,
    stun_servers: Vec<String>,
    /// Wakes the poller early (someone just joined).
    poll_now: (Mutex<bool>, Condvar),
    stop: AtomicBool,
    peer_handler: Mutex<Option<PeerHandler>>,
    /// Each group's members: who may see the channels scoped to it.
    scopes: Mutex<HashMap<String, std::collections::HashSet<String>>>,
    /// Who is in each voice channel or call now: who may watch what is shared there.
    rooms: Mutex<HashMap<String, std::collections::HashSet<String>>>,
    /// Joins waiting for word that their joiner is in the voice channel.
    room_waiters: std::sync::atomic::AtomicUsize,
}

impl Shared {
    /// Starts the relay for friends on the media socket, reached at `control` (its
    /// address on the internet), with the pool sockets the router forwarded (`reached`
    /// names each by its port on this PC); the rest of `pool` is dropped.
    fn start_relay(
        &self,
        control: SocketAddr,
        pool: Vec<UdpSocket>,
        reached: &[(u16, SocketAddr)],
    ) {
        let pool: Vec<embedded::PoolPort> = pool
            .into_iter()
            .filter_map(|socket| {
                let port = socket.local_addr().ok()?.port();
                let (_, reached_at) = reached.iter().find(|(p, _)| *p == port)?;
                Some(embedded::PoolPort {
                    socket,
                    reached_at: *reached_at,
                })
            })
            .collect();
        if pool.is_empty() {
            eprintln!("relay: the router forwarded none of the relay's ports; not relaying");
            return;
        }
        let seats = pool.len();
        let config = embedded::Config {
            secret: self.relay_secret.clone(),
            realm: RELAY_REALM.into(),
            control,
            // Only addresses on the internet, never the LAN behind this router: a
            // friend's credentials must not reach what is next to this PC. Tests on
            // one PC (relaying to loopback) need the other.
            peers: if self.relay_only && cfg!(debug_assertions) {
                PeerPolicy::Any
            } else {
                PeerPolicy::InternetOnly
            },
            cap_bytes_per_second: Some(self.relay_cap.load(Ordering::Relaxed)),
        };
        match self.rtc.start_relay_server(config, pool) {
            Ok(()) => {
                *self.relay_address.lock().unwrap() = Some(control);
                eprintln!("relay: helping friends connect at {control} ({seats} at once)");
            }
            Err(e) => eprintln!("relay: could not start: {e}"),
        }
    }

    fn stop_relay(&self) {
        if self.relay_address.lock().unwrap().take().is_some() {
            self.rtc.stop_relay_server();
        }
    }

    /// Gives the host the relay to use now: the rendezvous server's while registered
    /// there, else a friend's, else none.
    fn apply_relay(&self) {
        let relay = self
            .rendezvous_relay
            .lock()
            .unwrap()
            .clone()
            .or_else(|| self.friend_relay.lock().unwrap().clone());
        self.rtc.set_relay(relay, self.relay_only);
    }

    /// A request from member `id` arrived: it is heard from (and so online), whatever
    /// our own polls of it say.
    fn heard(&self, id: &str) {
        let changed = {
            let mut members = self.members.lock().unwrap();
            let Some(m) = members.get_mut(id) else {
                return;
            };
            let was_online = m.online();
            let now = Instant::now();
            m.last_ok = Some(now);
            m.heard = Some(now);
            !was_online
        };
        if changed {
            self.emit(NodeEvent::Members);
        }
    }

    /// One small datagram to every linked member's media socket on the internet, so
    /// our router keeps a way open for its datagrams whichever way our own traffic to
    /// it goes (a poll over TCP does not keep a UDP mapping alive).
    fn knock_members(&self) {
        let targets: Vec<SocketAddr> = {
            let members = self.members.lock().unwrap();
            members
                .values()
                // Not those gone quiet: nothing more goes to them until they are
                // heard from or linked again.
                .filter(|m| !m.stale())
                .flat_map(|m| m.card.media.iter())
                .filter_map(|a| a.parse::<SocketAddr>().ok())
                .filter(|a| !nat::is_local_network(a.ip()))
                .collect()
        };
        let ipv6 = self.rtc.local6().is_some();
        let udp = self.rtc.udp_signal();
        for a in targets.into_iter().filter(|a| ipv6 || a.is_ipv4()) {
            udp.knock(a);
        }
    }

    fn card(&self) -> NodeCard {
        let mut addresses = vec![self.address.lock().unwrap().to_string()];
        if let Some(public) = *self.public_signal.lock().unwrap() {
            addresses.push(public.to_string());
        }
        if let Some(v6) = *self.address6.lock().unwrap() {
            addresses.push(v6.to_string());
        }
        // The media socket: on the LAN, as the internet sees it (STUN), and as the
        // router forwards it. Each once.
        let mut media = vec![self.rtc.local().to_string()];
        for a in [
            self.rtc.reflexive(),
            self.rtc.public_media(),
            self.rtc.local6(),
        ]
        .into_iter()
        .flatten()
        {
            let a = a.to_string();
            if !media.contains(&a) {
                media.push(a);
            }
        }
        NodeCard {
            id: self.id.clone(),
            name: self.name.lock().unwrap().clone(),
            code: self.code.compact(),
            addresses,
            rendezvous: self
                .rendezvous
                .lock()
                .unwrap()
                .as_ref()
                .map(|(url, _)| url.clone()),
            media,
        }
    }

    fn emit(&self, event: NodeEvent) {
        (self.on_event)(event);
    }

    fn wake_poller(&self) {
        let (lock, cvar) = &self.poll_now;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }

    /// Whether `asker` may see a channel shared with `scope`: a group, a call between
    /// two friends, or a group's voice channel (`<group>/<channel>`), which the whole
    /// group sees.
    fn may_see(&self, scope: Option<&str>, asker: Option<&str>) -> bool {
        match scope {
            None => true,
            Some(s) => asker.is_some_and(|a| {
                let scopes = self.scopes.lock().unwrap();
                scopes
                    .get(s)
                    .or_else(|| scopes.get(s.split_once('/')?.0))
                    .is_some_and(|set| set.contains(a))
            }),
        }
    }

    /// Whether `asker` may watch a channel shared with `scope`: it may see it, and when
    /// the scope is a voice channel or a call (it has a `/`), it is in there now.
    fn may_watch(&self, scope: Option<&str>, asker: Option<&str>) -> bool {
        if !self.may_see(scope, asker) {
            return false;
        }
        match (scope.filter(|s| s.contains('/')), asker) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(room), Some(a)) => self
                .rooms
                .lock()
                .unwrap()
                .get(room)
                .is_some_and(|set| set.contains(a)),
        }
    }

    /// What the channel viewers hold seats on under `key` is shared with.
    fn scope_of_key(&self, key: u32) -> Option<String> {
        if let Some(c) = self
            .channels
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.own.id == key)
        {
            return c.own.scope.clone();
        }
        self.relays
            .lock()
            .unwrap()
            .get(&key)
            .and_then(|r| r.scope.clone())
    }

    /// Sends away every viewer that may no longer watch its channel (it left the voice
    /// channel, or the group).
    fn evict_outsiders(&self) {
        for v in self.rtc.viewers() {
            let scope = self.scope_of_key(v.channel);
            if !self.may_watch(scope.as_deref(), v.node.as_deref()) {
                eprintln!(
                    "viewer {} ({}) may no longer watch: sent away",
                    v.id, v.name
                );
                self.rtc.evict(v.id, ended_json());
            }
        }
    }

    /// Sends away every seat `node` holds (it was forgotten: blocked, say).
    fn evict_node(&self, node: &str) {
        for v in self.rtc.viewers() {
            if v.node.as_deref() == Some(node) {
                self.rtc.evict(v.id, ended_json());
            }
        }
    }

    /// The group a member's channel is shared with, as its last status said.
    fn channel_scope(&self, streamer: &str, channel: u32) -> Option<String> {
        self.members
            .lock()
            .unwrap()
            .get(streamer)?
            .status
            .as_ref()?
            .channels
            .iter()
            .find(|c| c.id == channel)?
            .scope
            .clone()
    }

    /// Who a request that says it is from `from`, showing `token`, is really from.
    fn asker(&self, from: Option<&str>, token: Option<&str>) -> Asker {
        let Some(from) = from else {
            return Asker::Stranger;
        };
        // Nobody asks us anything as ourselves.
        if from == self.id {
            return Asker::Impostor;
        }
        if !self.members.lock().unwrap().contains_key(from) {
            return Asker::Stranger;
        }
        let issued = self.issued.lock().unwrap();
        match (token, issued.get(from)) {
            (Some(given), Some(ours)) if same_token(given, ours) => Asker::Member(from.into()),
            (Some(_), _) => Asker::Impostor,
            (None, _) => Asker::Unproven(from.into()),
        }
    }

    /// The status as `asker` sees it: a member who showed its token, or None for a
    /// stranger who knows the code, who sees only what is shared with everyone.
    fn status_for(&self, asker: Option<&str>) -> NodeStatus {
        let mut status = self.status();
        status
            .channels
            .retain(|c| self.may_see(c.scope.as_deref(), asker));
        let relays = self.relays.lock().unwrap();
        status.relays.retain(|r| {
            relays
                .values()
                .find(|e| e.streamer == r.streamer && e.channel == r.channel)
                .is_none_or(|e| self.may_see(e.scope.as_deref(), asker))
        });
        status
    }

    fn status(&self) -> NodeStatus {
        let viewers = self.rtc.viewers();
        let seats = |key: u32| -> (u32, u32) {
            let on: Vec<&ViewerStatus> = viewers.iter().filter(|v| v.channel == key).collect();
            (
                on.len() as u32,
                on.iter().filter(|v| v.dedicated).count() as u32,
            )
        };
        let channels = self
            .channels
            .lock()
            .unwrap()
            .iter()
            .map(|c| {
                let (direct, dedicated) = seats(c.own.id);
                ChannelInfo {
                    id: c.own.id,
                    name: c.own.name.clone(),
                    kind: c.own.kind,
                    state: c.own.state.clone(),
                    thumb: c.thumb_version,
                    direct,
                    direct_slots: c.own.direct_slots,
                    dedicated,
                    scope: c.own.scope.clone(),
                }
            })
            .collect();
        let slots = self.relay_slots;
        let relays = self
            .relays
            .lock()
            .unwrap()
            .iter()
            .map(|(&key, r)| {
                let (children, _) = seats(key);
                RelayInfo {
                    streamer: r.streamer.clone(),
                    channel: r.channel,
                    parent: r.parent.clone(),
                    latency_ms: r.latency_ms(),
                    children,
                    // None while our own way to it is down: nobody should join here now.
                    free: if r.down.is_some() { 0 } else { slots.saturating_sub(children) },
                }
            })
            .collect();
        let (shows_hevc, shares_hevc) = self.hevc.lock().unwrap().clone();
        NodeStatus {
            version: PROTOCOL_VERSION,
            node: self.card(),
            channels,
            relays,
            shows_hevc,
            shares_hevc,
            sounds: self
                .sounds
                .lock()
                .unwrap()
                .iter()
                .map(|(c, _)| c.clone())
                .collect(),
            host_time_ms: epoch_ms(SystemTime::now()),
        }
    }

    /// The ways to reach a member: each address it gave, then the rendezvous server if
    /// it is on ours. (Never a server only the member named: that would let a member
    /// send us anywhere.)
    fn routes_for(&self, card: &NodeCard) -> Vec<Route> {
        // IPv6 addresses only when this PC has IPv6 itself.
        let ipv6 = self.rtc.local6().is_some();
        let mut routes: Vec<Route> = card
            .addresses
            .iter()
            .filter_map(|a| a.parse::<SocketAddr>().ok())
            .filter(|a| ipv6 || a.is_ipv4())
            .map(Route::Direct)
            .collect();
        // Its media socket, over ours: the way in when its router forwards nothing.
        let udp = self.rtc.udp_signal();
        routes.extend(
            card.media
                .iter()
                .filter_map(|a| a.parse::<SocketAddr>().ok())
                .filter(|a| ipv6 || a.is_ipv4())
                .map(|a| Route::Udp(udp.clone(), a)),
        );
        if let Some((url, r)) = self.rendezvous.lock().unwrap().as_ref()
            && card.rendezvous.as_deref() == Some(url.as_str())
        {
            routes.push(Route::Rendezvous(r.clone()));
        }
        routes
    }

    /// A member's route: the one that answered last, else its first. With it, the
    /// member's code and the token it gave us, which go in every request to it.
    fn route_to(&self, id: &str) -> Option<(Route, JoinCode, Option<String>)> {
        let members = self.members.lock().unwrap();
        let m = members.get(id)?;
        let code: JoinCode = m.card.code.parse().ok()?;
        let route = m
            .route
            .clone()
            .or_else(|| self.routes_for(&m.card).into_iter().next())?;
        Some((route, code, m.token.clone()))
    }

    /// Adds members (or refreshes their cards). Returns whether anything changed.
    fn add_members(&self, cards: &[NodeCard]) -> bool {
        let mut members = self.members.lock().unwrap();
        let mut changed = false;
        for card in cards {
            if card.id == self.id || !is_node_id(&card.id) || card.code.parse::<JoinCode>().is_err()
            {
                continue;
            }
            match members.get_mut(&card.id) {
                Some(m) => {
                    // A member that restarted has a new code: take its new card.
                    if m.card.code != card.code {
                        m.card = card.clone();
                        m.route = None;
                        changed = true;
                    }
                }
                None => {
                    members.insert(card.id.clone(), Member::new(card.clone()));
                    changed = true;
                }
            }
        }
        changed
    }

    /// Resolves a channel asked for: one of our own by its number, or with `streamer`
    /// set to another node, a channel we pass on. The key our WebRTC host serves it
    /// under, its state, and its direct slots (None for a relayed one).
    fn resolve(
        &self,
        channel: u32,
        streamer: Option<&str>,
    ) -> Option<(u32, StreamState, Option<u32>)> {
        match streamer.filter(|s| *s != self.id) {
            None => {
                let channels = self.channels.lock().unwrap();
                let entry = channels.iter().find(|c| c.own.id == channel)?;
                Some((
                    entry.own.id,
                    entry.own.state.clone(),
                    Some(entry.own.direct_slots),
                ))
            }
            Some(streamer) => self
                .relays
                .lock()
                .unwrap()
                .iter()
                .find(|(_, r)| r.streamer == streamer && r.channel == channel)
                .map(|(&key, r)| (key, r.state.clone(), None)),
        }
    }
}

/// A running node. Dropping it ends every channel and stops serving.
pub struct Node {
    shared: Arc<Shared>,
    server: Mutex<Option<SignalServer>>,
    advertiser: Mutex<Option<Advertiser>>,
    internet: Arc<Mutex<Internet>>,
    forward_ports: bool,
    /// Whether IPv6 is used at all (see [`NodeConfig::ipv6`]).
    ipv6: bool,
    /// "Help friends connect": run a relay for friends while reachable.
    help_friends: AtomicBool,
    rendezvous_url: Mutex<Option<String>>,
    guesses: Arc<Mutex<Guesses>>,
    /// What the rendezvous server knows us by; the same across registrations, so
    /// registering again after waking or moving refreshes the one we have.
    rendezvous_secret: String,
    pub code: JoinCode,
    /// When the node last moved to a new address.
    moved: Mutex<Option<Instant>>,
    poller: Mutex<Option<JoinHandle<()>>>,
    /// Set when the LAN announcement failed: the node is then found only at the addresses
    /// its members have for it.
    pub advertise_error: Option<String>,
}

impl Node {
    pub fn start(
        config: NodeConfig,
        on_event: impl Fn(NodeEvent) + Send + Sync + 'static,
    ) -> Result<Self> {
        let ip = rtc::host_ip();
        let ip6 = config.ipv6.then(rtc::host_ip6).flatten();
        let rtc = Arc::new(RtcHost::start_dual(
            ip,
            ip6,
            config.preferred_port,
            config.max_viewers,
        )?);
        let code = config.code;
        let mut relay_secret = vec![0u8; 32];
        getrandom::fill(&mut relay_secret)
            .map_err(|e| anyhow::anyhow!("no random numbers: {e}"))?;
        let shared = Arc::new(Shared {
            id: config.id.clone(),
            name: Mutex::new(config.name.clone()),
            code,
            rtc,
            relay_slots: config.relay_slots,
            hevc: Mutex::new((false, None)),
            address: Mutex::new(SocketAddr::new(ip, 0)),
            address6: Mutex::new(None),
            public_signal: Mutex::new(None),
            rendezvous: Mutex::new(None),
            rendezvous_relay: Mutex::new(None),
            friend_relay: Mutex::new(None),
            relay_only: config.relay_only,
            relay_secret,
            relay_cap: AtomicU64::new(DEFAULT_RELAY_CAP),
            relay_address: Mutex::new(None),
            channels: Mutex::new(Vec::new()),
            relays: Mutex::new(HashMap::new()),
            sounds: Mutex::new(Vec::new()),
            copies: aw_proto::limit::Downloads::new(),
            members: Mutex::new(HashMap::new()),
            issued: Mutex::new(HashMap::new()),
            on_event: Arc::new(on_event),
            ended: AtomicBool::new(false),
            next_key: AtomicU32::new(RELAY_KEY_BASE),
            watches: Mutex::new(HashMap::new()),
            stun_servers: config.stun_servers.clone(),
            poll_now: (Mutex::new(false), Condvar::new()),
            stop: AtomicBool::new(false),
            peer_handler: Mutex::new(None),
            scopes: Mutex::new(HashMap::new()),
            rooms: Mutex::new(HashMap::new()),
            room_waiters: std::sync::atomic::AtomicUsize::new(0),
        });
        let guesses = Arc::new(Mutex::new(Guesses::default()));
        let server = SignalServer::start(
            config.preferred_port,
            handler(Origin::Direct, &shared, &guesses),
        )?;
        *shared.address.lock().unwrap() = SocketAddr::new(ip, server.port);
        if server.ipv6
            && let Some(ip6) = ip6
        {
            *shared.address6.lock().unwrap() = Some(SocketAddr::new(ip6, server.port));
        }
        // The same requests, over the media socket.
        shared.rtc.udp_signal().set_handler(Arc::new({
            let (shared, guesses) = (shared.clone(), guesses.clone());
            move |request, from: SocketAddr| {
                handle_from(
                    request,
                    Origin::Udp,
                    Some(from.ip()),
                    Some(from),
                    &shared,
                    &guesses,
                )
            }
        }));
        // Ask a STUN server where the internet sees the media socket from the start, not
        // only while friends from other networks are let in: the address goes on the
        // card, and friends behind routers reach each other there. Looking the server's
        // name up can take a while on a bad network, so not on this thread.
        {
            let rtc = shared.rtc.clone();
            let servers = config.stun_servers.clone();
            let _ = thread::Builder::new()
                .name("stun lookup".into())
                .spawn(move || {
                    if let Some(server) = first_stun_server(&servers) {
                        rtc.set_stun_server(Some(server));
                    }
                });
        }
        let (advertiser, advertise_error) = if config.advertise {
            match Advertiser::start(code, &config.name, Some(&config.id), ip, server.port) {
                Ok(a) => (Some(a), None),
                Err(e) => (None, Some(format!("{e:#}"))),
            }
        } else {
            (None, None)
        };
        let poller = {
            let shared = shared.clone();
            thread::Builder::new()
                .name("node poller".into())
                .spawn(move || poller(&shared))?
        };
        let node = Self {
            shared,
            server: Mutex::new(Some(server)),
            advertiser: Mutex::new(advertiser),
            internet: Arc::new(Mutex::new(Internet {
                on: false,
                status: InternetStatus::Off,
                rendezvous: None,
                ports: None,
                generation: 0,
            })),
            forward_ports: config.forward_ports,
            ipv6: config.ipv6,
            help_friends: AtomicBool::new(false),
            rendezvous_url: Mutex::new(None),
            guesses,
            rendezvous_secret: crate::route::new_secret()?,
            code,
            moved: Mutex::new(None),
            poller: Mutex::new(Some(poller)),
            advertise_error,
        };
        node.set_rendezvous(config.rendezvous);
        if config.internet {
            node.set_internet(true);
        }
        Ok(node)
    }

    pub fn id(&self) -> &str {
        &self.shared.id
    }

    pub fn card(&self) -> NodeCard {
        self.shared.card()
    }

    pub fn name(&self) -> String {
        self.shared.name.lock().unwrap().clone()
    }

    /// Changes the node's display name: on the LAN, for members, and in every channel.
    pub fn rename(&self, name: &str) {
        *self.shared.name.lock().unwrap() = name.to_string();
        if let Some(a) = self.advertiser.lock().unwrap().as_ref()
            && let Err(e) = a.rename(name)
        {
            eprintln!("node: {e:#}");
        }
        let channels: Vec<OwnChannel> = self
            .shared
            .channels
            .lock()
            .unwrap()
            .iter()
            .map(|c| {
                let mut own = c.own.clone();
                own.state.name = name.to_string();
                own
            })
            .collect();
        self.set_channels(channels);
    }

    /// The node's own channels from now on. Viewers of a channel no longer listed are told
    /// it ended; viewers of one whose state changed hear the new state.
    pub fn set_channels(&self, channels: Vec<OwnChannel>) {
        let mut ended = Vec::new();
        let mut changed = Vec::new();
        {
            let mut current = self.shared.channels.lock().unwrap();
            for old in current.iter() {
                if !channels.iter().any(|c| c.id == old.own.id) {
                    ended.push(old.own.id);
                }
            }
            let mut next = Vec::with_capacity(channels.len());
            for own in channels {
                let previous = current
                    .iter()
                    .position(|c| c.own.id == own.id)
                    .map(|i| current.remove(i));
                let entry = match previous {
                    Some(mut entry) => {
                        if entry.own.state != own.state {
                            changed.push((own.id, own.state.clone()));
                        }
                        entry.own = own;
                        entry
                    }
                    None => {
                        changed.push((own.id, own.state.clone()));
                        ChannelEntry {
                            own,
                            thumb: None,
                            thumb_version: 0,
                        }
                    }
                };
                next.push(entry);
            }
            *current = next;
        }
        let ended_json = serde_json::to_string(&Control::Ended).expect("serializable");
        for id in ended {
            self.shared.rtc.end_channel(id, ended_json.clone());
        }
        for (id, state) in changed {
            let control = Control::State { state };
            self.shared
                .rtc
                .broadcast(id, serde_json::to_string(&control).expect("serializable"));
        }
        // A channel may be shared with someone else now than when its viewers came.
        self.shared.evict_outsiders();
    }

    /// A new thumbnail (JPEG) for one of our channels; members see its version change and
    /// fetch it.
    pub fn set_thumbnail(&self, id: u32, jpeg: Vec<u8>) {
        let mut channels = self.shared.channels.lock().unwrap();
        if let Some(entry) = channels.iter_mut().find(|c| c.own.id == id) {
            entry.thumb = Some(Arc::new(jpeg));
            entry.thumb_version += 1;
        }
    }

    /// The node's sound board from now on: each bite's card and its file (Ogg Opus).
    pub fn set_sounds(&self, sounds: Vec<(SoundCard, Vec<u8>)>) {
        *self.shared.sounds.lock().unwrap() = sounds
            .into_iter()
            .map(|(card, bytes)| (card, Arc::new(bytes)))
            .collect();
    }

    /// Media for our own channels.
    pub fn media(&self) -> MediaSender {
        self.shared.rtc.media()
    }

    /// Uses `flag` as channel `id`'s keyframe flag: set when a viewer of the channel needs
    /// a keyframe, cleared by whatever makes its pictures (and outliving encoder restarts).
    pub fn set_keyframe_flag(&self, id: u32, flag: Arc<std::sync::atomic::AtomicBool>) {
        self.shared.rtc.set_keyframe_flag(id, flag);
    }

    /// Every session straight from this node: viewers of our channels and of channels we
    /// pass on (theirs have channel numbers from `RELAY_KEY_BASE`).
    pub fn viewers(&self) -> Vec<ViewerStatus> {
        self.shared.rtc.viewers()
    }

    /// Who answers sealed peer messages (`POST /v1/peer`): the app, which opens them.
    pub fn set_peer_handler(&self, handler: PeerHandler) {
        *self.shared.peer_handler.lock().unwrap() = Some(handler);
    }

    /// Links to a member the app vouches for (a friend or group member it reached with
    /// a sealed message): polled from now on, its channels watchable. `token` is the one
    /// the member gave us in that message: it goes in every request we send the member
    /// from now on (None, or something that is not a token, leaves the one we have).
    /// `reached` is the way the app just reached the member (its hello was answered
    /// there): that way is used from now on, instead of the first address on the card,
    /// which from another network is often not the way.
    pub fn link_peer_reached(
        &self,
        card: NodeCard,
        token: Option<String>,
        reached: Option<Reached>,
    ) {
        let mut changed = self.shared.add_members(std::slice::from_ref(&card));
        {
            let mut members = self.shared.members.lock().unwrap();
            if let Some(m) = members.get_mut(&card.id) {
                if m.card != card {
                    m.card = card;
                    m.route = None;
                    changed = true;
                }
                if let Some(token) = token.filter(|t| is_node_token(t)) {
                    m.token = Some(token);
                }
                if let Some(reached) = reached {
                    // A way through a friend does not replace a way of our own that
                    // still answers: it is for when there is none.
                    let keep = matches!(reached, Reached::Via(_))
                        && m.online()
                        && m.route
                            .as_ref()
                            .is_some_and(|r| !matches!(r, Route::Via(_)));
                    if !keep {
                        m.route = Some(match reached {
                            Reached::Tcp(a) => Route::Direct(a),
                            Reached::Udp(a) => Route::Udp(self.shared.rtc.udp_signal(), a),
                            Reached::Via(f) => Route::Via(f),
                        });
                    }
                    // Answering our hello is as good as answering a poll.
                    let now = Instant::now();
                    changed |= !m.online();
                    m.last_ok = Some(now);
                    m.answered = Some(now);
                }
            }
        }
        if changed {
            self.shared.emit(NodeEvent::Members);
        }
        self.shared.wake_poller();
    }

    /// The token `peer` must show with its requests to us, made up the first time it is
    /// asked for and kept for this run. The app sends it to the peer inside a sealed
    /// message, so nobody else learns it.
    pub fn token_for(&self, peer: &str) -> String {
        self.shared
            .issued
            .lock()
            .unwrap()
            .entry(peer.to_string())
            .or_insert_with(new_token)
            .clone()
    }

    /// A sealed message from linked member `id` just arrived: it is online, whether or
    /// not our polls reach it (a friend behind a router we cannot get through can still
    /// reach us). Its route is left as it is, since the message says nothing about how
    /// to reach it back.
    pub fn heard_from(&self, id: &str) {
        self.shared.heard(id);
    }

    /// Sends a sealed peer message straight to `address` (the node's signaling server,
    /// over TCP) and returns the answer.
    pub fn peer_call(
        &self,
        address: SocketAddr,
        body: &serde_json::Value,
        timeout: Duration,
    ) -> Result<serde_json::Value, SignalError> {
        signal::call(address, "peer", body, timeout)
    }

    /// Sends a sealed peer message over the media socket to the node whose media socket
    /// is at `address`, and returns the answer. This gets through a router that forwards
    /// nothing once that node has sent to us too (its own tries do that).
    pub fn peer_call_udp(
        &self,
        address: SocketAddr,
        body: &serde_json::Value,
        timeout: Duration,
    ) -> Result<serde_json::Value, SignalError> {
        let (status, reply) = self
            .shared
            .rtc
            .udp_signal()
            .call(address, "", "peer", body, timeout)?;
        signal::decode(status, &reply)
    }

    /// When a STUN server last answered the media socket: the internet was there then.
    pub fn internet_heard(&self) -> Option<Instant> {
        self.shared.rtc.stun_heard()
    }

    /// One small datagram to the media socket at `to`: it asks nothing and is not
    /// answered, but our router lets what comes back from there in for a while.
    pub fn knock(&self, to: SocketAddr) {
        if to.is_ipv6() && self.shared.rtc.local6().is_none() {
            return;
        }
        self.shared.rtc.udp_signal().knock(to);
    }

    /// Answers a request a friend passed on from someone who cannot reach us directly
    /// (the app's forwarding): `kind` and `body` as the rendezvous server carries them,
    /// answered as it would answer them, with the sender's address unknown. Sealed
    /// peer messages do not come here: the app opens those itself.
    pub fn carried_in(&self, kind: &str, body: serde_json::Value) -> (u16, serde_json::Value) {
        let reply = match signal::relayed(kind, body, &self.code.compact()) {
            Ok(request) => handle(
                request,
                Origin::Forwarded,
                None,
                &self.shared,
                &self.guesses,
            ),
            Err(message) => SignalReply::Refused(Refusal {
                reason: RefusalReason::BadRequest,
                message,
            }),
        };
        signal::reply_parts(reply)
    }

    /// A friend's relay to take relayed addresses on, for viewers that come from other
    /// networks and for our own joins there, while the rendezvous server (which has
    /// its own) is not used. None: no friend relays for us.
    pub fn set_friend_relay(&self, credentials: Option<&aw_turn::Credentials>) {
        let config = credentials.and_then(RelayConfig::resolve);
        {
            let mut relay = self.shared.friend_relay.lock().unwrap();
            if *relay == config {
                return;
            }
            *relay = config;
        }
        self.shared.apply_relay();
    }

    /// Sends a sealed peer message to a linked member by the route that answered last
    /// (or through the rendezvous server).
    pub fn peer_send(
        &self,
        member: &str,
        body: &serde_json::Value,
        timeout: Duration,
    ) -> Result<serde_json::Value, SignalError> {
        let (route, code, _) = self.route_to(member)?;
        route.call(&code, "peer", body, timeout)
    }

    /// Who may see the channels shared with each scope (a group's members, a call's
    /// friend): the whole table, in place of the one before, so a group that was left
    /// is no longer a scope at all. Viewers that may no longer watch are sent away.
    pub fn set_scopes(&self, scopes: HashMap<String, std::collections::HashSet<String>>) {
        *self.shared.scopes.lock().unwrap() = scopes;
        self.shared.evict_outsiders();
    }

    /// Who is in each voice channel or call now (`<group>/<channel>`, or a call's room).
    /// What is shared with one goes only to who is in it: a viewer that left is sent
    /// away, here and where this node passes a member's channel on.
    pub fn set_rooms(&self, rooms: HashMap<String, std::collections::HashSet<String>>) {
        *self.shared.rooms.lock().unwrap() = rooms;
        self.shared.evict_outsiders();
    }

    /// Whether this node has an IPv6 media socket (so IPv6 addresses can be tried).
    pub fn has_ipv6(&self) -> bool {
        self.shared.rtc.local6().is_some()
    }

    /// The address our requests to a linked member go to now, and whether over the
    /// media socket. None when there is no way of our own (none yet, or through a
    /// friend or a server).
    pub fn direct_route(&self, id: &str) -> Option<(SocketAddr, bool)> {
        let members = self.shared.members.lock().unwrap();
        match members.get(id)?.route.as_ref()? {
            Route::Direct(a) => Some((*a, false)),
            Route::Udp(_, a) => Some((*a, true)),
            _ => None,
        }
    }

    /// The way a linked member was last reached, for people: its address (with
    /// "(udp)" when over the media socket), or the rendezvous server's name.
    pub fn route_of(&self, id: &str) -> Option<String> {
        let members = self.shared.members.lock().unwrap();
        members.get(id)?.route.as_ref().map(Route::describe)
    }

    /// Who reaches whom with a linked member: whether our requests to it are answered
    /// lately, and whether its messages have arrived lately. None for a stranger.
    pub fn reachability(&self, id: &str) -> Option<(bool, bool)> {
        let members = self.shared.members.lock().unwrap();
        let m = members.get(id)?;
        Some((
            m.answered.is_some_and(|t| t.elapsed() < AWAY_AFTER),
            m.heard.is_some_and(|t| t.elapsed() < AWAY_AFTER),
        ))
    }

    /// Whether a linked member answered lately.
    pub fn online(&self, id: &str) -> bool {
        self.shared
            .members
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(Member::online)
    }

    /// Stops linking to a member. The token it had from us stops working; it gets a new
    /// one when the app introduces it again.
    pub fn forget(&self, id: &str) {
        self.shared.issued.lock().unwrap().remove(id);
        if self.shared.members.lock().unwrap().remove(id).is_some() {
            self.shared.emit(NodeEvent::Members);
        }
        // What it was watching here ends with it.
        self.shared.evict_node(id);
    }

    /// The group as this node sees it, by name.
    pub fn members(&self) -> Vec<MemberView> {
        let mut list: Vec<MemberView> = self
            .shared
            .members
            .lock()
            .unwrap()
            .values()
            .map(|m| MemberView {
                card: m.card.clone(),
                online: m.online(),
                rtt_ms: m.rtt_ms(),
                status: m.status.clone(),
                route: m.route.as_ref().map(Route::describe),
                answers: m.answered.is_some_and(|t| t.elapsed() < AWAY_AFTER),
                heard: m.heard.is_some_and(|t| t.elapsed() < AWAY_AFTER),
            })
            .collect();
        list.sort_by_key(|m| (m.card.name.to_lowercase(), m.card.id.clone()));
        list
    }

    /// A member's channel thumbnail (JPEG).
    pub fn fetch_thumbnail(&self, member: &str, channel: u32) -> Result<Vec<u8>, SignalError> {
        let (route, code, token) = self.route_to(member)?;
        let blob: Blob = route.call(
            &code,
            "thumb",
            &ThumbAsk {
                code: code.compact(),
                channel,
                from: Some(self.shared.id.clone()),
                token,
            },
            Duration::from_secs(5),
        )?;
        blob.bytes()
            .ok_or_else(|| SignalError::Protocol("the thumbnail was not base64".into()))
    }

    /// One of a member's sound bites (Ogg Opus): to play when they play it, or with
    /// `copy`, to keep as a button of our own (they give one copy every ten seconds).
    pub fn fetch_bite(&self, member: &str, id: &str, copy: bool) -> Result<Vec<u8>, SignalError> {
        let (route, code, token) = self.route_to(member)?;
        let blob: Blob = route.call(
            &code,
            "bite",
            &BiteAsk {
                code: code.compact(),
                id: id.to_string(),
                from: Some(self.shared.id.clone()),
                token,
                copy,
            },
            Duration::from_secs(5),
        )?;
        blob.bytes()
            .ok_or_else(|| SignalError::Protocol("the sound was not base64".into()))
    }

    /// Plays one of our bites for every member online that gave us its token (without
    /// it the bite is not ours to play there), in the background.
    pub fn play_sound(&self, id: &str, age: u8, intro: bool) {
        let targets: Vec<(Route, JoinCode, String)> = {
            let members = self.shared.members.lock().unwrap();
            members
                .values()
                .filter(|m| m.online())
                .filter_map(|m| {
                    Some((
                        m.route.clone()?,
                        m.card.code.parse().ok()?,
                        m.token.clone()?,
                    ))
                })
                .collect()
        };
        for (route, code, token) in targets {
            let play = SoundPlay {
                code: code.compact(),
                from: self.shared.id.clone(),
                token,
                id: id.to_string(),
                age,
                intro,
            };
            let _ = thread::Builder::new().name("sound".into()).spawn(move || {
                let r: Result<serde_json::Value, _> =
                    route.call(&code, "sound", &play, Duration::from_secs(3));
                if let Err(e) = r {
                    eprintln!("node: playing a sound for {}: {e}", route.describe());
                }
            });
        }
    }

    fn route_to(&self, member: &str) -> Result<(Route, JoinCode, Option<String>), SignalError> {
        self.shared
            .route_to(member)
            .ok_or_else(|| SignalError::Unreachable("that member is not in your group".into()))
    }

    /// Watches a member's channel: from the streamer or from a member passing it on,
    /// whichever is nearer (see the module's docs), moving to another when that one
    /// leaves or drops. What arrives also goes to our own viewers of it. Fails at once
    /// if the first try does.
    pub fn watch(
        &self,
        request: WatchRequest,
        on_event: impl FnMut(WatchEvent) + Send + 'static,
    ) -> Result<ChannelWatch, SignalError> {
        let shared = &self.shared;
        let key = shared.next_key.fetch_add(1, Ordering::Relaxed);
        let on_event: SharedSink = Arc::new(Mutex::new(Box::new(on_event)));
        let parent = Arc::new(Mutex::new(String::new()));
        // What members last said can be a poll old: a slot already taken is found out
        // only by asking. Then choose again with fresher word (a viewer that passes the
        // channel on may have appeared), and only on the last try ask the streamer for a
        // dedicated stream rather than not watch.
        let mut streamer_full = false;
        let mut avoid: Option<String> = None;
        let mut last_error =
            SignalError::Unreachable("no one in your group has that channel now".into());
        for (i, wait) in FIRST_TRIES.iter().enumerate() {
            let last = i + 1 == FIRST_TRIES.len();
            if !wait.is_zero() {
                shared.wake_poller();
                thread::sleep(*wait);
            }
            let Some(first) = pick(shared, &request, avoid.as_deref(), streamer_full, last) else {
                continue;
            };
            *parent.lock().unwrap() = first.parent.clone();
            let scope = shared.channel_scope(&request.streamer, request.channel);
            shared.relays.lock().unwrap().insert(
                key,
                RelayEntry {
                    streamer: request.streamer.clone(),
                    channel: request.channel,
                    scope,
                    parent: first.parent.clone(),
                    state: StreamState {
                        name: String::new(),
                        tracks: Vec::new(),
                        video: None,
                    },
                    latency: VecDeque::new(),
                    down: None,
                    sent_on: false,
                },
            );
            let reroute: Reroute = {
                let (shared, parent, request) = (shared.clone(), parent.clone(), request.clone());
                // Rejoins come in bursts (a parent dropped). A relay that blipped is
                // usually back within a second or two, so a dedicated stream from the
                // streamer is asked for only once a burst has gone on a while; until then
                // the same relay is tried again.
                let mut burst: Option<Instant> = None;
                let mut last = Instant::now();
                Box::new(move |_route, _code| {
                    if last.elapsed() > Duration::from_secs(30) {
                        burst = None;
                    }
                    last = Instant::now();
                    let fallback = burst.get_or_insert(last).elapsed() >= DEDICATED_AFTER;
                    shared.wake_poller();
                    let avoid = parent.lock().unwrap().clone();
                    let next = pick(&shared, &request, Some(&avoid), false, fallback)?;
                    *parent.lock().unwrap() = next.parent.clone();
                    if let Some(r) = shared.relays.lock().unwrap().get_mut(&key) {
                        r.parent = next.parent.clone();
                    }
                    Some((next.route, next.code, next.target))
                })
            };
            let config = WatchConfig {
                route: first.route,
                code: first.code,
                viewer_name: shared.name.lock().unwrap().clone(),
                stun_servers: shared.stun_servers.clone(),
                relay_only: shared.relay_only,
                relay: shared.friend_relay.lock().unwrap().clone(),
                target: first.target,
                reroute,
            };
            let sink = {
                let on_event = on_event.clone();
                relay_sink(shared.clone(), key, move |e| (on_event.lock().unwrap())(e))
            };
            match WatchSession::start(config, sink) {
                Ok(session) => {
                    if let Some(r) = shared.relays.lock().unwrap().get_mut(&key) {
                        r.state = session.joined.state.clone();
                    }
                    // Our viewers' keyframe requests go straight upstream.
                    shared.rtc.set_keyframe_flag(key, session.keyframe_flag());
                    shared.watches.lock().unwrap().insert(
                        key,
                        Reorder {
                            request: request.clone(),
                            parent: parent.clone(),
                            from: first.parent.clone(),
                            rested_since: Instant::now(),
                            nearer_since: None,
                            go: Box::new(session.mover()),
                        },
                    );
                    return Ok(ChannelWatch {
                        session,
                        key,
                        shared: shared.clone(),
                        parent,
                        request,
                    });
                }
                Err(SignalError::Refused(r)) if r.reason == RefusalReason::Full && !last => {
                    shared.relays.lock().unwrap().remove(&key);
                    if first.parent == request.streamer {
                        streamer_full = true;
                    } else {
                        avoid = Some(first.parent);
                    }
                    last_error = SignalError::Refused(r);
                }
                Err(e) => {
                    shared.relays.lock().unwrap().remove(&key);
                    return Err(e);
                }
            }
        }
        Err(last_error)
    }

    /// What this node's status says of HEVC from now on: whether HEVC that arrives is
    /// shown here, and what its shares are encoded with when they go out in HEVC.
    pub fn set_hevc(&self, shows: bool, shares: Option<String>) {
        *self.shared.hevc.lock().unwrap() = (shows, shares);
    }

    /// Lets members on the internet in, or stops letting them in. Turning it on asks a
    /// STUN server where the internet sees the media socket, registers the code on the
    /// rendezvous server if there is one, and asks the router to forward our ports, in
    /// the background; [`Node::internet`] and [`Node::rendezvous`] say how it went.
    /// Turning it off undoes all three; viewers watching from outside may drop.
    pub fn set_internet(&self, on: bool) {
        if self.internet_on() == on {
            return;
        }
        // Looking up the STUN server's name can take seconds on a bad network: do it
        // before holding `internet`, which the status views need too.
        let stun = if on {
            first_stun_server(&self.shared.stun_servers)
        } else {
            None
        };
        let mut internet = self.internet.lock().unwrap();
        if internet.on == on {
            return;
        }
        if !on {
            let old = self.turn_off(&mut internet);
            drop(internet);
            // Removing the forwards and the code waits on the router and the server.
            thread::spawn(move || drop(old));
            return;
        }
        self.turn_on(internet, stun, None);
    }

    /// Stops letting members on the internet in. Returns the forwards and the
    /// registration, for the caller to drop: that waits on the router and the server.
    fn turn_off(&self, internet: &mut Internet) -> Teardown {
        internet.on = false;
        internet.generation += 1;
        internet.status = InternetStatus::Off;
        let ports = internet.ports.take();
        let rendezvous = internet.rendezvous.take();
        let rtc = &self.shared.rtc;
        rtc.set_public_media(None);
        self.shared.stop_relay();
        // The STUN server stays: the media socket's address on the internet is on the
        // card whether or not the router is asked to forward anything. The rendezvous
        // server's relay goes with the registration; a friend's stays.
        *self.shared.rendezvous_relay.lock().unwrap() = None;
        self.shared.apply_relay();
        *self.shared.public_signal.lock().unwrap() = None;
        (ports, rendezvous)
    }

    /// Lets members on the internet in. `old`: forwards and a registration from before
    /// (the PC woke, or moved), removed before the new forwards are asked for, so the
    /// router does not take the new forwards down along with the old.
    fn turn_on(
        &self,
        mut internet: MutexGuard<'_, Internet>,
        stun: Option<SocketAddr>,
        old: Option<Teardown>,
    ) {
        internet.on = true;
        internet.generation += 1;
        let rtc = self.shared.rtc.clone();
        // The STUN server found at start stays when the lookup here found none.
        if stun.is_some() {
            rtc.set_stun_server(stun);
        }
        internet.rendezvous = self.register();
        if !self.forward_ports {
            drop(internet);
            if let Some(old) = old {
                thread::spawn(move || drop(old));
            }
            return;
        }
        internet.status = InternetStatus::Opening;
        let generation = internet.generation;
        drop(internet);
        let state = self.internet.clone();
        let shared = self.shared.clone();
        let address = self.address();
        let (ip, signal_port, media_port) = (address.ip(), address.port(), rtc.local().port());
        let stun = self.shared.stun_servers.clone();
        let help_friends = self.help_friends.load(Ordering::Relaxed);
        let _ = thread::Builder::new()
            .name("internet".into())
            .spawn(move || {
                // The old forwards go first, or the router may remove the new ones in
                // their place (same ports, same name).
                drop(old);
                // The relay for friends needs ports of its own forwarded: bound now, so
                // the router is asked for them along with ours.
                let pool: Vec<UdpSocket> = if help_friends {
                    (0..RELAY_POOL)
                        .filter_map(|_| UdpSocket::bind((ip, 0)).ok())
                        .collect()
                } else {
                    Vec::new()
                };
                let pool_ports: Vec<u16> = pool
                    .iter()
                    .filter_map(|s| s.local_addr().ok())
                    .map(|a| a.port())
                    .collect();
                let opened = nat::open(
                    ip,
                    signal_port,
                    media_port,
                    &pool_ports,
                    &stun,
                    &Routers::default(),
                );
                let mut internet = state.lock().unwrap();
                if internet.generation != generation {
                    // Switched off (or on again) meanwhile. A later opening asked for
                    // the same ports: removing these would take its forwards down too,
                    // so they are left to expire with their lease.
                    drop(internet);
                    if let Some(ports) = opened.ports {
                        ports.leave_in_place();
                    }
                    return;
                }
                match &opened.verdict {
                    Verdict::Open {
                        media,
                        signal,
                        pool: reached,
                        ..
                    } => {
                        shared.rtc.set_public_media(Some(*media));
                        *shared.public_signal.lock().unwrap() = Some(*signal);
                        if help_friends {
                            shared.start_relay(*media, pool, reached);
                        }
                    }
                    // The router would not forward, but the internet's address is known:
                    // a forward made by hand on the router reaches us there, so members
                    // are told the address. Without one, a member's try at it costs one
                    // timeout, and the member remembers the way that answered.
                    Verdict::NotForwarded { public_ip, .. } => {
                        shared
                            .rtc
                            .set_public_media(Some(SocketAddr::new(*public_ip, media_port)));
                        *shared.public_signal.lock().unwrap() =
                            Some(SocketAddr::new(*public_ip, signal_port));
                    }
                    Verdict::Shared { .. } | Verdict::Offline { .. } => {}
                }
                if let (Some(ports), Verdict::Open { signal, .. }) =
                    (&opened.ports, &opened.verdict)
                {
                    // Should the router stop forwarding (it restarted, or gave the port
                    // away), the public address is withdrawn, so members and the page
                    // are not pointed at a way in that no longer works.
                    let (state, shared, public_ip) = (state.clone(), shared.clone(), signal.ip());
                    ports.on_lost(move || {
                        let mut internet = state.lock().unwrap();
                        if internet.generation != generation {
                            return;
                        }
                        shared.rtc.set_public_media(None);
                        *shared.public_signal.lock().unwrap() = None;
                        shared.stop_relay();
                        internet.status = InternetStatus::Done(Verdict::NotForwarded {
                            public_ip,
                            local_ip: ip,
                            reason: "the router stopped forwarding our ports (it may have restarted); turn viewers from the internet off and on to ask it again".into(),
                        });
                    });
                }
                internet.status = InternetStatus::Done(opened.verdict);
                internet.ports = opened.ports;
            });
    }

    /// Takes the forwards and the registration down and makes them again, after the PC
    /// woke or moved to a new address. The old forwards are removed before the new ones
    /// are asked for, and the registration is kept for the new one to take over (both are
    /// made under the same secret), so the server does not refuse it as another host's.
    fn restart_internet(&self) {
        let stun = first_stun_server(&self.shared.stun_servers);
        let mut internet = self.internet.lock().unwrap();
        if !internet.on {
            return;
        }
        let old = self.turn_off(&mut internet);
        if let Some(registration) = &old.1 {
            registration.keep_registered();
        }
        self.turn_on(internet, stun, Some(old));
    }

    /// "Help friends connect": runs a relay (`aw-turn`) on the media socket for friends
    /// whose routers keep them apart, while this PC is reachable from the internet (the
    /// router forwards the app's ports, and a pool of ports for the relay). It costs
    /// this PC the relayed streams' bitrate, up to the cap.
    pub fn set_help_friends(&self, on: bool) {
        if self.help_friends.swap(on, Ordering::Relaxed) == on {
            return;
        }
        // The forwards are made again, with or without the relay's ports.
        if self.internet_on() {
            self.restart_internet();
        }
    }

    /// Runs the relay for friends on the media socket as it is, with pool sockets
    /// reached at their own addresses: for tests on one PC, where there is no router
    /// to forward anything (the app goes through [`Node::set_help_friends`]). Where
    /// friends reach it.
    #[cfg(test)]
    pub(crate) fn start_relay_unforwarded(&self) -> Option<SocketAddr> {
        let control = self.shared.rtc.local();
        let pool: Vec<UdpSocket> = (0..RELAY_POOL)
            .filter_map(|_| UdpSocket::bind((control.ip(), 0)).ok())
            .collect();
        let reached: Vec<(u16, SocketAddr)> = pool
            .iter()
            .filter_map(|s| s.local_addr().ok())
            .map(|a| (a.port(), a))
            .collect();
        self.shared.start_relay(control, pool, &reached);
        self.relay_address()
    }

    /// How many bytes per second the relay for friends may carry in all.
    pub fn set_relay_cap(&self, bytes_per_second: u64) {
        self.shared
            .relay_cap
            .store(bytes_per_second, Ordering::Relaxed);
        if let Some(relay) = self.shared.rtc.relay_server() {
            relay.set_cap(Some(bytes_per_second));
        }
    }

    /// Where friends reach the relay run for them, while it runs.
    pub fn relay_address(&self) -> Option<SocketAddr> {
        *self.shared.relay_address.lock().unwrap()
    }

    /// Credentials for the relay run for friends, for `tag` (a friend's ID), good for
    /// a couple of hours; None while it does not run.
    pub fn relay_credentials_for(&self, tag: &str) -> Option<aw_turn::Credentials> {
        let address = self.relay_address()?;
        Some(aw_turn::credentials(
            &address.to_string(),
            &self.shared.relay_secret,
            tag,
            RELAY_CREDENTIALS_TTL,
        ))
    }

    pub fn relay_status(&self) -> RelayStatus {
        let address = self.relay_address();
        let users = self
            .shared
            .rtc
            .relay_server()
            .map(|r| r.users())
            .unwrap_or_default();
        let why = if address.is_some() || !self.help_friends.load(Ordering::Relaxed) {
            String::new()
        } else if !self.internet_on() {
            "It needs \"Let friends reach me from other networks\", above, to be on.".to_string()
        } else {
            match self.internet() {
                InternetStatus::Off | InternetStatus::Opening => {
                    "Asking the router to forward the ports…".to_string()
                }
                InternetStatus::Done(Verdict::Open { .. }) => {
                    "The router forwarded the app's ports, but none for the relay.".to_string()
                }
                InternetStatus::Done(Verdict::Shared { .. }) => {
                    "Your router's address is shared with others (your internet provider's, or a second router's), so friends elsewhere could not reach a relay here.".to_string()
                }
                InternetStatus::Done(Verdict::NotForwarded { .. }) => {
                    "The router did not forward the ports, so friends elsewhere could not reach a relay here.".to_string()
                }
                InternetStatus::Done(Verdict::Offline { reason }) => {
                    format!("No internet connection: {reason}")
                }
            }
        };
        RelayStatus {
            eligible: address.is_some(),
            why,
            address,
            slots: RELAY_POOL,
            cap_bytes_per_second: self.shared.relay_cap.load(Ordering::Relaxed),
            users,
        }
    }

    /// Where the signaling server answers on the LAN.
    pub fn address(&self) -> SocketAddr {
        *self.shared.address.lock().unwrap()
    }

    /// Moves the node to `ip` after this PC's address changed: media on a new socket
    /// (viewers drop and rejoin into the seats kept for them), the LAN announcement with
    /// the new address, and the router's forwards and the relay made again.
    pub fn rebind(&self, ip: IpAddr) -> Result<()> {
        self.shared.rtc.rebind(ip)?;
        let port = self.address().port();
        *self.shared.address.lock().unwrap() = SocketAddr::new(ip, port);
        *self.moved.lock().unwrap() = Some(Instant::now());
        let mut advertiser = self.advertiser.lock().unwrap();
        if advertiser.take().is_some() {
            let name = self.name();
            match Advertiser::start(self.code, &name, Some(&self.shared.id), ip, port) {
                Ok(a) => *advertiser = Some(a),
                Err(e) => eprintln!("node: announcing the new address: {e:#}"),
            }
        }
        drop(advertiser);
        self.follow_ipv6();
        self.restart_internet();
        Ok(())
    }

    /// After the PC slept: the router's forwards may have run out, and the STUN mapping
    /// changed; make them again.
    pub fn woke(&self) {
        self.follow_ipv6();
        self.restart_internet();
    }

    /// Moves the IPv6 media socket and signaling address to what this PC has now (or
    /// drops them), so the card never names an address that went.
    fn follow_ipv6(&self) {
        if !self.ipv6 {
            return;
        }
        let ip6 = rtc::host_ip6();
        match self.shared.rtc.rebind6(ip6) {
            Ok(_) => {
                let port = self.address().port();
                let listens6 = self.server.lock().unwrap().as_ref().is_some_and(|s| s.ipv6);
                *self.shared.address6.lock().unwrap() = ip6
                    .filter(|_| listens6)
                    .map(|ip6| SocketAddr::new(ip6, port));
            }
            Err(e) => eprintln!("node: IPv6: {e:#}"),
        }
    }

    /// How long ago the node moved to a new address, if it did.
    pub fn moved_ago(&self) -> Option<Duration> {
        self.moved.lock().unwrap().map(|t| t.elapsed())
    }

    /// The media socket's port on this PC, for a manual port forward.
    pub fn media_port(&self) -> u16 {
        self.shared.rtc.local().port()
    }

    /// Uses another rendezvous server (None: none), at once if members on the internet
    /// are let in. Members on the same server are reached through it too.
    pub fn set_rendezvous(&self, url: Option<String>) {
        let same_server = *self.rendezvous_url.lock().unwrap() == url;
        *self.rendezvous_url.lock().unwrap() = url.clone();
        *self.shared.rendezvous.lock().unwrap() = url
            .as_ref()
            .and_then(|u| Rendezvous::new(u).ok().map(|r| (u.clone(), r)));
        let mut internet = self.internet.lock().unwrap();
        if internet.on {
            let old = internet.rendezvous.take();
            drop(internet);
            // On the same server, the new registration takes the old one over; the old
            // must not take the code off behind it.
            if same_server && let Some(old) = &old {
                old.keep_registered();
            }
            // Taking the code off the old server waits on it; not on the caller.
            thread::spawn(move || drop(old));
            let new = self.register();
            self.internet.lock().unwrap().rendezvous = new;
        }
    }

    /// Registers the code on the rendezvous server, if there is one.
    fn register(&self) -> Option<RendezvousHost> {
        let url = self.rendezvous_url.lock().unwrap().clone()?;
        let shared = self.shared.clone();
        let started = Rendezvous::new(&url).and_then(|r| {
            RendezvousHost::start(
                r,
                self.code,
                self.rendezvous_secret.clone(),
                handler(Origin::Rendezvous, &self.shared, &self.guesses),
                move |relay| {
                    *shared.rendezvous_relay.lock().unwrap() =
                        relay.as_ref().and_then(RelayConfig::resolve);
                    shared.apply_relay();
                },
            )
        });
        started
            .map_err(|e| eprintln!("node: rendezvous: {e:#}"))
            .ok()
    }

    /// Of the port forwards; Off while members on the internet are not let in, or when
    /// ports are not forwarded.
    pub fn internet(&self) -> InternetStatus {
        self.internet.lock().unwrap().status.clone()
    }

    pub fn internet_on(&self) -> bool {
        self.internet.lock().unwrap().on
    }

    /// The rendezvous server's name and whether the code is registered there.
    pub fn rendezvous(&self) -> Option<(String, RendezvousStatus)> {
        let internet = self.internet.lock().unwrap();
        internet
            .rendezvous
            .as_ref()
            .map(|r| (r.server(), r.status()))
    }

    pub fn link(&self) -> String {
        code::link(&self.code, self.address())
    }

    /// For tests: drops all media traffic for `duration`, like a Wi-Fi dropout.
    /// Joining keeps working, so viewers can reconnect as soon as it is over.
    #[cfg(test)]
    pub fn simulate_outage(&self, duration: Duration) {
        self.shared.rtc.simulate_outage(duration);
    }

    /// Stops announcing, turns new viewers away, tells viewers of every channel it ended,
    /// and closes their sessions.
    pub fn stop(&self) {
        self.shut_down();
        let ended = serde_json::to_string(&Control::Ended).expect("serializable");
        self.shared.rtc.end(ended);
    }

    fn shut_down(&self) {
        self.shared.ended.store(true, Ordering::Relaxed);
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.wake_poller();
        drop(self.advertiser.lock().unwrap().take());
        drop(self.server.lock().unwrap().take());
        self.close_internet();
        if let Some(t) = self.poller.lock().unwrap().take() {
            let _ = t.join();
        }
    }

    /// Takes the router's forwards down, waiting for the router.
    fn close_internet(&self) {
        let mut internet = self.internet.lock().unwrap();
        internet.on = false;
        internet.generation += 1;
        internet.status = InternetStatus::Off;
        let ports = internet.ports.take();
        let rendezvous = internet.rendezvous.take();
        drop(internet);
        drop((ports, rendezvous));
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        // `stop` already did all this; a node that is only dropped stops too, its media
        // socket included (the session thread and the node hold each other, so without
        // this it would go on answering on that socket for as long as the app runs).
        self.stop();
    }
}

/// Watching one channel; dropping it stops, and tells those who got the channel from us
/// to move.
pub struct ChannelWatch {
    session: WatchSession,
    key: u32,
    shared: Arc<Shared>,
    parent: Arc<Mutex<String>>,
    pub request: WatchRequest,
}

impl ChannelWatch {
    pub fn joined(&self) -> &Joined {
        &self.session.joined
    }

    pub fn stats(&self) -> WatchStats {
        self.session.stats()
    }

    /// Asks upstream for a keyframe (jumping back to live after a rewind).
    pub fn request_keyframe(&self) {
        self.session.request_keyframe();
    }

    pub fn keyframe_requester(&self) -> impl Fn() + Send + Sync + 'static {
        self.session.keyframe_requester()
    }

    /// The node the channel comes from now.
    pub fn parent(&self) -> String {
        self.parent.lock().unwrap().clone()
    }

    /// It comes straight from its streamer.
    pub fn direct(&self) -> bool {
        self.parent() == self.request.streamer
    }

    /// How many get it from us.
    pub fn children(&self) -> usize {
        self.shared
            .rtc
            .viewers()
            .iter()
            .filter(|v| v.channel == self.key)
            .count()
    }

    /// From the streamer's capture to here, the median of recent pictures.
    pub fn latency_ms(&self) -> Option<f64> {
        let relays = self.shared.relays.lock().unwrap();
        let r = relays.get(&self.key)?;
        (!r.latency.is_empty()).then(|| r.latency_ms())
    }
}

impl Drop for ChannelWatch {
    fn drop(&mut self) {
        // Nobody should choose us for this channel any more, and whoever gets it from us
        // moves now rather than after seconds of silence. Then `session` leaves upstream.
        self.shared.watches.lock().unwrap().remove(&self.key);
        self.shared.relays.lock().unwrap().remove(&self.key);
        let moved = serde_json::to_string(&Control::Moved).expect("serializable");
        self.shared.rtc.end_channel(self.key, moved);
        self.shared.rtc.forget_keyframe_flag(self.key);
    }
}

/// Passes what a watched channel brings on to our own viewers of it, and to the owner.
fn relay_sink(
    shared: Arc<Shared>,
    key: u32,
    mut on_event: impl FnMut(WatchEvent) + Send + 'static,
) -> impl FnMut(WatchEvent) + Send + 'static {
    let media = shared.rtc.media();
    move |event| {
        match &event {
            WatchEvent::Video {
                data,
                keyframe,
                captured_ms,
            } => {
                media.video(
                    key,
                    VideoFrame {
                        data: data.clone(),
                        keyframe: *keyframe,
                        captured: captured_ms.map(system_time),
                    },
                );
                if let Some(captured) = captured_ms {
                    let latency = epoch_ms(SystemTime::now()) - captured;
                    if let Some(r) = shared.relays.lock().unwrap().get_mut(&key) {
                        r.latency.push_back(latency.max(0.0));
                        if r.latency.len() > 120 {
                            r.latency.pop_front();
                        }
                    }
                }
            }
            WatchEvent::Audio {
                track,
                data,
                captured_ms,
                rtp_time,
            } => media.audio(
                key,
                *track,
                AudioFrame {
                    data: data.clone(),
                    rtp_time: *rtp_time,
                    captured: captured_ms.map(system_time),
                },
            ),
            WatchEvent::State(state) => {
                if let Some(r) = shared.relays.lock().unwrap().get_mut(&key) {
                    r.state = state.clone();
                }
                let control = Control::State {
                    state: state.clone(),
                };
                shared
                    .rtc
                    .broadcast(key, serde_json::to_string(&control).expect("serializable"));
            }
            // Our way upstream dropped and is being made again: tell our own viewers the
            // channel is between pictures (its state without video), so they wait rather
            // than give up after seconds of silence. That is for a blip. Once it has
            // gone on for [`SEND_ON_AFTER`] they are told to find another way instead
            // (each asks around and joins whoever has room), and come back, or not, by
            // what is nearest once we have it again.
            WatchEvent::Reconnecting { .. } => {
                let (state, send_on) = {
                    let mut relays = shared.relays.lock().unwrap();
                    match relays.get_mut(&key) {
                        Some(r) => {
                            let since = *r.down.get_or_insert_with(Instant::now);
                            let send_on = !r.sent_on && since.elapsed() >= SEND_ON_AFTER;
                            r.sent_on |= send_on;
                            // What was measured is of the way that dropped.
                            r.latency.clear();
                            (Some(r.state.clone()), send_on)
                        }
                        None => (None, false),
                    }
                };
                if send_on {
                    let moved = serde_json::to_string(&Control::Moved).expect("serializable");
                    shared.rtc.end_channel(key, moved);
                } else if let Some(mut state) = state {
                    state.video = None;
                    let control = Control::State { state };
                    shared
                        .rtc
                        .broadcast(key, serde_json::to_string(&control).expect("serializable"));
                }
            }
            WatchEvent::Connected => {
                let state = shared.relays.lock().unwrap().get_mut(&key).map(|r| {
                    r.down = None;
                    r.sent_on = false;
                    r.state.clone()
                });
                if let Some(state) = state {
                    let control = Control::State { state };
                    shared
                        .rtc
                        .broadcast(key, serde_json::to_string(&control).expect("serializable"));
                }
            }
            WatchEvent::Ended(reason) => {
                let last = serde_json::to_string(&last_word(reason)).expect("serializable");
                shared.rtc.end_channel(key, last);
            }
        }
        on_event(event);
    }
}

/// What our viewers of a channel are told when our own watch of it is over. The one
/// sharing ended it: it is over for them too. Anything else is our trouble, not the
/// channel's (we could not reach whoever we had it from, or were refused): they are told
/// to find another way, and whoever they ask says if it is over after all.
fn last_word(reason: &EndReason) -> Control {
    match reason {
        EndReason::HostEnded => Control::Ended,
        _ => Control::Moved,
    }
}

/// A time in milliseconds since 1970 as a `SystemTime`. The number may come from a
/// peer's clock, so anything that is not a time (huge, negative, not a number) is the
/// epoch rather than a panic.
fn system_time(ms: f64) -> SystemTime {
    Duration::try_from_secs_f64(ms.max(0.0) / 1000.0)
        .ok()
        .and_then(|d| UNIX_EPOCH.checked_add(d))
        .unwrap_or(UNIX_EPOCH)
}

/// The message that tells a viewer its stream is over for it.
fn ended_json() -> String {
    serde_json::to_string(&Control::Ended).expect("serializable")
}

/// One way to get a channel.
#[derive(Debug, Clone, PartialEq)]
pub struct ParentOption {
    pub node: String,
    pub is_streamer: bool,
    /// From the streamer's capture to that node (0 for the streamer itself).
    pub latency_ms: f64,
    /// Our round trip to that node.
    pub rtt_ms: f64,
}

/// The option nearest to the streamer's capture: its own latency plus half the round
/// trip to it. A relay at most [`PREFER_RELAY_MS`] further away still wins, so the
/// streamer sends fewer copies.
pub fn choose_parent(options: &[ParentOption]) -> Option<usize> {
    options
        .iter()
        .enumerate()
        .min_by(|a, b| distance(a.1).total_cmp(&distance(b.1)))
        .map(|(i, _)| i)
}

struct Pick {
    parent: String,
    route: Route,
    code: JoinCode,
    target: ChannelTarget,
}

/// Where to get a channel from now. `avoid` (a relay it came from last, or one that was
/// full) is passed over; `streamer_full` says the streamer refused for want of a slot,
/// whatever members said. With nobody else to ask, `fallback` asks the streamer for a
/// dedicated stream; without it the streamer is asked plainly, unless it was full.
fn pick(
    shared: &Shared,
    request: &WatchRequest,
    avoid: Option<&str>,
    streamer_full: bool,
    fallback: bool,
) -> Option<Pick> {
    let members = shared.members.lock().unwrap();
    let mut options = parent_options(&members, &shared.id, request, streamer_full)?;
    // A relay that dropped us is not asked again at once (the members' word on it may be
    // seconds old); the streamer always may be.
    if let Some(avoid) = avoid.filter(|a| *a != request.streamer) {
        options.retain(|o| o.node != avoid);
    }
    // Nobody has room: ask the streamer for a dedicated stream rather than not watch.
    let (chosen, dedicated) = match choose_parent(&options) {
        Some(i) => (options[i].node.clone(), request.dedicated),
        None if fallback => (request.streamer.clone(), true),
        // Members' word on the streamer's slots may be a poll old (a viewer that just left
        // gave its slot back): ask anyway; a refusal leads to another try.
        None if !streamer_full => (request.streamer.clone(), request.dedicated),
        None => return None,
    };
    let m = members.get(&chosen)?;
    let code: JoinCode = m.card.code.parse().ok()?;
    let route = m
        .route
        .clone()
        .or_else(|| shared.routes_for(&m.card).into_iter().next())?;
    Some(Pick {
        parent: chosen,
        route,
        code,
        target: ChannelTarget {
            channel: request.channel,
            streamer: Some(request.streamer.clone()),
            dedicated,
            node: Some(shared.id.clone()),
            // The token that member gave us, so it knows the join is really ours.
            token: m.token.clone(),
        },
    })
}

/// Who a channel could come from, as the members last said: the streamer, if it has a
/// slot free (or the stream asked for is a dedicated one), and every member that passes
/// the channel on, has room, and does not get it by way of us. None if the streamer is
/// not known or does not have the channel.
fn parent_options(
    members: &HashMap<String, Member>,
    me: &str,
    request: &WatchRequest,
    streamer_full: bool,
) -> Option<Vec<ParentOption>> {
    let streamer = members.get(&request.streamer)?;
    let info = streamer
        .status
        .as_ref()?
        .channels
        .iter()
        .find(|c| c.id == request.channel)?;
    // Who passes the channel on, and from whom, as the members last said.
    let parents: HashMap<&str, &str> = members
        .values()
        .filter_map(|m| {
            let r = m
                .status
                .as_ref()?
                .relays
                .iter()
                .find(|r| r.streamer == request.streamer && r.channel == request.channel)?;
            Some((m.card.id.as_str(), r.parent.as_str()))
        })
        .collect();
    let downstream_of_me = |node: &str| {
        let mut at = node;
        for _ in 0..32 {
            match parents.get(at) {
                Some(&p) if p == me => return true,
                Some(&p) if p != request.streamer => at = p,
                _ => return false,
            }
        }
        true
    };
    let mut options: Vec<ParentOption> = Vec::new();
    let streamer_free =
        !streamer_full && info.direct.saturating_sub(info.dedicated) < info.direct_slots;
    if request.dedicated || streamer_free {
        options.push(ParentOption {
            node: request.streamer.clone(),
            is_streamer: true,
            latency_ms: 0.0,
            rtt_ms: streamer.rtt_ms().unwrap_or(UNKNOWN_RTT_MS),
        });
    }
    if !request.dedicated {
        for m in members
            .values()
            .filter(|m| m.online() && m.card.id != request.streamer)
        {
            let Some(r) = m.status.as_ref().and_then(|s| {
                s.relays
                    .iter()
                    .find(|r| r.streamer == request.streamer && r.channel == request.channel)
            }) else {
                continue;
            };
            if r.free == 0 || downstream_of_me(&m.card.id) {
                continue;
            }
            options.push(ParentOption {
                node: m.card.id.clone(),
                is_streamer: false,
                latency_ms: r.latency_ms,
                rtt_ms: m.rtt_ms().unwrap_or(UNKNOWN_RTT_MS),
            });
        }
    }
    Some(options)
}

/// One watch here, as [`reorder`] keeps it: enough to see that another node has become
/// the nearer one to have the channel from, and to move there.
///
/// Who a channel comes from is chosen when the watch begins and whenever its way drops.
/// Things change after that (a nearer member starts watching and can pass it on, the
/// streamer's own slot comes free), so each watch is looked at again after every round
/// of polls. It moves only when another node is at least [`REORDER_GAIN_MS`] nearer,
/// has been for [`REORDER_HOLD`] without a break, and the watch has been where it is for
/// [`REORDER_REST`]: a move breaks the picture for a moment, and nobody should hop
/// between two nodes a millisecond or two apart.
struct Reorder {
    request: WatchRequest,
    /// The node the channel comes from now (the watch's own word on it).
    parent: Arc<Mutex<String>>,
    /// That node when last looked at: another one means the watch moved.
    from: String,
    /// Since when the watch has been with that node, and up.
    rested_since: Instant,
    /// Since when another node has been enough nearer, without a break.
    nearer_since: Option<Instant>,
    /// Leaves the node it comes from and joins again, wherever is nearest.
    go: Box<dyn Fn() + Send + Sync>,
}

impl Reorder {
    /// Takes in one look: the node the channel comes from, whether the way to it is up,
    /// and whether another node is enough nearer. True when it is time to move.
    fn look(&mut self, parent: &str, up: bool, nearer: bool, now: Instant, hold: Duration) -> bool {
        if parent != self.from || !up {
            self.from = parent.to_string();
            self.rested_since = now;
            self.nearer_since = None;
            return false;
        }
        if !nearer {
            self.nearer_since = None;
            return false;
        }
        let since = *self.nearer_since.get_or_insert(now);
        if now.duration_since(since) < hold || now.duration_since(self.rested_since) < REORDER_REST {
            return false;
        }
        self.rested_since = now;
        self.nearer_since = None;
        true
    }
}

/// How far a way to a channel is from its capture: see [`choose_parent`].
fn distance(o: &ParentOption) -> f64 {
    o.latency_ms + o.rtt_ms / 2.0 - if o.is_streamer { 0.0 } else { PREFER_RELAY_MS }
}

/// Whether one of `others` is enough nearer than `current` to be worth moving to. Only
/// what was measured counts: a member whose round trip is not known, or one that passes
/// the channel on and has not yet said how late it gets it, is not moved to.
pub fn worth_moving(current: &ParentOption, others: &[ParentOption]) -> bool {
    others
        .iter()
        .filter(|o| o.node != current.node && o.rtt_ms < UNKNOWN_RTT_MS && (o.is_streamer || o.latency_ms > 0.0))
        .any(|o| distance(o) + REORDER_GAIN_MS <= distance(current))
}

/// Looks at every watch here for a nearer node to have it from (see [`Reorder`]), and
/// moves the ones whose time has come. After each round of polls.
fn reorder(shared: &Shared) {
    // Not every node at the same moment: two that would each move behind the other
    // would both go. Each waits its own while longer, by its ID.
    let own = Duration::from_millis(shared.id.bytes().map(u64::from).sum::<u64>() % 10_000);
    let now = Instant::now();
    let mut go = Vec::new();
    {
        // In the order `poll_members` takes them.
        let members = shared.members.lock().unwrap();
        let relays = shared.relays.lock().unwrap();
        let mut watches = shared.watches.lock().unwrap();
        for (key, w) in watches.iter_mut() {
            let parent = w.parent.lock().unwrap().clone();
            let up = relays.get(key).is_some_and(|r| r.down.is_none() && !r.latency.is_empty());
            let nearer = !w.request.dedicated
                && members.get(&parent).is_some_and(|m| {
                    let rtt_ms = m.rtt_ms().unwrap_or(UNKNOWN_RTT_MS);
                    let current = if parent == w.request.streamer {
                        Some(ParentOption { node: parent.clone(), is_streamer: true, latency_ms: 0.0, rtt_ms })
                    } else {
                        m.status
                            .as_ref()
                            .and_then(|s| s.relays.iter().find(|r| r.streamer == w.request.streamer && r.channel == w.request.channel))
                            .filter(|r| r.latency_ms > 0.0)
                            .map(|r| ParentOption { node: parent.clone(), is_streamer: false, latency_ms: r.latency_ms, rtt_ms })
                    };
                    let others = parent_options(&members, &shared.id, &w.request, false);
                    // Where we are has to be known too, or there is nothing to compare.
                    rtt_ms < UNKNOWN_RTT_MS && current.zip(others).is_some_and(|(current, others)| worth_moving(&current, &others))
                });
            if w.look(&parent, up, nearer, now, REORDER_HOLD + own) {
                go.push(*key);
            }
        }
    }
    // With no lock held: the watch's own thread takes them when it joins again.
    let watches = shared.watches.lock().unwrap();
    for key in go {
        if let Some(w) = watches.get(&key) {
            eprintln!("watch: a nearer node has {}'s channel {}; moving to it", w.request.streamer, w.request.channel);
            (w.go)();
        }
    }
}

/// Polls every member every [`POLL_EVERY`] until the node stops, and sooner when woken.
/// Members gone quiet ([`Member::stale`]) are left alone: the app says when to try
/// them again (reaching one, or hearing from one, makes it fresh for a while).
fn poller(shared: &Arc<Shared>) {
    let mut round: u32 = 0;
    while !shared.stop.load(Ordering::Relaxed) {
        poll_members(shared);
        reorder(shared);
        if round.is_multiple_of(KNOCK_EVERY_ROUNDS) {
            shared.knock_members();
        }
        round = round.wrapping_add(1);
        let (lock, cvar) = &shared.poll_now;
        let mut now = lock.lock().unwrap();
        if !*now {
            now = cvar.wait_timeout(now, POLL_EVERY).unwrap().0;
        }
        *now = false;
    }
}

struct Polled {
    status: NodeStatus,
    route: Route,
    rtt_ms: f64,
}

/// A channel we pass on follows its streamer's say on who may have it: `status` is the
/// streamer's latest. A status that no longer lists the channel changes nothing, so a
/// moment's gap does not open a channel shared with one group to everyone.
/// Says whether any changed (viewers here may then no longer be allowed).
fn refresh_relay_scopes(
    relays: &mut HashMap<u32, RelayEntry>,
    streamer: &str,
    status: &NodeStatus,
) -> bool {
    let mut changed = false;
    for r in relays.values_mut().filter(|r| r.streamer == streamer) {
        if let Some(c) = status.channels.iter().find(|c| c.id == r.channel)
            && r.scope != c.scope
        {
            r.scope = c.scope.clone();
            changed = true;
        }
    }
    changed
}

/// One join's place among those waiting for word that the joiner is in the voice
/// channel; given up when it goes.
struct RoomWait<'a>(&'a std::sync::atomic::AtomicUsize);

impl<'a> RoomWait<'a> {
    /// None when as many wait already as may.
    fn enter(waiters: &'a std::sync::atomic::AtomicUsize) -> Option<Self> {
        if waiters.fetch_add(1, Ordering::Relaxed) >= MAX_ROOM_WAITERS {
            waiters.fetch_sub(1, Ordering::Relaxed);
            return None;
        }
        Some(Self(waiters))
    }
}

impl Drop for RoomWait<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// What one poll of a member needs: its ID, card, last route, and the token it gave us.
type Due = (String, NodeCard, Option<Route>, Option<String>);

fn poll_members(shared: &Arc<Shared>) {
    let due: Vec<Due> = shared
        .members
        .lock()
        .unwrap()
        .values()
        .filter(|m| !m.stale())
        .map(|m| {
            (
                m.card.id.clone(),
                m.card.clone(),
                m.route.clone(),
                m.token.clone(),
            )
        })
        .collect();
    if due.is_empty() {
        return;
    }
    let results: Vec<(String, Result<Polled, SignalError>)> = thread::scope(|s| {
        let handles: Vec<_> = due
            .into_iter()
            .map(|(id, card, route, token)| {
                s.spawn(move || {
                    let result = poll_one(shared, &card, route, token);
                    (id, result)
                })
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    let mut changed = false;
    let mut rescoped = false;
    {
        let mut members = shared.members.lock().unwrap();
        for (id, result) in results {
            let Some(m) = members.get_mut(&id) else {
                continue;
            };
            let was_online = m.online();
            match result {
                Ok(p) => {
                    let same = m.status.as_ref().is_some_and(|old| {
                        NodeStatus {
                            host_time_ms: 0.0,
                            ..old.clone()
                        } == NodeStatus {
                            host_time_ms: 0.0,
                            ..p.status.clone()
                        }
                    });
                    changed |= !same || !was_online;
                    // Its card as it tells it (a poll is only taken from the member
                    // itself, see `poll_route`), but with the address that answered
                    // first: its own list starts with its LAN address, which from
                    // another network is not the way to it.
                    let mut card = p.status.node.clone();
                    // Each address is one more thing tried at every poll: a member
                    // gets no more of them than a friend's card may hold.
                    card.addresses.truncate(MAX_CARD_ADDRESSES);
                    card.media.truncate(MAX_CARD_ADDRESSES);
                    match &p.route {
                        Route::Direct(answered) => {
                            let seen = answered.to_string();
                            card.addresses.retain(|a| *a != seen);
                            card.addresses.insert(0, seen);
                        }
                        Route::Udp(_, answered) => {
                            let seen = answered.to_string();
                            card.media.retain(|a| *a != seen);
                            card.media.insert(0, seen);
                        }
                        Route::Rendezvous(_) | Route::Via(_) => {}
                    }
                    m.card = card;
                    rescoped |=
                        refresh_relay_scopes(&mut shared.relays.lock().unwrap(), &id, &p.status);
                    m.status = Some(p.status);
                    m.route = Some(p.route);
                    m.rtt.push_back(p.rtt_ms);
                    if m.rtt.len() > 5 {
                        m.rtt.pop_front();
                    }
                    m.last_ok = Some(Instant::now());
                    m.answered = Some(Instant::now());
                }
                Err(SignalError::Refused(r)) if r.reason == RefusalReason::WrongCode => {
                    // It restarted with a new code; the app links it again, with its
                    // new card, when the two next reach each other.
                    m.route = None;
                    changed |= was_online;
                }
                Err(_) => changed |= was_online && !m.online(),
            }
        }
    }
    // A channel passed on here is shared with someone else now: its viewers are checked
    // again (with the members lock let go).
    if rescoped {
        shared.evict_outsiders();
    }
    if changed {
        shared.emit(NodeEvent::Members);
    }
}

/// Asks `card` for its status over `route` first, then each of its other ways. `token`
/// is the one the member gave us, shown so the member answers as to a member.
fn poll_one(
    shared: &Shared,
    card: &NodeCard,
    route: Option<Route>,
    token: Option<String>,
) -> Result<Polled, SignalError> {
    let code: JoinCode = card
        .code
        .parse()
        .map_err(|_| SignalError::Protocol("a member's code is not a code".into()))?;
    let mut routes: Vec<Route> = route.into_iter().collect();
    for r in shared.routes_for(card) {
        if !routes.iter().any(|known| known.describe() == r.describe()) {
            routes.push(r);
        }
    }
    // A route that refuses the code is not the member: another PC may sit at an address
    // the member gave (a friend's LAN address is often ours too). Only when every route
    // refused did the member restart with a new code, which is what a refusal means to
    // `poll_members`; any other failure is kept over the refusals.
    //
    // The route that answered last is tried on its own first (it almost always answers
    // again); then every other route at once, since a member can have several addresses
    // on each of two kinds of socket, and a dead UDP address only ever times out.
    let mut refused: Option<Refusal> = None;
    let mut failed: Option<SignalError> = None;
    let mut rounds: Vec<Vec<Route>> = Vec::new();
    if !routes.is_empty() {
        rounds.push(vec![routes.remove(0)]);
    }
    if !routes.is_empty() {
        rounds.push(routes);
    }
    for round in rounds {
        let outcomes: Vec<Result<Polled, SignalError>> = thread::scope(|scope| {
            let handles: Vec<_> = round
                .into_iter()
                .map(|route| {
                    let token = token.clone();
                    scope.spawn(move || poll_route(shared, card, &code, route, token))
                })
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| Err(SignalError::Protocol("a poll panicked".into())))
                })
                .collect()
        });
        for outcome in outcomes {
            match outcome {
                Ok(polled) => return Ok(polled),
                Err(SignalError::Refused(r)) if r.reason == RefusalReason::WrongCode => {
                    refused = Some(r)
                }
                Err(e) => failed = Some(e),
            }
        }
    }
    Err(match (failed, refused) {
        (Some(e), _) => e,
        (None, Some(r)) => SignalError::Refused(r),
        (None, None) => SignalError::Unreachable("the member gave no address".into()),
    })
}

/// One route's poll: the member's status, taken only from the member itself, and only
/// when it speaks this version of the protocol.
fn poll_route(
    shared: &Shared,
    card: &NodeCard,
    code: &JoinCode,
    route: Route,
    token: Option<String>,
) -> Result<Polled, SignalError> {
    let ask = NodeAsk {
        code: card.code.clone(),
        from: Some(shared.id.clone()),
        token,
    };
    let started = Instant::now();
    let status = route.call::<NodeStatus>(code, "node", &ask, POLL_TIMEOUT)?;
    if status.version != PROTOCOL_VERSION {
        return Err(SignalError::Refused(Refusal {
            reason: RefusalReason::TooOld,
            message: "This member runs a different version of Anchor Watch. Update both apps to the same version.".into(),
        }));
    }
    if status.node.id != card.id {
        return Err(SignalError::Protocol(format!(
            "{} answered for another node",
            route.describe()
        )));
    }
    let rtt_ms = started.elapsed().as_secs_f64() * 1000.0;
    Ok(Polled {
        status,
        route,
        rtt_ms,
    })
}

/// The first STUN server that resolves, as an IPv4 address (the media socket's kind).
fn first_stun_server(servers: &[String]) -> Option<SocketAddr> {
    use std::net::ToSocketAddrs;
    servers.iter().find_map(|s| {
        s.to_socket_addrs()
            .ok()
            .and_then(|mut all| all.find(|a| a.is_ipv4()))
    })
}

/// A signaling handler for requests from `origin`, sharing the node and the guess counts
/// with the other one. Several requests may be in it at once.
fn handler(
    origin: Origin,
    shared: &Arc<Shared>,
    guesses: &Arc<Mutex<Guesses>>,
) -> impl Fn(SignalRequest, Option<IpAddr>) -> SignalReply + Send + Sync + 'static {
    let (shared, guesses) = (shared.clone(), guesses.clone());
    move |request, from| handle(request, origin, from, &shared, &guesses)
}

fn refuse(reason: RefusalReason, message: &str) -> SignalReply {
    SignalReply::Refused(Refusal {
        reason,
        message: message.into(),
    })
}

fn handle(
    request: SignalRequest,
    origin: Origin,
    from: Option<IpAddr>,
    shared: &Shared,
    guesses: &Mutex<Guesses>,
) -> SignalReply {
    handle_from(request, origin, from, None, shared, guesses)
}

/// As [`handle`]; `udp` is the address a request over the media socket came from.
fn handle_from(
    request: SignalRequest,
    origin: Origin,
    from: Option<IpAddr>,
    udp: Option<SocketAddr>,
    shared: &Shared,
    guesses: &Mutex<Guesses>,
) -> SignalReply {
    let wrong_code = "That code does not match this stream.";
    // For a request that names a member without the token this node gave that member.
    let no_token = "Your copy of Anchor Watch did not show the token this PC gave it. Restart both apps so they introduce themselves again.";
    // Requests from the internet: only ever with the code, and not from a guesser. All
    // that come through the rendezvous server are from the internet, and so is anything
    // whose address is unknown (the LAN always has one). The guess counts are locked
    // only while they are looked at, so a slow join does not hold up other requests.
    let outsider: Option<Option<IpAddr>> = match origin {
        Origin::Direct | Origin::Udp => match from {
            Some(ip) if nat::is_local_network(ip) => None,
            other => Some(other),
        },
        Origin::Rendezvous | Origin::Forwarded => Some(from),
    };
    // Wrong codes in requests a friend passed on are counted toward nobody: all of
    // them would share one count (no address), and one contact could block the rest.
    // The friend passing them on allows each contact only so many.
    let counted = origin != Origin::Forwarded;
    if counted && let Some(ip) = outsider {
        let mut guesses = guesses.lock().unwrap();
        if guesses.blocked(ip) {
            return refuse(
                RefusalReason::WrongCode,
                "Too many wrong codes from your network. Wait ten minutes, then try again.",
            );
        }
        if guesses.too_many(ip) {
            return refuse(
                RefusalReason::Busy,
                "Too many requests from your network. Wait a moment, then try again.",
            );
        }
    }
    // A request from the internet that names a member without that member's token, or
    // a sealed message that does not open as its sender's, is counted like a wrong code.
    let bad_proof = || {
        if counted && let Some(ip) = outsider {
            guesses.lock().unwrap().wrong(ip);
        }
    };
    let code = shared.code;
    let matches = |given: &str| given.replace('-', "").to_uppercase() == code.compact();
    // The group's requests always carry the code, from anywhere.
    let given = match &request {
        SignalRequest::Node(a) => Some(a.code.as_str()),
        SignalRequest::Thumb(t) => Some(t.code.as_str()),
        SignalRequest::Sound(s) => Some(s.code.as_str()),
        SignalRequest::Bite(b) => Some(b.code.as_str()),
        _ => None,
    };
    if let Some(given) = given
        && !matches(given)
    {
        if counted && let Some(ip) = outsider {
            guesses.lock().unwrap().wrong(ip);
        }
        return refuse(RefusalReason::WrongCode, wrong_code);
    }
    match request {
        SignalRequest::Info {
            code: given,
            channel,
            streamer,
        } => {
            if let Some(ip) = outsider
                && !given.as_deref().is_some_and(matches)
            {
                if counted {
                    guesses.lock().unwrap().wrong(ip);
                }
                return refuse(RefusalReason::WrongCode, wrong_code);
            }
            let state = match shared.resolve(channel, streamer.as_deref()) {
                // Whoever asks is not named here, so what a channel shared with a group
                // or a voice channel says of itself is left out: only how many audio
                // tracks it has, which a joiner's offer is made from. The rest comes
                // with the answer to a join, to those let in.
                Some((key, state, _)) if shared.scope_of_key(key).is_some() => StreamState {
                    name: shared.name.lock().unwrap().clone(),
                    tracks: state
                        .tracks
                        .iter()
                        .map(|_| aw_proto::TrackInfo {
                            name: String::new(),
                            sending: true,
                            available: true,
                            muted: false,
                        })
                        .collect(),
                    video: None,
                },
                Some((_, state, _)) => state,
                // Channel 0 is no channel: the node itself, asked after by whoever
                // lists the nodes on the LAN (`discovery`). It tells its name, and
                // nothing of its channels.
                None if channel == 0 && streamer.is_none() => StreamState {
                    name: shared.name.lock().unwrap().clone(),
                    tracks: Vec::new(),
                    video: None,
                },
                None => {
                    return refuse(
                        RefusalReason::Full,
                        "That channel is not available here any more.",
                    );
                }
            };
            SignalReply::Info(HostInfo {
                version: PROTOCOL_VERSION,
                state,
                host_time_ms: epoch_ms(SystemTime::now()),
            })
        }
        SignalRequest::Join(join) => {
            if shared.ended.load(Ordering::Relaxed) {
                return refuse(RefusalReason::Ended, "This stream has ended.");
            }
            if join.version != PROTOCOL_VERSION {
                return refuse(
                    RefusalReason::TooOld,
                    "This host runs a different version of Anchor Watch. Update both apps to the same version.",
                );
            }
            if !matches(&join.code) {
                if counted && let Some(ip) = outsider {
                    guesses.lock().unwrap().wrong(ip);
                }
                return refuse(RefusalReason::WrongCode, wrong_code);
            }
            // Who is joining: a member that showed its token, a stranger with the code,
            // or someone naming a member it is not (or naming this node itself).
            let node = match shared.asker(join.node.as_deref(), join.token.as_deref()) {
                Asker::Member(id) => Some(id),
                Asker::Stranger => None,
                Asker::Unproven(_) | Asker::Impostor => {
                    bad_proof();
                    return refuse(RefusalReason::BadRequest, no_token);
                }
            };
            let own = join.streamer.as_deref().is_none_or(|s| s == shared.id);
            // A channel shared with one group goes only to its members.
            let scope = if own {
                shared
                    .channels
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|c| c.own.id == join.channel)
                    .and_then(|c| c.own.scope.clone())
            } else {
                shared
                    .relays
                    .lock()
                    .unwrap()
                    .values()
                    .find(|r| {
                        Some(r.streamer.as_str()) == join.streamer.as_deref()
                            && r.channel == join.channel
                    })
                    .and_then(|r| r.scope.clone())
            };
            // A channel the asker may not see is answered as one that is not there
            // (the same words as below), so asking does not show that it is.
            let missing = || {
                if own {
                    refuse(
                        RefusalReason::Ended,
                        "That channel is not available any more.",
                    )
                } else {
                    refuse(
                        RefusalReason::Full,
                        "This member no longer passes that channel on.",
                    )
                }
            };
            if !shared.may_see(scope.as_deref(), node.as_deref()) {
                return missing();
            }
            let Some((key, state, direct_slots)) =
                shared.resolve(join.channel, join.streamer.as_deref())
            else {
                return missing();
            };
            // Seats on this channel, not counting the joiner's own (a rejoin replaces it).
            let others: Vec<ViewerStatus> = shared
                .rtc
                .viewers()
                .into_iter()
                .filter(|v| v.channel == key)
                .filter(|v| node.is_none() || v.node != node)
                .collect();
            // The checks here are a quick answer; the seat itself is counted again on
            // the host's session thread (`Joining::limit`), where joins arrive one at a
            // time, so two that arrive together cannot both get the last seat.
            let limit = match direct_slots {
                Some(slots) => {
                    let shared_seats = others.iter().filter(|v| !v.dedicated).count() as u32;
                    if !join.dedicated && shared_seats >= slots {
                        return refuse(
                            RefusalReason::Full,
                            "This channel already goes straight to as many viewers as it may; get it from one of them.",
                        );
                    }
                    ChannelLimit::Direct(slots)
                }
                None => {
                    let slots = shared.relay_slots;
                    if others.len() as u32 >= slots {
                        return refuse(
                            RefusalReason::Full,
                            "This member passes the channel on to as many as it can.",
                        );
                    }
                    // Never pass a channel back to where it comes from, and take nobody
                    // in while our own way to it is down: there is nothing to pass on.
                    let (parent, down) = match shared.relays.lock().unwrap().get(&key) {
                        Some(r) => (Some(r.parent.clone()), r.down.is_some()),
                        None => (None, false),
                    };
                    if down {
                        return refuse(
                            RefusalReason::Full,
                            "This member is getting the channel back itself; get it from another.",
                        );
                    }
                    if node.is_some() && node == parent {
                        return refuse(
                            RefusalReason::Full,
                            "This member gets the channel from you.",
                        );
                    }
                    ChannelLimit::Relay(slots)
                }
            };
            // Shared in a voice channel: only for who is in it. Word that the joiner
            // came in may still be on its way here, so a join waits a moment before it
            // is told no. Only a few wait at once, and none on the thread that answers
            // the rendezvous server's requests one after another: a member outside the
            // channel must not be able to hold up everyone else's requests.
            let not_in_room = || {
                refuse(
                    RefusalReason::BadRequest,
                    "That channel is only for who is in its voice channel.",
                )
            };
            if !shared.may_watch(scope.as_deref(), node.as_deref()) {
                let waiting = (origin != Origin::Rendezvous)
                    .then(|| RoomWait::enter(&shared.room_waiters))
                    .flatten();
                if waiting.is_none() {
                    return not_in_room();
                }
                let asked = Instant::now();
                while !shared.may_watch(scope.as_deref(), node.as_deref()) {
                    if asked.elapsed() >= ROOM_WORD_WAIT {
                        return not_in_room();
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            }
            let Ok(offer) = serde_json::from_value::<SdpOffer>(join.offer) else {
                return refuse(
                    RefusalReason::BadRequest,
                    "The join request had no valid offer.",
                );
            };
            let asker = node.clone();
            let joining = Joining {
                channel: key,
                viewer_name: join.viewer_name,
                session_token: join.session_token,
                dedicated: join.dedicated && own,
                node,
                // Anyone not on our network may be behind a router of their own: both
                // sides check paths then, from their addresses on the internet.
                full_ice: origin == Origin::Rendezvous || outsider.is_some(),
                limit: Some(limit),
            };
            match shared.rtc.offer(offer, joining, Duration::from_secs(5)) {
                Ok(admitted) => {
                    // Word that the joiner left (or that the channel is shared with
                    // someone else now) may have come while it was being let in, after
                    // the viewers were last looked over: look at this one again.
                    let scope = shared.scope_of_key(key);
                    if !shared.may_watch(scope.as_deref(), asker.as_deref()) {
                        shared.rtc.evict(admitted.viewer_id, ended_json());
                        return not_in_room();
                    }
                    SignalReply::Joined(JoinResponse {
                        viewer_id: admitted.viewer_id,
                        answer: serde_json::to_value(&admitted.answer).expect("serializable"),
                        state,
                        session_token: admitted.session_token,
                    })
                }
                Err(refusal) => SignalReply::Refused(refusal),
            }
        }
        SignalRequest::Leave(leave) => {
            // Only a viewer's own token lets it go, from anywhere: viewer numbers are
            // small and easily guessed, and every viewer has its token from joining.
            shared.rtc.leave(leave.viewer_id, leave.session_token);
            SignalReply::Done
        }
        SignalRequest::Node(ask) => match shared.asker(ask.from.as_deref(), ask.token.as_deref()) {
            Asker::Member(id) => {
                // Its poll reached us: it is there, whether or not our own polls of it
                // get through.
                shared.heard(&id);
                SignalReply::Status(Box::new(shared.status_for(Some(&id))))
            }
            Asker::Stranger => SignalReply::Status(Box::new(shared.status_for(None))),
            Asker::Unproven(_) | Asker::Impostor => {
                bad_proof();
                refuse(RefusalReason::BadRequest, no_token)
            }
        },
        SignalRequest::Peer(body) => {
            let handler = shared.peer_handler.lock().unwrap().clone();
            let Some(handler) = handler else {
                return refuse(RefusalReason::Busy, "This node is still starting.");
            };
            let from = PeerFrom {
                ip: from,
                rendezvous: origin == Origin::Rendezvous,
                via: None,
                udp,
            };
            match handler(body, from) {
                Ok(v) => SignalReply::Peer(v),
                Err(r) => {
                    // Not from who it says, or from someone blocked: a guess. The app
                    // says so with this reason, and with another for a message that is
                    // only late or under a session it lost.
                    if r.reason == RefusalReason::WrongCode {
                        bad_proof();
                    }
                    SignalReply::Refused(r)
                }
            }
        }
        SignalRequest::Thumb(ask) => {
            // A channel's picture goes to whoever may watch the channel: the same check
            // as a join, so what is shared in a voice channel is not shown outside it.
            let asker = match shared.asker(ask.from.as_deref(), ask.token.as_deref()) {
                Asker::Member(id) => Some(id),
                Asker::Stranger => None,
                Asker::Unproven(_) | Asker::Impostor => {
                    bad_proof();
                    return refuse(RefusalReason::BadRequest, no_token);
                }
            };
            let channels = shared.channels.lock().unwrap();
            // The same answer for a channel hidden from the asker as for one with no
            // picture yet, so a hidden channel is not given away.
            let no_picture = || {
                refuse(
                    RefusalReason::BadRequest,
                    "That channel has no picture yet.",
                )
            };
            match channels.iter().find(|c| c.own.id == ask.channel) {
                Some(c) if shared.may_watch(c.own.scope.as_deref(), asker.as_deref()) => {
                    match &c.thumb {
                        Some(jpeg) => SignalReply::Blob(Blob::new("image/jpeg", jpeg)),
                        None => no_picture(),
                    }
                }
                _ => no_picture(),
            }
        }
        SignalRequest::Sound(play) => {
            // The bite plays as the member's: only that member, with its token, may say so.
            match shared.asker(Some(&play.from), Some(&play.token)) {
                Asker::Member(from) => {
                    shared.emit(NodeEvent::Sound {
                        from,
                        id: play.id,
                        age: play.age,
                        intro: play.intro,
                    });
                    SignalReply::Done
                }
                Asker::Stranger => refuse(
                    RefusalReason::BadRequest,
                    "Only members can play sounds here.",
                ),
                Asker::Unproven(_) | Asker::Impostor => {
                    bad_proof();
                    refuse(RefusalReason::BadRequest, no_token)
                }
            }
        }
        SignalRequest::Bite(ask) => {
            // Sound files are for members, whichever group they are in.
            let member = match shared.asker(ask.from.as_deref(), ask.token.as_deref()) {
                Asker::Member(member) => member,
                Asker::Stranger => {
                    return refuse(
                        RefusalReason::BadRequest,
                        "Only members can fetch sounds here.",
                    );
                }
                Asker::Unproven(_) | Asker::Impostor => {
                    bad_proof();
                    return refuse(RefusalReason::BadRequest, no_token);
                }
            };
            let sounds = shared.sounds.lock().unwrap();
            let Some((_, bytes)) = sounds.iter().find(|(c, _)| c.id == ask.id) else {
                return refuse(RefusalReason::BadRequest, "There is no such sound here.");
            };
            // A copy to keep is one every ten seconds per member; a bite fetched to be played
            // is not counted (a board is fetched button by button).
            if ask.copy
                && let Err(wait) = shared.copies.once(&member)
            {
                return refuse(RefusalReason::Busy, &aw_proto::limit::wait_text(wait));
            }
            SignalReply::Blob(Blob::new("audio/ogg", bytes))
        }
    }
}

#[cfg(test)]
mod tests {
    use aw_proto::JoinRequest;
    use aw_proto::LeaveRequest;

    use super::*;

    fn shared() -> Arc<Shared> {
        let rtc = Arc::new(RtcHost::start("127.0.0.1".parse().unwrap(), 0, 1).unwrap());
        Arc::new(Shared {
            id: "0123456789abcdef".into(),
            name: Mutex::new("Chris".into()),
            hevc: Mutex::new((false, None)),
            code: "K7Q-4MZ".parse().unwrap(),
            rtc,
            relay_slots: 2,
            address: Mutex::new("127.0.0.1:1".parse().unwrap()),
            address6: Mutex::new(None),
            public_signal: Mutex::new(None),
            rendezvous: Mutex::new(None),
            rendezvous_relay: Mutex::new(None),
            friend_relay: Mutex::new(None),
            relay_only: false,
            relay_secret: Vec::new(),
            relay_cap: AtomicU64::new(DEFAULT_RELAY_CAP),
            relay_address: Mutex::new(None),
            channels: Mutex::new(Vec::new()),
            relays: Mutex::new(HashMap::new()),
            sounds: Mutex::new(Vec::new()),
            copies: aw_proto::limit::Downloads::new(),
            members: Mutex::new(HashMap::new()),
            issued: Mutex::new(HashMap::new()),
            on_event: Arc::new(|_| {}),
            ended: AtomicBool::new(false),
            next_key: AtomicU32::new(RELAY_KEY_BASE),
            watches: Mutex::new(HashMap::new()),
            stun_servers: Vec::new(),
            poll_now: (Mutex::new(false), Condvar::new()),
            stop: AtomicBool::new(false),
            peer_handler: Mutex::new(None),
            scopes: Mutex::new(HashMap::new()),
            rooms: Mutex::new(HashMap::new()),
            room_waiters: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    fn refused(reply: &SignalReply) -> bool {
        matches!(reply, SignalReply::Refused(r) if r.reason == RefusalReason::WrongCode)
    }

    #[test]
    fn the_internet_gets_answers_only_with_the_code_and_guessers_are_stopped() {
        let shared = shared();
        let guesses = Mutex::new(Guesses::default());
        let ask = |request, from: &str| {
            handle(
                request,
                Origin::Direct,
                Some(from.parse().unwrap()),
                &shared,
                &guesses,
            )
        };
        let info = |code: Option<&str>| SignalRequest::Info {
            code: code.map(Into::into),
            channel: 0,
            streamer: None,
        };
        let join = |code: &str| {
            SignalRequest::Join(JoinRequest {
                version: PROTOCOL_VERSION,
                code: code.into(),
                viewer_name: "Sam".into(),
                offer: serde_json::json!({}),
                session_token: None,
                channel: 0,
                streamer: None,
                dedicated: false,
                node: None,
                token: None,
            })
        };

        // The LAN may ask without the code, as discovery does.
        assert!(matches!(
            ask(info(None), "192.168.1.30"),
            SignalReply::Info(_)
        ));
        // The internet may not, and the code is accepted however it was typed.
        assert!(refused(&ask(info(None), "198.51.100.4")));
        assert!(matches!(
            ask(info(Some("k7q-4mz")), "198.51.100.4"),
            SignalReply::Info(_)
        ));

        // Ten wrong codes from one address, counting that first try, and it is turned
        // away even with the right one; another address is not.
        for _ in 0..9 {
            assert!(refused(&ask(join("AAAAAA"), "198.51.100.4")));
        }
        assert!(refused(&ask(info(Some("K7Q4MZ")), "198.51.100.4")));
        assert!(matches!(
            ask(info(Some("K7Q4MZ")), "203.0.113.50"),
            SignalReply::Info(_)
        ));
        // The LAN is never turned away for guessing.
        for _ in 0..12 {
            assert!(refused(&ask(join("AAAAAA"), "192.168.1.30")));
        }
        assert!(matches!(
            ask(info(None), "192.168.1.30"),
            SignalReply::Info(_)
        ));
        // The group's requests need the code even on the LAN.
        let status = |code: &str| {
            SignalRequest::Node(NodeAsk {
                code: code.into(),
                from: None,
                token: None,
            })
        };
        assert!(refused(&ask(status("AAAAAA"), "192.168.1.30")));
        assert!(matches!(
            ask(status("K7Q4MZ"), "192.168.1.30"),
            SignalReply::Status(_)
        ));
        // A join's code is read the same way as everyone else's: with or without the
        // dash, in any case. (It then fails on its empty offer, not on the code.)
        assert!(!refused(&ask(join("k7q-4mz"), "192.168.1.30")));

        // Leaving with a token that is no viewer's does nothing (and says nothing), from
        // anywhere.
        let leave = |from: &str| {
            ask(
                SignalRequest::Leave(LeaveRequest {
                    viewer_id: 1,
                    session_token: "not a viewer's token".into(),
                }),
                from,
            )
        };
        assert!(matches!(leave("203.0.113.50"), SignalReply::Done));
        assert!(matches!(leave("192.168.1.30"), SignalReply::Done));
    }

    /// One address on the internet gets only so many requests per window, right or
    /// wrong, member or not; a request a friend passed on counts toward nobody.
    #[test]
    fn an_address_on_the_internet_has_a_request_budget() {
        let shared = shared();
        let guesses = Mutex::new(Guesses::default());
        let outside: IpAddr = "203.0.113.9".parse().unwrap();
        let status = || {
            SignalRequest::Node(NodeAsk {
                code: "K7Q4MZ".into(),
                from: None,
                token: None,
            })
        };
        for _ in 0..MAX_REQUESTS {
            assert!(matches!(
                handle(status(), Origin::Udp, Some(outside), &shared, &guesses),
                SignalReply::Status(_)
            ));
        }
        match handle(status(), Origin::Udp, Some(outside), &shared, &guesses) {
            SignalReply::Refused(r) => assert_eq!(r.reason, RefusalReason::Busy),
            other => panic!("not refused: {}", matches!(other, SignalReply::Status(_))),
        }
        // Another address, and the LAN, are not affected.
        let other: IpAddr = "198.51.100.4".parse().unwrap();
        assert!(matches!(
            handle(status(), Origin::Udp, Some(other), &shared, &guesses),
            SignalReply::Status(_)
        ));
        let lan: IpAddr = "192.168.1.9".parse().unwrap();
        assert!(matches!(
            handle(status(), Origin::Direct, Some(lan), &shared, &guesses),
            SignalReply::Status(_)
        ));
        // Passed on by a friend: not counted, and not refused.
        for _ in 0..MAX_REQUESTS_WITHOUT_ADDRESS + 1 {
            assert!(matches!(
                handle(status(), Origin::Forwarded, None, &shared, &guesses),
                SignalReply::Status(_)
            ));
        }
    }

    /// Requests through a rendezvous server that does not say where they came from
    /// share one guess count, with room for a few strangers' wrong codes before every
    /// member is shut out along with them.
    #[test]
    fn guesses_without_an_address_are_counted_together_but_generously() {
        let shared = shared();
        let guesses = Mutex::new(Guesses::default());
        let ask = |request| handle(request, Origin::Rendezvous, None, &shared, &guesses);
        let status = |code: &str| {
            SignalRequest::Node(NodeAsk {
                code: code.into(),
                from: None,
                token: None,
            })
        };
        for _ in 0..MAX_GUESSES {
            assert!(refused(&ask(status("AAAAAA"))));
        }
        // Ten wrong codes from strangers do not shut a member out...
        assert!(matches!(ask(status("K7Q4MZ")), SignalReply::Status(_)));
        for _ in MAX_GUESSES..MAX_GUESSES_WITHOUT_ADDRESS {
            assert!(refused(&ask(status("AAAAAA"))));
        }
        // ...but a hundred do, since a guesser must be stopped somewhere.
        assert!(refused(&ask(status("K7Q4MZ"))));
    }

    /// A channel passed on for a member follows the member's latest word on who may
    /// have it; a status that leaves the channel out changes nothing.
    #[test]
    fn a_relayed_channel_follows_its_streamers_scope() {
        let mut relays = HashMap::new();
        relays.insert(
            RELAY_KEY_BASE,
            RelayEntry {
                streamer: "fedcba9876543210".into(),
                channel: 1,
                scope: None,
                parent: "fedcba9876543210".into(),
                state: StreamState {
                    name: "Sam".into(),
                    tracks: Vec::new(),
                    video: None,
                },
                latency: VecDeque::new(),
                down: None,
                sent_on: false,
            },
        );
        let status = |channels: Vec<ChannelInfo>| NodeStatus {
            shows_hevc: false,
            shares_hevc: None,
            version: PROTOCOL_VERSION,
            node: NodeCard {
                id: "fedcba9876543210".into(),
                name: "Sam".into(),
                code: "AB3DEF".into(),
                addresses: Vec::new(),
                rendezvous: None,
                media: Vec::new(),
            },
            channels,
            relays: Vec::new(),
            sounds: Vec::new(),
            host_time_ms: 0.0,
        };
        let channel = |scope: Option<&str>| ChannelInfo {
            id: 1,
            name: "Monitor 1".into(),
            kind: ChannelKind::Display,
            state: StreamState {
                name: "Sam".into(),
                tracks: Vec::new(),
                video: None,
            },
            thumb: 0,
            direct: 0,
            direct_slots: 1,
            dedicated: 0,
            scope: scope.map(Into::into),
        };
        // Sam shares the channel with a group now.
        refresh_relay_scopes(
            &mut relays,
            "fedcba9876543210",
            &status(vec![channel(Some("g1"))]),
        );
        assert_eq!(relays[&RELAY_KEY_BASE].scope.as_deref(), Some("g1"));
        // A status without the channel leaves that as it was.
        refresh_relay_scopes(&mut relays, "fedcba9876543210", &status(Vec::new()));
        assert_eq!(relays[&RELAY_KEY_BASE].scope.as_deref(), Some("g1"));
        // Someone else's status says nothing about Sam's channel.
        refresh_relay_scopes(
            &mut relays,
            "0123456789abcdef",
            &status(vec![channel(None)]),
        );
        assert_eq!(relays[&RELAY_KEY_BASE].scope.as_deref(), Some("g1"));
        // And Sam opening it up again is heard too.
        refresh_relay_scopes(
            &mut relays,
            "fedcba9876543210",
            &status(vec![channel(None)]),
        );
        assert_eq!(relays[&RELAY_KEY_BASE].scope, None);
    }

    /// Polling tries each of a member's addresses in turn. Another PC at one of them
    /// (its LAN address is often ours too) refuses the code, or answers as itself; the
    /// poll moves on to the next address rather than give the member up for restarted.
    #[test]
    fn the_poller_passes_over_strangers_at_a_members_address() {
        let shared = shared();
        let card = NodeCard {
            id: "fedcba9876543210".into(),
            name: "Sam".into(),
            code: "AB3DEF".into(),
            addresses: Vec::new(),
            rendezvous: None,
            media: Vec::new(),
        };
        let answers = |node_id: &'static str| {
            let node_id = node_id.to_string();
            SignalServer::start(0, move |request, _| match request {
                SignalRequest::Node(_) => SignalReply::Status(Box::new(NodeStatus {
                    shows_hevc: false,
                    shares_hevc: None,
                    version: PROTOCOL_VERSION,
                    node: NodeCard {
                        id: node_id.clone(),
                        name: "Sam".into(),
                        code: "AB3DEF".into(),
                        addresses: Vec::new(),
                        rendezvous: None,
                        media: Vec::new(),
                    },
                    channels: Vec::new(),
                    relays: Vec::new(),
                    sounds: Vec::new(),
                    host_time_ms: 0.0,
                })),
                _ => refuse(RefusalReason::BadRequest, "not in this test"),
            })
            .unwrap()
        };
        let stranger = SignalServer::start(0, |_, _| {
            refuse(
                RefusalReason::WrongCode,
                "That code does not match this stream.",
            )
        })
        .unwrap();
        let impostor = answers("0123456789abcdef");
        let sam = answers("fedcba9876543210");
        let at = |s: &SignalServer| format!("127.0.0.1:{}", s.port);
        let closed = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().to_string()
        };

        let mut sam_card = card.clone();
        sam_card.addresses = vec![at(&stranger), at(&impostor), at(&sam)];
        let polled = poll_one(&shared, &sam_card, None, None).unwrap();
        assert_eq!(polled.route.describe(), at(&sam));
        assert_eq!(polled.status.node.id, card.id);

        // Every address refusing the code means Sam really has a new one.
        let mut only_strangers = card.clone();
        only_strangers.addresses = vec![at(&stranger)];
        match poll_one(&shared, &only_strangers, None, None) {
            Err(SignalError::Refused(r)) => assert_eq!(r.reason, RefusalReason::WrongCode),
            other => panic!("{:?}", other.err()),
        }
        // A stranger refusing while Sam's own address does not answer: Sam is away,
        // not restarted.
        let mut away = card.clone();
        away.addresses = vec![at(&stranger), closed];
        assert!(matches!(
            poll_one(&shared, &away, None, None),
            Err(SignalError::Unreachable(_))
        ));
    }

    /// Channel 0 is no channel: an info for it tells the node's name alone (the LAN list
    /// asks so), whatever the node's channels are, and a join gets nothing by it.
    #[test]
    fn channel_zero_tells_the_nodes_name_and_joins_nothing() {
        let shared = shared();
        let guesses = Mutex::new(Guesses::default());
        let lan = Some("192.168.1.30".parse().unwrap());
        shared.channels.lock().unwrap().push(ChannelEntry {
            own: OwnChannel {
                id: 1,
                name: "Monitor 1".into(),
                kind: ChannelKind::Display,
                state: StreamState {
                    name: "Chris".into(),
                    tracks: vec![aw_proto::TrackInfo {
                        name: "Desktop".into(),
                        sending: true,
                        available: true,
                        muted: false,
                    }],
                    video: None,
                },
                direct_slots: 1,
                scope: None,
            },
            thumb: None,
            thumb_version: 0,
        });
        let info = |channel| {
            handle(
                SignalRequest::Info {
                    code: None,
                    channel,
                    streamer: None,
                },
                Origin::Direct,
                lan,
                &shared,
                &guesses,
            )
        };
        match info(0) {
            SignalReply::Info(info) => {
                assert_eq!(info.state.name, "Chris");
                assert!(info.state.tracks.is_empty());
            }
            _ => panic!("no info"),
        }
        assert!(matches!(info(1), SignalReply::Info(i) if i.state.tracks.len() == 1));
        assert!(matches!(info(2), SignalReply::Refused(_)));
        let join = SignalRequest::Join(JoinRequest {
            version: PROTOCOL_VERSION,
            code: "K7Q4MZ".into(),
            viewer_name: "Sam".into(),
            offer: serde_json::json!({}),
            session_token: None,
            channel: 0,
            streamer: None,
            dedicated: false,
            node: None,
            token: None,
        });
        match handle(join, Origin::Direct, lan, &shared, &guesses) {
            SignalReply::Refused(r) => assert!(r.message.contains("not available"), "{r:?}"),
            _ => panic!("joined"),
        }
    }

    /// A member whose status is of another version of the protocol is refused as a join
    /// from such a copy is: it is not polled into being online, and nothing of what it
    /// says is kept.
    #[test]
    fn the_poller_refuses_a_member_of_another_version() {
        let shared = shared();
        let newer = SignalServer::start(0, |request, _| match request {
            SignalRequest::Node(_) => SignalReply::Status(Box::new(NodeStatus {
                shows_hevc: false,
                shares_hevc: None,
                version: PROTOCOL_VERSION + 1,
                node: NodeCard {
                    id: "fedcba9876543210".into(),
                    name: "Sam".into(),
                    code: "AB3DEF".into(),
                    addresses: Vec::new(),
                    rendezvous: None,
                    media: Vec::new(),
                },
                channels: Vec::new(),
                relays: Vec::new(),
                sounds: Vec::new(),
                host_time_ms: 0.0,
            })),
            _ => refuse(RefusalReason::BadRequest, "not in this test"),
        })
        .unwrap();
        let card = NodeCard {
            id: "fedcba9876543210".into(),
            name: "Sam".into(),
            code: "AB3DEF".into(),
            addresses: vec![format!("127.0.0.1:{}", newer.port)],
            rendezvous: None,
            media: Vec::new(),
        };
        match poll_one(&shared, &card, None, None) {
            Err(SignalError::Refused(r)) => assert_eq!(r.reason, RefusalReason::TooOld),
            other => panic!("{:?}", other.err()),
        }
        // Linked and polled, it stays away.
        assert!(shared.add_members(std::slice::from_ref(&card)));
        poll_members(&shared);
        let members = shared.members.lock().unwrap();
        let sam = &members[&card.id];
        assert!(!sam.online() && sam.status.is_none() && sam.route.is_none());
    }

    /// A sound plays as the member's whose bite it is: a stranger's is refused, a linked
    /// member's that shows its token is passed to the owner.
    #[test]
    fn sounds_come_only_from_members() {
        let played = Arc::new(Mutex::new(Vec::new()));
        let shared = {
            let played = played.clone();
            let mut shared = Arc::try_unwrap(shared()).ok().expect("not shared yet");
            shared.on_event = Arc::new(move |e| played.lock().unwrap().push(e));
            Arc::new(shared)
        };
        let guesses = Mutex::new(Guesses::default());
        let sam = "fedcba9876543210";
        let token = new_token();
        let play = || {
            SignalRequest::Sound(SoundPlay {
                code: "K7Q4MZ".into(),
                from: sam.into(),
                token: token.clone(),
                id: "Sam_000".into(),
                age: 42,
                intro: false,
            })
        };
        let lan = Some("192.168.1.30".parse().unwrap());
        assert!(matches!(
            handle(play(), Origin::Direct, lan, &shared, &guesses),
            SignalReply::Refused(_)
        ));
        assert!(played.lock().unwrap().is_empty());
        let card = NodeCard {
            id: sam.into(),
            name: "Sam".into(),
            code: "AB3DEF".into(),
            addresses: vec!["192.168.1.30:47800".into()],
            rendezvous: None,
            media: Vec::new(),
        };
        assert!(shared.add_members(&[card]));
        shared
            .issued
            .lock()
            .unwrap()
            .insert(sam.to_string(), token.clone());
        assert!(matches!(
            handle(play(), Origin::Direct, lan, &shared, &guesses),
            SignalReply::Done
        ));
        assert_eq!(
            *played.lock().unwrap(),
            [NodeEvent::Sound {
                from: sam.into(),
                id: "Sam_000".into(),
                age: 42,
                intro: false
            }]
        );
    }

    /// A member's requests count as the member's only with the token this node gave it:
    /// a wrong or missing token is turned away, a stranger with the code sees only what
    /// is shared with everyone, and a channel shared with a group shows its picture to
    /// that group alone.
    #[test]
    fn members_prove_who_they_are_with_their_token() {
        let shared = shared();
        let guesses = Mutex::new(Guesses::default());
        let lan = Some("192.168.1.30".parse().unwrap());
        let ask = |request| handle(request, Origin::Direct, lan, &shared, &guesses);
        let bad_request = |reply: &SignalReply| matches!(reply, SignalReply::Refused(r) if r.reason == RefusalReason::BadRequest);
        let (sam, tom) = ("fedcba9876543210", "1111222233334444");
        let card = |id: &str, name: &str| NodeCard {
            id: id.into(),
            name: name.into(),
            code: "AB3DEF".into(),
            addresses: vec!["192.168.1.30:47800".into()],
            rendezvous: None,
            media: Vec::new(),
        };
        assert!(shared.add_members(&[card(sam, "Sam"), card(tom, "Tom")]));
        let sam_token = new_token();
        let tom_token = new_token();
        assert_ne!(sam_token, tom_token);
        assert!(is_node_token(&sam_token));
        shared.issued.lock().unwrap().extend([
            (sam.to_string(), sam_token.clone()),
            (tom.to_string(), tom_token.clone()),
        ]);
        // Sam is in group g1; the one channel is shared with that group.
        shared
            .scopes
            .lock()
            .unwrap()
            .insert("g1".into(), [sam.to_string()].into_iter().collect());
        shared.channels.lock().unwrap().push(ChannelEntry {
            own: OwnChannel {
                id: 1,
                name: "Monitor 1".into(),
                kind: ChannelKind::Display,
                state: StreamState {
                    name: "Chris".into(),
                    tracks: Vec::new(),
                    video: None,
                },
                direct_slots: 1,
                scope: Some("g1".into()),
            },
            thumb: Some(Arc::new(b"jpeg".to_vec())),
            thumb_version: 1,
        });
        shared.sounds.lock().unwrap().push((
            SoundCard {
                id: "Chris_000".into(),
                age: 7,
                name: "Horn".into(),
                icon: String::new(),
                gain: 1.0,
                duration_ms: 500,
                mark: 0,
            },
            Arc::new(b"ogg".to_vec()),
        ));

        // The status: Sam sees the channel with the token, nobody else does.
        let status = |from: Option<&str>, token: Option<&str>| {
            ask(SignalRequest::Node(NodeAsk {
                code: "K7Q4MZ".into(),
                from: from.map(Into::into),
                token: token.map(Into::into),
            }))
        };
        let channels = |reply: SignalReply| match reply {
            SignalReply::Status(s) => s.channels.len(),
            other => panic!("not a status: {}", matches!(other, SignalReply::Refused(_))),
        };
        assert_eq!(channels(status(Some(sam), Some(&sam_token))), 1);
        assert_eq!(channels(status(Some(tom), Some(&tom_token))), 0);
        assert_eq!(
            channels(status(None, None)),
            0,
            "a stranger sees no scoped channel"
        );
        assert!(bad_request(&status(Some(sam), None)), "no token");
        assert!(
            bad_request(&status(Some(sam), Some(&tom_token))),
            "another's token"
        );
        assert!(
            bad_request(&status(Some(sam), Some(&sam_token[..31]))),
            "a short token"
        );
        assert!(
            bad_request(&status(Some(sam), Some(&format!("{sam_token}0")))),
            "a long token"
        );
        assert!(
            bad_request(&status(Some(&shared.id), Some(&sam_token))),
            "as this node"
        );
        // Someone we never linked is a stranger, token or not.
        assert_eq!(
            channels(status(Some("9999888877776666"), Some(&sam_token))),
            0
        );

        // The picture follows the same rule, and a hidden channel looks like one with no
        // picture.
        let thumb = |from: Option<&str>, token: Option<&str>| {
            ask(SignalRequest::Thumb(ThumbAsk {
                code: "K7Q4MZ".into(),
                channel: 1,
                from: from.map(Into::into),
                token: token.map(Into::into),
            }))
        };
        assert!(matches!(
            thumb(Some(sam), Some(&sam_token)),
            SignalReply::Blob(_)
        ));
        let hidden = thumb(Some(tom), Some(&tom_token));
        match (&hidden, &thumb(None, None)) {
            (SignalReply::Refused(a), SignalReply::Refused(b)) => assert_eq!(a.message, b.message),
            _ => panic!("the picture went out"),
        }
        assert!(bad_request(&thumb(Some(sam), None)));
        assert!(bad_request(&thumb(Some(sam), Some(&tom_token))));

        // Sound files go to members only; a bite plays only as the member that showed
        // its token.
        let bite = |from: Option<&str>, token: Option<&str>| {
            ask(SignalRequest::Bite(BiteAsk {
                code: "K7Q4MZ".into(),
                id: "Chris_000".into(),
                from: from.map(Into::into),
                token: token.map(Into::into),
                copy: false,
            }))
        };
        // A copy to keep: one every ten seconds per member, while playing goes on as before.
        let copy = |id: &str| {
            ask(SignalRequest::Bite(BiteAsk {
                code: "K7Q4MZ".into(),
                id: id.into(),
                from: Some(tom.into()),
                token: Some(tom_token.clone()),
                copy: true,
            }))
        };
        assert!(bad_request(&copy("Chris_999")));
        assert!(matches!(copy("Chris_000"), SignalReply::Blob(_)));
        assert!(matches!(
            copy("Chris_000"),
            SignalReply::Refused(r) if r.reason == RefusalReason::Busy
                && r.message.starts_with(aw_proto::limit::REFUSAL)
        ));
        assert!(matches!(
            bite(Some(tom), Some(&tom_token)),
            SignalReply::Blob(_)
        ));
        assert!(bad_request(&bite(None, None)));
        assert!(bad_request(&bite(Some(tom), None)));
        assert!(bad_request(&bite(Some(tom), Some(&sam_token))));
        let play = |from: &str, token: &str| {
            ask(SignalRequest::Sound(SoundPlay {
                code: "K7Q4MZ".into(),
                from: from.into(),
                token: token.into(),
                id: "Sam_000".into(),
                age: 42,
                intro: false,
            }))
        };
        assert!(matches!(play(sam, &sam_token), SignalReply::Done));
        assert!(bad_request(&play(sam, "")));
        assert!(bad_request(&play(sam, &tom_token)));
        assert!(bad_request(&play("9999888877776666", &sam_token)));

        // A join that names its node must prove it with the token too, and may not name
        // this node.
        let join = |node: Option<&str>, token: Option<&str>| {
            ask(SignalRequest::Join(JoinRequest {
                version: PROTOCOL_VERSION,
                code: "K7Q4MZ".into(),
                viewer_name: "Sam".into(),
                offer: serde_json::json!({}),
                session_token: None,
                channel: 1,
                streamer: None,
                dedicated: false,
                node: node.map(Into::into),
                token: token.map(Into::into),
            }))
        };
        let message = |reply: SignalReply| match reply {
            SignalReply::Refused(r) => r.message,
            _ => panic!("joined"),
        };
        // Someone who may not see the channel is told what they would be told if it
        // were not there.
        assert!(message(join(None, None)).contains("not available"));
        assert!(message(join(Some(tom), Some(&tom_token))).contains("not available"));
        assert!(message(join(Some(&shared.id), Some(&sam_token))).contains("token"));
        // Sam gets past the scope (and fails on the empty offer, not the scope)...
        assert!(message(join(Some(sam), Some(&sam_token))).contains("offer"));
        // ...but only with the token: without one, or with another's, the join is
        // turned away before the scope is even looked at.
        assert!(message(join(Some(sam), None)).contains("token"));
        assert!(message(join(Some(sam), Some(&tom_token))).contains("token"));
        assert!(message(join(Some(sam), Some(&sam_token[..31]))).contains("token"));

        // Shared in a voice channel of the group: the group still sees it, but only
        // who is in the voice channel may watch.
        shared.channels.lock().unwrap()[0].own.scope = Some("g1/v1".into());
        assert_eq!(channels(status(Some(sam), Some(&sam_token))), 1);
        assert_eq!(channels(status(Some(tom), Some(&tom_token))), 0);
        assert!(message(join(Some(sam), Some(&sam_token))).contains("voice channel"));
        assert!(message(join(Some(tom), Some(&tom_token))).contains("not available"));
        let room = |name: &str, who: &str| {
            HashMap::from([(name.to_string(), [who.to_string()].into_iter().collect())])
        };
        // In another voice channel is not in this one.
        *shared.rooms.lock().unwrap() = room("g1/v2", sam);
        assert!(message(join(Some(sam), Some(&sam_token))).contains("voice channel"));
        *shared.rooms.lock().unwrap() = room("g1/v1", sam);
        assert!(message(join(Some(sam), Some(&sam_token))).contains("offer"));
        // Being in the voice channel does not get someone outside the group in.
        *shared.rooms.lock().unwrap() = room("g1/v1", tom);
        assert!(message(join(Some(tom), Some(&tom_token))).contains("not available"));
        assert!(!shared.may_watch(Some("g1/v1"), None));
        // Its info, which anyone on the network may ask for, says how many tracks it
        // has and nothing of what they are or what is shown.
        shared.channels.lock().unwrap()[0].own.state.tracks = vec![aw_proto::TrackInfo {
            name: "Microphone".into(),
            sending: true,
            available: true,
            muted: true,
        }];
        match ask(SignalRequest::Info {
            code: Some("K7Q4MZ".into()),
            channel: 1,
            streamer: None,
        }) {
            SignalReply::Info(info) => {
                assert_eq!(info.state.tracks.len(), 1);
                assert_eq!(info.state.tracks[0].name, "");
                assert!(!info.state.tracks[0].muted && info.state.video.is_none());
            }
            _ => panic!("no info"),
        }
        assert!(shared.may_watch(Some("g1"), Some(sam)), "a whole group's");

        // Tokens are compared whole, whatever their length.
        assert!(same_token(&sam_token, &sam_token.clone()));
        assert!(!same_token(&sam_token, &tom_token));
        assert!(!same_token(&sam_token, &sam_token[..16]));
        assert!(!same_token("", &sam_token));
        assert!(same_token("", ""));
    }

    #[test]
    fn a_watch_moves_only_to_a_node_that_is_clearly_nearer_and_stays_so() {
        let way = |node: &str, is_streamer, latency_ms, rtt_ms| ParentOption { node: node.into(), is_streamer, latency_ms, rtt_ms };
        let current = way("ana", false, 80.0, 20.0);
        // A millisecond or two nearer is not worth a break in the picture.
        assert!(!worth_moving(&current, &[way("kai", false, 78.0, 20.0)]));
        assert!(!worth_moving(&current, &[way("kai", false, 60.0, 20.0)]));
        assert!(worth_moving(&current, &[way("kai", false, 50.0, 20.0)]));
        // The streamer's own slot came free.
        assert!(worth_moving(&current, &[way("chris", true, 0.0, 30.0)]));
        // Where it is now is not somewhere to move to; nor is a node nothing was measured of.
        assert!(!worth_moving(&current, &[way("ana", false, 10.0, 20.0)]));
        assert!(!worth_moving(&current, &[way("kai", false, 0.0, 20.0)]));
        assert!(!worth_moving(&current, &[way("kai", false, 10.0, UNKNOWN_RTT_MS)]));

        let request = WatchRequest { streamer: "chris".into(), channel: 1, dedicated: false };
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut w = Reorder { request, parent: Arc::new(Mutex::new("ana".into())), from: "ana".into(), rested_since: t0, nearer_since: None, go: Box::new(|| {}) };
        let hold = REORDER_HOLD;
        // Nearer from the start: not before the watch has rested.
        assert!(!w.look("ana", true, true, at(1), hold));
        assert!(!w.look("ana", true, true, at(30), hold));
        // A look that says otherwise starts the count again.
        assert!(!w.look("ana", true, false, at(58), hold));
        assert!(!w.look("ana", true, true, at(62), hold));
        assert!(!w.look("ana", true, true, at(80), hold));
        assert!(w.look("ana", true, true, at(83), hold));
        // Having moved (or lost its way), it rests again, however near the other one is.
        assert!(!w.look("kai", true, true, at(85), hold));
        assert!(!w.look("kai", true, true, at(120), hold));
        assert!(!w.look("kai", false, true, at(140), hold));
        assert!(!w.look("kai", true, true, at(141), hold));
        assert!(!w.look("kai", true, true, at(199), hold));
        assert!(w.look("kai", true, true, at(201), hold));
    }

    #[test]
    fn viewers_behind_a_node_that_lost_the_channel_are_sent_on_not_ended() {
        assert!(matches!(last_word(&EndReason::HostEnded), Control::Ended));
        assert!(matches!(last_word(&EndReason::NoPath), Control::Moved));
        assert!(matches!(last_word(&EndReason::Refused("full".into())), Control::Moved));
    }

    #[test]
    fn the_nearest_way_to_a_channel_wins_and_a_close_relay_beats_the_streamer() {
        let option = |node: &str, is_streamer, latency_ms, rtt_ms| ParentOption {
            node: node.into(),
            is_streamer,
            latency_ms,
            rtt_ms,
        };
        // A relay right next to us beats a streamer across the internet: 30 ms behind
        // the capture plus 1 ms to us, against about 40 ms.
        let far_streamer = [
            option("host", true, 0.0, 80.0),
            option("near", false, 30.0, 2.0),
        ];
        assert_eq!(choose_parent(&far_streamer), Some(1));
        // A relay that adds a lot does not.
        let slow_relay = [
            option("host", true, 0.0, 10.0),
            option("slow", false, 60.0, 4.0),
        ];
        assert_eq!(choose_parent(&slow_relay), Some(0));
        // Nearly a tie: the relay, so the streamer sends fewer copies.
        let tie = [
            option("host", true, 0.0, 4.0),
            option("relay", false, 2.5, 2.0),
        ];
        assert_eq!(choose_parent(&tie), Some(1));
        // Of two relays, the nearer.
        let two = [
            option("a", false, 30.0, 20.0),
            option("b", false, 12.0, 6.0),
        ];
        assert_eq!(choose_parent(&two), Some(1));
        assert_eq!(choose_parent(&[]), None);
    }
}
