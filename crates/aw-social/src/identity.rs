//! Who a node is: two P-256 keys made on first run, one to sign (chat messages, which
//! other members pass on) and one to agree on a secret with each friend (sealed
//! messages). The node's ID is a hash of both public keys, so no one can claim an ID
//! without holding its keys.
//!
//! The keys are kept in `identity.bin`, encrypted with DPAPI so only this Windows
//! account can read them.
//!
//! Sealed messages between two nodes that know each other go, after a first exchange,
//! under a **session key**: each side makes a key pair just for this session, sends its
//! public half inside a message sealed with the long-lived secret (`_e` in the payload,
//! with `_p`, the other side's short-lived key it paired with, once it has one), and
//! both work the session key out of the long-lived secret and the two short-lived
//! ones. The short-lived private keys are never written down and are forgotten with the
//! session, so a key file taken later opens the identity, not what was said before
//! (forward secrecy). A session envelope names its session (`sid`) and counts its
//! messages in the nonce, so a replay or a message from a forgotten session is refused
//! and the sender starts a new session. The first message of a session (a hello, say)
//! is under the long-lived secret, and so not forward secret.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use aw_proto::node::{base64_decode, base64_encode};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::crypto::{self, KeyPair, NONCE_LEN, PUBLIC_LEN};

/// A sealed message older or newer than this (by its sender's clock) is refused.
pub const CLOCK_WINDOW: Duration = Duration::from_secs(300);
/// How many recent messages are remembered to refuse a replay. Past this, the oldest
/// are forgotten early, so under a flood of messages a replay of a message from a
/// few minutes ago could slip through; honest traffic stays far below it.
pub const MAX_SEEN: usize = 65_536;
/// How many peers' shared secrets are kept worked out.
pub const MAX_PAIRS: usize = 4096;
/// A session is used for this long, then a new one is started.
pub const SESSION_LIFETIME: Duration = Duration::from_secs(12 * 3600);
/// A session's messages are still taken this long after it was started (the other side
/// may be a little behind in starting the next).
const SESSION_ACCEPTED_FOR: Duration = Duration::from_secs(13 * 3600);
/// A short-lived key offered to a peer who has not answered is used again for this
/// long, then a new one is made.
const OFFER_LIFETIME: Duration = Duration::from_secs(300);
/// Session messages may arrive this far out of order (each is a request on its own
/// thread, so a few overtake each other); older than that counts as a replay.
const REPLAY_WINDOW: u64 = 64;
/// The payload keys a short-lived public key travels under: ours, and the other side's
/// that ours was paired with (so they know we have it).
/// Bytes a payload carries as they are: a piece of a file. In the payload they are this
/// field, in base64; sealed, they follow the payload's JSON after a line break, so they
/// are turned into text once on their way (the envelope's body) and not twice.
pub const BYTES: &str = "~bytes";

/// `payload` with `bytes` to carry as they are.
pub fn with_bytes(mut payload: Value, bytes: &[u8]) -> Value {
    payload[BYTES] = Value::from(base64_encode(bytes));
    payload
}

/// The bytes a payload carries, if it carries some.
pub fn bytes_of(payload: &Value) -> Option<Vec<u8>> {
    base64_decode(payload.get(BYTES)?.as_str()?)
}

/// A payload as it is sealed: its JSON, then a line break and its bytes when it has some.
/// JSON written by `serde_json` has no line break in it.
fn plain_of(payload: &Value) -> Result<Vec<u8>> {
    let Some(bytes) = bytes_of(payload) else {
        return Ok(serde_json::to_vec(payload)?);
    };
    let mut bare = payload.clone();
    if let Some(fields) = bare.as_object_mut() {
        fields.remove(BYTES);
    }
    let mut plain = serde_json::to_vec(&bare)?;
    plain.push(b'\n');
    plain.extend_from_slice(&bytes);
    Ok(plain)
}

/// The payload that was sealed as `plain`.
fn payload_of(plain: &[u8]) -> Result<Value> {
    let Some(at) = plain.iter().position(|b| *b == b'\n') else {
        return Ok(serde_json::from_slice(plain)?);
    };
    let payload: Value = serde_json::from_slice(&plain[..at])?;
    if !payload.is_object() {
        bail!("a malformed message");
    }
    Ok(with_bytes(payload, &plain[at + 1..]))
}

const EPHEMERAL_KEY: &str = "_e";
const PAIRED_KEY: &str = "_p";

/// A node's public keys, as friends and members keep them.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerKeys {
    /// Base64 of the 64-byte signing key.
    pub sign: String,
    /// Base64 of the 64-byte agreeing key.
    pub agree: String,
}

/// A key from its base64, in the one spelling the app writes: keys are also compared
/// and hashed as text (the safety words), so two spellings of the same key (padding
/// left off, say) must not both pass.
fn point(b64: &str) -> Option<[u8; PUBLIC_LEN]> {
    let bytes = base64_decode(b64)?;
    (aw_proto::node::base64_encode(&bytes) == b64).then_some(())?;
    bytes.try_into().ok()
}

impl PeerKeys {
    pub fn sign_key(&self) -> Option<[u8; PUBLIC_LEN]> {
        point(&self.sign)
    }

    pub fn agree_key(&self) -> Option<[u8; PUBLIC_LEN]> {
        point(&self.agree)
    }

