//! Finding friends through the Mainline DHT (`aw-dht`): the app's side.
//!
//! Our signed address record goes on the DHT under our discovery key whenever it
//! changes and every hour, sealed with a key only our contacts have (it rides in the
//! record itself, which only contacts get). A contact we cannot reach any other way
//! is looked up by the discovery key in their last record. And when no contact we
//! both reach is online to pass a punch, a note is left in a mailbox under our key
//! and a salt made from the other's ID and our DHT key, where they look while they
//! cannot reach us.
//!
//! Friend codes go the same way (`aw_social::friendcode`): an invite, sealed with a
//! key worked out of the code, under a key pair worked out of the code too, for
//! whoever types the code to find; a marker takes its place once the code is used up
//! or taken back.
//!
//! The client runs only while the Settings switch is on (it is on by default). It
//! starts as a client; the library it is built on may start answering other nodes'
//! queries too, once it finds this PC reachable (see `aw-dht`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow};
use aw_dht::{Dht, DiscoveryKey, Settings as DhtSettings};
use aw_social::crypto::{self, NONCE_LEN};
use aw_social::friendcode::CodeKeys;
use aw_social::identity::now_ms;
use aw_social::social::{AddressRecord, Reach};
use serde::{Deserialize, Serialize};

/// A note in the mailbox is good for this long (by the two PCs' clocks; as much as a
/// sealed message is allowed to differ).
const NOTE_FRESH: Duration = Duration::from_secs(300);
/// The sealed value is this much longer than what it seals.
const SEAL_OVERHEAD: usize = NONCE_LEN + 16;
/// An invite behind a friend code is kept under this salt, and may be this long.
const CODE_SALT: &[u8] = b"anchor-watch invite";
pub const CODE_INVITE_MAX: usize = aw_dht::MAX_VALUE - SEAL_OVERHEAD;
/// What takes an invite's place once its code is used up or taken back.
const CODE_GONE: &[u8] = b"-";

/// A sealed value: the record's number, the key it was sealed with, the bytes.
type Sealed = (u64, [u8; 32], Vec<u8>);

/// What is left in the mailbox for one contact: our record, and when.
#[derive(Serialize, Deserialize)]
struct Note {
    ts_ms: f64,
    record: AddressRecord,
}

/// A client on the DHT, started and stopped with the Settings switch.
pub struct DhtClient {
    key: DiscoveryKey,
    public: [u8; 32],
    dht: Mutex<Option<Arc<Dht>>>,
    starting: AtomicBool,
    wanted: AtomicBool,
    /// One publish at a time, so two in a row do not collide inside the library.
    publishing: Mutex<()>,
    /// The last value put under our key, by the record's number and the key it was
    /// sealed with: published again as the same bytes, not sealed anew.
    last: Mutex<Option<Sealed>>,
    /// The number of the last note left for each contact, so a clock stepped back
    /// cannot make a later note count as older.
    note_seq: Mutex<HashMap<String, i64>>,
}

impl DhtClient {
    pub fn new(seed: &[u8; 32]) -> Self {
        let key = DiscoveryKey::from_seed(seed);
        let public = key.public();
        Self {
            key,
            public,
            dht: Mutex::new(None),
            starting: AtomicBool::new(false),
            wanted: AtomicBool::new(false),
            publishing: Mutex::new(()),
            last: Mutex::new(None),
            note_seq: Mutex::new(HashMap::new()),
        }
    }

    /// Our discovery key's public half: what friends look us up by.
    pub fn public(&self) -> [u8; 32] {
        self.public
    }

    /// Joins the network, on a thread (it takes a few seconds). Nothing happens if it
    /// is already joined or joining.
    pub fn start(self: &Arc<Self>) {
        self.wanted.store(true, Ordering::Relaxed);
        if self.dht.lock().unwrap().is_some() || self.starting.swap(true, Ordering::Relaxed) {
            return;
        }
        let this = self.clone();
        let _ = std::thread::Builder::new()
            .name("dht start".into())
            .spawn(move || {
                match Dht::start(&DhtSettings::default()) {
                    Ok(dht) => {
                        // Under the lock, so a stop meanwhile is not undone.
                        let mut slot = this.dht.lock().unwrap();
                        if this.wanted.load(Ordering::Relaxed) {
                            *slot = Some(Arc::new(dht));
                            eprintln!("dht: joined the Mainline DHT");
                        }
                    }
                    Err(e) => eprintln!("dht: could not join: {e:#}"),
                }
                this.starting.store(false, Ordering::Relaxed);
            });
    }

