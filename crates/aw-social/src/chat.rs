//! Chat: messages signed by their authors, held while the app runs and passed between
//! members, and saved to disk only for chats the user chose to keep.
//!
//! A room is a group's text channel (`<group>/<channel>`) or a chat between two friends
//! (`dm/<lower id>-<higher id>`). Messages are written in blocks of at most
//! [`BLOCK_MESSAGES`] messages or [`BLOCK_BYTES`] bytes, one line each, sealed with this
//! PC's chat key (`chats.key`, itself sealed for this Windows account):
//! - `cache\chats\<room>\` for every room: deleted when the app closes (and at start,
//!   after a crash);
//! - `chats\<room>\` for saved rooms, with `saved.bin` (sealed) saying until when, and the files
//!   their messages carry in `files\`.
//!
//! Joining, a member asks the others for the last [`FIRST_PAGE`] messages of each room;
//! scrolling up asks for the [`PAGE`] before the oldest it has.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::crypto;
use crate::identity::{Identity, PeerKeys, now_ms, random_id};
use aw_proto::node::{base64_decode, base64_encode};

/// How far ahead of this PC's clock a message's time may be (clocks differ a little).
const MAX_AHEAD_MS: f64 = 10.0 * 60_000.0;

pub const BLOCK_MESSAGES: usize = 100;
pub const BLOCK_BYTES: u64 = 64 * 1024;
pub const FIRST_PAGE: usize = 50;
pub const PAGE: usize = 50;
/// A text message is at most this many characters; an LLM's answer four times that.
pub const MAX_TEXT: usize = 4000;
pub const MAX_POLL_OPTIONS: usize = 10;
/// A poll's title and each of its options are at most this many characters.
pub const MAX_POLL_TITLE: usize = 300;
pub const MAX_POLL_OPTION: usize = 100;
/// A sent file's name is at most this many characters, its type this many bytes.
pub const MAX_FILE_NAME: usize = 255;
pub const MAX_MIME: usize = 128;
/// The name of the LLM that answered (`claude`, `gpt`), in bytes.
pub const MAX_PROVIDER: usize = 32;
/// Files this user sends are at most this big unless changed in settings (Settings >
/// System > Network). It limits what is sent, not what is taken in.
pub const DEFAULT_MAX_FILE: u64 = 100 << 20;
/// The smallest limit that can be set.
pub const MIN_MAX_FILE: u64 = 1 << 10;
/// No file message may claim to be bigger than this, whatever the settings say; it is
/// also the biggest file this PC takes in, and the largest limit that can be set.
pub const MAX_FILE_CLAIM: u64 = 64 << 30;
pub const MAX_MEMO_MS: u32 = 10 * 60 * 1000;
/// A voice memo of [`MAX_MEMO_MS`] is well under this.
pub const MAX_MEMO_BYTES: u64 = 32 << 20;
/// Files travel in pieces this big.
pub const PIECE: u64 = 256 * 1024;
/// A picture smaller than this shows in the chat by itself; a bigger one is a file
/// like any other, fetched when its reader asks for it.
pub const SHOWN_PICTURE_MAX: u64 = 8 << 20;
/// One message carries at most this many files.
pub const MAX_FILES: usize = 10;
/// Pictures in quick succession: one person sends a room at most [`PICTURE_BURST`] of them
/// within [`PICTURE_BURST_MS`]. The sender's app refuses more; a reader's app does not
/// show by themselves the pictures of a message that goes past it.
pub const PICTURE_BURST: usize = 10;
pub const PICTURE_BURST_MS: f64 = 30_000.0;

/// A video's thumbnail is a JPEG of at most this many bytes.
pub const MAX_THUMB: u64 = 512 << 10;

/// A small picture of a video a message carries, made by its sender: a file of its own
/// (a JPEG), fetched and shown like a picture, with what the video's tile says of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thumb {
    pub hash: String,
    pub size: u64,
    /// The video's own picture size.
    pub width: u32,
    pub height: u32,
    pub duration_ms: u32,
}

/// One file a message carries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attached {
    pub name: String,
    pub size: u64,
    pub mime: String,
    pub hash: String,
    /// For a video: its thumbnail, when its sender's app could make one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb: Option<Thumb>,
}

