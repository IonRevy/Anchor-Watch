//! Groups: who is in one is worked out from a log of signed events.
//!
//! A group has no owner and no server. Every change (the group being made, someone
//! added or taken out or leaving, a rename, a channel) is an [`Event`]: signed by the
//! member who made it, stamped with their clock, and naming the latest events they had
//! seen. Members keep a copy of the log each and hand each other the events the other
//! lacks, in any order and through anyone. An event proves itself, so it does not
//! matter who passed it on, and nothing has to be delivered to a member who is away:
//! they catch up from the first member they meet.
//!
//! The members, the channels and the name are not stored: they are what replaying the
//! log gives ([`Group::resolve`]). The replay is a pure function of the set of events,
//! so two copies with the same events agree, whatever order those arrived in.
//!
//! **Order.** An event comes after the events it names (and after theirs). Where that
//! leaves a choice, a longer-standing member's event comes first, then the earlier
//! time, then the smaller ID. Times are the authors' own clocks: an event must be later
//! than what it names, and one from more than a few minutes ahead is not taken yet, but
//! a clock alone never decides who is in.
//!
//! **Rules.**
//! - An event counts only while its author is a member at that point of the replay.
//! - Removal wins. What a removed member signed without having seen their removal is
//!   void, and they are added back only by an event that has seen it. The one
//!   exception is two members taking each other out at once: the one who has been in
//!   the group longer stands.
//! - Leaving is final too: coming back takes a member adding them.
//!
//! **Keys.** The group has a secret key, named in the log by its fingerprint. Every
//! removal names a new one (the remover makes it; after someone leaves, a remaining
//! member does), and members hand the key itself to each other in sealed messages,
//! only ever to someone the log says is in. Someone taken out never gets the new key.
//!
//! **The key is not used for anything yet.** It is a secret kept for the group's later
//! use: nothing is encrypted or checked with it, and who is in the group is decided by
//! the log alone (a removal or a leave there is what keeps someone out). It is made,
//! replaced, handed on and stored so that it is there when a use is built, such as
//! encrypting the chat history members pass on to each other. Its fingerprint is part of
//! the signed events (`Create`, `Remove`, `Rekey`), so it cannot be taken out of the
//! format without every existing group having to be made again (decided 2026-12-11:
//! it stays).

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap};

use aw_proto::node::{base64_decode, base64_encode, is_node_id};
use serde::{Deserialize, Serialize};

use crate::chat::is_hash;
use crate::crypto;
use crate::identity::{Identity, PeerKeys, hex, now_ms, random_id};
use crate::social::{
    AddressRecord, Channel, ChannelKind, MAX_CHANNEL_ENTRIES, MAX_CHANNELS, MAX_MEMBER_ENTRIES,
    MAX_MEMBERS, MAX_NAME, Member, Reach, clean_name,
};

/// The most events a group's log holds. Past it nothing more can be changed.
pub const MAX_EVENTS: usize = 4096;
/// The most earlier events one event names.
pub const MAX_PARENTS: usize = 16;
/// An event stamped further ahead of this PC's clock than this is not taken yet.
pub const MAX_AHEAD_MS: u64 = 10 * 60 * 1000;
/// Keys kept: the current one and a few before it.
const MAX_KEYS: usize = 4;
/// The replay settles in two or three passes; a contrived tangle of removals that
/// never settles stops here, with the same result on every copy.
const MAX_PASSES: usize = 5;
/// What every signed event starts with, so a signature made for anything else is never
/// one of these.
const DOMAIN: &str = "anchor-watch group event 1";

/// One change to a group, signed by the member who made it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    /// The latest events its author had seen (their IDs, sorted). Empty only for the
    /// event that made the group.
    pub parents: Vec<String>,
    /// The author's clock when they signed it (ms since the epoch).
    pub at: u64,
    /// The author's ID.
    pub by: String,
    pub action: Action,
    /// The author's signature (base64) of everything above.
    pub sig: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "camelCase")]
pub enum Action {
    /// The group is made. Its ID is the start of this event's own ID, so no one can
    /// make another history for the same group.
    Create {
        name: String,
        /// The maker's keys and name: they are the first member.
        keys: PeerKeys,
        member: String,
        /// Random, so two groups made alike are still two groups.
        nonce: String,
        /// The fingerprint of the group's first key.
        key: String,
    },
    Add {
        id: String,
        keys: PeerKeys,
        name: String,
    },
    /// Someone is taken out (`id` is another member) or leaves (`id` is the author).
    Remove {
        id: String,
        /// The fingerprint of the key that takes over; None when leaving, since the
        /// one who leaves must not be the one who knows the next key.
        key: Option<String>,
    },
    /// A new key after someone left.
    Rekey {
        key: String,
    },
    Rename {
        name: String,
    },
    /// The group's picture is this from now on; None: it has none (its initials show).
    SetIcon {
        icon: Option<Icon>,
    },
    AddChannel {
        id: String,
        name: String,
        kind: ChannelKind,
    },
    RenameChannel {
        id: String,
        name: String,
    },
    DeleteChannel {
        id: String,
    },
}

