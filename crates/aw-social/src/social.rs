//! Friends, invites and where people were last reached, kept in `social.json` in the
//! app's data folder; and the groups, whose logs and keys are kept beside it in
//! `groups.bin`, sealed for this Windows account (see [`crate::group`] for how a group
//! works).

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};
use aw_proto::node::{base64_decode, base64_encode};
use serde::{Deserialize, Serialize};

use crate::crypto;
use crate::friendcode;
use crate::group::Event;
pub use crate::group::Group;
use crate::identity::{Identity, PeerKeys, hex, now_ms};

/// An invite link is good for this long.
pub const INVITE_DAYS: f64 = 7.0;
pub const MAX_NAME: usize = 40;
pub const MAX_CHANNELS: usize = 50;
/// A group has at most this many members at once.
pub const MAX_MEMBERS: usize = 200;
/// Deleted channels and members who left stay as records, so these allow for them.
pub(crate) const MAX_CHANNEL_ENTRIES: usize = 4 * MAX_CHANNELS;
pub(crate) const MAX_MEMBER_ENTRIES: usize = 4 * MAX_MEMBERS;
/// A node is reachable at no more than this many addresses.
pub const MAX_ADDRESSES: usize = 8;
/// A node's own record names at most this many media sockets (LAN, as the internet
/// sees it, forwarded, IPv6): more is nobody's honest record.
pub const MAX_RECORD_MEDIA: usize = 4;
/// And at most this many friends who relay for it.
pub const MAX_RELAYS: usize = 8;
const MAX_RENDEZVOUS: usize = 256;
/// A member's address is not believed to have been seen further in the future than this.
pub const REACH_AHEAD_MS: f64 = 86_400_000.0;
/// At most this many people can be waiting for this user to accept them at once.
pub const MAX_REQUESTS: usize = 50;

/// Where a node was last reachable.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reach {
    /// Its signaling server (TCP).
    pub addresses: Vec<String>,
    pub rendezvous: Option<String>,
    /// Its media socket (UDP): the way in through a router that forwards nothing.
    pub media: Vec<String>,
    /// Friends (their IDs) who relay for it: whoever reaches one of them can ask it to
    /// pass requests on, and can get a relayed address on it for media, when no
    /// address above can be reached.
    pub relays: Vec<String>,
}

/// Only what can be dialled: addresses that really are `ip:port` (no duplicates, no
/// "any" or multicast address, no port 0), at most [`MAX_ADDRESSES`] of them in the
/// order given.
fn dialable(addresses: &mut Vec<String>) {
    let mut seen: Vec<SocketAddr> = Vec::new();
    addresses.retain(|a| {
        let Ok(addr) = a.parse::<SocketAddr>() else {
            return false;
        };
        if addr.ip().is_unspecified() || addr.ip().is_multicast() || addr.port() == 0 {
            return false;
        }
        // No more are kept than this, so none past it need be looked at: a list of
        // thousands from a peer costs no more than a short one.
        if seen.len() >= MAX_ADDRESSES || seen.contains(&addr) {
            return false;
        }
        seen.push(addr);
        true
    });
}

/// `reported` first, then what was known before and not mentioned, at most
/// [`MAX_ADDRESSES`]. True when `reported` had an address not known before.
fn absorb_addresses(known: &mut Vec<String>, reported: &[String]) -> bool {
    let news = reported.iter().any(|a| !known.contains(a));
    let mut addresses = reported.to_vec();
    addresses.extend(known.iter().filter(|a| !reported.contains(a)).cloned());
    addresses.truncate(MAX_ADDRESSES);
    *known = addresses;
    news
}

impl Reach {
    /// The same reach with only what can be dialled: addresses that really are
    /// `ip:port` (no duplicates, no "any" or multicast address, no port 0), at most
    /// [`MAX_ADDRESSES`] of them in the order given, and a rendezvous that is neither
    /// empty nor absurdly long. Everything a peer tells us about where to reach someone
    /// goes through here first.
    pub fn sanitized(mut self) -> Reach {
        dialable(&mut self.addresses);
        dialable(&mut self.media);
        self.rendezvous = self
            .rendezvous
            .filter(|r| !r.is_empty() && r.len() <= MAX_RENDEZVOUS);
        let mut seen: Vec<String> = Vec::new();
        self.relays.retain(|r| {
            let ok = seen.len() < MAX_RELAYS && aw_proto::node::is_node_id(r) && !seen.contains(r);
            if ok {
                seen.push(r.clone());
            }
            ok
        });
        self
    }

    /// Nothing known about where to reach them.
    pub fn is_empty(&self) -> bool {
        self.addresses.is_empty() && self.rendezvous.is_none() && self.media.is_empty()
    }

    /// Takes in what was just reported about where to reach someone: the reported
    /// places first, then those known before that were not mentioned. A node behind a
    /// router only knows its own addresses, so its own report must not undo the public
    /// address a peer reached it at; the stale ones fall off the back as new ones come
    /// in, since at most [`MAX_ADDRESSES`] are kept. The rendezvous is whatever was
    /// reported. Returns true when something was learned: an address not known
    /// before, or another rendezvous. The same places in another order, or only some
    /// of them, are not news.
    fn absorb(&mut self, reported: &Reach) -> bool {
        let mut news = reported.rendezvous != self.rendezvous;
        news |= absorb_addresses(&mut self.addresses, &reported.addresses);
        news |= absorb_addresses(&mut self.media, &reported.media);
        self.rendezvous = reported.rendezvous.clone();
        // Who relays for them is whatever they last said, like the rendezvous.
        news |= reported.relays != self.relays;
        self.relays = reported.relays.clone();
        news
    }
}

/// Where a node says it can be reached, signed by it. Friends pass it on and groups
/// carry it, and whoever holds one can check that the node itself said so; a later
/// `seq` wins everywhere, so a node that moved is found again through anyone who met
/// it since.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressRecord {
    /// Counts up with every change (never back, across restarts too).
    pub seq: u64,
    /// When the node made it (ms since the epoch, by its clock).
    pub ts_ms: f64,
    pub reach: Reach,
    /// The node's discovery key (base64 of the 32-byte ed25519 public key): what its
    /// record on the DHT is found under, when nothing else reaches it.
    pub find: String,
    /// The key the node's DHT record is encrypted with (base64, 32 bytes): friends and
    /// group members get it with this record, so only they can read where it is. A new
    /// one is made when someone is blocked or taken out of a group. Not under the
    /// signature: the copy on the DHT leaves it out and must still verify. A copy with
    /// a wrong key can only make the DHT record unreadable, never say something false.
    pub dht: Option<String>,
    /// The node's signature over its ID, `seq`, `ts_ms`, `reach` and `find` (base64).
    pub sig: String,
}

/// What a record's signature covers, in this order.
#[derive(Serialize)]
struct Signed<'a> {
    id: &'a str,
    seq: u64,
    ts: f64,
    reach: &'a Reach,
    find: &'a str,
}

impl AddressRecord {
    fn signed_bytes(&self, id: &str) -> Vec<u8> {
        serde_json::to_vec(&Signed {
            id,
            seq: self.seq,
            ts: self.ts_ms,
            reach: &self.reach,
            find: &self.find,
        })
        .unwrap_or_default()
    }

    /// Whether the record is one an honest node could have made: its reach is as
    /// [`Reach::sanitized`] leaves it (a node signs only that) and its time is not in
    /// the far future. A record that is not is never believed, signed or not.
    pub fn is_sound(&self) -> bool {
        let is_key = |k: &str| base64_decode(k).is_some_and(|b| b.len() == 32);
        self.reach == self.reach.clone().sanitized()
            && self.reach.media.len() <= MAX_RECORD_MEDIA
            && self.ts_ms.is_finite()
            && self.ts_ms.fract() == 0.0
            && self.ts_ms <= now_ms() + REACH_AHEAD_MS
            && is_key(&self.find)
            && self.dht.as_deref().is_none_or(is_key)
    }