    /// Leaves the network.
    pub fn stop(&self) {
        self.wanted.store(false, Ordering::Relaxed);
        drop(self.dht.lock().unwrap().take());
    }

    pub fn running(&self) -> bool {
        self.dht.lock().unwrap().is_some()
    }

    fn client(&self) -> Option<Arc<Dht>> {
        self.dht.lock().unwrap().clone()
    }

    /// Puts our record on the DHT, sealed with `dht_key`: its number is higher than the
    /// one before, so that one loses wherever it still is. The record must fit
    /// ([`fits`]); one publish runs at a time.
    pub fn publish(&self, record: &AddressRecord, dht_key: &[u8; 32]) -> Result<()> {
        let dht = self.client().ok_or_else(|| anyhow!("not on the DHT"))?;
        let _one_at_a_time = self.publishing.lock().unwrap();
        let value = {
            let mut last = self.last.lock().unwrap();
            match &*last {
                Some((seq, key, value)) if *seq == record.seq && key == dht_key => value.clone(),
                _ => {
                    let value = seal_record(record, dht_key, &self.public)?;
                    *last = Some((record.seq, *dht_key, value.clone()));
                    value
                }
            }
        };
        dht.publish(&self.key, record.seq as i64, &value, None)
    }

    /// The latest record of the node with discovery key `find`, sealed with `dht_key`.
    /// `Some(None)` when there is one that `dht_key` does not open (they changed it).
    pub fn lookup(&self, find: &[u8; 32], dht_key: &[u8; 32]) -> Option<Option<AddressRecord>> {
        let dht = self.client()?;
        let found = dht.lookup(find, None)?;
        Some(open_record(&found.value, dht_key, find))
    }

    /// Puts an invite behind a friend code's keys, as number `seq` (a later number
    /// replaces an earlier one). None: the marker that the code is no more.
    pub fn publish_code(&self, keys: &CodeKeys, invite: Option<&[u8]>, seq: i64) -> Result<()> {
        let dht = self.client().ok_or_else(|| anyhow!("not on the DHT"))?;
        let key = DiscoveryKey::from_seed(&keys.seed);
        let value = match invite {
            Some(bytes) => seal(bytes, &keys.key, &key.public())?,
            None => CODE_GONE.to_vec(),
        };
        let _one_at_a_time = self.publishing.lock().unwrap();
        dht.publish(&key, seq, &value, Some(CODE_SALT))
    }

    /// What is behind a friend code's keys: its number, and the invite. None when
    /// nothing is there (or we are not on the DHT); no invite when what is there does
    /// not open: the code was used up or taken back.
    pub fn lookup_code(&self, keys: &CodeKeys) -> Option<(i64, Option<Vec<u8>>)> {
        let dht = self.client()?;
        let public = DiscoveryKey::from_seed(&keys.seed).public();
        let found = dht.lookup(&public, Some(CODE_SALT))?;
        Some((found.seq, open(&found.value, &keys.key, &public)))
    }

    /// Leaves a note for the node `for_id`: we want it to send to us now.
    pub fn leave_note(
        &self,
        for_id: &str,
        record: &AddressRecord,
        dht_key: &[u8; 32],
    ) -> Result<()> {
        let dht = self.client().ok_or_else(|| anyhow!("not on the DHT"))?;
        let note = Note {
            ts_ms: now_ms(),
            record: record.for_dht(),
        };
        let plain = serde_json::to_vec(&note)?;
        let value = seal(&plain, dht_key, &self.public)?;
        let seq = {
            let mut seqs = self.note_seq.lock().unwrap();
            let last = seqs.get(for_id).copied().unwrap_or(0);
            let seq = ((now_ms() / 1000.0) as i64).max(last + 1);
            seqs.insert(for_id.to_string(), seq);
            seq
        };
        let _one_at_a_time = self.publishing.lock().unwrap();
        dht.publish(&self.key, seq, &value, Some(&punch_salt(for_id, dht_key)))
    }