/// A group's picture. The log carries only this: a picture itself is a file named by its
/// hash, which a member who does not have it asks another member for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Icon {
    /// Two colors (`#rrggbb`), one running into the other.
    Gradient { from: String, to: String },
    /// A picture, by the hash of its file.
    Picture { hash: String },
}

impl Icon {
    fn ok(&self) -> bool {
        let color = |c: &str| {
            c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit())
        };
        match self {
            Icon::Gradient { from, to } => color(from) && color(to),
            Icon::Picture { hash } => is_hash(hash),
        }
    }
}

/// What is signed: the event without its signature.
#[derive(Serialize)]
struct Signed<'a> {
    v: &'static str,
    parents: &'a [String],
    at: u64,
    by: &'a str,
    action: &'a Action,
}

impl Event {
    fn sign(me: &Identity, mut parents: Vec<String>, at: u64, action: Action) -> Self {
        parents.sort();
        parents.dedup();
        let mut event = Self {
            parents,
            at,
            by: me.id().to_string(),
            action,
            sig: String::new(),
        };
        event.sig = me.sign(&event.signed_bytes());
        event
    }

    fn signed_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(&Signed {
            v: DOMAIN,
            parents: &self.parents,
            at: self.at,
            by: &self.by,
            action: &self.action,
        })
        .unwrap_or_default()
    }

    /// The event's ID: the hash of what was signed.
    pub fn id(&self) -> String {
        hex(&crypto::sha256(&self.signed_bytes()))
    }

    /// Whether `keys` are the author's and the signature is theirs.
    pub fn signed_by(&self, keys: &PeerKeys) -> bool {
        keys.belong_to(&self.by) && keys.verify(&self.signed_bytes(), &self.sig)
    }

    /// Whether the event is shaped as one this app makes: sizes within bounds, IDs
    /// that are IDs, parents sorted and named once. Says nothing about who signed it.
    pub fn well_formed(&self) -> bool {
        let name_ok = |n: &str| !n.is_empty() && n.len() <= 4 * MAX_NAME;
        let keys_ok = |k: &PeerKeys| k.sign.len() <= 128 && k.agree.len() <= 128;
        let creates = matches!(self.action, Action::Create { .. });
        is_node_id(&self.by)
            && self.sig.len() <= 128
            && self.parents.len() <= MAX_PARENTS
            && self.parents.is_empty() == creates
            && self.parents.iter().all(|p| is_hash(p))
            && self.parents.windows(2).all(|w| w[0] < w[1])
            && match &self.action {
                Action::Create {
                    name,
                    keys,
                    member,
                    nonce,
                    key,
                } => {
                    name_ok(name)
                        && name_ok(member)
                        && keys_ok(keys)
                        && is_node_id(nonce)
                        && is_hash(key)
                }
                Action::Add { id, keys, name } => is_node_id(id) && keys_ok(keys) && name_ok(name),
                Action::Remove { id, key } => is_node_id(id) && key.as_deref().is_none_or(is_hash),
                Action::Rekey { key } => is_hash(key),
                Action::Rename { name } => name_ok(name),
                Action::SetIcon { icon } => icon.as_ref().is_none_or(Icon::ok),
                Action::AddChannel { id, name, .. } | Action::RenameChannel { id, name } => {
                    is_node_id(id) && name_ok(name)
                }
                Action::DeleteChannel { id } => is_node_id(id),
            }
    }
}

/// A group's key: 32 random bytes, named by their hash. Not used for anything yet (see
/// "Keys" at the top of this file): a secret held for the group's later use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupKey {
    /// The fingerprint the log names it by: the hash of the key (hex).
    pub id: String,
    /// The key itself (base64).
    pub key: String,
}

impl GroupKey {
    fn new() -> Self {
        Self::from_bytes(crypto::random::<32>())
    }

    fn from_bytes(key: [u8; 32]) -> Self {
        Self {
            id: hex(&crypto::sha256(&key)),
            key: base64_encode(&key),
        }
    }

    /// A key someone sent, if it is 32 bytes.
    pub fn from_base64(key: &str) -> Option<Self> {
        let bytes: [u8; 32] = base64_decode(key)?.try_into().ok()?;
        Some(Self::from_bytes(bytes))
    }

    pub fn bytes(&self) -> Option<[u8; 32]> {
        base64_decode(&self.key)?.try_into().ok()
    }
}