    /// `me`'s own record of `reach`, as of now, naming its discovery key (`find`, the
    /// public key) and the key its DHT record is encrypted with.
    pub fn make(
        me: &Identity,
        seq: u64,
        reach: Reach,
        find: [u8; 32],
        dht: Option<[u8; 32]>,
    ) -> Self {
        let mut record = Self {
            seq,
            ts_ms: now_ms(),
            reach: reach.sanitized(),
            find: base64_encode(&find),
            dht: dht.map(|k| base64_encode(&k)),
            sig: String::new(),
        };
        record.sig = me.sign(&record.signed_bytes(me.id()));
        record
    }

    /// The 32 bytes of `find`: the record's discovery key (None if it is not one, which
    /// [`AddressRecord::is_sound`] refuses).
    pub fn find_key(&self) -> Option<[u8; 32]> {
        base64_decode(&self.find)?.try_into().ok()
    }

    /// The 32 bytes of `dht`, if the record carries the DHT record's key.
    pub fn dht_key(&self) -> Option<[u8; 32]> {
        base64_decode(self.dht.as_deref()?)?.try_into().ok()
    }

    /// The same record without the DHT key: what goes on the DHT itself (the key that
    /// opens it must not be inside it). It still verifies, since the key is not under
    /// the signature.
    pub fn for_dht(&self) -> Self {
        Self {
            dht: None,
            ..self.clone()
        }
    }

    /// Whether `id`, holding `keys`, signed this record (and it is sound).
    pub fn is_signed_by(&self, id: &str, keys: &PeerKeys) -> bool {
        self.is_sound() && keys.verify(&self.signed_bytes(id), &self.sig)
    }

    /// Whether this record is later than `other` (or there is no other).
    fn newer_than(&self, other: Option<&AddressRecord>) -> bool {
        other.is_none_or(|o| self.seq > o.seq)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Friend {
    pub id: String,
    pub keys: PeerKeys,
    /// The name they gave themselves.
    pub name: String,
    /// The name this user calls them.
    pub nickname: Option<String>,
    pub reach: Reach,
    /// The latest word from them about where they are, signed by them.
    pub record: Option<AddressRecord>,
    pub added_ms: f64,
    /// The six words both sides see.
    pub safety: String,
}

/// Someone who asked to be friends, waiting for this user to accept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub id: String,
    pub keys: PeerKeys,
    pub name: String,
    pub reach: Reach,
    pub at_ms: f64,
    /// We asked them (waiting for them), rather than they us.
    pub outgoing: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChannelKind {
    Text,
    Voice,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub kind: ChannelKind,
    /// Its place among the group's channels: the order they were made in.
    pub position: u32,
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub id: String,
    pub keys: PeerKeys,
    pub name: String,
    pub left: bool,
    /// Who made them what they are now: the member who added them or took them out,
    /// or they themselves if they left. And when, by that member's clock.
    pub by: String,
    pub at: u64,
    pub reach: Reach,
    /// When `reach` was last seen to be right (ms since the epoch, by whoever saw it).
    /// Merging, the later one wins on its own, apart from the group's log, so a
    /// member's new address reaches everyone through whoever met them. 0 when nothing
    /// has been seen yet.
    pub reach_ms: f64,
    /// The latest word from the member about where they are, signed by them: carried
    /// by every copy of the group, a later one winning, checked against their keys.
    pub record: Option<AddressRecord>,
}

impl Member {
    /// Takes a reach another copy saw when it was seen more recently than ours (and
    /// is not claimed to have been seen in the far future). With neither seen yet,
    /// anything beats knowing nothing.
    pub(crate) fn take_reach(&mut self, reach: &Reach, reach_ms: f64) {
        if reach.is_empty() || reach_ms > now_ms() + REACH_AHEAD_MS {
            return;
        }
        let newer = reach_ms > self.reach_ms;
        let fills_in = reach_ms == self.reach_ms && self.reach.is_empty();
        if newer || fills_in {
            self.reach = reach.clone().sanitized();
            self.reach_ms = reach_ms;
        }
    }

    /// Takes a signed record another copy carries when it is later than ours and
    /// really the member's own; the reach it names becomes the member's reach.
    pub(crate) fn take_record(&mut self, record: Option<&AddressRecord>) {
        if let Some(r) = record
            && r.newer_than(self.record.as_ref())
            && r.is_signed_by(&self.id, &self.keys)
        {
            self.record = Some(r.clone());
            self.reach.absorb(&r.reach);
            self.reach_ms = self.reach_ms.max(r.ts_ms);
        }
    }

    /// Drops a record that is not the member's own (a copy from someone else made it up).
    pub fn check_record(&mut self) {
        if let Some(r) = &self.record
            && !r.is_signed_by(&self.id, &self.keys)
        {
            self.record = None;
        }
    }
}

/// Where a `social.json` that cannot be used is put so that it is not lost:
/// `social.json.broken` beside it, or a timestamped name when that is taken.
fn aside(path: &Path) -> PathBuf {
    let broken = path.with_extension("json.broken");
    if broken.exists() {
        path.with_extension(format!("json.broken-{}", now_ms() as u64))
    } else {
        broken
    }
}

/// A character that shows nothing but can change how what is around it reads: the
/// control characters, and the invisible ones that flip text direction, join or split
/// words, or hide (zero-width spaces, the byte order mark, soft hyphen). Left in a
/// name, they could make one member's name read as another's.
fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200C}'
                | '\u{200E}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

/// A name as shown: trimmed, single spaces, no control or invisible characters, at
/// most [`MAX_NAME`] characters.
pub fn clean_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| !is_invisible(*c))
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_NAME)
        .collect();
    if cleaned.is_empty() {
        "Unnamed".into()
    } else {
        cleaned
    }
}

/// An invite this node made: a friend invite, or one into a group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Invite {
    pub token: String,
    pub group: Option<String>,
    pub created_ms: f64,
    /// How many times it has been used.
    pub uses: u32,
    /// How many times it may be used; 0 for as often as wanted while it lasts.
    pub max_uses: u32,
    /// The IDs of those who used it, in order.
    pub redeemed_by: Vec<String>,
    /// The friend code it is given out as (`friendcode`), when it is: twelve characters,
    /// good for [`friendcode::CODE_HOURS`] rather than [`INVITE_DAYS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

impl Invite {
    /// How long it works for, from when it was made.
    pub fn lifetime_ms(&self) -> f64 {
        match self.code {
            Some(_) => friendcode::CODE_HOURS * 3_600_000.0,
            None => INVITE_DAYS * 86_400_000.0,
        }
    }

    pub fn expired(&self) -> bool {
        now_ms() - self.created_ms > self.lifetime_ms()
    }

    /// Still good: not expired, and not used up.
    pub fn usable(&self) -> bool {
        !self.expired() && (self.max_uses == 0 || self.uses < self.max_uses)
    }
}

/// What an invite link carries: how to reach the inviter, their keys, and the token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteLink {
    pub id: String,
    pub keys: PeerKeys,
    pub name: String,
    pub reach: Reach,
    pub token: String,
    /// The group's name, for an invite into one.
    pub group: Option<String>,
    /// When it runs out (ms since the epoch), for an invite behind a friend code:
    /// what waits on the DHT says so itself, whoever keeps it there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_ms: Option<f64>,
}

pub const LINK_PREFIX: &str = "anchorwatch://invite/";

impl InviteLink {
    pub fn encode(&self) -> String {
        let json = serde_json::to_vec(self).expect("serializable");
        let b64: String = base64_encode(&json)
            .trim_end_matches('=')
            .chars()
            .map(|c| match c {
                '+' => '-',
                '/' => '_',
                c => c,
            })
            .collect();
        format!("{LINK_PREFIX}{b64}")
    }