    /// A fresh note the node with discovery key `find` left for us (`my_id`), if any.
    pub fn read_note(
        &self,
        find: &[u8; 32],
        dht_key: &[u8; 32],
        my_id: &str,
    ) -> Option<AddressRecord> {
        let dht = self.client()?;
        let found = dht.lookup(find, Some(&punch_salt(my_id, dht_key)))?;
        open_note(&found.value, dht_key, find)
    }
}

/// The salt of the mailbox for `for_id`, under a node whose DHT key is `dht_key`: both
/// sides work it out, and nobody without the key can tell whose mailbox it is.
fn punch_salt(for_id: &str, dht_key: &[u8; 32]) -> [u8; 16] {
    let mut input = format!("anchor-watch punch {for_id} ").into_bytes();
    input.extend_from_slice(dht_key);
    let hash = crypto::sha256(&input);
    hash[..16].try_into().expect("16 of 32")
}

/// `plain` sealed with `key`: a random nonce, then the AES-GCM ciphertext, with the
/// owner's discovery key as what is bound in (so a value cannot be moved under another
/// key).
pub(crate) fn seal(plain: &[u8], key: &[u8; 32], find: &[u8; 32]) -> Result<Vec<u8>> {
    let nonce = crypto::random::<NONCE_LEN>();
    let mut out = nonce.to_vec();
    out.extend(crypto::seal(key, &nonce, find, plain)?);
    Ok(out)
}

fn open(value: &[u8], key: &[u8; 32], find: &[u8; 32]) -> Option<Vec<u8>> {
    if value.len() < NONCE_LEN {
        return None;
    }
    let nonce: [u8; NONCE_LEN] = value[..NONCE_LEN].try_into().ok()?;
    crypto::open(key, &nonce, find, &value[NONCE_LEN..])
}

/// A record as it goes on the DHT: without its DHT key, sealed.
pub fn seal_record(record: &AddressRecord, key: &[u8; 32], find: &[u8; 32]) -> Result<Vec<u8>> {
    let plain = serde_json::to_vec(&record.for_dht())?;
    if plain.len() + SEAL_OVERHEAD > aw_dht::MAX_VALUE {
        return Err(anyhow!("the record does not fit on the DHT"));
    }
    seal(&plain, key, find)
}

/// The record in a DHT value, if `key` opens it.
pub fn open_record(value: &[u8], key: &[u8; 32], find: &[u8; 32]) -> Option<AddressRecord> {
    let plain = open(value, key, find)?;
    serde_json::from_slice(&plain).ok()
}

/// The record in a fresh note, if `key` opens it.
pub(crate) fn open_note(value: &[u8], key: &[u8; 32], find: &[u8; 32]) -> Option<AddressRecord> {
    let plain = open(value, key, find)?;
    let note: Note = serde_json::from_slice(&plain).ok()?;
    let age = now_ms() - note.ts_ms;
    (age.abs() < NOTE_FRESH.as_millis() as f64).then_some(note.record)
}

/// Whether a record of `reach` (with both keys named) fits on the DHT once sealed.
pub fn fits(reach: &Reach) -> bool {
    // The signature is 64 bytes (88 in base64) and the keys 32 (44) whatever they are.
    let probe = AddressRecord {
        seq: u64::MAX,
        ts_ms: 1.0e13,
        reach: reach.clone(),
        find: "A".repeat(44),
        dht: None,
        sig: "A".repeat(88),
    };
    serde_json::to_vec(&probe).is_ok_and(|p| p.len() + SEAL_OVERHEAD <= aw_dht::MAX_VALUE)
}

/// `reach` cut down until it fits on the DHT: the rendezvous goes first, then the
/// addresses beyond the first few of each kind (the ones that matter from afar come
/// first). Done before the record is signed, so the one record is used everywhere.
pub fn fitting(reach: &Reach) -> Reach {
    let mut r = reach.clone();
    if fits(&r) {
        return r;
    }
    r.rendezvous = None;
    for (addresses, media) in [(4, 4), (2, 3), (1, 2), (1, 1)] {
        if fits(&r) {
            return r;
        }
        r.addresses.truncate(addresses);
        r.media.truncate(media);
    }
    r
}