    /// The ID these keys belong to: the first 8 bytes of SHA-256 of both, in hex.
    ///
    /// 64 bits is enough that no one can make keys for a chosen ID (about 2^64 tries),
    /// but not so much that it could never be done. That is why every place that takes
    /// in a new ID with its keys checks [`Self::belong_to`] first, and never trusts an
    /// ID on its own.
    pub fn id(&self) -> Option<String> {
        let (s, a) = (self.sign_key()?, self.agree_key()?);
        Some(hex(&crypto::sha256(&[&s[..], &a[..]].concat())[..8]))
    }

    /// Whether both keys are real P-256 points and belong to `id`.
    pub fn belong_to(&self, id: &str) -> bool {
        self.id().as_deref() == Some(id)
            && self.sign_key().is_some_and(|k| crypto::valid_public(&k))
            && self.agree_key().is_some_and(|k| crypto::valid_public(&k))
    }

    /// Whether `signature` (base64) is these keys' signature of `message`.
    pub fn verify(&self, message: &[u8], signature: &str) -> bool {
        match (self.sign_key(), base64_decode(signature)) {
            (Some(k), Some(sig)) => crypto::verify(&k, message, &sig),
            _ => false,
        }
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A random ID like node IDs: 16 lowercase hex digits.
pub fn random_id() -> String {
    hex(&crypto::random::<8>())
}

/// What friends compare once to be sure no one is in the middle: the same six words on
/// both screens, worked out from both IDs' keys.
pub fn safety_words(a: &PeerKeys, b: &PeerKeys) -> String {
    const WORDS: [&str; 64] = [
        "anchor",
        "apple",
        "arrow",
        "badge",
        "beach",
        "bell",
        "berry",
        "boat",
        "bridge",
        "cactus",
        "candle",
        "castle",
        "cloud",
        "comet",
        "coral",
        "crown",
        "desert",
        "dragon",
        "drum",
        "eagle",
        "ember",
        "feather",
        "fern",
        "flame",
        "forest",
        "fox",
        "garden",
        "ghost",
        "glacier",
        "harbor",
        "hammer",
        "island",
        "jade",
        "kettle",
        "lantern",
        "lemon",
        "lighthouse",
        "maple",
        "meadow",
        "moon",
        "mountain",
        "nectar",
        "ocean",
        "olive",
        "orbit",
        "otter",
        "panda",
        "pepper",
        "pine",
        "planet",
        "quartz",
        "raven",
        "river",
        "rocket",
        "saddle",
        "shell",
        "silver",
        "tiger",
        "tulip",
        "violet",
        "walnut",
        "willow",
        "wolf",
        "zebra",
    ];
    let mut pair = [
        format!("{}{}", a.sign, a.agree),
        format!("{}{}", b.sign, b.agree),
    ];
    pair.sort();
    let hash = crypto::sha256(pair.concat().as_bytes());
    hash[..6]
        .iter()
        .map(|b| WORDS[(*b & 63) as usize])
        .collect::<Vec<_>>()
        .join(" ")
}

/// A message sealed for one node: only it can open it, and it knows who sent it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Envelope {
    pub from: String,
    pub to: String,
    /// The sender's keys, on first contact (a friend request or an invite).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<PeerKeys>,
    /// The session this was sealed under, when not under the long-lived secret: then
    /// the nonce carries the direction and the message's number in the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sid: Option<String>,
    pub nonce: String,
    /// Base64 of the AES-GCM ciphertext of the JSON payload.
    pub body: String,
}

/// Nonces seen lately, by sender, and in the order they came (to forget old ones).
type Seen = (HashSet<String>, VecDeque<(Instant, String)>);

/// A session with one peer: its key, and where each direction's count stands.
struct Session {
    id: String,
    key: [u8; 32],
    made: Instant,
    /// The two short-lived public keys it was made from.
    ours: [u8; PUBLIC_LEN],
    theirs: [u8; PUBLIC_LEN],
    /// Until the peer has shown it has our key (a message of theirs under the
    /// session, or one naming our key as paired), our messages go under the long-lived
    /// secret and carry it.
    announce: bool,
    /// The number our next message gets.
    send: u64,
    /// The highest number taken from them, and which of the [`REPLAY_WINDOW`] numbers
    /// below it were seen (bit 0 is `recv_high` itself).
    recv_high: u64,
    recv_seen: u64,
    received_any: bool,
}

impl Session {
    /// Takes message number `n` from the peer: false for one seen already, or too far
    /// behind to tell.
    fn take(&mut self, n: u64) -> bool {
        if !self.received_any {
            self.received_any = true;
            self.recv_high = n;
            self.recv_seen = 1;
            return true;
        }
        if n > self.recv_high {
            let ahead = n - self.recv_high;
            self.recv_seen = if ahead >= 64 {
                0
            } else {
                self.recv_seen << ahead
            };
            self.recv_seen |= 1;
            self.recv_high = n;
            return true;
        }
        let behind = self.recv_high - n;
        if behind >= REPLAY_WINDOW {
            return false;
        }
        let bit = 1u64 << behind;
        if self.recv_seen & bit != 0 {
            return false;
        }
        self.recv_seen |= bit;
        true
    }
}

/// The nonce of session message `n` from `from` to `to`: which way it goes (so the
/// two directions never share a nonce under the one key), then the number.
fn session_nonce(from: &str, to: &str, n: u64) -> [u8; NONCE_LEN] {
    let mut nonce = [0u8; NONCE_LEN];
    nonce[0] = u8::from(from > to);
    nonce[4..].copy_from_slice(&n.to_be_bytes());
    nonce
}

/// The session's name: made from both short-lived public keys, so both sides name it
/// the same, whoever offered first.
fn session_id(a: &[u8; PUBLIC_LEN], b: &[u8; PUBLIC_LEN]) -> String {
    let (first, second) = if a <= b { (a, b) } else { (b, a) };
    base64_encode(&crypto::sha256(&[&first[..], &second[..]].concat())[..16])
}

/// This node's keys.
pub struct Identity {
    id: String,
    sign: KeyPair,
    agree: KeyPair,
    keys: PeerKeys,
    /// The seed of the discovery key (ed25519, for the DHT's signed records; `aw-dht`
    /// makes the key from it). Random, made with the other keys.
    find_seed: [u8; 32],
    /// The secret shared with each peer, worked out once.
    pairs: Mutex<HashMap<String, [u8; 32]>>,
    /// Nonces seen lately, so a message replayed is refused.
    seen: Mutex<Seen>,
    /// The session with each peer, once both short-lived keys are known.
    sessions: Mutex<HashMap<String, Session>>,
    /// The short-lived key offered to each peer who has not answered with theirs yet.
    offered: Mutex<HashMap<String, (KeyPair, Instant)>>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    version: u32,
    sign: String,
    agree: String,
    /// Base64 of the discovery seed.
    find: String,
}

/// The key file's format; a file of another one is not read.
const KEY_FILE_VERSION: u32 = 1;

impl Identity {
    /// New keys, kept nowhere: for a second copy of the app on the same PC, and tests.
    pub fn generate() -> Result<Self> {
        Ok(Self::from_pairs(
            KeyPair::new_signing()?,
            KeyPair::new_agreeing()?,
            crypto::random::<32>(),
        ))
    }