    pub fn decode(text: &str) -> Result<Self> {
        let text = text.trim();
        let b64 = text.strip_prefix(LINK_PREFIX).unwrap_or(text);
        let standard: String = b64
            .chars()
            .map(|c| match c {
                '-' => '+',
                '_' => '/',
                c => c,
            })
            .collect();
        let bytes = base64_decode(&standard)
            .ok_or_else(|| anyhow!("That is not an Anchor Watch invite."))?;
        let mut link: Self = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow!("That is not an Anchor Watch invite."))?;
        if !link.keys.belong_to(&link.id) {
            bail!("That invite is damaged.");
        }
        link.reach = link.reach.sanitized();
        Ok(link)
    }

    /// The invite as bytes of at most `max` (for the DHT, behind a friend code): the
    /// whole of it when it fits; else with fewer places to reach the inviter at, the
    /// relaying friends first, then addresses from the back of each list, one of each
    /// kept. None when even that is too long.
    pub fn to_bytes_within(&self, max: usize) -> Option<Vec<u8>> {
        let mut link = self.clone();
        link.reach = link.reach.sanitized();
        loop {
            let bytes = serde_json::to_vec(&link).ok()?;
            if bytes.len() <= max {
                return Some(bytes);
            }
            let reach = &mut link.reach;
            if reach.relays.pop().is_some() {
                continue;
            }
            if reach.addresses.len() >= reach.media.len() && reach.addresses.len() > 1 {
                reach.addresses.pop();
            } else if reach.media.len() > 1 {
                reach.media.pop();
            } else if reach.rendezvous.take().is_none() {
                return None;
            }
        }
    }

    /// The invite from [`InviteLink::to_bytes_within`]'s bytes, checked as a link is.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut link: Self = serde_json::from_slice(bytes)
            .map_err(|_| anyhow!("That is not an Anchor Watch invite."))?;
        if !link.keys.belong_to(&link.id) {
            bail!("That invite is damaged.");
        }
        link.reach = link.reach.sanitized();
        Ok(link)
    }
}

/// What [`SocialData::load_checked`] found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Loaded {
    /// No file yet: a first run.
    Fresh,
    /// Read fine.
    Ok,
    /// The file was there but could not be read or understood, so the data starts
    /// empty. `path` is the file itself. `kept` is where a copy of it was put
    /// (`social.json.broken`), so nothing is lost; it is None when no copy could be
    /// made (the file locked, no permission), in which case the file is still in
    /// place at `path`, and the next save will write over it.
    Damaged {
        path: PathBuf,
        kept: Option<PathBuf>,
    },
    /// Friends were read fine, but the groups file (`groups.bin`) could not be opened:
    /// it was changed by something other than this app, or belongs to another Windows
    /// account or PC. The groups start empty; `kept` is where the file was put.
    GroupsDamaged {
        path: PathBuf,
        kept: Option<PathBuf>,
    },
}

/// What `groups.bin` holds, sealed for this Windows account (DPAPI): opening it fails
/// if a single byte was changed, so another program cannot edit a log or a key
/// unnoticed. The events in a log are signed besides, each by its author.
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GroupStore {
    groups: BTreeMap<String, Group>,
    left: BTreeMap<String, Left>,
}

/// What is kept of a group we left or were taken out of: the one event that took us
/// out, to show a member who has not heard and still sends us the group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Left {
    pub event: Event,
    /// Only when we left with no member around to hear it: the members as they were
    /// then (their keys, so a message from one of them can be opened). Emptied the
    /// moment one of them has been told; they pass it on.
    pub unheard: BTreeMap<String, PeerKeys>,
}