#[cfg(test)]
mod tests {
    use aw_social::friendcode;
    use aw_social::identity::Identity;

    use super::*;

    /// What goes on the DHT behind a friend code opens with that code's keys only, and
    /// the marker left when the code is done opens with none.
    #[test]
    fn an_invite_behind_a_code_opens_only_with_that_code() {
        let keys = friendcode::derive("K7Q4MZ2P8XAB").unwrap();
        let public = DiscoveryKey::from_seed(&keys.seed).public();
        let sealed = seal(b"the invite", &keys.key, &public).unwrap();
        assert!(sealed.len() <= aw_dht::MAX_VALUE);
        assert_eq!(
            open(&sealed, &keys.key, &public).as_deref(),
            Some(&b"the invite"[..])
        );
        let other = friendcode::derive("K7Q4MZ2P8XAC").unwrap();
        let other_public = DiscoveryKey::from_seed(&other.seed).public();
        assert_ne!(public, other_public);
        assert!(open(&sealed, &other.key, &public).is_none());
        assert!(open(&sealed, &keys.key, &other_public).is_none());
        assert!(open(CODE_GONE, &keys.key, &public).is_none());
        // The longest invite allowed still fits once sealed.
        let longest = vec![7u8; CODE_INVITE_MAX];
        assert_eq!(
            seal(&longest, &keys.key, &public).unwrap().len(),
            aw_dht::MAX_VALUE
        );
    }