    fn from_pairs(sign: KeyPair, agree: KeyPair, find_seed: [u8; 32]) -> Self {
        let keys = PeerKeys {
            sign: base64_encode(&sign.public()),
            agree: base64_encode(&agree.public()),
        };
        Self {
            id: keys.id().expect("our own keys are valid"),
            sign,
            agree,
            keys,
            find_seed,
            pairs: Mutex::new(HashMap::new()),
            seen: Mutex::new((HashSet::new(), VecDeque::new())),
            sessions: Mutex::new(HashMap::new()),
            offered: Mutex::new(HashMap::new()),
        }
    }

    /// The seed of this node's discovery key.
    pub fn find_seed(&self) -> &[u8; 32] {
        &self.find_seed
    }

    fn save_to(path: &Path, saved: &Saved) -> Result<()> {
        let sealed = crypto::protect(&serde_json::to_vec(saved)?)?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let temp = path.with_extension("tmp");
        std::fs::write(&temp, sealed)?;
        std::fs::rename(&temp, path)?;
        Ok(())
    }

    /// The keys in `path`, made and saved there the first time. Whether they are new.
    pub fn load_or_create(path: &Path) -> Result<(Self, bool)> {
        if path.exists() {
            let sealed =
                std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
            let plain = crypto::unprotect(&sealed)
                .context("the key file belongs to another Windows account")?;
            let saved: Saved = serde_json::from_slice(&plain)
                .ok()
                .filter(|s: &Saved| s.version == KEY_FILE_VERSION)
                .ok_or_else(|| {
                    anyhow!(
                        "the key file {} was made by another version of Anchor Watch",
                        path.display()
                    )
                })?;
            let decode =
                |s: &str| base64_decode(s).ok_or_else(|| anyhow!("the key file is damaged"));
            let sign = KeyPair::restore_signing(&decode(&saved.sign)?)?;
            let agree = KeyPair::restore_agreeing(&decode(&saved.agree)?)?;
            let find_seed: [u8; 32] = decode(&saved.find)?
                .try_into()
                .map_err(|_| anyhow!("the key file is damaged"))?;
            return Ok((Self::from_pairs(sign, agree, find_seed), false));
        }
        let me = Self::generate()?;
        let saved = Saved {
            version: KEY_FILE_VERSION,
            sign: base64_encode(&me.sign.save()),
            agree: base64_encode(&me.agree.save()),
            find: base64_encode(&me.find_seed),
        };
        Self::save_to(path, &saved)?;
        Ok((me, true))
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn keys(&self) -> &PeerKeys {
        &self.keys
    }

    /// Base64 of this node's signature of `message`.
    pub fn sign(&self, message: &[u8]) -> String {
        base64_encode(&self.sign.sign(message))
    }

    /// The secret shared with `peer`, from the cache or worked out now. With `cache`,
    /// it is kept for next time; a message from someone we do not know yet does not
    /// get to fill the cache until it has been opened.
    fn pair_key(&self, peer: &str, keys: &PeerKeys, cache: bool) -> Result<[u8; 32]> {
        if let Some(k) = self.pairs.lock().unwrap().get(peer) {
            return Ok(*k);
        }
        let public = keys
            .agree_key()
            .ok_or_else(|| anyhow!("a peer's key is damaged"))?;
        let mut ids = [self.id.as_str(), peer];
        ids.sort();
        let context = format!("anchor-watch pair {} {}", ids[0], ids[1]);
        let key = self.agree.agree(&public, context.as_bytes())?;
        if cache {
            self.remember_pair(peer, key);
        }
        Ok(key)
    }

    fn remember_pair(&self, peer: &str, key: [u8; 32]) {
        let mut pairs = self.pairs.lock().unwrap();
        if pairs.len() >= MAX_PAIRS && !pairs.contains_key(peer) {
            // Working a secret out again is cheap; a cache this full is not honest use.
            pairs.clear();
        }
        pairs.insert(peer.to_string(), key);
    }

    /// Seals `payload` for `to`. With `introduce`, our keys go along (first contact).
    /// Under the session with `to` when there is one both sides have; otherwise under
    /// the long-lived secret, offering a short-lived key for a session.
    pub fn seal(
        &self,
        to: &str,
        to_keys: &PeerKeys,
        payload: &Value,
        introduce: bool,
    ) -> Result<Envelope> {
        let mut payload = payload.clone();
        payload["ts"] = Value::from(now_ms());
        // Under the session, unless it has run its time or the peer may not have it
        // yet; a stranger (`introduce`) gets no session and no short-lived key.
        let mut announce = None;
        if !introduce {
            let mut sessions = self.sessions.lock().unwrap();
            if let Some(s) = sessions.get_mut(to) {
                if s.made.elapsed() >= SESSION_LIFETIME {
                    sessions.remove(to);
                } else if s.announce {
                    announce = Some((s.ours, s.theirs));
                } else {
                    let n = s.send;
                    s.send += 1;
                    let nonce = session_nonce(&self.id, to, n);
                    let aad = format!("{}>{}:{}", self.id, to, s.id);
                    let sealed = crypto::seal(
                        &s.key,
                        &nonce,
                        aad.as_bytes(),
                        &plain_of(&payload)?,
                    )?;
                    return Ok(Envelope {
                        from: self.id.clone(),
                        to: to.to_string(),
                        keys: None,
                        sid: Some(s.id.clone()),
                        nonce: base64_encode(&nonce),
                        body: base64_encode(&sealed),
                    });
                }
            }
        }
        // Under the long-lived secret, with a short-lived key of ours: the one the
        // session was made from (and theirs, so they know we have it), while they may
        // not have ours yet; else one offered for a new session, kept a while so the
        // same one goes again if this message is lost.
        if !introduce {
            let (ours, paired) = match announce {
                Some((ours, theirs)) => (ours, Some(theirs)),
                None => {
                    let mut offered = self.offered.lock().unwrap();
                    if offered.len() >= MAX_PAIRS && !offered.contains_key(to) {
                        offered.clear();
                    }
                    let fresh = offered
                        .get(to)
                        .is_none_or(|(_, at)| at.elapsed() >= OFFER_LIFETIME);
                    if fresh {
                        offered.insert(to.to_string(), (KeyPair::new_agreeing()?, Instant::now()));
                    }
                    (offered.get(to).expect("just made").0.public(), None)
                }
            };
            payload[EPHEMERAL_KEY] = Value::from(base64_encode(&ours));
            if let Some(theirs) = paired {
                payload[PAIRED_KEY] = Value::from(base64_encode(&theirs));
            }
        }
        let key = self.pair_key(to, to_keys, true)?;
        let nonce = crypto::random::<NONCE_LEN>();
        let aad = format!("{}>{}", self.id, to);
        let sealed = crypto::seal(&key, &nonce, aad.as_bytes(), &plain_of(&payload)?)?;
        Ok(Envelope {
            from: self.id.clone(),
            to: to.to_string(),
            keys: introduce.then(|| self.keys.clone()),
            sid: None,
            nonce: base64_encode(&nonce),
            body: base64_encode(&sealed),
        })
    }

    /// Forgets the session with `peer` when it is the one named (`sid`; None: whichever
    /// there is), so the next message to them starts a new one. For when they refuse a
    /// message under it (they restarted and lost it); another thread may already have
    /// made a newer session, which stays.
    pub fn forget_session(&self, peer: &str, sid: Option<&str>) {
        let mut sessions = self.sessions.lock().unwrap();
        if sid.is_none_or(|sid| sessions.get(peer).is_some_and(|s| s.id == sid)) {
            sessions.remove(peer);
        }
    }

    /// Whether messages with `peer` go under a session key right now: a session both
    /// sides have, with time left.
    pub fn has_session(&self, peer: &str) -> bool {
        self.sessions
            .lock()
            .unwrap()
            .get(peer)
            .is_some_and(|s| !s.announce && s.made.elapsed() < SESSION_LIFETIME)
    }

    /// Whether an error from [`Identity::open`] says the sender used a session we do
    /// not have: they should forget it and start another.
    pub fn is_unknown_session(error: &anyhow::Error) -> bool {
        error.to_string().starts_with(UNKNOWN_SESSION)
    }

    /// Whether an error from [`Identity::open`] says the message opened (it is from who
    /// it says) but was made too long ago, or by a clock that differs from ours: not an
    /// attempt to pass for someone.
    pub fn is_too_old(error: &anyhow::Error) -> bool {
        error.to_string() == TOO_OLD
    }

    /// A peer's short-lived key arrived in a message sealed with the long-lived secret,
    /// with the key of ours it paired with, if it has one: the session with them is
    /// made from their key and ours (the one they paired with when we still hold it;
    /// else the one offered to them; else a new one), or kept as it is when it was
    /// made from their key already. The same message sent twice, or both sides
    /// offering at once, ends in one session either way.
    fn start_session(
        &self,
        peer: &str,
        theirs: &[u8; PUBLIC_LEN],
        paired: Option<[u8; PUBLIC_LEN]>,
        pair: &[u8; 32],
    ) -> Result<()> {
        if !crypto::valid_public(theirs) {
            bail!("a short-lived key is damaged");
        }
        {
            let mut sessions = self.sessions.lock().unwrap();
            if let Some(s) = sessions.get_mut(peer)
                && s.theirs == *theirs
                && s.made.elapsed() < SESSION_LIFETIME
            {
                // Made from this key already. They have ours when they say so;
                // otherwise they get it again with our next message.
                s.announce = paired != Some(s.ours);
                return Ok(());
            }
        }
        let mut ids = [self.id.as_str(), peer];
        ids.sort();
        let context = format!("anchor-watch session {} {}", ids[0], ids[1]);
        let (ours, short) = {
            let offered = self.offered.lock().unwrap();
            match offered.get(peer) {
                Some((k, at))
                    if at.elapsed() < OFFER_LIFETIME && paired.is_none_or(|p| p == k.public()) =>
                {
                    (k.public(), k.agree(theirs, context.as_bytes())?)
                }
                _ => {
                    let k = KeyPair::new_agreeing()?;
                    (k.public(), k.agree(theirs, context.as_bytes())?)
                }
            }
        };
        let key = crypto::sha256(&[b"anchor-watch session key", &pair[..], &short[..]].concat());
        let mut sessions = self.sessions.lock().unwrap();
        if sessions.len() >= MAX_PAIRS && !sessions.contains_key(peer) {
            sessions.clear();
        }
        sessions.insert(
            peer.to_string(),
            Session {
                id: session_id(&ours, theirs),
                key,
                made: Instant::now(),
                ours,
                theirs: *theirs,
                announce: paired != Some(ours),
                send: 0,
                recv_high: 0,
                recv_seen: 0,
                received_any: false,
            },
        );
        Ok(())
    }

    /// Opens an envelope for us. `known` gives the keys of a peer we already know; a
    /// stranger's envelope opens only if it brought its own keys. The sender's keys,
    /// whether they came with it (first contact), and the payload.
    pub fn open(
        &self,
        envelope: &Envelope,
        known: impl Fn(&str) -> Option<PeerKeys>,
    ) -> Result<(PeerKeys, bool, Value)> {
        if envelope.to != self.id {
            bail!("that message is for another node");
        }
        let (keys, introduced) = match known(&envelope.from) {
            Some(k) => (k, false),
            None => match &envelope.keys {
                Some(k) if k.belong_to(&envelope.from) => (k.clone(), true),
                _ => bail!("that message is from a node we do not know"),
            },
        };
        // A 12-byte nonce is exactly 16 base64 characters, with no padding. Anything else
        // (padding, or extra characters that decode to the same bytes) is refused outright,
        // so the same message cannot be sent again dressed up as a new one.
        if envelope.nonce.len() != 16 || envelope.nonce.contains('=') {
            bail!("malformed nonce");
        }
        let nonce: [u8; NONCE_LEN] = base64_decode(&envelope.nonce)
            .and_then(|n| n.try_into().ok())
            .ok_or_else(|| anyhow!("malformed nonce"))?;
        let body = base64_decode(&envelope.body).ok_or_else(|| anyhow!("malformed body"))?;
        if let Some(sid) = &envelope.sid {
            if introduced {
                bail!("a stranger has no session with us");
            }
            let payload = self.open_in_session(envelope, sid, &nonce, &body)?;
            return Ok((keys, false, payload));
        }
        let key = self.pair_key(&envelope.from, &keys, false)?;
        let aad = format!("{}>{}", envelope.from, envelope.to);
        let plain = crypto::open(&key, &nonce, aad.as_bytes(), &body).ok_or_else(|| {
            anyhow!("that message was changed on the way, or is not from who it says")
        })?;
        if !introduced {
            // Only a known peer whose message really opened gets its secret kept.
            self.remember_pair(&envelope.from, key);
        }
        let mut payload: Value = payload_of(&plain)?;
        let ts = payload["ts"].as_f64().unwrap_or(0.0);
        if (now_ms() - ts).abs() > CLOCK_WINDOW.as_millis() as f64 {
            bail!(TOO_OLD);
        }
        let now = Instant::now();
        let mut seen = self.seen.lock().unwrap();
        let (set, order) = &mut *seen;
        while order
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > CLOCK_WINDOW * 2)
            || order.len() >= MAX_SEEN
        {
            let Some((_, n)) = order.pop_front() else {
                break;
            };
            set.remove(&n);
        }
        // Keyed on the nonce's bytes, not its text, so two spellings of the same nonce
        // count as one.
        let tag = format!("{}:{}", envelope.from, hex(&nonce));
        if !set.insert(tag.clone()) {
            bail!("that message was already received");
        }
        order.push_back((now, tag));
        drop(seen);
        // Their short-lived key, once the message is known to be theirs and new: the
        // session starts (a stranger's is left until they are known).
        let point = |v: Option<Value>| {
            v.as_ref()
                .and_then(Value::as_str)
                .and_then(base64_decode)
                .and_then(|k| <[u8; PUBLIC_LEN]>::try_from(k).ok())
        };
        let theirs = point(
            payload
                .as_object_mut()
                .and_then(|o| o.remove(EPHEMERAL_KEY)),
        );
        let paired = point(payload.as_object_mut().and_then(|o| o.remove(PAIRED_KEY)));
        if let Some(theirs) = theirs
            && !introduced
        {
            self.start_session(&envelope.from, &theirs, paired, &key)?;
        }
        Ok((keys, introduced, payload))
    }