/// The groups file that goes with a `social.json`.
fn groups_path(social: &Path) -> PathBuf {
    social.with_file_name("groups.bin")
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SocialData {
    pub friends: BTreeMap<String, Friend>,
    pub requests: BTreeMap<String, Request>,
    pub blocked: BTreeSet<String>,
    /// The groups we are in: their logs and keys. Kept in `groups.bin`, sealed, not in
    /// `social.json`.
    #[serde(skip)]
    pub groups: BTreeMap<String, Group>,
    /// The groups we left or were taken out of, by ID: the one event that took us
    /// out, and nothing else of the group. The log and the keys are gone.
    #[serde(skip)]
    pub left: BTreeMap<String, Left>,
    pub invites: Vec<Invite>,
    /// The order of the group icons on the left.
    pub group_order: Vec<String>,
    /// This node's own latest record, so its `seq` keeps counting up across restarts.
    pub my_record: Option<AddressRecord>,
    /// The key this node's DHT record is encrypted with (base64, 32 bytes); given to
    /// contacts in the record. Made the first time it is needed, and again when someone
    /// is blocked or taken out of a group.
    pub my_dht_key: Option<String>,
}

impl SocialData {
    /// The data in `path`, or empty data when there is none yet, and which it was. A
    /// file that is there but cannot be understood is moved aside (see
    /// [`Loaded::Damaged`]) and reported, never quietly thrown away.
    pub fn load_checked(path: &Path) -> (Self, Loaded) {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut data = Self::default();
                let loaded = data
                    .load_groups(&groups_path(path))
                    .unwrap_or(Loaded::Fresh);
                return (data, loaded);
            }
            Err(e) => {
                // Locked or not allowed, so it is left where it is, but a copy is
                // tried anyway: whoever holds it may still let it be read.
                let broken = aside(path);
                let kept = match std::fs::copy(path, &broken) {
                    Ok(_) => {
                        eprintln!(
                            "social: cannot read {}: {e}; a copy was kept at {}",
                            path.display(),
                            broken.display()
                        );
                        Some(broken)
                    }
                    Err(ce) => {
                        eprintln!(
                            "social: cannot read {}: {e}; it could not be copied aside either: {ce}",
                            path.display()
                        );
                        None
                    }
                };
                return (
                    Self::default(),
                    Loaded::Damaged {
                        path: path.to_path_buf(),
                        kept,
                    },
                );
            }
        };
        match serde_json::from_slice::<Self>(&bytes) {
            Ok(mut data) => {
                data.prune_invites();
                let loaded = data.load_groups(&groups_path(path)).unwrap_or(Loaded::Ok);
                (data, loaded)
            }
            Err(e) => {
                let broken = aside(path);
                let moved = std::fs::rename(path, &broken)
                    .or_else(|_| std::fs::copy(path, &broken).map(|_| ()));
                let kept = match moved {
                    Ok(()) => {
                        eprintln!(
                            "social: {} could not be understood ({e}); it was moved to {}",
                            path.display(),
                            broken.display()
                        );
                        Some(broken)
                    }
                    Err(me) => {
                        eprintln!(
                            "social: {} could not be understood ({e}), and could not be moved aside: {me}",
                            path.display()
                        );
                        None
                    }
                };
                (
                    Self::default(),
                    Loaded::Damaged {
                        path: path.to_path_buf(),
                        kept,
                    },
                )
            }
        }
    }

    /// Reads the groups from their sealed file. None when they were read, or there is
    /// no file yet; otherwise what went wrong, with the file moved aside.
    fn load_groups(&mut self, path: &Path) -> Option<Loaded> {
        let sealed = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(e) => {
                eprintln!("social: cannot read {}: {e}", path.display());
                return Some(Loaded::GroupsDamaged {
                    path: path.to_path_buf(),
                    kept: None,
                });
            }
        };
        let store = crypto::unprotect(&sealed)
            .map_err(|e| e.to_string())
            .and_then(|plain| {
                serde_json::from_slice::<GroupStore>(&plain).map_err(|e| e.to_string())
            });
        match store {
            Ok(store) => {
                self.groups = store.groups;
                self.left = store.left;
                None
            }
            Err(e) => {
                let broken = path.with_extension(format!("bin.broken-{}", now_ms() as u64));
                let kept = std::fs::rename(path, &broken).ok().map(|_| broken);
                eprintln!(
                    "social: {} could not be opened ({e}); the groups start empty",
                    path.display()
                );
                Some(Loaded::GroupsDamaged {
                    path: path.to_path_buf(),
                    kept,
                })
            }
        }
    }

    /// Writes `social.json` at `path`, and the groups, sealed, in `groups.bin` beside
    /// it.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let temp: PathBuf = path.with_extension("tmp");
        std::fs::write(&temp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&temp, path)?;
        let store = GroupStore {
            groups: self.groups.clone(),
            left: self.left.clone(),
        };
        let groups = groups_path(path);
        let temp = groups.with_extension("tmp");
        std::fs::write(&temp, crypto::protect(&serde_json::to_vec(&store)?)?)?;
        std::fs::rename(&temp, &groups)?;
        Ok(())
    }

    /// The keys of someone we know: a friend, a member of a group we share, or someone
    /// who asked to be friends.
    pub fn keys_of(&self, id: &str) -> Option<PeerKeys> {
        if let Some(f) = self.friends.get(id) {
            return Some(f.keys.clone());
        }
        for g in self.groups.values() {
            if let Some(m) = g.members.get(id) {
                return Some(m.keys.clone());
            }
        }
        if let Some(keys) = self.left.values().find_map(|l| l.unheard.get(id)) {
            return Some(keys.clone());
        }
        self.requests.get(id).map(|r| r.keys.clone())
    }

    /// Whether `id` is still a friend of ours or in a group with us (`me`).
    pub fn tied_to(&self, me: &str, id: &str) -> bool {
        self.friends.contains_key(id)
            || self
                .groups
                .values()
                .any(|g| g.is_member(me) && g.is_member(id))
    }

    /// Everyone this node keeps in touch with: friends and the other members of its
    /// groups, not blocked. Their IDs, keys, names and where they were last reachable
    /// (the most recently seen of what the friend entry and the group entries say).
    pub fn contacts(&self, me: &str) -> BTreeMap<String, (PeerKeys, String, Reach)> {
        // Each person, and when their reach was last seen to be right.
        let mut out: BTreeMap<String, (PeerKeys, String, Reach, f64)> = BTreeMap::new();
        for g in self.groups.values().filter(|g| g.is_member(me)) {
            for m in g.live_members().filter(|m| m.id != me) {
                let fresher = out
                    .get(&m.id)
                    .is_none_or(|(_, _, reach, ms)| m.reach_ms > *ms || reach.is_empty());
                if fresher {
                    out.insert(
                        m.id.clone(),
                        (m.keys.clone(), m.name.clone(), m.reach.clone(), m.reach_ms),
                    );
                }
            }
        }
        for f in self.friends.values() {
            // The friend entry has no time of its own; a group entry whose reach has
            // been seen more recently than nothing keeps its reach.
            let reach = match out.get(&f.id) {
                Some((_, _, reach, ms)) if *ms > 0.0 && !reach.is_empty() => reach.clone(),
                _ => f.reach.clone(),
            };
            out.insert(f.id.clone(), (f.keys.clone(), f.name.clone(), reach, 0.0));
        }
        for r in self.requests.values().filter(|r| r.outgoing) {
            out.entry(r.id.clone())
                .or_insert_with(|| (r.keys.clone(), r.name.clone(), r.reach.clone(), 0.0));
        }
        out.retain(|id, _| !self.blocked.contains(id));
        out.into_iter()
            .map(|(id, (keys, name, reach, _))| (id, (keys, name, reach)))
            .collect()
    }

    /// Keeps a friend request. An incoming one is refused (false) when
    /// [`MAX_REQUESTS`] people are already waiting, so a stranger with many made-up
    /// identities cannot fill the list; one already here is only updated, and our
    /// own requests to others never count.
    pub fn add_request(&mut self, request: Request) -> bool {
        if !request.outgoing && !self.requests.contains_key(&request.id) {
            let waiting = self.requests.values().filter(|r| !r.outgoing).count();
            if waiting >= MAX_REQUESTS {
                return false;
            }
        }
        self.requests.insert(request.id.clone(), request);
        true
    }

    /// Whether `id` may talk to us at all: known and not blocked.
    pub fn trusted(&self, id: &str, me: &str) -> bool {
        !self.blocked.contains(id)
            && (self.friends.contains_key(id)
                || self
                    .groups
                    .values()
                    .any(|g| g.is_member(me) && g.is_member(id)))
    }

    /// The groups both `me` and `id` are in.
    pub fn shared_groups(&self, me: &str, id: &str) -> Vec<String> {
        self.groups
            .values()
            .filter(|g| g.is_member(me) && g.is_member(id))
            .map(|g| g.id.clone())
            .collect()
    }

    /// Records where `id` was reachable, wherever it is listed: what they themselves
    /// told us just now, or where a peer just reached them. The places reported go in
    /// front of any known before that were not mentioned (see [`Reach::absorb`]), so
    /// a node that only knows its own addresses cannot undo the public one a peer saw
    /// it at. The entry is marked as seen now only when something new was learned:
    /// the same places in another order, or only some of them, are kept but not
    /// marked as news, so the other members are not told about them.
    pub fn remember_reach(&mut self, id: &str, reach: &Reach) -> bool {
        let reach = reach.clone().sanitized();
        let now = now_ms();
        let mut changed = false;
        if let Some(f) = self.friends.get_mut(id) {
            let before = f.reach.clone();
            f.reach.absorb(&reach);
            changed |= f.reach != before;
        }
        for g in self.groups.values_mut() {
            if let Some(m) = g.members.get_mut(id) {
                let before = m.reach.clone();
                let news = m.reach.absorb(&reach);
                if news || (m.reach_ms == 0.0 && m.reach != before) {
                    m.reach_ms = now;
                    changed = true;
                }
                changed |= m.reach != before;
            }
        }
        changed
    }

    /// This node's own reach changed (a new address, the router forwarding a port):
    /// records it on our own entry in every group, marked as seen now, so the next
    /// merge with any member passes it on to the rest.
    pub fn update_my_reach(&mut self, me: &str, reach: &Reach) -> bool {
        self.remember_reach(me, reach)
    }

    /// The key this node's DHT record is encrypted with, made now if there is none.
    pub fn my_dht_key(&mut self) -> [u8; 32] {
        if let Some(k) = self
            .my_dht_key
            .as_deref()
            .and_then(base64_decode)
            .and_then(|b| <[u8; 32]>::try_from(b).ok())
        {
            return k;
        }
        let k = crypto::random::<32>();
        self.my_dht_key = Some(base64_encode(&k));
        k
    }

    /// A new DHT key: someone who had the old one (blocked, or taken out of a group)
    /// should no longer read where we are. The next record carries it to the rest.
    pub fn rotate_dht_key(&mut self) {
        self.my_dht_key = Some(base64_encode(&crypto::random::<32>()));
    }

    /// The `seq` for this node's next record: one past the last, and never below the
    /// time (so a lost `social.json` cannot make the count go back).
    pub fn next_record_seq(&self) -> u64 {
        let last = self.my_record.as_ref().map_or(0, |r| r.seq);
        (last + 1).max(now_ms() as u64)
    }

    /// Keeps this node's own new record (`me`'s), on its entry in every group too.
    /// Whether anything changed.
    pub fn set_my_record(&mut self, me: &str, record: AddressRecord) -> bool {
        if self.my_record.as_ref() == Some(&record) {
            return false;
        }
        self.my_record = Some(record.clone());
        for g in self.groups.values_mut() {
            if let Some(m) = g.members.get_mut(me) {
                m.record = Some(record.clone());
                // Our reach was absorbed already (`update_my_reach`): what peers saw of
                // us stays in it.
                m.reach.absorb(&record.reach);
                m.reach_ms = m.reach_ms.max(record.ts_ms);
            }
        }
        true
    }

    /// Takes in a record someone passed on about `id`: kept on their friend entry and
    /// every group entry when it is later than what is there and really theirs. Their
    /// reach follows it. Whether anything changed.
    pub fn take_record(&mut self, id: &str, record: &AddressRecord) -> bool {
        let Some(keys) = self.keys_of(id) else {
            return false;
        };
        if !record.is_signed_by(id, &keys) {
            return false;
        }
        let mut changed = false;
        if let Some(f) = self.friends.get_mut(id)
            && record.newer_than(f.record.as_ref())
        {
            f.record = Some(record.clone());
            f.reach.absorb(&record.reach.clone().sanitized());
            changed = true;
        }
        for g in self.groups.values_mut() {
            if let Some(m) = g.members.get_mut(id)
                && record.newer_than(m.record.as_ref())
            {
                m.record = Some(record.clone());
                m.reach.absorb(&record.reach);
                m.reach_ms = m.reach_ms.max(record.ts_ms);
                changed = true;
            }
        }
        changed
    }

    /// The latest record held about `id`, from their friend entry or any group.
    pub fn record_of(&self, id: &str) -> Option<AddressRecord> {
        let mut best: Option<AddressRecord> = None;
        let mut consider = |r: Option<&AddressRecord>| {
            if let Some(r) = r
                && r.newer_than(best.as_ref())
            {
                best = Some(r.clone());
            }
        };
        consider(self.friends.get(id).and_then(|f| f.record.as_ref()));
        for g in self.groups.values() {
            consider(g.members.get(id).and_then(|m| m.record.as_ref()));
        }
        best
    }

    /// Takes `name` as `id`'s name wherever it is listed (its own name for itself).
    pub fn remember_name(&mut self, id: &str, name: &str) -> bool {
        let name = clean_name(name);
        let mut changed = false;
        if let Some(f) = self.friends.get_mut(id)
            && f.name != name
        {
            f.name = name.clone();
            changed = true;
        }
        for g in self.groups.values_mut() {
            if let Some(m) = g.members.get_mut(id)
                && m.name != name
            {
                m.name = name.clone();
                changed = true;
            }
        }
        changed
    }

    /// A new invite, good for [`INVITE_DAYS`] and as many uses as wanted.
    pub fn new_invite(&mut self, group: Option<String>) -> Invite {
        self.new_invite_limited(group, 0)
    }

    /// A new invite good for [`INVITE_DAYS`] and at most `max_uses` uses (0: as many
    /// as wanted).
    pub fn new_invite_limited(&mut self, group: Option<String>, max_uses: u32) -> Invite {
        self.prune_invites();
        let invite = Invite {
            token: hex(&crypto::random::<16>()),
            group,
            created_ms: now_ms(),
            uses: 0,
            max_uses,
            redeemed_by: Vec::new(),
            code: None,
        };
        self.invites.push(invite.clone());
        invite
    }

    /// A new invite given out as a friend code: good for a day and for one use, into
    /// a group or not. One use, because whoever holds a code could put another invite
    /// behind it: a code is for one person.
    pub fn new_code_invite(&mut self, group: Option<String>) -> Invite {
        let mut invite = self.new_invite_limited(group, 1);
        invite.code = Some(friendcode::new_code());
        if let Some(kept) = self.invites.iter_mut().find(|i| i.token == invite.token) {
            kept.code = invite.code.clone();
        }
        invite
    }

    /// The invite with this token, if it is ours and still good.
    pub fn invite(&self, token: &str) -> Option<&Invite> {
        self.invites.iter().find(|i| i.token == token && i.usable())
    }

    /// Uses the invite with this token for `by`: counts the use and remembers who. Only
    /// an invite of the right kind counts (`group` for an invite into a group, so a
    /// friend request cannot use up a group invite or the other way round). None when
    /// there is no such invite still good. The invite as it was before this use.
    pub fn redeem_invite(&mut self, token: &str, group: bool, by: &str) -> Option<Invite> {
        let invite = self
            .invites
            .iter_mut()
            .find(|i| i.token == token && i.usable() && i.group.is_some() == group)?;
        let before = invite.clone();
        invite.uses = invite.uses.saturating_add(1);
        if !invite.redeemed_by.iter().any(|id| id == by) && invite.redeemed_by.len() < 1024 {
            invite.redeemed_by.push(by.to_string());
        }
        Some(before)
    }

    /// Takes an invite back: its link stops working at once. Whether there was one.
    pub fn revoke_invite(&mut self, token: &str) -> bool {
        let before = self.invites.len();
        self.invites.retain(|i| i.token != token);
        self.invites.len() != before
    }

    /// Forgets the invites whose time is up.
    pub fn prune_invites(&mut self) {
        self.invites.retain(|i| !i.expired());
    }

    /// Group IDs in the order shown, new ones last.
    pub fn ordered_groups(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .group_order
            .iter()
            .filter(|id| self.groups.contains_key(*id))
            .cloned()
            .collect();
        for id in self.groups.keys() {
            if !out.contains(id) {
                out.push(id.clone());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::Identity;
    use crate::identity::random_id;

    fn member(who: &Identity, name: &str) -> Member {
        Member {
            id: who.id().into(),
            keys: who.keys().clone(),
            name: name.into(),
            left: false,
            by: String::new(),
            at: 0,
            reach: Reach::default(),
            reach_ms: 0.0,
            record: None,
        }
    }

    fn reach(addr: &str) -> Reach {
        Reach {
            addresses: vec![addr.into()],
            rendezvous: None,
            media: Vec::new(),
            relays: Vec::new(),
        }
    }

    #[test]
    fn a_members_new_address_reaches_the_others_through_whoever_met_them() {
        let (a, b, c) = (
            Identity::generate().unwrap(),
            Identity::generate().unwrap(),
            Identity::generate().unwrap(),
        );
        let mut data_a = SocialData::default();
        let mut g = Group::new("G", &a, &member(&a, "A"));
        g.add_member(&member(&b, "B"), &a);
        g.add_member(&member(&c, "C"), &a);
        data_a.groups.insert(g.id.clone(), g.clone());
        let mut data_c = data_a.clone();
        // C meets B at their new address; A has not.
        assert!(data_c.remember_reach(b.id(), &reach("10.0.0.2:47800")));
        let gc = data_c.groups.get(&g.id).unwrap().clone();
        let ga = data_a.groups.get(&g.id).unwrap();
        assert_ne!(ga.version(), gc.version());
        // A takes C's copy: B's membership stamp is unchanged, the address comes anyway.
        let ga = data_a.groups.get_mut(&g.id).unwrap();
        assert!(ga.merge(&gc.copy()));
        assert_eq!(ga.version(), gc.version());
        assert_eq!(
            data_a.contacts(a.id()).get(b.id()).unwrap().2.addresses,
            vec!["10.0.0.2:47800".to_string()]
        );
        // The same places in another order are not news, so nothing to send.
        let before = data_c.groups.get(&g.id).unwrap().version();
        data_c.remember_reach(
            b.id(),
            &Reach {
                addresses: vec!["10.0.0.2:47800".into(), "1.2.3.4:47800".into()],
                rendezvous: None,
                media: Vec::new(),
                relays: Vec::new(),
            },
        );
        assert_ne!(data_c.groups.get(&g.id).unwrap().version(), before);
        let before = data_c.groups.get(&g.id).unwrap().version();
        data_c.remember_reach(
            b.id(),
            &Reach {
                addresses: vec!["1.2.3.4:47800".into(), "10.0.0.2:47800".into()],
                rendezvous: None,
                media: Vec::new(),
                relays: Vec::new(),
            },
        );
        assert_eq!(data_c.groups.get(&g.id).unwrap().version(), before);
        // An address "seen" far in the future is not believed.
        let mut planted = data_c.groups.get(&g.id).unwrap().clone();
        let m = planted.members.get_mut(b.id()).unwrap();
        m.reach = reach("9.9.9.9:1");
        m.reach_ms = now_ms() + 10.0 * REACH_AHEAD_MS;
        let ga = data_a.groups.get_mut(&g.id).unwrap();
        ga.merge(&planted.copy());
        assert_ne!(
            ga.members[b.id()].reach.addresses,
            vec!["9.9.9.9:1".to_string()]
        );
    }

    #[test]
    fn a_signed_record_of_where_a_member_is_spreads_and_cannot_be_forged() {
        let (a, b, c) = (
            Identity::generate().unwrap(),
            Identity::generate().unwrap(),
            Identity::generate().unwrap(),
        );
        let mut data_a = SocialData::default();
        let mut g = Group::new("G", &a, &member(&a, "A"));
        g.add_member(&member(&b, "B"), &a);
        g.add_member(&member(&c, "C"), &a);
        data_a.groups.insert(g.id.clone(), g.clone());
        let mut data_b = data_a.clone();
        let mut data_c = data_a.clone();
        // A moves and says so, signed.
        let r1 = AddressRecord::make(
            &a,
            data_a.next_record_seq(),
            reach("203.0.113.7:47800"),
            [0; 32],
            None,
        );
        assert!(r1.is_signed_by(a.id(), a.keys()));
        assert!(!r1.is_signed_by(b.id(), b.keys()));
        assert!(data_a.set_my_record(a.id(), r1.clone()));
        assert!(
            !data_a.set_my_record(a.id(), r1.clone()),
            "the same again is not a change"
        );
        // B meets A and takes the record; C never meets A, only B.
        assert!(data_b.take_record(a.id(), &r1));
        let gb = data_b.groups.get(&g.id).unwrap().clone();
        let gc = data_c.groups.get_mut(&g.id).unwrap();
        assert!(gc.merge(&gb.copy()));
        assert_eq!(data_c.record_of(a.id()).unwrap().seq, r1.seq);
        assert_eq!(
            data_c.contacts(c.id()).get(a.id()).unwrap().2.addresses,
            vec!["203.0.113.7:47800".to_string()]
        );
        // A moves again: the later record wins by any path; an older one changes nothing.
        let r2 = AddressRecord::make(
            &a,
            data_a.next_record_seq(),
            reach("198.51.100.9:47800"),
            [0; 32],
            None,
        );
        assert!(r2.seq > r1.seq);
        assert!(data_c.take_record(a.id(), &r2));
        assert!(!data_c.take_record(a.id(), &r1));
        assert_eq!(data_c.record_of(a.id()).unwrap().seq, r2.seq);
        let gc = data_c.groups.get(&g.id).unwrap().clone();
        assert!(data_b.groups.get_mut(&g.id).unwrap().merge(&gc.copy()));
        assert_eq!(data_b.record_of(a.id()).unwrap().seq, r2.seq);
        // The new place first; the old one stays behind it (it may still work).
        assert_eq!(
            data_b.contacts(b.id()).get(a.id()).unwrap().2.addresses[0],
            "198.51.100.9:47800"
        );
        // A record "from A" that A did not sign goes nowhere: handed in, or in a copy.
        let forged = AddressRecord::make(&b, r2.seq + 1, reach("9.9.9.9:1"), [0; 32], None);
        assert!(!data_c.take_record(a.id(), &forged));
        let mut planted = data_c.groups.get(&g.id).unwrap().clone();
        planted.members.get_mut(a.id()).unwrap().record = Some(forged);
        let gb = data_b.groups.get_mut(&g.id).unwrap();
        gb.merge(&planted.copy());
        assert_eq!(gb.members[a.id()].record.as_ref().unwrap().seq, r2.seq);
        assert_ne!(
            gb.members[a.id()].reach.addresses,
            vec!["9.9.9.9:1".to_string()]
        );
        // A record no honest node makes (an unsanitized reach, a time far ahead) is
        // not believed even with a good signature.
        let mut odd = AddressRecord::make(&a, r2.seq + 5, reach("1.1.1.1:1"), [0; 32], None);
        odd.reach.addresses.push("1.1.1.1:1".into());
        odd.sig = a.sign(&odd.signed_bytes(a.id()));
        assert!(!odd.is_signed_by(a.id(), a.keys()));
        let mut ahead = AddressRecord::make(&a, r2.seq + 6, reach("1.1.1.1:1"), [0; 32], None);
        ahead.ts_ms = now_ms() + 10.0 * REACH_AHEAD_MS;
        ahead.sig = a.sign(&ahead.signed_bytes(a.id()));
        assert!(!data_c.take_record(a.id(), &ahead));
        // The keys ride in the record, signed, and a bad key makes it unsound.
        let mut data_k = SocialData::default();
        let dht = data_k.my_dht_key();
        assert_eq!(data_k.my_dht_key(), dht, "the same key until it is rotated");
        data_k.rotate_dht_key();
        assert_ne!(data_k.my_dht_key(), dht);
        let keyed = AddressRecord::make(&a, r2.seq + 10, reach("1.1.1.1:1"), [3; 32], Some(dht));
        assert_eq!(keyed.find_key(), Some([3; 32]));
        assert_eq!(keyed.dht_key(), Some(dht));
        assert!(keyed.is_signed_by(a.id(), a.keys()));
        assert!(keyed.for_dht().dht.is_none());
        assert!(keyed.for_dht().is_signed_by(a.id(), a.keys()));
        let mut bad = keyed.clone();
        bad.find = "not a key".into();
        assert!(!bad.is_sound());
        // A newcomer's copy with a made-up record for A: the record is dropped.
        let mut data_d = SocialData::default();
        assert!(
            data_d
                .groups
                .insert(g.id.clone(), planted.clone())
                .is_none()
        );
        data_d.groups.get_mut(&g.id).unwrap().members.clear();
        let mut fresh = planted.clone();
        fresh.members.get_mut(a.id()).unwrap().record = Some(AddressRecord::make(
            &c,
            1,
            reach("8.8.8.8:1"),
            [0; 32],
            None,
        ));
        let gd = data_d.groups.get_mut(&g.id).unwrap();
        gd.merge(&fresh.copy());
        assert!(gd.members.get(a.id()).is_none_or(|m| m.record.is_none()));
    }

    #[test]
    fn a_members_own_report_does_not_undo_where_a_peer_reached_them() {
        let (a, b) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let mut data_a = SocialData::default();
        let mut g = Group::new("G", &a, &member(&a, "A"));
        g.add_member(&member(&b, "B"), &a);
        data_a.groups.insert(g.id.clone(), g.clone());
        let mut data_b = data_a.clone();
        // A is behind a router with no port mapping, so A only knows its LAN address.
        assert!(data_a.update_my_reach(a.id(), &reach("192.168.1.5:47800")));
        // (A few seconds ago, so that B's sighting below is the later one.)
        let a_entry = data_a
            .groups
            .get_mut(&g.id)
            .unwrap()
            .members
            .get_mut(a.id())
            .unwrap();
        a_entry.reach_ms -= 5000.0;
        // B reaches A at A's public address and remembers both.
        let seen = Reach {
            addresses: vec!["1.2.3.4:47800".into(), "192.168.1.5:47800".into()],
            rendezvous: None,
            media: Vec::new(),
            relays: Vec::new(),
        };
        assert!(data_b.remember_reach(b.id(), &reach("5.6.7.8:47800")));
        assert!(data_b.remember_reach(a.id(), &seen));
        // A takes B's copy: B saw A later, so B's view of A wins.
        let gb = data_b.groups.get(&g.id).unwrap().clone();
        let ga = data_a.groups.get_mut(&g.id).unwrap();
        assert!(ga.merge(&gb.copy()));
        assert_eq!(ga.version(), gb.version());
        let ms = ga.members[a.id()].reach_ms;
        // A's own report, a few seconds later, says less than B saw: not news, so
        // nothing is stamped, the public address stays, and the copies still agree.
        let before = ga.version();
        data_a.update_my_reach(a.id(), &reach("192.168.1.5:47800"));
        let ga = data_a.groups.get(&g.id).unwrap();
        assert_eq!(ga.version(), before);
        assert_eq!(ga.members[a.id()].reach_ms, ms);
        assert_eq!(
            ga.members[a.id()].reach.addresses,
            vec!["192.168.1.5:47800".to_string(), "1.2.3.4:47800".to_string()]
        );
        // And after another round of merges, B can still dial A where it did before.
        let gb = data_b.groups.get_mut(&g.id).unwrap();
        gb.merge(&ga.copy());
        assert_eq!(gb.version(), ga.version());
        let contact = data_b.contacts(b.id());
        let a_reach = &contact.get(a.id()).unwrap().2;
        assert!(a_reach.addresses.contains(&"1.2.3.4:47800".to_string()));
        assert!(a_reach.addresses.contains(&"192.168.1.5:47800".to_string()));
        // A genuinely new place is still news.
        let a_entry = data_a
            .groups
            .get_mut(&g.id)
            .unwrap()
            .members
            .get_mut(a.id())
            .unwrap();
        a_entry.reach_ms -= 5000.0;
        let stale = a_entry.reach_ms;
        let before = data_a.groups.get(&g.id).unwrap().version();
        assert!(data_a.update_my_reach(a.id(), &reach("192.168.1.9:47800")));
        let ga = data_a.groups.get(&g.id).unwrap();
        assert_ne!(ga.version(), before);
        assert!(ga.members[a.id()].reach_ms > stale);
        assert_eq!(ga.members[a.id()].reach.addresses[0], "192.168.1.9:47800");
        // The friend entry follows the same rule.
        let mut data = SocialData::default();
        data.friends.insert(
            a.id().into(),
            Friend {
                id: a.id().into(),
                keys: a.keys().clone(),
                name: "A".into(),
                nickname: None,
                reach: seen.clone(),
                record: None,
                added_ms: 0.0,
                safety: String::new(),
            },
        );
        assert!(data.remember_reach(a.id(), &reach("192.168.1.5:47800")));
        assert!(!data.remember_reach(a.id(), &reach("192.168.1.5:47800")));
        assert_eq!(
            data.friends[a.id()].reach.addresses,
            vec!["192.168.1.5:47800".to_string(), "1.2.3.4:47800".to_string()]
        );
    }

    #[test]
    fn reach_keeps_only_real_addresses_and_not_too_many() {
        let r = Reach {
            addresses: vec![
                "192.168.1.5:47800".into(),
                "192.168.1.5:47800".into(),
                "example.com:47800".into(),
                "0.0.0.0:47800".into(),
                "224.0.0.1:47800".into(),
                "10.0.0.1:0".into(),
                "[::1]:47800".into(),
                "1.1.1.1:1".into(),
                "1.1.1.2:1".into(),
                "1.1.1.3:1".into(),
                "1.1.1.4:1".into(),
                "1.1.1.5:1".into(),
                "1.1.1.6:1".into(),
                "1.1.1.7:1".into(),
                "1.1.1.8:1".into(),
            ],
            rendezvous: Some("x".repeat(300)),
            media: Vec::new(),
            relays: Vec::new(),
        }
        .sanitized();
        assert_eq!(r.addresses.len(), MAX_ADDRESSES);
        assert_eq!(r.addresses[0], "192.168.1.5:47800");
        assert_eq!(r.addresses[1], "[::1]:47800");
        assert_eq!(r.rendezvous, None);
        let kept = Reach {
            addresses: vec![],
            rendezvous: Some("https://rendezvous.example".into()),
            media: Vec::new(),
            relays: Vec::new(),
        }
        .sanitized();
        assert_eq!(
            kept.rendezvous.as_deref(),
            Some("https://rendezvous.example")
        );
    }

    /// An invite given out as a friend code: a friend's works once, a group's for
    /// whoever comes, and both for a day rather than a week.
    #[test]
    fn code_invites_work_once_and_for_a_day() {
        let (a, b) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let mut data = SocialData::default();
        let friend = data.new_code_invite(None);
        let code = friend.code.clone().expect("a code");
        assert_eq!(friendcode::normalize(&code).as_deref(), Some(code.as_str()));
        assert_eq!(
            data.invite(&friend.token).unwrap().code.as_deref(),
            Some(code.as_str())
        );
        assert_eq!(friend.max_uses, 1);
        assert!(data.redeem_invite(&friend.token, false, a.id()).is_some());
        assert!(data.redeem_invite(&friend.token, false, b.id()).is_none());
        let group = data.new_code_invite(Some("g1".into()));
        assert_eq!(group.max_uses, 1);
        assert_ne!(group.code, friend.code);
        assert!(data.redeem_invite(&group.token, true, a.id()).is_some());
        assert!(data.redeem_invite(&group.token, true, b.id()).is_none());
        // A day on, a code is done; a link made at the same moment is not.
        let unused = data.new_code_invite(None);
        let link = data.new_invite(None);
        for i in &mut data.invites {
            i.created_ms -= (friendcode::CODE_HOURS + 1.0) * 3_600_000.0;
        }
        assert!(data.invite(&unused.token).is_none());
        assert!(data.invite(&link.token).is_some());
        // A file from before codes reads as links.
        let old: Invite = serde_json::from_str(
            r#"{"token":"t","group":null,"createdMs":0,"uses":0,"maxUses":0,"redeemedBy":[]}"#,
        )
        .unwrap();
        assert_eq!(old.code, None);
    }

    /// The invite behind a code must fit the DHT: one with more places than fit loses
    /// the relaying friends first, then addresses from the back, and still reads back.
    #[test]
    fn an_invite_is_cut_down_to_what_the_dht_takes() {
        let me = Identity::generate().unwrap();
        let link = InviteLink {
            id: me.id().into(),
            keys: me.keys().clone(),
            name: "Chris".into(),
            reach: Reach {
                addresses: (1..=8).map(|i| format!("[2001:db8::{i}]:47800")).collect(),
                rendezvous: Some("https://rdv.example.com".into()),
                media: (1..=4)
                    .map(|i| format!("[2001:db8:1::{i}]:47800"))
                    .collect(),
                relays: (0..8).map(|_| crate::identity::random_id()).collect(),
            },
            token: "0123456789abcdef0123456789abcdef".into(),
            group: Some("Friday games".into()),
            expires_ms: None,
        };
        // Whole, when there is room.
        let whole = link.to_bytes_within(4096).unwrap();
        assert_eq!(InviteLink::from_bytes(&whole).unwrap(), link);
        // A little too long: relaying friends go first, the addresses stay.
        let cut = link.to_bytes_within(whole.len() - 20).unwrap();
        let back = InviteLink::from_bytes(&cut).unwrap();
        assert!(back.reach.relays.len() < link.reach.relays.len());
        assert_eq!(back.reach.addresses, link.reach.addresses);
        // Much too long: cut down to fit, keeping the first places.
        let cut = link.to_bytes_within(480).unwrap();
        assert!(cut.len() <= 480, "{}", cut.len());
        let back = InviteLink::from_bytes(&cut).unwrap();
        assert!(back.reach.relays.is_empty());
        assert!(back.reach.addresses.len() < link.reach.addresses.len());
        assert!(!back.reach.addresses.is_empty() && !back.reach.media.is_empty());
        assert_eq!(back.reach.addresses[0], link.reach.addresses[0]);
        assert_eq!(back.reach.media[0], link.reach.media[0]);
        assert_eq!(
            (back.id, back.keys, back.token, back.group),
            (
                link.id.clone(),
                link.keys.clone(),
                link.token.clone(),
                link.group.clone()
            )
        );
        // Nothing can make it fit in less than its keys take.
        assert!(link.to_bytes_within(200).is_none());
        // Bytes with someone else's keys are refused, as a link is.
        let other = Identity::generate().unwrap();
        let mut forged = link.clone();
        forged.keys = other.keys().clone();
        assert!(InviteLink::from_bytes(&serde_json::to_vec(&forged).unwrap()).is_err());
    }

    #[test]
    fn invites_count_their_uses_and_can_be_taken_back() {
        let (a, b) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let mut data = SocialData::default();
        let friend = data.new_invite(None);
        let group = data.new_invite_limited(Some("g1".into()), 1);
        assert!(data.invite(&friend.token).is_some());
        // The right kind only.
        assert!(data.redeem_invite(&friend.token, true, a.id()).is_none());
        assert!(data.redeem_invite(&group.token, false, a.id()).is_none());
        // A friend invite keeps working (for seven days), counting who used it.
        assert!(data.redeem_invite(&friend.token, false, a.id()).is_some());
        assert!(data.redeem_invite(&friend.token, false, b.id()).is_some());
        assert!(data.redeem_invite(&friend.token, false, a.id()).is_some());
        let f = data.invite(&friend.token).unwrap();
        assert_eq!(f.uses, 3);
        assert_eq!(f.redeemed_by, vec![a.id().to_string(), b.id().to_string()]);
        // A one-use group invite is used up.
        assert!(data.redeem_invite(&group.token, true, a.id()).is_some());
        assert!(data.invite(&group.token).is_none());
        assert!(data.redeem_invite(&group.token, true, b.id()).is_none());
        // Taken back: gone at once. Expired: gone when pruned.
        assert!(data.revoke_invite(&friend.token));
        assert!(!data.revoke_invite(&friend.token));
        assert!(data.invite(&friend.token).is_none());
        let old = data.new_invite(None);
        data.invites
            .iter_mut()
            .find(|i| i.token == old.token)
            .unwrap()
            .created_ms -= (INVITE_DAYS + 1.0) * 86_400_000.0;
        assert!(data.invite(&old.token).is_none());
        data.prune_invites();
        assert!(!data.invites.iter().any(|i| i.token == old.token));
    }

    #[test]
    fn only_so_many_people_can_be_waiting_to_be_accepted() {
        let mut data = SocialData::default();
        let request = |outgoing: bool| {
            let who = Identity::generate().unwrap();
            Request {
                id: who.id().into(),
                keys: who.keys().clone(),
                name: "Someone".into(),
                reach: Reach::default(),
                at_ms: now_ms(),
                outgoing,
            }
        };
        let ours = request(true);
        assert!(data.add_request(ours.clone()));
        for _ in 0..MAX_REQUESTS {
            assert!(data.add_request(request(false)));
        }
        assert!(!data.add_request(request(false)));
        assert_eq!(data.requests.len(), MAX_REQUESTS + 1);
        // Ours still goes out, and one already waiting can be updated.
        assert!(data.add_request(request(true)));
        let mut again = data
            .requests
            .values()
            .find(|r| !r.outgoing)
            .unwrap()
            .clone();
        again.name = "Renamed".into();
        assert!(data.add_request(again));
        assert!(data.requests.contains_key(&ours.id));
    }

    #[test]
    fn groups_are_kept_sealed_beside_the_friends_file() {
        let dir = std::env::temp_dir().join(format!("aw-social-{}", random_id()));
        let path = dir.join("social.json");
        let a = Identity::generate().unwrap();
        let mut data = SocialData::default();
        let g = Group::new("Crew", &a, &member(&a, "A"));
        let key = g.key().unwrap().key.clone();
        data.groups.insert(g.id.clone(), g.clone());
        data.left.insert(
            random_id(),
            Left {
                event: g.history()[0].event.clone(),
                unheard: BTreeMap::from([(a.id().to_string(), a.keys().clone())]),
            },
        );
        data.blocked.insert(random_id());
        data.save(&path).unwrap();
        // Neither file shows the log or the key in the clear.
        let has =
            |bytes: &[u8], word: &str| bytes.windows(word.len()).any(|w| w == word.as_bytes());
        let friends = std::fs::read(&path).unwrap();
        let sealed = std::fs::read(dir.join("groups.bin")).unwrap();
        for word in [key.as_str(), g.id.as_str(), a.id(), "events"] {
            assert!(
                !has(&friends, word) && !has(&sealed, word),
                "{word} is readable"
            );
        }
        let (back, loaded) = SocialData::load_checked(&path);
        assert_eq!(loaded, Loaded::Ok);
        assert_eq!((&back.groups, &back.left), (&data.groups, &data.left));
        assert_eq!(back.groups[&g.id].key().unwrap().key, key);
        // Another program changes one byte: the file no longer opens. The groups start
        // empty, the file is kept, and the friends file is untouched.
        let mut changed = sealed.clone();
        let middle = changed.len() / 2;
        changed[middle] ^= 1;
        std::fs::write(dir.join("groups.bin"), &changed).unwrap();
        let (back, loaded) = SocialData::load_checked(&path);
        let Loaded::GroupsDamaged {
            kept: Some(kept), ..
        } = loaded
        else {
            panic!("{loaded:?}");
        };
        assert_eq!(std::fs::read(kept).unwrap(), changed);
        assert!(back.groups.is_empty() && back.left.is_empty());
        assert_eq!(back.blocked, data.blocked);
        // What was sealed for this account cannot be read as plain data either.
        std::fs::write(dir.join("groups.bin"), b"{\"groups\":{},\"left\":{}}").unwrap();
        assert!(matches!(
            SocialData::load_checked(&path).1,
            Loaded::GroupsDamaged { .. }
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_file_is_moved_aside_not_thrown_away() {
        let dir = std::env::temp_dir().join(format!("aw-social-{}", random_id()));
        let path = dir.join("social.json");
        let (data, loaded) = SocialData::load_checked(&path);
        assert_eq!(loaded, Loaded::Fresh);
        assert_eq!(data, SocialData::default());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, b"{ this is not json").unwrap();
        let (data, loaded) = SocialData::load_checked(&path);
        assert_eq!(data, SocialData::default());
        let Loaded::Damaged {
            path: reported,
            kept: Some(broken),
        } = loaded
        else {
            panic!("expected Damaged with a copy kept, got {loaded:?}");
        };
        assert_eq!(reported, path);
        assert_eq!(broken, dir.join("social.json.broken"));
        assert_eq!(std::fs::read(&broken).unwrap(), b"{ this is not json");
        assert!(!path.exists());
        // A good file reads back as it was.
        let mut good = SocialData::default();
        good.blocked.insert(random_id());
        good.save(&path).unwrap();
        assert_eq!(SocialData::load_checked(&path), (good, Loaded::Ok));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A file that cannot be read (another program holds it) is not reported as
    /// safely copied when no copy could be made.
    #[cfg(windows)]
    #[test]
    fn an_unreadable_file_is_not_said_to_have_been_copied() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("aw-social-{}", random_id()));
        let path = dir.join("social.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, b"{}").unwrap();
        // Held open with nobody else allowed to read it.
        let hold = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let (data, loaded) = SocialData::load_checked(&path);
        assert_eq!(data, SocialData::default());
        assert_eq!(
            loaded,
            Loaded::Damaged {
                path: path.clone(),
                kept: None
            }
        );
        assert!(!dir.join("social.json.broken").exists());
        drop(hold);
        // The file itself was left alone.
        assert_eq!(std::fs::read(&path).unwrap(), b"{}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invite_links_round_trip_and_reject_wrong_keys() {
        let a = Identity::generate().unwrap();
        let link = InviteLink {
            id: a.id().into(),
            keys: a.keys().clone(),
            name: "Chris".into(),
            reach: Reach {
                addresses: vec!["192.168.1.5:47800".into()],
                rendezvous: None,
                media: Vec::new(),
                relays: Vec::new(),
            },
            token: "t".into(),
            group: Some("Group 1".into()),
            expires_ms: None,
        };
        let text = link.encode();
        assert!(text.starts_with(LINK_PREFIX));
        // What follows the prefix is safe in a link: no `+`, `/` or padding.
        let tail = &text[LINK_PREFIX.len()..];
        assert!(!tail.contains(['+', '/', '=']), "{tail}");
        assert_eq!(InviteLink::decode(&text).unwrap(), link);
        let mut bad = link.clone();
        bad.id = random_id();
        assert!(InviteLink::decode(&bad.encode()).is_err());
        assert!(InviteLink::decode("hello").is_err());
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("  Eric\n "), "Eric");
        assert_eq!(clean_name(""), "Unnamed");
        assert_eq!(clean_name(&"x".repeat(100)).len(), MAX_NAME);
        // Invisible characters that flip or hide text go, and runs of spaces shrink.
        assert_eq!(clean_name("Ch\u{202E}ris"), "Chris");
        assert_eq!(clean_name("a\u{200B}b\u{FEFF}c\u{00AD}d"), "abcd");
        assert_eq!(clean_name("\u{2066}\u{2069}"), "Unnamed");
        assert_eq!(clean_name("a   b\u{00A0}\u{00A0}c"), "a b c");
        assert_eq!(clean_name("Zoë García"), "Zoë García");
    }
}