impl Attached {
    pub fn is_picture(&self) -> bool {
        self.mime.starts_with("image/")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Body {
    Text {
        text: String,
    },
    Poll {
        title: String,
        options: Vec<String>,
    },
    /// A vote in a poll; None takes the vote back. Each author's latest counts.
    Vote {
        poll: String,
        choice: Option<u32>,
    },
    /// Files (1 to [`MAX_FILES`]), with a note that may be empty.
    Files {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        text: String,
        files: Vec<Attached>,
    },
    Memo {
        size: u64,
        hash: String,
        #[serde(rename = "durationMs")]
        duration_ms: u32,
        /// The waveform: 0-255 per bar.
        peaks: Vec<u8>,
    },
    /// An LLM's answer to an author's `/claude` or `/gpt`, posted by that author's app.
    Llm {
        provider: String,
        text: String,
    },
    /// The author takes back one of their messages.
    Delete {
        target: String,
    },
    /// The author started a call in a chat between two people: shown there as a line
    /// from the app, with Join and Ignore for the other while the call is on.
    Call,
}

/// A file a message carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Carried<'a> {
    pub hash: &'a str,
    pub size: u64,
    /// Fetched only when its reader asks for it (Save), which is what the limit of one
    /// download every ten seconds counts. A voice memo and a picture shown in the chat come by
    /// themselves and are not counted.
    pub download: bool,
}

impl Body {
    /// The files this message carries.
    pub fn carried(&self) -> Vec<Carried<'_>> {
        match self {
            Body::Files { files, .. } => files
                .iter()
                .flat_map(|f| {
                    let file = Carried {
                        hash: &f.hash,
                        size: f.size,
                        download: !(f.is_picture() && f.size < SHOWN_PICTURE_MAX),
                    };
                    // A video's thumbnail comes by itself, as a picture does.
                    let thumb = f.thumb.as_ref().map(|t| Carried {
                        hash: &t.hash,
                        size: t.size,
                        download: false,
                    });
                    std::iter::once(file).chain(thumb)
                })
                .collect(),
            Body::Memo { size, hash, .. } => vec![Carried {
                hash,
                size: *size,
                download: false,
            }],
            _ => Vec::new(),
        }
    }