    /// Opens a message sealed under a session: the one we have with the sender, by name.
    fn open_in_session(
        &self,
        envelope: &Envelope,
        sid: &str,
        nonce: &[u8; NONCE_LEN],
        body: &[u8],
    ) -> Result<Value> {
        let mut sessions = self.sessions.lock().unwrap();
        let session = sessions
            .get_mut(&envelope.from)
            .filter(|s| s.id == sid && s.made.elapsed() < SESSION_ACCEPTED_FOR)
            .ok_or_else(|| anyhow!("{UNKNOWN_SESSION}: no such session with {}", envelope.from))?;
        let expected = session_nonce(&envelope.from, &envelope.to, 0);
        if nonce[..4] != expected[..4] {
            bail!("a session message with the wrong direction");
        }
        let n = u64::from_be_bytes(nonce[4..].try_into().expect("eight bytes"));
        let aad = format!("{}>{}:{}", envelope.from, envelope.to, sid);
        let plain = crypto::open(&session.key, nonce, aad.as_bytes(), body).ok_or_else(|| {
            anyhow!("that message was changed on the way, or is not from who it says")
        })?;
        let payload: Value = payload_of(&plain)?;
        let ts = payload["ts"].as_f64().unwrap_or(0.0);
        if (now_ms() - ts).abs() > CLOCK_WINDOW.as_millis() as f64 {
            bail!(TOO_OLD);
        }
        if !session.take(n) {
            bail!("that message was already received");
        }
        // The peer sealed under the session: they have it, and need no announcement.
        session.announce = false;
        Ok(payload)
    }
}

/// How an error from [`Identity::open`] starts when the sender used a session we do not
/// have (see [`Identity::is_unknown_session`]), and what such a sender is answered.
pub const UNKNOWN_SESSION: &str = "unknown session";
/// What a message that opened but is not of now is refused with.
const TOO_OLD: &str = "that message is too old (or the clocks differ by more than five minutes)";

/// The time now, in whole milliseconds since 1970. Whole on purpose: these stamps go
/// into records and messages that are signed as JSON and checked after travelling as
/// JSON, and a number with a fraction this long does not always read back as the very
/// same number (a whole one does), which would leave a good signature not matching.
pub fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ids_come_from_the_keys() {
        let me = Identity::generate().unwrap();
        assert_eq!(me.id().len(), 16);
        assert!(aw_proto::node::is_node_id(me.id()));
        assert!(me.keys().belong_to(me.id()));
        assert!(!me.keys().belong_to(&random_id()));
    }