/// Where a member was last reached, as one copy saw it. Not part of the log: each
/// member's word about themself is signed on its own (`record`), and the rest is only
/// a hint of where to try.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Seen {
    pub reach: Reach,
    pub reach_ms: f64,
    pub record: Option<AddressRecord>,
}

/// A group as members hand it to each other: the log, and where members were seen.
/// Never the keys.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupCopy {
    pub id: String,
    pub events: Vec<Event>,
    pub seen: BTreeMap<String, Seen>,
}

/// A group as it is kept on this PC: the copy, and the keys held.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    #[serde(flatten)]
    copy: GroupCopy,
    keys: Vec<GroupKey>,
}

/// One line of the group's log, as the replay took it.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub event: Event,
    /// Whether it counted. An event that did not (its author was no longer in, or it
    /// lost to a removal) stays in the log, but changes nothing.
    pub applied: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Stored", into = "Stored")]
pub struct Group {
    pub id: String,
    pub name: String,
    /// Its picture, if it was given one.
    pub icon: Option<Icon>,
    /// Everyone who is or was in, by ID; `left` says which.
    pub members: BTreeMap<String, Member>,
    pub channels: BTreeMap<String, Channel>,
    /// The log, in the order the events came to this copy.
    events: Vec<Event>,
    /// The log in the order it was replayed, with what counted.
    history: Vec<Entry>,
    /// The fingerprint of the key the log says is current.
    key: Option<String>,
    /// Someone left and no new key has been named since.
    rekey_due: bool,
    /// The keys held here, newest last.
    keys: Vec<GroupKey>,
}

impl TryFrom<Stored> for Group {
    type Error = String;

    fn try_from(stored: Stored) -> Result<Self, String> {
        let mut group = Group::from_copy(&stored.copy).ok_or("a group whose log cannot be read")?;
        for key in stored.keys {
            group.keep_key(key);
        }
        Ok(group)
    }
}

impl From<Group> for Stored {
    fn from(group: Group) -> Self {
        Stored {
            copy: group.copy(),
            keys: group.keys,
        }
    }
}

/// A member during a replay.
struct Seat {
    keys: PeerKeys,
    name: String,
    live: bool,
    by: String,
    at: u64,
}

/// What one pass of the replay gives.
#[derive(Default)]
struct Replay {
    name: String,
    icon: Option<Icon>,
    seats: BTreeMap<String, Seat>,
    channels: BTreeMap<String, Channel>,
    key: Option<String>,
    rekey_due: bool,
    /// Each event (by its place in `events`) in the order replayed, and whether it
    /// counted.
    taken: Vec<(usize, bool)>,
    /// The removals that counted.
    removals: BTreeSet<usize>,
}

/// The log as a graph, worked out once per replay.
struct Graph {
    /// The events in the order to replay them.
    order: Vec<usize>,
    /// For each event, a bit per event it comes after.
    before: Vec<Vec<u64>>,
    /// How long each member has been in: smaller is longer.
    rank: HashMap<String, usize>,
    /// The event that made the group.
    first: usize,
}

impl Graph {
    fn is_before(&self, earlier: usize, later: usize) -> bool {
        self.before[later][earlier / 64] >> (earlier % 64) & 1 == 1
    }

    /// Neither had seen the other.
    fn apart(&self, a: usize, b: usize) -> bool {
        a != b && !self.is_before(a, b) && !self.is_before(b, a)
    }

    fn rank_of(&self, id: &str) -> usize {
        self.rank.get(id).copied().unwrap_or(usize::MAX)
    }
}

impl Group {
    /// A new group with one text and one voice channel, its maker the first member.
    /// `member` is the maker as others will see them.
    pub fn new(name: &str, me: &Identity, member: &Member) -> Self {
        let key = GroupKey::new();
        let create = Event::sign(
            me,
            Vec::new(),
            now_ms() as u64,
            Action::Create {
                name: clean_name(name),
                keys: me.keys().clone(),
                member: clean_name(&member.name),
                nonce: random_id(),
                key: key.id.clone(),
            },
        );
        let mut group = Self::empty(create.id()[..16].to_string());
        group.events.push(create);
        group.keys.push(key);
        group.resolve();
        if let Some(mine) = group.members.get_mut(me.id()) {
            mine.reach = member.reach.clone().sanitized();
            mine.reach_ms = member.reach_ms;
            mine.record = member.record.clone();
            mine.check_record();
        }
        group.add_channel("General", ChannelKind::Text, me);
        group.add_channel("General", ChannelKind::Voice, me);
        group
    }