    /// On the real Mainline DHT: one client puts an invite behind a new code, another
    /// finds it with the code alone, and the marker that the code is done replaces it.
    /// Needs the internet, so it runs only when asked for (`-- --ignored`).
    #[test]
    #[ignore = "needs the internet (the real Mainline DHT)"]
    fn a_friend_code_is_found_on_the_real_dht() {
        let (a, b) = (
            Arc::new(DhtClient::new(&crypto::random::<32>())),
            Arc::new(DhtClient::new(&crypto::random::<32>())),
        );
        a.start();
        b.start();
        let joined = std::time::Instant::now();
        while !(a.running() && b.running()) {
            assert!(
                joined.elapsed() < Duration::from_secs(30),
                "did not join the DHT"
            );
            std::thread::sleep(Duration::from_millis(200));
        }
        let code = friendcode::new_code();
        let keys = friendcode::derive(&code).unwrap();
        let seq = (now_ms() / 1000.0) as i64;
        let started = std::time::Instant::now();
        a.publish_code(&keys, Some(b"an invite"), seq).unwrap();
        println!(
            "published behind {} in {:?}",
            friendcode::display(&code),
            started.elapsed()
        );
        // The other side has the code only.
        let theirs =
            friendcode::derive(&friendcode::normalize(&friendcode::display(&code)).unwrap())
                .unwrap();
        let started = std::time::Instant::now();
        let mut found = None;
        for _ in 0..5 {
            found = b.lookup_code(&theirs);
            if found.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        println!("found in {:?}", started.elapsed());
        assert_eq!(found.map(|(_, v)| v), Some(Some(b"an invite".to_vec())));
        // A wrong code finds nothing.
        let wrong = friendcode::derive(&friendcode::new_code()).unwrap();
        assert!(b.lookup_code(&wrong).is_none());
        // Done with: the marker takes its place.
        a.publish_code(&keys, None, seq + 1).unwrap();
        let mut gone = None;
        for _ in 0..5 {
            gone = b.lookup_code(&theirs);
            if matches!(gone, Some((_, None))) {
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        assert!(matches!(gone, Some((_, None))), "{gone:?}");
    }

    #[test]
    fn a_record_on_the_dht_opens_only_with_its_key_and_still_verifies() {
        let me = Identity::generate().unwrap();
        let (key, other) = (crypto::random::<32>(), crypto::random::<32>());
        let find = DiscoveryKey::from_seed(&[1; 32]).public();
        let reach = Reach {
            addresses: vec!["192.168.1.5:47800".into(), "203.0.113.7:47800".into()],
            rendezvous: Some("https://rdv.example.com".into()),
            media: vec![
                "192.168.1.5:47800".into(),
                "203.0.113.7:47800".into(),
                "[2001:db8::1]:47800".into(),
            ],
            relays: Vec::new(),
        };
        assert!(fits(&reach));
        let record = AddressRecord::make(&me, 5, fitting(&reach), find, Some(key));
        let value = seal_record(&record, &key, &find).unwrap();
        assert!(value.len() <= aw_dht::MAX_VALUE, "{} bytes", value.len());
        let back = open_record(&value, &key, &find).expect("opens with the key");
        assert_eq!(back.seq, 5);
        assert_eq!(back.reach, record.reach);
        assert!(back.dht.is_none(), "the key is not inside what it opens");
        assert!(
            back.is_signed_by(me.id(), me.keys()),
            "the copy off the DHT verifies"
        );
        assert!(open_record(&value, &other, &find).is_none());
        assert!(
            open_record(&value, &key, &[2; 32]).is_none(),
            "bound to the key it is under"
        );
        // A record with every address a node may have is cut down before it is signed,
        // so the one that is signed fits and verifies.
        let big = Reach {
            addresses: (0..8)
                .map(|i| format!("[2001:db8:1234:5678:9abc:def0:5678:{i}]:47800"))
                .collect(),
            rendezvous: Some(format!("https://{}.example.com", "r".repeat(200))),
            media: (0..4)
                .map(|i| format!("[2001:db8:1234:5678:9abc:def0:1234:{i}]:47800"))
                .collect(),
            relays: Vec::new(),
        };
        assert!(!fits(&big));
        let cut = fitting(&big);
        assert!(fits(&cut));
        assert!(cut.rendezvous.is_none());
        assert!(!cut.media.is_empty());
        let record = AddressRecord::make(&me, 6, cut, find, Some(key));
        let value = seal_record(&record, &key, &find).unwrap();
        let back = open_record(&value, &key, &find).unwrap();
        assert!(back.is_signed_by(me.id(), me.keys()));
        // One that does not fit is refused, never cut after signing.
        let record = AddressRecord::make(&me, 7, big, find, Some(key));
        assert!(seal_record(&record, &key, &find).is_err());
    }

    #[test]
    fn a_note_is_read_only_fresh_and_only_with_the_key() {
        let me = Identity::generate().unwrap();
        let key = crypto::random::<32>();
        let find = DiscoveryKey::from_seed(&[1; 32]).public();
        let reach = Reach {
            addresses: Vec::new(),
            rendezvous: None,
            media: vec!["203.0.113.7:47800".into()],
            relays: Vec::new(),
        };
        let record = AddressRecord::make(&me, 1, reach, find, Some(key));
        let fresh = Note {
            ts_ms: now_ms(),
            record: record.for_dht(),
        };
        let value = seal(&serde_json::to_vec(&fresh).unwrap(), &key, &find).unwrap();
        let back = open_note(&value, &key, &find).expect("a fresh note");
        assert!(back.is_signed_by(me.id(), me.keys()));
        assert!(open_note(&value, &[9; 32], &find).is_none());
        let stale = Note {
            ts_ms: now_ms() - 2.0 * NOTE_FRESH.as_millis() as f64,
            record: record.for_dht(),
        };
        let value = seal(&serde_json::to_vec(&stale).unwrap(), &key, &find).unwrap();
        assert!(open_note(&value, &key, &find).is_none(), "too old");
        // The mailbox salt is the same on both sides, differs per contact, and cannot
        // be worked out without the key.
        assert_eq!(
            punch_salt("0123456789abcdef", &key),
            punch_salt("0123456789abcdef", &key)
        );
        assert_ne!(
            punch_salt("0123456789abcdef", &key),
            punch_salt("fedcba9876543210", &key)
        );
        assert_ne!(
            punch_salt("0123456789abcdef", &key),
            punch_salt("0123456789abcdef", &[9; 32])
        );
    }
}