    /// How many pictures this message carries.
    pub fn pictures(&self) -> usize {
        match self {
            Body::Files { files, .. } => files.iter().filter(|f| f.is_picture()).count(),
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub room: String,
    pub author: String,
    pub ts: f64,
    pub body: Body,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    /// The author's signature of the message with this left empty.
    pub sig: String,
}

impl Message {
    /// A new message by `me`, signed.
    pub fn new(me: &Identity, room: &str, body: Body, reply_to: Option<String>) -> Self {
        let mut m = Self {
            id: random_id(),
            room: room.to_string(),
            author: me.id().to_string(),
            ts: now_ms(),
            body,
            reply_to,
            sig: String::new(),
        };
        m.sig = me.sign(&m.signed_bytes());
        m
    }

    fn signed_bytes(&self) -> Vec<u8> {
        let mut copy = self.clone();
        copy.sig = String::new();
        serde_json::to_vec(&copy).expect("serializable")
    }

    /// Whether `keys` (the author's) signed it, and it is well formed.
    pub fn verify(&self, keys: &PeerKeys) -> bool {
        keys.verify(&self.signed_bytes(), &self.sig) && self.check().is_ok()
    }

    /// Limits every message must keep, so that one from another member cannot be
    /// made huge or point at odd places. The IDs it carries (its own, its author's, the
    /// message it answers, the poll voted in, the message taken back) are 16 lowercase
    /// hex digits; a file's hash is 64; the room name is at most 80 bytes; and every
    /// text field keeps to the `MAX_*` limits above.
    pub fn check(&self) -> Result<()> {
        if !is_id(&self.id)
            || !is_id(&self.author)
            || self.room.len() > 80
            || !self.ts.is_finite()
            // Its time is its place in the room: one dated far ahead would stay the
            // newest for good and make everything after it look read.
            || self.ts < 0.0
            || self.ts > now_ms() + MAX_AHEAD_MS
            // Whole milliseconds, as every stamp is made: those read back from JSON as
            // the very number that was signed.
            || self.ts.fract() != 0.0
            || !self.reply_to.as_deref().is_none_or(is_id)
        {
            bail!("malformed message");
        }
        match &self.body {
            Body::Text { text } => {
                if text.chars().count() > MAX_TEXT {
                    bail!("message too long");
                }
                if text.trim().is_empty() {
                    bail!("empty message");
                }
            }
            Body::Llm { provider, text } => {
                if text.chars().count() > MAX_TEXT * 4 {
                    bail!("message too long");
                }
                if provider.len() > MAX_PROVIDER {
                    bail!("malformed message");
                }
            }
            Body::Poll { title, options } => {
                if options.len() < 2 || options.len() > MAX_POLL_OPTIONS {
                    bail!("a poll has 2 to {MAX_POLL_OPTIONS} options");
                }
                if title.chars().count() > MAX_POLL_TITLE
                    || options
                        .iter()
                        .any(|o| o.trim().is_empty() || o.chars().count() > MAX_POLL_OPTION)
                {
                    bail!("a poll's title or option is too long (or empty)");
                }
            }
            Body::Vote { poll, choice } => {
                if !is_id(poll) || choice.is_some_and(|c| c as usize >= MAX_POLL_OPTIONS) {
                    bail!("malformed vote");
                }
            }
            Body::Files { text, files } => {
                if files.is_empty() || files.len() > MAX_FILES {
                    bail!("a message carries 1 to {MAX_FILES} files");
                }
                if text.chars().count() > MAX_TEXT {
                    bail!("message too long");
                }
                if files.iter().any(|f| {
                    !is_hash(&f.hash)
                        || f.name.chars().count() > MAX_FILE_NAME
                        || f.mime.len() > MAX_MIME
                        || f.size > MAX_FILE_CLAIM
                        || f.thumb.as_ref().is_some_and(|t| {
                            !is_hash(&t.hash) || t.size == 0 || t.size > MAX_THUMB || t.width > 16384 || t.height > 16384
                        })
                }) {
                    bail!("malformed file message");
                }
            }
            Body::Memo {
                size,
                hash,
                duration_ms,
                peaks,
            } => {
                if !is_hash(hash) || *size > MAX_MEMO_BYTES {
                    bail!("malformed voice memo");
                }
                if *duration_ms > MAX_MEMO_MS + 1000 || peaks.len() > 512 {
                    bail!("voice memo too long");
                }
            }
            Body::Delete { target } => {
                if !is_id(target) {
                    bail!("malformed message");
                }
            }
            Body::Call => {
                if !self.room.starts_with("dm/") {
                    bail!("a call is announced only between two people");
                }
            }
        }
        Ok(())
    }

    fn key(&self) -> (OrdTs, String) {
        (OrdTs(self.ts), self.id.clone())
    }
}

#[derive(Debug, Clone, Copy)]
struct OrdTs(f64);
impl PartialEq for OrdTs {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for OrdTs {}
impl PartialOrd for OrdTs {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for OrdTs {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

/// The room of a chat between two friends.
pub fn dm_room(a: &str, b: &str) -> String {
    let (x, y) = if a < b { (a, b) } else { (b, a) };
    format!("dm/{x}-{y}")
}

pub fn group_room(group: &str, channel: &str) -> String {
    format!("{group}/{channel}")
}

/// The folder name of a room (no slashes).
fn folder(room: &str) -> String {
    room.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedInfo {
    /// Until when (ms since the epoch); None: for good.
    pub until_ms: Option<f64>,
    pub saved_ms: f64,
}

#[derive(Default)]
struct Room {
    messages: BTreeMap<(OrdTs, String), Message>,
    by_id: HashMap<String, (OrdTs, String)>,
    saved: Option<SavedInfo>,
    /// The block being written, and how full it is.
    block: u32,
    block_count: usize,
    block_bytes: u64,
    /// Every message from the start of the room is here (someone said there is no more).
    complete: bool,
}

/// One poll's results.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tally {
    pub counts: Vec<u32>,
    pub voters: Vec<Vec<String>>,
    pub mine: Option<u32>,
}

pub struct ChatStore {
    /// `cache\chats`: deleted when the app closes.
    cache: PathBuf,
    /// `chats`: saved rooms.
    saved: PathBuf,
    /// `cache\blobs`: files people sent, by hash.
    blobs: PathBuf,
    rooms: HashMap<String, Room>,
    /// What every message line on disk is sealed with (`chats.key`).
    key: [u8; 32],
}

/// This PC's chat key: 32 random bytes kept in `path`, sealed for this Windows account,
/// and made the first time. Every message line on disk is sealed with it, so a chat file
/// copied off this account cannot be read. If the file cannot be read a new key is made:
/// chats saved under the old one stay unread.
fn storage_key(path: &Path) -> [u8; 32] {
    let kept = fs::read(path).ok().and_then(|sealed| crypto::unprotect(&sealed).ok()).and_then(|k| <[u8; 32]>::try_from(k.as_slice()).ok());
    if let Some(key) = kept {
        return key;
    }
    let key: [u8; 32] = crypto::random();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    match crypto::protect(&key) {
        Ok(sealed) => {
            if let Err(e) = fs::write(path, sealed) {
                eprintln!("chat: the chat key could not be kept ({e}): chats saved now cannot be read after a restart");
            }
        }
        Err(e) => eprintln!("chat: the chat key could not be sealed ({e:#})"),
    }
    key
}

/// A message's line on disk: a nonce and the message sealed under it, as base64.
fn seal_line(key: &[u8; 32], plain: &[u8]) -> String {
    let nonce: [u8; crypto::NONCE_LEN] = crypto::random();
    let mut out = nonce.to_vec();
    out.extend(crypto::seal(key, &nonce, b"aw chat line", plain).unwrap_or_default());
    base64_encode(&out)
}

fn unseal_line(key: &[u8; 32], line: &str) -> Option<Vec<u8>> {
    let bytes = base64_decode(line.trim())?;
    let (nonce, sealed) = bytes.split_at_checked(crypto::NONCE_LEN)?;
    crypto::open(key, nonce.try_into().ok()?, b"aw chat line", sealed)
}

impl ChatStore {
    /// Opens the store: clears what a previous run left in the cache, drops saved rooms
    /// whose time is up and reads the rest back.
    pub fn open(data_dir: &Path) -> Self {
        let cache = data_dir.join("cache").join("chats");
        let blobs = data_dir.join("cache").join("blobs");
        let _ = fs::remove_dir_all(&cache);
        let _ = fs::remove_dir_all(&blobs);
        let _ = fs::create_dir_all(&cache);
        let _ = fs::create_dir_all(&blobs);
        let mut store = Self {
            cache,
            saved: data_dir.join("chats"),
            blobs,
            rooms: HashMap::new(),
            key: storage_key(&data_dir.join("chats.key")),
        };
        store.load_saved();
        store
    }

    fn load_saved(&mut self) {
        let Ok(dirs) = fs::read_dir(&self.saved) else {
            return;
        };
        for dir in dirs.flatten().map(|d| d.path()).filter(|p| p.is_dir()) {
            let Some(info) = fs::read(dir.join("saved.bin"))
                .ok()
                .and_then(|sealed| crypto::unprotect(&sealed).ok())
                .and_then(|b| serde_json::from_slice::<SavedFile>(&b).ok())
            else {
                continue;
            };
            if info.saved.until_ms.is_some_and(|u| u < now_ms()) {
                let _ = fs::remove_dir_all(&dir);
                continue;
            }
            let mut room = Room {
                saved: Some(info.saved),
                ..Room::default()
            };
            let mut blocks: Vec<PathBuf> = fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "lines"))
                .collect();
            blocks.sort();
            for b in &blocks {
                for line in fs::read_to_string(b).unwrap_or_default().lines() {
                    if let Some(m) = unseal_line(&self.key, line).and_then(|plain| serde_json::from_slice::<Message>(&plain).ok()) {
                        let key = m.key();
                        room.by_id.insert(m.id.clone(), key.clone());
                        room.messages.insert(key, m);
                    }
                }
            }
            room.block = blocks.len() as u32;
            self.rooms.insert(info.room, room);
        }
    }

    fn room_dir(&self, room: &str) -> PathBuf {
        let saved = self.rooms.get(room).is_some_and(|r| r.saved.is_some());
        if saved { &self.saved } else { &self.cache }.join(folder(room))
    }

    /// Adds a message (already checked). False if it was here already.
    pub fn add(&mut self, m: Message) -> bool {
        let dir = self.room_dir(&m.room);
        let room = self.rooms.entry(m.room.clone()).or_default();
        if let Some(key) = room.by_id.get(&m.id) {
            // IDs are random 64-bit numbers: the same ID on a different message is
            // worth a note, since it means someone made one up.
            if room
                .messages
                .get(key)
                .is_some_and(|old| old.author != m.author || old.sig != m.sig)
            {
                eprintln!(
                    "chat: a second message with id {} in {} (by {}) was dropped",
                    m.id, m.room, m.author
                );
            }
            return false;
        }
        // Each message is a line of its own, sealed with this PC's chat key.
        let line = seal_line(&self.key, &serde_json::to_vec(&m).expect("serializable")) + "\n";
        if room.block_count >= BLOCK_MESSAGES || room.block_bytes + line.len() as u64 > BLOCK_BYTES
        {
            room.block += 1;
            room.block_count = 0;
            room.block_bytes = 0;
        }
        let _ = fs::create_dir_all(&dir);
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(format!("{:06}.lines", room.block)))
        {
            let _ = f.write_all(line.as_bytes());
        }
        room.block_count += 1;
        room.block_bytes += line.len() as u64;
        let key = m.key();
        room.by_id.insert(m.id.clone(), key.clone());
        room.messages.insert(key, m);
        true
    }

    pub fn get(&self, room: &str, id: &str) -> Option<&Message> {
        let r = self.rooms.get(room)?;
        r.messages.get(r.by_id.get(id)?)
    }

    /// The newest `n` messages of a room, oldest first.
    pub fn latest(&self, room: &str, n: usize) -> Vec<Message> {
        self.rooms
            .get(room)
            .map(|r| {
                let mut v: Vec<Message> = r.messages.values().rev().take(n).cloned().collect();
                v.reverse();
                v
            })
            .unwrap_or_default()
    }

    /// Up to `n` messages older than message `before` (or than `before_ts` when that
    /// message is not here), oldest first.
    pub fn before(&self, room: &str, before: &str, before_ts: f64, n: usize) -> Vec<Message> {
        let Some(r) = self.rooms.get(room) else {
            return Vec::new();
        };
        let bound = r
            .by_id
            .get(before)
            .cloned()
            .unwrap_or((OrdTs(before_ts), String::new()));
        let mut v: Vec<Message> = r
            .messages
            .range(..bound)
            .rev()
            .take(n)
            .map(|(_, m)| m.clone())
            .collect();
        v.reverse();
        v
    }

    pub fn mark_complete(&mut self, room: &str) {
        self.rooms.entry(room.to_string()).or_default().complete = true;
    }

    pub fn complete(&self, room: &str) -> bool {
        self.rooms.get(room).is_some_and(|r| r.complete)
    }

    pub fn rooms(&self) -> Vec<String> {
        self.rooms.keys().cloned().collect()
    }

    pub fn count(&self, room: &str) -> usize {
        self.rooms.get(room).map_or(0, |r| r.messages.len())
    }

    /// Messages in a room newer than `ts` by someone other than `me`.
    pub fn unread_since(&self, room: &str, ts: f64, me: &str) -> usize {
        self.rooms.get(room).map_or(0, |r| {
            r.messages
                .range((OrdTs(ts), "\u{10ffff}".to_string())..)
                .filter(|(_, m)| {
                    m.author != me && !matches!(m.body, Body::Vote { .. } | Body::Delete { .. })
                })
                .count()
        })
    }

    pub fn newest_ts(&self, room: &str) -> f64 {
        self.rooms
            .get(room)
            .and_then(|r| r.messages.values().next_back())
            .map_or(0.0, |m| m.ts)
    }

    /// A poll's votes: each author's latest vote counts once.
    pub fn tally(&self, room: &str, poll: &str, me: &str) -> Option<Tally> {
        let r = self.rooms.get(room)?;
        let Body::Poll { options, .. } = &r.messages.get(r.by_id.get(poll)?)?.body else {
            return None;
        };
        let mut latest: HashMap<&str, Option<u32>> = HashMap::new();
        for m in r.messages.values() {
            if let Body::Vote { poll: p, choice } = &m.body
                && p == poll
            {
                latest.insert(&m.author, *choice);
            }
        }
        let mut t = Tally {
            counts: vec![0; options.len()],
            voters: vec![Vec::new(); options.len()],
            mine: None,
        };
        for (author, choice) in latest {
            if let Some(c) = choice.filter(|c| (*c as usize) < options.len()) {
                t.counts[c as usize] += 1;
                t.voters[c as usize].push(author.to_string());
                if author == me {
                    t.mine = Some(c);
                }
            }
        }
        Some(t)
    }

    pub fn saved(&self, room: &str) -> Option<&SavedInfo> {
        self.rooms.get(room)?.saved.as_ref()
    }

    /// Keeps a room on disk until `until_ms` (None: for good), with the files its
    /// messages carry; or, with `keep` false, back to the cache only.
    pub fn set_saved(&mut self, room: &str, keep: bool, until_ms: Option<f64>) -> Result<()> {
        let from = self.room_dir(room);
        let target = if keep { &self.saved } else { &self.cache }.join(folder(room));
        let r = self.rooms.entry(room.to_string()).or_default();
        if keep {
            r.saved = Some(SavedInfo {
                until_ms,
                saved_ms: now_ms(),
            });
        } else {
            r.saved = None;
        }
        if from != target {
            let _ = fs::create_dir_all(target.parent().unwrap_or(&target));
            let _ = fs::remove_dir_all(&target);
            if from.exists() && fs::rename(&from, &target).is_err() {
                copy_dir(&from, &target)?;
                let _ = fs::remove_dir_all(&from);
            }
        }
        fs::create_dir_all(&target)?;
        if keep {
            let file = SavedFile {
                room: room.to_string(),
                saved: r.saved.clone().expect("just set"),
            };
            fs::write(target.join("saved.bin"), crypto::protect(&serde_json::to_vec(&file)?)?)?;
            let hashes: Vec<String> = r
                .messages
                .values()
                .flat_map(|m| m.body.carried())
                .map(|f| f.hash.to_string())
                .collect();
            for h in hashes {
                self.keep_file(room, &h);
            }
        } else {
            let _ = fs::remove_file(target.join("saved.bin"));
            let _ = fs::remove_dir_all(target.join("files"));
        }
        Ok(())
    }

    /// Copies a file a saved room's message carries next to the room.
    pub fn keep_file(&self, room: &str, hash: &str) {
        if self.saved(room).is_none() || !is_hash(hash) {
            return;
        }
        let dir = self.saved.join(folder(room)).join("files");
        let target = dir.join(hash);
        if target.exists() {
            return;
        }
        let source = self.blobs.join(hash);
        if source.exists() {
            let _ = fs::create_dir_all(&dir);
            let _ = fs::copy(source, target);
        }
    }

    /// Bytes a room takes on disk, its files included.
    pub fn size(&self, room: &str) -> u64 {
        let mut total = dir_size(&self.room_dir(room));
        if self.saved(room).is_none()
            && let Some(r) = self.rooms.get(room)
        {
            for file in r.messages.values().flat_map(|m| m.body.carried()) {
                if is_hash(file.hash) {
                    total += fs::metadata(self.blobs.join(file.hash)).map_or(0, |m| m.len());
                }
            }
        }
        total
    }

    /// Drops saved rooms whose time is up (back to the cache). The rooms changed.
    pub fn expire(&mut self) -> Vec<String> {
        let now = now_ms();
        let due: Vec<String> = self
            .rooms
            .iter()
            .filter(|(_, r)| {
                r.saved
                    .as_ref()
                    .is_some_and(|s| s.until_ms.is_some_and(|u| u < now))
            })
            .map(|(k, _)| k.clone())
            .collect();
        for room in &due {
            let _ = self.set_saved(room, false, None);
        }
        due
    }

    /// Forgets a room entirely (leaving a group, deleting a chat).
    pub fn remove(&mut self, room: &str) {
        let dir = self.room_dir(room);
        let _ = fs::remove_dir_all(dir);
        self.rooms.remove(room);
    }

    /// How long `author` has to wait (ms) before sending `room` a message with `more`
    /// pictures, having sent what they did: None when it can go now. See [`PICTURE_BURST`].
    pub fn picture_wait(&self, room: &str, author: &str, more: usize, now: f64) -> Option<f64> {
        if more == 0 {
            return None;
        }
        // When each picture of theirs in the last while was sent, oldest first.
        let sent: Vec<f64> = self
            .rooms
            .get(room)
            .into_iter()
            .flat_map(|r| r.messages.values().rev())
            .take_while(|m| m.ts > now - PICTURE_BURST_MS)
            .filter(|m| m.author == author)
            .flat_map(|m| std::iter::repeat_n(m.ts, m.body.pictures()))
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let over = (sent.len() + more).checked_sub(PICTURE_BURST + 1)?;
        // Room is made when enough of the oldest are no longer recent.
        let frees = sent.get(over).copied().unwrap_or(now);
        Some((frees + PICTURE_BURST_MS - now).max(1.0))
    }

    /// Whether any message here carries the file `hash`.
    pub fn carries(&self, hash: &str) -> bool {
        self.rooms
            .values()
            .flat_map(|r| r.messages.values())
            .any(|m| m.body.carried().iter().any(|f| f.hash == hash))
    }

    /// Where a file with this hash is, if it is here.
    pub fn file_path(&self, hash: &str) -> Option<PathBuf> {
        if !is_hash(hash) {
            return None;
        }
        let p = self.blobs.join(hash);
        if p.exists() {
            return Some(p);
        }
        fs::read_dir(&self.saved)
            .ok()?
            .flatten()
            .map(|d| d.path().join("files").join(hash))
            .find(|p| p.exists())
    }

    /// Where a file being received is written.
    pub fn partial_path(&self, hash: &str) -> PathBuf {
        self.blobs.join(format!("{hash}.part"))
    }

    pub fn blob_dir(&self) -> &Path {
        &self.blobs
    }

    /// Clears the cache: the app is closing.
    pub fn close(&self) {
        let _ = fs::remove_dir_all(&self.cache);
        let _ = fs::remove_dir_all(&self.blobs);
    }
}

#[derive(Serialize, Deserialize)]
struct SavedFile {
    room: String,
    saved: SavedInfo,
}

/// A SHA-256 as files are named: 64 lowercase hex digits.
pub fn is_hash(h: &str) -> bool {
    h.len() == 64
        && h.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// A message, node, poll or group ID: 16 lowercase hex digits.
pub fn is_id(s: &str) -> bool {
    aw_proto::node::is_node_id(s)
}

fn dir_size(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| {
            let p = e.path();
            if p.is_dir() {
                dir_size(&p)
            } else {
                e.metadata().map_or(0, |m| m.len())
            }
        })
        .sum()
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for e in fs::read_dir(from)?.flatten() {
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()))?;
        } else {
            fs::copy(&p, to.join(e.file_name()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod json_tests {
    use super::*;
    use crate::identity::{Identity, now_ms};

    /// A signed message still verifies after travelling as JSON: its time stamp is whole
    /// milliseconds, which read back as the very number that was signed. One with a
    /// fraction is not a message of ours.
    #[test]
    fn signatures_survive_json_and_stamps_are_whole() {
        let me = Identity::generate().unwrap();
        assert_eq!(now_ms().fract(), 0.0);
        let mut odd = Message::new(&me, "g/room", Body::Text { text: "hi".into() }, None);
        odd.ts -= 0.25;
        odd.sig = me.sign(&odd.signed_bytes());
        assert!(odd.check().is_err());
        let mut bad = 0;
        for i in 0..3000 {
            let mut m = Message::new(&me, "g/room", Body::Text { text: "hi".into() }, None);
            // Stamps across a few days, all whole.
            m.ts -= f64::from(i) * 86_399.0;
            m.sig = me.sign(&m.signed_bytes());
            assert!(m.check().is_ok());
            let json = serde_json::to_vec(&m).unwrap();
            let back: Message = serde_json::from_slice(&json).unwrap();
            if back.ts.to_bits() != m.ts.to_bits() || !back.verify(me.keys()) {
                bad += 1;
            }
        }
        assert_eq!(bad, 0, "messages that no longer verified after JSON");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> PathBuf {
        std::env::temp_dir().join(format!("aw-chat-{}", random_id()))
    }

    fn text(me: &Identity, room: &str, t: &str) -> Message {
        Message::new(me, room, Body::Text { text: t.into() }, None)
    }

    #[test]
    fn messages_verify_only_unchanged_and_by_their_author() {
        let (a, b) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let m = text(&a, "g/c", "hello");
        assert!(m.verify(a.keys()));
        assert!(!m.verify(b.keys()));
        let mut changed = m.clone();
        changed.body = Body::Text {
            text: "hellO".into(),
        };
        assert!(!changed.verify(a.keys()));
    }

    #[test]
    fn messages_keep_every_field_within_its_limit() {
        let a = Identity::generate().unwrap();
        let hash = "a".repeat(64);
        let ok = |body: Body| Message::new(&a, "g/c", body, None).check().is_ok();
        assert!(ok(Body::Text {
            text: "x".repeat(MAX_TEXT)
        }));
        assert!(!ok(Body::Text {
            text: "x".repeat(MAX_TEXT + 1)
        }));
        assert!(!ok(Body::Text { text: "  ".into() }));
        assert!(ok(Body::Llm {
            provider: "claude".into(),
            text: "x".repeat(MAX_TEXT * 4)
        }));
        assert!(!ok(Body::Llm {
            provider: "p".repeat(MAX_PROVIDER + 1),
            text: "hi".into()
        }));
        assert!(ok(Body::Poll {
            title: "Pizza?".into(),
            options: vec!["Yes".into(), "No".into()]
        }));
        assert!(!ok(Body::Poll {
            title: "Pizza?".into(),
            options: vec!["Yes".into(), "o".repeat(MAX_POLL_OPTION + 1)]
        }));
        assert!(!ok(Body::Poll {
            title: "Pizza?".into(),
            options: vec!["Yes".into(), " ".into()]
        }));
        assert!(!ok(Body::Poll {
            title: "t".repeat(MAX_POLL_TITLE + 1),
            options: vec!["Yes".into(), "No".into()]
        }));
        assert!(ok(Body::Vote {
            poll: random_id(),
            choice: Some(0)
        }));
        assert!(!ok(Body::Vote {
            poll: "not an id".into(),
            choice: None
        }));
        assert!(!ok(Body::Vote {
            poll: random_id(),
            choice: Some(MAX_POLL_OPTIONS as u32)
        }));
        let file = |name: &str, size: u64, hash: &str| Attached {
            name: name.into(),
            size,
            mime: "video/mp4".into(),
            hash: hash.into(),
            thumb: None,
        };
        let files = |files: Vec<Attached>| Body::Files {
            text: String::new(),
            files,
        };
        assert!(ok(files(vec![file("clip.mp4", 10, &hash)])));
        assert!(!ok(files(vec![file("clip.mp4", 10, "../x")])));
        assert!(!ok(files(vec![file(&"n".repeat(MAX_FILE_NAME + 1), 10, &hash)])));
        assert!(!ok(files(vec![file("clip.mp4", MAX_FILE_CLAIM + 1, &hash)])));
        // One to ten files, with a note no longer than a message.
        assert!(!ok(files(Vec::new())));
        assert!(ok(files(vec![file("clip.mp4", 10, &hash); MAX_FILES])));
        assert!(!ok(files(vec![file("clip.mp4", 10, &hash); MAX_FILES + 1])));
        assert!(ok(Body::Files {
            text: "x".repeat(MAX_TEXT),
            files: vec![file("clip.mp4", 10, &hash)]
        }));
        assert!(!ok(Body::Files {
            text: "x".repeat(MAX_TEXT + 1),
            files: vec![file("clip.mp4", 10, &hash)]
        }));
        // A note that is empty is not written: the message is the same either way.
        let plain = serde_json::to_string(&files(vec![file("clip.mp4", 10, &hash)])).unwrap();
        assert!(!plain.contains("text"), "{plain}");
        assert!(ok(Body::Memo {
            size: 1000,
            hash: hash.clone(),
            duration_ms: 1000,
            peaks: vec![0; 64]
        }));
        assert!(!ok(Body::Memo {
            size: 1000,
            hash: "A".repeat(64),
            duration_ms: 1000,
            peaks: vec![0; 64]
        }));
        assert!(ok(Body::Delete {
            target: random_id()
        }));
        assert!(!ok(Body::Delete {
            target: "x".repeat(16)
        }));
        // The header too: the IDs it carries, and the time.
        let mut m = text(&a, "g/c", "hello");
        assert!(m.check().is_ok());
        m.reply_to = Some("short".into());
        assert!(m.check().is_err());
        m.reply_to = Some(random_id());
        assert!(m.check().is_ok());
        m.id = "0123456789ABCDEF".into();
        assert!(m.check().is_err());
        let mut m = text(&a, "g/c", "hello");
        m.ts = f64::NAN;
        assert!(m.check().is_err());
    }

    #[test]
    fn pages_come_newest_last_and_go_back_in_order() {
        let dir = temp();
        let a = Identity::generate().unwrap();
        let mut store = ChatStore::open(&dir);
        let mut ids = Vec::new();
        for i in 0..120 {
            let mut m = text(&a, "g/c", &format!("m{i}"));
            m.ts = 1000.0 + i as f64;
            ids.push(m.id.clone());
            assert!(store.add(m.clone()));
            assert!(!store.add(m));
        }
        let last = store.latest("g/c", FIRST_PAGE);
        assert_eq!(last.len(), 50);
        assert_eq!(last.last().unwrap().id, ids[119]);
        let older = store.before("g/c", &last[0].id, 0.0, PAGE);
        assert_eq!(older.len(), 50);
        assert_eq!(older.last().unwrap().id, ids[69]);
        let oldest = store.before("g/c", &older[0].id, 0.0, PAGE);
        assert_eq!(oldest.len(), 20);
        // Written in blocks of at most 100 messages.
        let blocks = fs::read_dir(dir.join("cache/chats/g_c")).unwrap().count();
        assert_eq!(blocks, 2);
        store.close();
        assert!(!dir.join("cache/chats").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ten_pictures_in_quick_succession_then_a_wait() {
        let dir = temp();
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let mut store = ChatStore::open(&dir);
        let pictures = |who: &Identity, n: usize, at: f64| {
            let file = |mime: &str| Attached {
                name: "x".into(),
                size: 10,
                mime: mime.into(),
                hash: "a".repeat(64),
                thumb: None,
            };
            // A file that is no picture rides along and is not counted.
            let mut files = vec![file("image/png"); n];
            files.push(file("application/zip"));
            let mut m = Message::new(who, "g/c", Body::Files { text: String::new(), files }, None);
            m.ts = at;
            m
        };
        let now = 1_000_000.0;
        assert_eq!(store.picture_wait("g/c", a.id(), 10, now), None);
        store.add(pictures(&a, 4, now - 20_000.0));
        store.add(pictures(&a, 3, now - 5_000.0));
        // Seven in the last half minute: three more go, four do not until the first four are old.
        assert_eq!(store.picture_wait("g/c", a.id(), 3, now), None);
        assert_eq!(store.picture_wait("g/c", a.id(), 4, now), Some(10_000.0));
        // Past the first four, the wait is for the next ones.
        assert_eq!(store.picture_wait("g/c", a.id(), 8, now), Some(25_000.0));
        // Text and other files are never held up, nor is anyone else, nor another room.
        assert_eq!(store.picture_wait("g/c", a.id(), 0, now), None);
        assert_eq!(store.picture_wait("g/c", b.id(), 10, now), None);
        assert_eq!(store.picture_wait("g/other", a.id(), 10, now), None);
        // Once the first four are older than the window, there is room again.
        assert_eq!(store.picture_wait("g/c", a.id(), 7, now + 10_000.0), None);
        assert!(store.carries(&"a".repeat(64)) && !store.carries(&"b".repeat(64)));
        store.close();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn saved_rooms_survive_a_restart_until_their_time_is_up() {
        let dir = temp();
        let a = Identity::generate().unwrap();
        {
            let mut store = ChatStore::open(&dir);
            store.add(text(&a, "g/keep", "kept"));
            store.add(text(&a, "g/temp", "gone"));
            store.add(text(&a, "g/old", "expired"));
            store.set_saved("g/keep", true, None).unwrap();
            store
                .set_saved("g/old", true, Some(now_ms() - 1.0))
                .unwrap();
            store.add(text(&a, "g/keep", "after saving"));
            assert!(store.size("g/keep") > 0);
            store.close();
        }
        let store = ChatStore::open(&dir);
        assert_eq!(store.count("g/keep"), 2);
        assert_eq!(store.count("g/temp"), 0);
        assert_eq!(store.count("g/old"), 0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn each_voters_latest_vote_counts_once() {
        let dir = temp();
        let (a, b) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let mut store = ChatStore::open(&dir);
        let poll = Message::new(
            &a,
            "g/c",
            Body::Poll {
                title: "Pizza?".into(),
                options: vec!["Yes".into(), "No".into()],
            },
            None,
        );
        store.add(poll.clone());
        let vote = |who: &Identity, c: Option<u32>, ts: f64| {
            let mut m = Message::new(
                who,
                "g/c",
                Body::Vote {
                    poll: poll.id.clone(),
                    choice: c,
                },
                None,
            );
            m.ts = ts;
            m
        };
        store.add(vote(&a, Some(0), poll.ts + 1.0));
        store.add(vote(&b, Some(0), poll.ts + 2.0));
        store.add(vote(&b, Some(1), poll.ts + 3.0));
        let t = store.tally("g/c", &poll.id, a.id()).unwrap();
        assert_eq!(t.counts, vec![1, 1]);
        assert_eq!(t.mine, Some(0));
        store.add(vote(&a, None, poll.ts + 4.0));
        let t = store.tally("g/c", &poll.id, a.id()).unwrap();
        assert_eq!(t.counts, vec![0, 1]);
        assert_eq!(t.mine, None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rooms_have_safe_folder_names() {
        assert_eq!(dm_room("b", "a"), "dm/a-b");
        assert_eq!(folder("dm/a-b"), "dm_a-b");
        assert_eq!(folder("../x"), "___x");
    }
}