    fn empty(id: String) -> Self {
        Self {
            id,
            name: String::new(),
            icon: None,
            members: BTreeMap::new(),
            channels: BTreeMap::new(),
            events: Vec::new(),
            history: Vec::new(),
            key: None,
            rekey_due: false,
            keys: Vec::new(),
        }
    }

    /// The group from a copy someone sent, or None if the copy holds no event that
    /// made a group with this ID. Whether we are in it is for the caller to look at.
    pub fn from_copy(copy: &GroupCopy) -> Option<Self> {
        if !is_node_id(&copy.id) {
            return None;
        }
        let create = copy.events.iter().find(|e| {
            e.well_formed()
                && e.id().starts_with(&copy.id)
                && matches!(&e.action, Action::Create { keys, .. } if e.signed_by(keys))
        })?;
        let mut group = Self::empty(copy.id.clone());
        group.events.push(create.clone());
        group.resolve();
        group.merge(copy);
        Some(group)
    }

    /// What members hand each other: the log and where members were seen.
    pub fn copy(&self) -> GroupCopy {
        GroupCopy {
            id: self.id.clone(),
            events: self.events.clone(),
            seen: self
                .members
                .values()
                .filter(|m| !m.reach.is_empty() || m.record.is_some())
                .map(|m| {
                    (
                        m.id.clone(),
                        Seen {
                            reach: m.reach.clone(),
                            reach_ms: m.reach_ms,
                            record: m.record.clone(),
                        },
                    )
                })
                .collect(),
        }
    }