    #[test]
    fn keys_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("aw-social-{}", random_id()));
        let path = dir.join("identity.bin");
        let (a, new) = Identity::load_or_create(&path).unwrap();
        assert!(new);
        let (b, new) = Identity::load_or_create(&path).unwrap();
        assert!(!new);
        assert_eq!(a.id(), b.id());
        assert!(a.keys().verify(b"m", &b.sign(b"m")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bytes_ride_along_as_they_are_and_cost_one_turn_into_text() {
        let (a, b) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let known = |id: &str| (id == a.id()).then(|| a.keys().clone());
        // Every byte value, line breaks among them, and more than once.
        let bytes: Vec<u8> = (0..=255u8).cycle().take(70_000).collect();
        let env = a.seal(b.id(), b.keys(), &with_bytes(json!({"size": 7}), &bytes), false).unwrap();
        // Sealed once and in base64 once: four characters for three bytes, and little more.
        assert!(env.body.len() < bytes.len() * 4 / 3 + 400, "{} for {}", env.body.len(), bytes.len());
        let (_, _, payload) = b.open(&env, known).unwrap();
        assert_eq!(payload["size"], 7);
        assert_eq!(bytes_of(&payload).unwrap(), bytes);
        // None at all is not the same as empty, and a payload without any is as before.
        let env = a.seal(b.id(), b.keys(), &with_bytes(json!({}), &[]), false).unwrap();
        assert_eq!(bytes_of(&b.open(&env, known).unwrap().2).unwrap(), Vec::<u8>::new());
        let env = a.seal(b.id(), b.keys(), &json!({"hi": 1}), false).unwrap();
        assert!(bytes_of(&b.open(&env, known).unwrap().2).is_none());
    }

    #[test]
    fn sealed_messages_open_once_for_their_reader() {
        let (a, b, c) = (
            Identity::generate().unwrap(),
            Identity::generate().unwrap(),
            Identity::generate().unwrap(),
        );
        let env = a.seal(b.id(), b.keys(), &json!({"hi": 1}), false).unwrap();
        // b does not know a, and a did not introduce itself.
        assert!(b.open(&env, |_| None).is_err());
        let known = |id: &str| (id == a.id()).then(|| a.keys().clone());
        let (keys, introduced, payload) = b.open(&env, known).unwrap();
        assert_eq!(&keys, a.keys());
        assert!(!introduced);
        assert_eq!(payload["hi"], 1);
        // Replayed: refused.
        assert!(b.open(&env, known).is_err());
        // Replayed with the nonce spelled differently (padding, or an extra character
        // that decodes to the same bytes): still refused.
        let mut padded = env.clone();
        padded.nonce = format!("{}=", env.nonce);
        assert!(b.open(&padded, known).is_err());
        let mut longer = env.clone();
        longer.nonce = format!("{}A", env.nonce);
        assert!(b.open(&longer, known).is_err());
        // Not for c.
        assert!(c.open(&env, |_| Some(a.keys().clone())).is_err());
        // Changed: refused.
        let mut changed = a.seal(b.id(), b.keys(), &json!({"hi": 2}), false).unwrap();
        changed.from = c.id().to_string();
        assert!(b.open(&changed, |_| Some(c.keys().clone())).is_err());
        // Introduced: opens for a stranger, but only with its own keys.
        let intro = a.seal(b.id(), b.keys(), &json!({}), true).unwrap();
        assert!(b.open(&intro, |_| None).unwrap().1);
        let mut forged = a.seal(b.id(), b.keys(), &json!({}), true).unwrap();
        forged.keys = Some(c.keys().clone());
        assert!(b.open(&forged, |_| None).is_err());
    }

    /// Two nodes that know each other: the first exchange goes under the long-lived
    /// secret and carries each side's short-lived key; from then on messages go under
    /// the session, replays and messages from a forgotten session are refused, and a
    /// side that lost the session gets a new one from the next exchange.
    #[test]
    fn sessions_start_from_the_first_exchange_and_refuse_replays() {
        let (a, b) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let a_known = |id: &str| (id == a.id()).then(|| a.keys().clone());
        let b_known = |id: &str| (id == b.id()).then(|| b.keys().clone());
        // A's first message: long-lived secret, offering a short-lived key.
        let m1 = a.seal(b.id(), b.keys(), &json!({"n": 1}), false).unwrap();
        assert!(m1.sid.is_none());
        let (_, _, p1) = b.open(&m1, a_known).unwrap();
        assert_eq!(p1["n"], 1);
        assert!(p1.get("_e").is_none(), "the short-lived key is taken out");
        // B has the session, but not yet the word that A has it: not "in use" yet.
        assert!(!b.has_session(a.id()) && !a.has_session(b.id()));
        // B's answer: still under the long-lived secret, carrying B's key (and A's,
        // which B paired it with); A works the session out from it.
        let r1 = b.seal(a.id(), a.keys(), &json!({"r": 1}), false).unwrap();
        assert!(r1.sid.is_none());
        assert_eq!(a.open(&r1, b_known).unwrap().2["r"], 1);
        assert!(a.has_session(b.id()));
        // From now on: session messages, both ways; B's first one in tells it A has it.
        let m2 = a.seal(b.id(), b.keys(), &json!({"n": 2}), false).unwrap();
        assert!(m2.sid.is_some());
        assert_eq!(b.open(&m2, a_known).unwrap().2["n"], 2);
        assert!(b.has_session(a.id()));
        let r2 = b.seal(a.id(), a.keys(), &json!({"r": 2}), false).unwrap();
        assert_eq!(r2.sid, m2.sid);
        assert_eq!(a.open(&r2, b_known).unwrap().2["r"], 2);
        // A replay is refused; out of order within the window is fine.
        assert!(b.open(&m2, a_known).is_err());
        let m3 = a.seal(b.id(), b.keys(), &json!({"n": 3}), false).unwrap();
        let m4 = a.seal(b.id(), b.keys(), &json!({"n": 4}), false).unwrap();
        assert_eq!(b.open(&m4, a_known).unwrap().2["n"], 4);
        assert_eq!(b.open(&m3, a_known).unwrap().2["n"], 3);
        assert!(b.open(&m3, a_known).is_err());
        // Changed on the way: refused.
        let mut changed = a.seal(b.id(), b.keys(), &json!({"n": 5}), false).unwrap();
        changed.body = m4.body.clone();
        assert!(b.open(&changed, a_known).is_err());
        // B restarts and loses the session: A's session message is refused in a way A
        // can tell, A forgets, and the next exchange makes a new session.
        b.forget_session(a.id(), None);
        let m6 = a.seal(b.id(), b.keys(), &json!({"n": 6}), false).unwrap();
        let err = b.open(&m6, a_known).unwrap_err();
        assert!(Identity::is_unknown_session(&err), "{err}");
        // Forgetting names the session: a newer one is left alone.
        a.forget_session(b.id(), Some("not this one"));
        assert!(a.has_session(b.id()));
        a.forget_session(b.id(), m6.sid.as_deref());
        assert!(!a.has_session(b.id()));
        let m7 = a.seal(b.id(), b.keys(), &json!({"n": 7}), false).unwrap();
        assert!(m7.sid.is_none());
        assert_eq!(b.open(&m7, a_known).unwrap().2["n"], 7);
        let r7 = b.seal(a.id(), a.keys(), &json!({"r": 7}), false).unwrap();
        assert_eq!(a.open(&r7, b_known).unwrap().2["r"], 7);
        let m8 = a.seal(b.id(), b.keys(), &json!({"n": 8}), false).unwrap();
        assert!(m8.sid.is_some() && m8.sid != m2.sid);
        assert_eq!(b.open(&m8, a_known).unwrap().2["n"], 8);
        // Both offer at once: they still end up in one session.
        let (c, d) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let c_known = |id: &str| (id == c.id()).then(|| c.keys().clone());
        let d_known = |id: &str| (id == d.id()).then(|| d.keys().clone());
        let from_c = c.seal(d.id(), d.keys(), &json!({}), false).unwrap();
        let from_d = d.seal(c.id(), c.keys(), &json!({}), false).unwrap();
        d.open(&from_c, c_known).unwrap();
        c.open(&from_d, d_known).unwrap();
        // Each has the other's key, but not yet the word that the other has its own:
        // one more message each under the long-lived secret says so, then session
        // messages, one session.
        let c2 = c.seal(d.id(), d.keys(), &json!({}), false).unwrap();
        let d2 = d.seal(c.id(), c.keys(), &json!({}), false).unwrap();
        assert!(c2.sid.is_none() && d2.sid.is_none());
        d.open(&c2, c_known).unwrap();
        c.open(&d2, d_known).unwrap();
        let c3 = c.seal(d.id(), d.keys(), &json!({"x": 1}), false).unwrap();
        let d3 = d.seal(c.id(), c.keys(), &json!({"y": 1}), false).unwrap();
        assert!(c3.sid.is_some() && c3.sid == d3.sid);
        assert_eq!(d.open(&c3, c_known).unwrap().2["x"], 1);
        assert_eq!(c.open(&d3, d_known).unwrap().2["y"], 1);
        // A stranger's first message (introduced) starts no session.
        let e = Identity::generate().unwrap();
        let intro = e.seal(a.id(), a.keys(), &json!({}), true).unwrap();
        assert!(a.open(&intro, |_| None).unwrap().1);
        assert!(!a.has_session(e.id()));
    }

    /// Messages lost or doubled on the way still leave both sides in one session: the
    /// answer that would have told A the key is lost; A's offer arrives twice; A's
    /// second request overtakes B's answer to the first.
    #[test]
    fn sessions_survive_lost_and_doubled_messages() {
        let (a, b) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let a_known = |id: &str| (id == a.id()).then(|| a.keys().clone());
        let b_known = |id: &str| (id == b.id()).then(|| b.keys().clone());
        // A offers; B takes it and answers; the answer is lost. A offers again (the
        // same key); B keeps its session and answers again, naming A's key: A now has
        // the same session B has, and both go under it.
        let m1 = a.seal(b.id(), b.keys(), &json!({"n": 1}), false).unwrap();
        b.open(&m1, a_known).unwrap();
        let _lost = b.seal(a.id(), a.keys(), &json!({}), false).unwrap();
        let m2 = a.seal(b.id(), b.keys(), &json!({"n": 2}), false).unwrap();
        assert!(m2.sid.is_none());
        b.open(&m2, a_known).unwrap();
        let r2 = b.seal(a.id(), a.keys(), &json!({"r": 2}), false).unwrap();
        assert!(
            r2.sid.is_none(),
            "B tells its key again until A shows it has it"
        );
        a.open(&r2, b_known).unwrap();
        let m3 = a.seal(b.id(), b.keys(), &json!({"n": 3}), false).unwrap();
        assert!(m3.sid.is_some());
        assert_eq!(b.open(&m3, a_known).unwrap().2["n"], 3);
        let r3 = b.seal(a.id(), a.keys(), &json!({"r": 3}), false).unwrap();
        assert_eq!(r3.sid, m3.sid);
        assert_eq!(a.open(&r3, b_known).unwrap().2["r"], 3);
        assert!(a.has_session(b.id()) && b.has_session(a.id()));

        // Two requests from C in flight at once, both offering the same key; D answers
        // both, and C ends with D's one session whichever answer comes first.
        let (c, d) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let c_known = |id: &str| (id == c.id()).then(|| c.keys().clone());
        let d_known = |id: &str| (id == d.id()).then(|| d.keys().clone());
        let c1 = c.seal(d.id(), d.keys(), &json!({}), false).unwrap();
        let c2 = c.seal(d.id(), d.keys(), &json!({}), false).unwrap();
        d.open(&c1, c_known).unwrap();
        let d1 = d.seal(c.id(), c.keys(), &json!({}), false).unwrap();
        d.open(&c2, c_known).unwrap();
        let d2 = d.seal(c.id(), c.keys(), &json!({}), false).unwrap();
        c.open(&d2, d_known).unwrap();
        c.open(&d1, d_known).unwrap();
        let c3 = c.seal(d.id(), d.keys(), &json!({"x": 3}), false).unwrap();
        assert!(c3.sid.is_some());
        assert_eq!(d.open(&c3, c_known).unwrap().2["x"], 3);
        let d3 = d.seal(c.id(), c.keys(), &json!({"y": 3}), false).unwrap();
        assert_eq!(d3.sid, c3.sid);
        assert_eq!(c.open(&d3, d_known).unwrap().2["y"], 3);
    }

    #[test]
    fn both_sides_see_the_same_safety_words() {
        let (a, b) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let words = safety_words(a.keys(), b.keys());
        assert_eq!(words, safety_words(b.keys(), a.keys()));
        assert_eq!(words.split(' ').count(), 6);
    }
}