    /// The log up to and including `event`: what its author had seen. For telling
    /// someone they were taken out without showing them what came after.
    pub fn copy_until(&self, event: &Event) -> GroupCopy {
        let ids: Vec<String> = self.events.iter().map(Event::id).collect();
        let index: HashMap<&str, usize> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), i))
            .collect();
        let mut keep = BTreeSet::new();
        let mut todo: Vec<usize> = index
            .get(event.id().as_str())
            .copied()
            .into_iter()
            .collect();
        while let Some(i) = todo.pop() {
            if keep.insert(i) {
                todo.extend(
                    self.events[i]
                        .parents
                        .iter()
                        .filter_map(|p| index.get(p.as_str()).copied()),
                );
            }
        }
        GroupCopy {
            id: self.id.clone(),
            events: keep.into_iter().map(|i| self.events[i].clone()).collect(),
            seen: BTreeMap::new(),
        }
    }

    // ---- Changes, each a signed event --------------------------------------------

    /// Signs `action` as the next event and replays. False (and nothing kept) if it
    /// did not count: the signer is not in the group, the log is full, or the rules
    /// refuse it.
    fn author(&mut self, me: &Identity, action: Action) -> bool {
        if self.events.len() >= MAX_EVENTS || !self.is_member(me.id()) {
            return false;
        }
        let ids: Vec<String> = self.events.iter().map(Event::id).collect();
        let named: BTreeSet<&str> = self
            .events
            .iter()
            .flat_map(|e| e.parents.iter().map(String::as_str))
            .collect();
        // The events nothing comes after yet; the latest of them if there are many.
        let mut heads: Vec<(u64, &String)> = ids
            .iter()
            .zip(&self.events)
            .filter(|(id, _)| !named.contains(id.as_str()))
            .map(|(id, e)| (e.at, id))
            .collect();
        heads.sort_by(|a, b| b.cmp(a));
        heads.truncate(MAX_PARENTS);
        // Later than everything it names, whatever this PC's clock says.
        let after = heads.iter().map(|(at, _)| at + 1).max().unwrap_or(0);
        let at = (now_ms() as u64).max(after);
        let parents = heads.into_iter().map(|(_, id)| id.clone()).collect();
        let event = Event::sign(me, parents, at, action);
        let id = event.id();
        self.events.push(event);
        self.resolve();
        let counted = self
            .history
            .iter()
            .any(|entry| entry.applied && entry.event.id() == id);
        if !counted {
            self.events.pop();
            self.resolve();
        }
        counted
    }

    pub fn rename(&mut self, name: &str, me: &Identity) -> bool {
        let name = clean_name(name);
        !name.is_empty() && self.author(me, Action::Rename { name })
    }

    /// Gives the group a picture, or takes it away. Anyone who may rename it may.
    pub fn set_icon(&mut self, icon: Option<Icon>, me: &Identity) -> bool {
        icon.as_ref().is_none_or(Icon::ok) && icon != self.icon && self.author(me, Action::SetIcon { icon })
    }

    pub fn add_channel(&mut self, name: &str, kind: ChannelKind, me: &Identity) -> Option<String> {
        let id = random_id();
        let action = Action::AddChannel {
            id: id.clone(),
            name: clean_name(name),
            kind,
        };
        self.author(me, action).then_some(id)
    }

    pub fn rename_channel(&mut self, id: &str, name: &str, me: &Identity) -> bool {
        let action = Action::RenameChannel {
            id: id.to_string(),
            name: clean_name(name),
        };
        self.author(me, action)
    }

    pub fn delete_channel(&mut self, id: &str, me: &Identity) -> bool {
        self.author(me, Action::DeleteChannel { id: id.to_string() })
    }

    /// Adds a member, or brings back one who left or was taken out. False if they are
    /// in already, or the group is full ([`MAX_MEMBERS`]).
    pub fn add_member(&mut self, member: &Member, me: &Identity) -> bool {
        let action = Action::Add {
            id: member.id.clone(),
            keys: member.keys.clone(),
            name: clean_name(&member.name),
        };
        if !self.author(me, action) {
            return false;
        }
        if let Some(m) = self.members.get_mut(&member.id) {
            m.take_reach(&member.reach, member.reach_ms);
            m.take_record(member.record.as_ref());
        }
        true
    }

    /// Leaves the group. Coming back takes a member adding us again.
    pub fn leave(&mut self, me: &Identity) -> bool {
        let action = Action::Remove {
            id: me.id().to_string(),
            key: None,
        };
        self.author(me, action)
    }

    /// Takes `id` out of the group (there are no roles: any member may), and names a
    /// new key, which `id` will never be given.
    pub fn kick(&mut self, id: &str, me: &Identity) -> bool {
        if id == me.id() {
            return false;
        }
        let key = GroupKey::new();
        let action = Action::Remove {
            id: id.to_string(),
            key: Some(key.id.clone()),
        };
        let done = self.author(me, action);
        if done {
            self.keep_key(key);
        }
        done
    }

    /// Names a new key if someone left and nobody has yet. True if this did.
    pub fn rekey_if_due(&mut self, me: &Identity) -> bool {
        if !self.rekey_due {
            return false;
        }
        let key = GroupKey::new();
        let done = self.author(
            me,
            Action::Rekey {
                key: key.id.clone(),
            },
        );
        if done {
            self.keep_key(key);
        }
        done
    }

    // ---- What the log says --------------------------------------------------------

    pub fn is_member(&self, id: &str) -> bool {
        self.members.get(id).is_some_and(|m| !m.left)
    }

    /// Whether `id` was taken out by another member (rather than leaving).
    pub fn was_kicked(&self, id: &str) -> bool {
        self.members.get(id).is_some_and(|m| m.left && m.by != m.id)
    }

    /// Whether `id` was a member and left by themself.
    pub fn has_left(&self, id: &str) -> bool {
        self.members.get(id).is_some_and(|m| m.left && m.by == m.id)
    }

    pub fn live_members(&self) -> impl Iterator<Item = &Member> {
        self.members.values().filter(|m| !m.left)
    }

    pub fn live_channels(&self) -> impl Iterator<Item = &Channel> {
        self.channels.values().filter(|c| !c.deleted)
    }

    /// The log in the order it was replayed, with what counted.
    pub fn history(&self) -> &[Entry] {
        &self.history
    }

    /// The event that took `id` out, if they are out.
    pub fn removal_of(&self, id: &str) -> Option<&Event> {
        if self.is_member(id) {
            return None;
        }
        self.history
            .iter()
            .rev()
            .filter(|entry| entry.applied)
            .map(|entry| &entry.event)
            .find(|e| matches!(&e.action, Action::Remove { id: gone, .. } if gone == id))
    }

    /// Whether the log holds this event.
    pub fn has_event(&self, id: &str) -> bool {
        self.events.iter().any(|e| e.id() == id)
    }

    /// Whether a new key is owed: someone left and nobody has named one since.
    pub fn rekey_due(&self) -> bool {
        self.rekey_due
    }

    /// How long `id` has been in, against the others: smaller is longer. For choosing
    /// who names the new key after someone leaves.
    pub fn seniority(&self, id: &str) -> usize {
        self.history
            .iter()
            .position(|entry| match &entry.event.action {
                Action::Create { .. } => entry.event.by == id,
                Action::Add { id: added, .. } => entry.applied && added == id,
                _ => false,
            })
            .unwrap_or(usize::MAX)
    }

    // ---- Keys -----------------------------------------------------------------------

    /// The fingerprint of the key the log says is current.
    pub fn key_id(&self) -> Option<&str> {
        self.key.as_deref()
    }

    /// The current key, if it is held here.
    pub fn key(&self) -> Option<&GroupKey> {
        let id = self.key.as_deref()?;
        self.keys.iter().find(|k| k.id == id)
    }

    /// The fingerprint of the current key when it is not held here: ask a member.
    pub fn missing_key(&self) -> Option<&str> {
        match self.key() {
            Some(_) => None,
            None => self.key.as_deref(),
        }
    }

    /// Takes a key a member sent. Only the key the log says is current is kept: its
    /// fingerprint is in a signed event, so a key nobody named is refused.
    pub fn take_key(&mut self, key: &str) -> bool {
        match GroupKey::from_base64(key) {
            Some(key) if self.key.as_deref() == Some(key.id.as_str()) && self.key().is_none() => {
                self.keep_key(key);
                true
            }
            _ => false,
        }
    }

    fn keep_key(&mut self, key: GroupKey) {
        if key.bytes().is_none() || self.keys.iter().any(|k| k.id == key.id) {
            return;
        }
        self.keys.push(key);
        if self.keys.len() > MAX_KEYS {
            let drop = self.keys.len() - MAX_KEYS;
            self.keys.drain(..drop);
        }
    }

    // ---- Merging ------------------------------------------------------------------

    /// Takes in the events of another copy that this one lacks, and where its members
    /// were seen. Each event is checked on its own (shape, signature, time), whoever
    /// sent the copy; then the log is replayed. Whether anything changed here.
    pub fn merge(&mut self, other: &GroupCopy) -> bool {
        if other.id != self.id {
            return false;
        }
        let mut known: HashMap<String, u64> = self.events.iter().map(|e| (e.id(), e.at)).collect();
        // The keys of everyone the log introduces. An ID is the hash of its keys, so
        // any event that names both is as good as another.
        let mut keys: HashMap<String, PeerKeys> = HashMap::new();
        let introduce = |keys: &mut HashMap<String, PeerKeys>, e: &Event| match &e.action {
            Action::Create { keys: k, .. } if k.belong_to(&e.by) => {
                keys.insert(e.by.clone(), k.clone());
            }
            Action::Add { id, keys: k, .. } if k.belong_to(id) => {
                keys.insert(id.clone(), k.clone());
            }
            _ => {}
        };
        for e in &self.events {
            introduce(&mut keys, e);
        }
        let soon = now_ms() as u64 + MAX_AHEAD_MS;
        let mut waiting: Vec<(String, &Event)> = other
            .events
            .iter()
            .filter(|e| e.well_formed() && e.at <= soon)
            .map(|e| (e.id(), e))
            .filter(|(id, _)| !known.contains_key(id))
            .collect();
        let before = self.events.len();
        // An event is taken once everything it names is here, so this goes round until
        // a round takes nothing.
        loop {
            let mut took = false;
            waiting.retain(|(id, e)| {
                if self.events.len() >= MAX_EVENTS || known.contains_key(id) {
                    return false;
                }
                // The one event without parents is the one this group began with.
                let ready = !e.parents.is_empty()
                    && e.parents
                        .iter()
                        .all(|p| known.get(p).is_some_and(|at| *at < e.at));
                if !ready || !keys.get(&e.by).is_some_and(|k| e.signed_by(k)) {
                    return true;
                }
                introduce(&mut keys, e);
                known.insert(id.clone(), e.at);
                self.events.push((**e).clone());
                took = true;
                false
            });
            if !took {
                break;
            }
        }
        let mut changed = self.events.len() != before;
        if changed {
            self.resolve();
        }
        for (id, seen) in &other.seen {
            if let Some(m) = self.members.get_mut(id) {
                let was = (m.reach.clone(), m.reach_ms, m.record.clone());
                m.take_reach(&seen.reach, seen.reach_ms);
                m.take_record(seen.record.as_ref());
                changed |= was != (m.reach.clone(), m.reach_ms, m.record.clone());
            }
        }
        changed
    }

    /// A short fingerprint of everything that merges: equal on two members means
    /// nothing to send. The addresses themselves are left out (each member sees them
    /// in its own order) but when they were last seen is in, so a member's new address
    /// gets passed on.
    pub fn version(&self) -> String {
        let mut ids: Vec<String> = self.events.iter().map(Event::id).collect();
        ids.sort();
        let seen: Vec<(&str, u64, u64)> = self
            .members
            .values()
            .map(|m| {
                (
                    m.id.as_str(),
                    m.reach_ms as u64,
                    m.record.as_ref().map_or(0, |r| r.seq),
                )
            })
            .collect();
        hex(&crypto::sha256(&serde_json::to_vec(&(ids, seen)).unwrap_or_default())[..8])
    }

    // ---- The replay -----------------------------------------------------------------

    /// Works out the members, the channels, the name and the current key from the log.
    fn resolve(&mut self) {
        let Some(graph) = self.graph() else {
            return;
        };
        let mut removals = BTreeSet::new();
        let mut replay = Replay::default();
        for _ in 0..MAX_PASSES {
            replay = self.pass(&graph, &removals);
            if replay.removals == removals {
                break;
            }
            removals = replay.removals.clone();
        }
        let mut before = std::mem::take(&mut self.members);
        self.members = replay
            .seats
            .into_iter()
            .map(|(id, seat)| {
                // Where they were seen, and the name they go by now, are not the
                // log's to say: what this copy knew stays.
                let known = before.remove(&id);
                let member = Member {
                    id: id.clone(),
                    keys: seat.keys,
                    name: known.as_ref().map_or(seat.name, |m| m.name.clone()),
                    left: !seat.live,
                    by: seat.by,
                    at: seat.at,
                    reach: known.as_ref().map(|m| m.reach.clone()).unwrap_or_default(),
                    reach_ms: known.as_ref().map_or(0.0, |m| m.reach_ms),
                    record: known.and_then(|m| m.record),
                };
                (id, member)
            })
            .collect();
        self.name = replay.name;
        self.icon = replay.icon;
        self.channels = replay.channels;
        self.key = replay.key;
        self.rekey_due = replay.rekey_due;
        self.history = replay
            .taken
            .into_iter()
            .map(|(i, applied)| Entry {
                event: self.events[i].clone(),
                applied,
            })
            .collect();
        // Keys from before the current one are of no more use once it is held.
        if let Some(current) = self.key.clone()
            && self.keys.iter().any(|k| k.id == current)
        {
            self.keys.retain(|k| k.id == current);
        }
    }

    /// The order to replay in, what comes after what, and who has been in longest.
    fn graph(&self) -> Option<Graph> {
        let n = self.events.len();
        let ids: Vec<String> = self.events.iter().map(Event::id).collect();
        let index: HashMap<&str, usize> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), i))
            .collect();
        let first = (0..n).find(|&i| {
            matches!(self.events[i].action, Action::Create { .. }) && ids[i].starts_with(&self.id)
        })?;
        let parents: Vec<Vec<usize>> = self
            .events
            .iter()
            .map(|e| {
                e.parents
                    .iter()
                    .filter_map(|p| index.get(p.as_str()).copied())
                    .collect()
            })
            .collect();
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (i, ps) in parents.iter().enumerate() {
            for &p in ps {
                children[p].push(i);
            }
        }
        // Each event after the events it names; where that leaves a choice, by `key`.
        let sorted = |key: &dyn Fn(usize) -> (usize, u64)| -> Vec<usize> {
            let mut waiting: Vec<usize> = parents.iter().map(Vec::len).collect();
            let mut ready: BinaryHeap<Reverse<((usize, u64), &str, usize)>> = (0..n)
                .filter(|&i| waiting[i] == 0)
                .map(|i| Reverse((key(i), ids[i].as_str(), i)))
                .collect();
            let mut order = Vec::with_capacity(n);
            while let Some(Reverse((_, _, i))) = ready.pop() {
                order.push(i);
                for &c in &children[i] {
                    waiting[c] -= 1;
                    if waiting[c] == 0 {
                        ready.push(Reverse((key(c), ids[c].as_str(), c)));
                    }
                }
            }
            order
        };
        let by_time = sorted(&|i| (0, self.events[i].at));
        let words = n.div_ceil(64);
        let mut before = vec![vec![0u64; words]; n];
        for &i in &by_time {
            for &p in &parents[i] {
                let (earlier, later) = if p < i {
                    let (a, b) = before.split_at_mut(i);
                    (&a[p], &mut b[0])
                } else {
                    let (a, b) = before.split_at_mut(p);
                    (&b[0], &mut a[i])
                };
                for (l, e) in later.iter_mut().zip(earlier) {
                    *l |= e;
                }
                later[p / 64] |= 1 << (p % 64);
            }
        }
        // How long each member has been in: the place of the event that first brought
        // them in, counting only an add whose author had been brought in before it. So
        // nobody gives themself a longer standing than whoever added them.
        let mut rank: HashMap<String, usize> = HashMap::new();
        let mut brought: HashMap<&str, usize> = HashMap::new();
        for (place, &i) in by_time.iter().enumerate() {
            let e = &self.events[i];
            match &e.action {
                Action::Create { .. } if i == first => {
                    rank.insert(e.by.clone(), place);
                    brought.insert(e.by.as_str(), i);
                }
                Action::Add { id, .. } if !rank.contains_key(id) => {
                    let known = brought
                        .get(e.by.as_str())
                        .is_some_and(|&b| before[i][b / 64] >> (b % 64) & 1 == 1);
                    if known {
                        rank.insert(id.clone(), place);
                        brought.insert(id.as_str(), i);
                    }
                }
                _ => {}
            }
        }
        let order = sorted(&|i| {
            let standing = rank.get(&self.events[i].by).copied().unwrap_or(usize::MAX);
            (standing, self.events[i].at)
        });
        Some(Graph {
            order,
            before,
            rank,
            first,
        })
    }

    /// One pass over the log. `removals` are the removals that counted in the pass
    /// before: what they cut off is void in this one.
    fn pass(&self, graph: &Graph, removals: &BTreeSet<usize>) -> Replay {
        let mut r = Replay::default();
        for &i in &graph.order {
            let e = &self.events[i];
            let applied = self.apply(graph, removals, &mut r, i, e);
            if applied && matches!(e.action, Action::Remove { .. }) {
                r.removals.insert(i);
            }
            r.taken.push((i, applied));
        }
        r
    }

    fn apply(
        &self,
        graph: &Graph,
        removals: &BTreeSet<usize>,
        r: &mut Replay,
        i: usize,
        e: &Event,
    ) -> bool {
        if let Action::Create {
            name,
            keys,
            member,
            key,
            ..
        } = &e.action
        {
            if i != graph.first || !r.seats.is_empty() || !keys.belong_to(&e.by) {
                return false;
            }
            r.name = clean_name(name);
            r.key = Some(key.clone());
            r.seats.insert(
                e.by.clone(),
                Seat {
                    keys: keys.clone(),
                    name: clean_name(member),
                    live: true,
                    by: e.by.clone(),
                    at: e.at,
                },
            );
            return true;
        }
        if !r.seats.get(&e.by).is_some_and(|s| s.live) {
            return false;
        }
        // Removal wins over what did not see it.
        for &removal in removals {
            let Action::Remove { id: gone, .. } = &self.events[removal].action else {
                continue;
            };
            if !graph.apart(removal, i) {
                continue;
            }
            let remover = &self.events[removal].by;
            if *gone == e.by {
                let cut = match e.action {
                    // Two removals at once: the longer-standing member's stands. One's
                    // own leaving cuts off everything of one's own beside it.
                    Action::Remove { .. } => {
                        *remover == e.by || graph.rank_of(remover) < graph.rank_of(&e.by)
                    }
                    _ => true,
                };
                if cut {
                    return false;
                }
            }
            if matches!(&e.action, Action::Add { id, .. } if id == gone) {
                return false;
            }
        }
        match &e.action {
            Action::Create { .. } => false,
            Action::Add { id, keys, name } => {
                let live = r.seats.values().filter(|s| s.live).count();
                if !keys.belong_to(id)
                    || r.seats.get(id).is_some_and(|s| s.live)
                    || live >= MAX_MEMBERS
                    || (!r.seats.contains_key(id) && r.seats.len() >= MAX_MEMBER_ENTRIES)
                {
                    return false;
                }
                r.seats.insert(
                    id.clone(),
                    Seat {
                        keys: keys.clone(),
                        name: clean_name(name),
                        live: true,
                        by: e.by.clone(),
                        at: e.at,
                    },
                );
                true
            }
            Action::Remove { id, key } => {
                let Some(seat) = r.seats.get_mut(id).filter(|s| s.live) else {
                    return false;
                };
                seat.live = false;
                seat.by = e.by.clone();
                seat.at = e.at;
                // Whoever leaves does not get to name the next key.
                match key {
                    Some(key) if *id != e.by => {
                        r.key = Some(key.clone());
                        r.rekey_due = false;
                    }
                    _ => r.rekey_due = true,
                }
                true
            }
            Action::Rekey { key } => {
                if !r.rekey_due {
                    return false;
                }
                r.key = Some(key.clone());
                r.rekey_due = false;
                true
            }
            Action::Rename { name } => {
                let name = clean_name(name);
                if name.is_empty() {
                    return false;
                }
                r.name = name;
                true
            }
            Action::SetIcon { icon } => {
                r.icon = icon.clone();
                true
            }
            Action::AddChannel { id, name, kind } => {
                let live = r.channels.values().filter(|c| !c.deleted).count();
                if r.channels.contains_key(id)
                    || live >= MAX_CHANNELS
                    || r.channels.len() >= MAX_CHANNEL_ENTRIES
                {
                    return false;
                }
                let position = r.channels.len() as u32;
                r.channels.insert(
                    id.clone(),
                    Channel {
                        id: id.clone(),
                        name: clean_name(name),
                        kind: *kind,
                        position,
                        deleted: false,
                    },
                );
                true
            }
            Action::RenameChannel { id, name } => match r.channels.get_mut(id) {
                Some(c) if !c.deleted => {
                    c.name = clean_name(name);
                    true
                }
                _ => false,
            },
            Action::DeleteChannel { id } => match r.channels.get_mut(id) {
                Some(c) if !c.deleted => {
                    c.deleted = true;
                    true
                }
                _ => false,
            },
        }
    }
}

#[cfg(test)]
mod tests;
