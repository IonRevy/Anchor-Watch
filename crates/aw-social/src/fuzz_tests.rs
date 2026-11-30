//! Deterministic fuzzing of what takes JSON from other nodes: signed address records,
//! reach, copies of a group, sealed envelopes, chat messages and invite links. A
//! fixed-seed PRNG makes random bytes and mutated copies of valid inputs, at the byte
//! level and the JSON level; nothing here may panic, and nothing signed or sealed may
//! verify or open once its protected part has changed.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::chat::{Body, Message};
use crate::group::{Action, Event, GroupCopy, Icon};
use crate::identity::{Envelope, Identity, PeerKeys, now_ms, random_id};
use crate::social::{AddressRecord, ChannelKind, Group, InviteLink, Member, Reach};

/// xorshift64 with a fixed seed: the same inputs every run.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// A number below `n` (`n` > 0).
    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next_u64() as u8).collect()
    }

    /// `valid` with one to three random changes: bit flips, bytes set, inserted or
    /// deleted, truncation, a chunk doubled, and 16- or 32-bit fields set to edge
    /// values.
    fn mutate(&mut self, valid: &[u8]) -> Vec<u8> {
        let mut m = valid.to_vec();
        for _ in 0..=self.below(3) {
            if m.is_empty() {
                let len = 1 + self.below(64);
                m = self.bytes(len);
                continue;
            }
            let at = self.below(m.len());
            match self.below(9) {
                0 => m[at] ^= 1 << self.below(8),
                1 => m[at] = self.next_u64() as u8,
                2 => m.insert(at, self.next_u64() as u8),
                3 => {
                    m.remove(at);
                }
                4 => m.truncate(at),
                5 => {
                    let end = (at + 1 + self.below(16)).min(m.len());
                    let chunk = m[at..end].to_vec();
                    m.splice(at..at, chunk);
                }
                6 => {
                    let v: u16 = match self.below(4) {
                        0 => 0,
                        1 => 0xFFFF,
                        2 => self.next_u64() as u16,
                        _ => (self.next_u64() % 64) as u16,
                    };
                    let [a, b] = v.to_be_bytes();
                    m[at] = a;
                    if at + 1 < m.len() {
                        m[at + 1] = b;
                    }
                }
                7 => {
                    let v: u32 = match self.below(3) {
                        0 => 0,
                        1 => 0xFFFF_FFFF,
                        _ => self.next_u64() as u32,
                    };
                    for (i, b) in v.to_be_bytes().into_iter().enumerate() {
                        if at + i < m.len() {
                            m[at + i] = b;
                        }
                    }
                }
                _ => {
                    let len = self.below(40);
                    let extra = self.bytes(len);
                    m.extend(extra);
                }
            }
        }
        m
    }

    /// Text: random bytes read leniently, or a soup of tokens the parsers know.
    fn text(&mut self) -> String {
        if self.below(3) == 0 {
            let len = self.below(60);
            return String::from_utf8_lossy(&self.bytes(len)).into_owned();
        }
        let mut s = String::new();
        for _ in 0..self.below(8) {
            match self.below(5) {
                0 => s.push(' '),
                1 => s.push(char::from_u32(self.next_u64() as u32 % 0x11_0000).unwrap_or('x')),
                2 => s.push_str(&self.below(70000).to_string()),
                _ => s.push_str(TOKENS[self.below(TOKENS.len())]),
            }
        }
        s
    }

    /// A random JSON value, a few levels deep at most.
    fn json(&mut self, depth: usize) -> Value {
        match self.below(if depth == 0 { 5 } else { 7 }) {
            0 => Value::Null,
            1 => Value::Bool(self.below(2) == 0),
            2 => match self.below(4) {
                0 => json!(self.next_u64()),
                1 => json!(self.next_u64() as i64),
                2 => json!(f64::from_bits(self.next_u64() % (1 << 62))),
                _ => json!(self.below(300) as f64 / 7.0),
            },
            3 => json!(self.text()),
            4 => json!(self.below(5000)),
            5 => Value::Array((0..self.below(5)).map(|_| self.json(depth - 1)).collect()),
            _ => {
                let mut o = serde_json::Map::new();
                for _ in 0..self.below(6) {
                    let key = if self.below(2) == 0 {
                        KEYS[self.below(KEYS.len())].to_string()
                    } else {
                        self.text()
                    };
                    o.insert(key, self.json(depth - 1));
                }
                Value::Object(o)
            }
        }
    }

    /// `valid` with a few JSON-level changes: a field set to a random value, dropped,
    /// renamed, doubled or added, at any depth.
    fn mutate_json(&mut self, valid: &Value) -> Value {
        let mut v = valid.clone();
        for _ in 0..=self.below(2) {
            self.mutate_json_in(&mut v, 4);
        }
        v
    }

    fn mutate_json_in(&mut self, v: &mut Value, depth: usize) {
        match v {
            Value::Object(o) if !o.is_empty() && depth > 0 && self.below(5) != 0 => {
                let keys: Vec<String> = o.keys().cloned().collect();
                let key = keys[self.below(keys.len())].clone();
                match self.below(6) {
                    0 => {
                        o.remove(&key);
                    }
                    1 => {
                        let moved = o.remove(&key).unwrap_or(Value::Null);
                        o.insert(format!("{key}x"), moved);
                    }
                    2 => {
                        let fresh = self.json(2);
                        o.insert(key, fresh);
                    }
                    3 => {
                        let dup = o.get(&key).cloned().unwrap_or(Value::Null);
                        let other = keys[self.below(keys.len())].clone();
                        o.insert(other, dup);
                    }
                    _ => self.mutate_json_in(o.get_mut(&key).expect("just chosen"), depth - 1),
                }
            }
            Value::Array(a) if !a.is_empty() && depth > 0 && self.below(3) != 0 => {
                let i = self.below(a.len());
                match self.below(3) {
                    0 => {
                        a.remove(i);
                    }
                    1 => {
                        let dup = a[i].clone();
                        a.push(dup);
                    }
                    _ => self.mutate_json_in(&mut a[i], depth - 1),
                }
            }
            Value::String(s) if self.below(2) == 0 => {
                *s = String::from_utf8_lossy(&self.mutate(s.as_bytes())).into_owned();
            }
            Value::Number(_) if self.below(2) == 0 => {
                *v = match self.below(4) {
                    0 => json!(0),
                    1 => json!(-1),
                    2 => json!(u64::MAX),
                    _ => json!(1.0e300),
                };
            }
            _ => *v = self.json(2),
        }
    }
}

const KEYS: &[&str] = &[
    "seq",
    "tsMs",
    "reach",
    "find",
    "dht",
    "sig",
    "addresses",
    "rendezvous",
    "media",
    "relays",
    "id",
    "name",
    "keys",
    "sign",
    "agree",
    "left",
    "by",
    "at",
    "parents",
    "events",
    "action",
    "do",
    "sig",
    "seen",
    "keys",
    "reachMs",
    "record",
    "members",
    "channels",
    "icon",
    "kind",
    "position",
    "deleted",
    "from",
    "to",
    "nonce",
    "body",
    "room",
    "author",
    "ts",
    "replyTo",
    "text",
    "title",
    "options",
    "poll",
    "choice",
    "size",
    "mime",
    "hash",
    "token",
    "group",
];
const TOKENS: &[&str] = &[
    "192.168.1.5:47800",
    "[2001:db8::1]:47800",
    "0.0.0.0:1",
    "224.0.0.1:5",
    "127.0.0.1:0",
    "https://rdv.example.com",
    "0123456789abcdef",
    "text",
    "voice",
    "",
    "x",
    "\u{0}",
    "\"",
    "\\",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
    "=",
    "\u{200b}",
];

fn reach() -> Reach {
    Reach {
        addresses: vec!["192.168.1.5:47800".into(), "203.0.113.7:47800".into()],
        rendezvous: Some("https://rdv.example.com".into()),
        media: vec![
            "192.168.1.5:47800".into(),
            "203.0.113.7:47800".into(),
            "[2001:db8::1]:47800".into(),
        ],
        relays: vec!["0123456789abcdef".into()],
    }
}

/// The parts of a record its signature covers.
fn signed_part(r: &AddressRecord) -> (u64, f64, Reach, String) {
    (r.seq, r.ts_ms, r.reach.clone(), r.find.clone())
}

/// Random bytes, mutated bytes and mutated JSON of `valid`: `n` of each.
fn json_inputs(rng: &mut Rng, valid: &Value, n: usize) -> Vec<Vec<u8>> {
    let bytes = serde_json::to_vec(valid).unwrap();
    let mut all = Vec::new();
    for len in 0..=bytes.len() {
        all.push(bytes[..len].to_vec());
    }
    for _ in 0..n {
        all.push(rng.mutate(&bytes));
        all.push(serde_json::to_vec(&rng.mutate_json(valid)).unwrap());
        let len = rng.below(200);
        all.push(rng.bytes(len));
    }
    all
}

#[test]
fn fuzz_address_records_never_verify_once_changed() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let me = Identity::generate().unwrap();
    let other = Identity::generate().unwrap();
    let record = AddressRecord::make(&me, 5, reach(), [1; 32], Some([2; 32]));
    assert!(record.is_signed_by(me.id(), me.keys()));
    let valid = serde_json::to_value(&record).unwrap();
    let mut verified = 0;
    let mut changed_but_verified = 0;
    for input in json_inputs(&mut rng, &valid, 700) {
        let Ok(parsed) = serde_json::from_slice::<AddressRecord>(&input) else {
            continue;
        };
        let _ = parsed.is_sound();
        let _ = parsed.find_key();
        let _ = parsed.dht_key();
        let _ = parsed.for_dht();
        assert!(
            !parsed.is_signed_by(other.id(), other.keys()),
            "someone else's keys verified"
        );
        assert!(
            !parsed.is_signed_by(other.id(), me.keys()),
            "another ID verified"
        );
        if parsed.is_signed_by(me.id(), me.keys()) {
            verified += 1;
            assert!(parsed.is_sound());
            assert_eq!(
                signed_part(&parsed),
                signed_part(&record),
                "a changed record verified: {}",
                String::from_utf8_lossy(&input)
            );
            if parsed.dht != record.dht {
                // The DHT key is outside the signature on purpose.
                changed_but_verified += 1;
            }
            assert!(parsed.for_dht().is_signed_by(me.id(), me.keys()));
        }
    }
    assert!(
        verified > 20,
        "only {verified} verified; the mutations are too harsh"
    );
    assert!(
        changed_but_verified > 0,
        "no mutation touched only the DHT key"
    );
}

#[test]
fn fuzz_reach_sanitized_never_panics_and_settles() {
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let valid = serde_json::to_value(reach()).unwrap();
    let mut parsed_count = 0;
    for input in json_inputs(&mut rng, &valid, 700) {
        let Ok(parsed) = serde_json::from_slice::<Reach>(&input) else {
            continue;
        };
        parsed_count += 1;
        let once = parsed.clone().sanitized();
        assert_eq!(
            once,
            once.clone().sanitized(),
            "sanitizing is not idempotent"
        );
        assert!(once.addresses.len() <= crate::social::MAX_ADDRESSES);
        assert!(once.media.len() <= crate::social::MAX_ADDRESSES);
        assert!(once.relays.len() <= crate::social::MAX_RELAYS);
        let _ = once.is_empty();
    }
    assert!(parsed_count > 100, "only {parsed_count} parsed");
    // Random reaches made of random text too.
    for _ in 0..2000 {
        let r = Reach {
            addresses: (0..rng.below(12)).map(|_| rng.text()).collect(),
            rendezvous: if rng.below(2) == 0 {
                Some(rng.text())
            } else {
                None
            },
            media: (0..rng.below(12)).map(|_| rng.text()).collect(),
            relays: (0..rng.below(12)).map(|_| rng.text()).collect(),
        };
        let once = r.sanitized();
        assert_eq!(once, once.clone().sanitized());
    }
}

fn member(id: &Identity, name: &str) -> Member {
    Member {
        id: id.id().to_string(),
        keys: id.keys().clone(),
        name: name.into(),
        left: false,
        by: String::new(),
        at: 0,
        reach: reach().sanitized(),
        reach_ms: now_ms(),
        record: Some(AddressRecord::make(id, 1, reach(), [0; 32], None)),
    }
}

/// What every merge must leave true, whatever came in: the group is still the same
/// group, we are still in it (nobody else can sign us out of a copy that only they
/// changed), and nobody is in it under keys or a record that are not theirs.
fn check_group(mine: &Group, was: &Group, me: &Identity) {
    assert_eq!(mine.id, was.id);
    assert!(mine.is_member(me.id()), "a changed copy took us out");
    assert!(mine.live_members().count() <= crate::social::MAX_MEMBERS);
    assert!(mine.live_channels().count() <= crate::social::MAX_CHANNELS);
    for m in mine.members.values() {
        assert!(
            m.keys.belong_to(&m.id),
            "a member whose keys are not theirs got in"
        );
        if let Some(r) = &m.record {
            assert!(r.is_signed_by(&m.id, &m.keys), "a made-up record got in");
        }
    }
    for entry in mine.history() {
        assert!(entry.event.well_formed());
    }
}

#[test]
fn fuzz_group_copies_merge_without_panicking_and_cannot_be_forged() {
    let mut rng = Rng(0x1234_5678_9ABC_DEF1);
    let me = Identity::generate().unwrap();
    let friend = Identity::generate().unwrap();
    let mut group = Group::new("Crew", &me, &member(&me, "Chris"));
    assert!(group.add_member(&member(&friend, "Pat"), &me));
    // The friend's copy is a little ahead of ours: a channel, and a rename.
    let mut theirs = group.clone();
    assert!(
        theirs
            .add_channel("Clips", ChannelKind::Text, &friend)
            .is_some()
    );
    assert!(theirs.rename("Night crew", &friend));
    let valid = serde_json::to_value(theirs.copy()).unwrap();
    let mut merged = 0;
    let mut whole = 0;
    for input in json_inputs(&mut rng, &valid, 600) {
        // What is kept on disk is the copy and the keys: neither reading panics.
        let _ = serde_json::from_slice::<Group>(&input);
        let Ok(copy) = serde_json::from_slice::<GroupCopy>(&input) else {
            continue;
        };
        if let Some(rebuilt) = Group::from_copy(&copy) {
            let _ = rebuilt.version();
            let _ = rebuilt.was_kicked(me.id());
            let _ = rebuilt.removal_of(friend.id());
        }
        let mut mine = group.clone();
        let changed = mine.merge(&copy);
        check_group(&mine, &group, &me);
        if copy == theirs.copy() {
            whole += 1;
            assert_eq!(mine.name, "Night crew");
        } else {
            // A copy that was changed can only ever hold fewer of the friend's events:
            // one that was touched no longer carries their signature.
            assert!(mine.history().len() <= theirs.history().len());
            assert!(mine.name == "Crew" || mine.name == "Night crew");
        }
        merged += changed as usize;
    }
    assert!(
        whole > 0,
        "no input was the copy itself (checks the oracle)"
    );
    assert!(
        merged > 0,
        "no mutated copy was ever taken in (checks the oracle)"
    );
    // Made-up events: random shapes, signed by a member, by a stranger, or by no one.
    let stranger = Identity::generate().unwrap();
    for round in 0..400 {
        let action = match rng.below(9) {
            0 => Action::Rename { name: rng.text() },
            7 => Action::SetIcon {
                icon: match rng.below(3) {
                    0 => None,
                    1 => Some(Icon::Picture { hash: rng.text() }),
                    _ => Some(Icon::Gradient {
                        from: rng.text(),
                        to: rng.text(),
                    }),
                },
            },
            1 => Action::Add {
                id: stranger.id().into(),
                keys: stranger.keys().clone(),
                name: rng.text(),
            },
            2 => Action::Remove {
                id: me.id().into(),
                key: (rng.below(2) == 0).then(|| rng.text()),
            },
            3 => Action::Rekey { key: rng.text() },
            4 => Action::AddChannel {
                id: rng.text(),
                name: rng.text(),
                kind: ChannelKind::Voice,
            },
            5 => Action::DeleteChannel { id: rng.text() },
            6 => Action::RenameChannel {
                id: rng.text(),
                name: rng.text(),
            },
            _ => Action::Create {
                name: rng.text(),
                keys: stranger.keys().clone(),
                member: rng.text(),
                nonce: rng.text(),
                key: rng.text(),
            },
        };
        let event = Event {
            parents: (0..rng.below(4))
                .map(|_| match rng.below(3) {
                    0 => rng.text(),
                    _ => group.history()[rng.below(3) as usize].event.id(),
                })
                .collect(),
            at: rng.next_u64() >> rng.below(64),
            by: [me.id(), friend.id(), stranger.id()][rng.below(3) as usize].into(),
            action,
            sig: if round % 2 == 0 {
                stranger.sign(rng.text().as_bytes())
            } else {
                rng.text()
            },
        };
        let _ = event.well_formed();
        let _ = event.id();
        let mut mine = group.clone();
        let copy = GroupCopy {
            id: group.id.clone(),
            events: vec![event],
            seen: BTreeMap::new(),
        };
        assert!(
            !mine.merge(&copy),
            "an event nobody in the group signed was taken"
        );
        check_group(&mine, &group, &me);
    }
}

#[test]
fn fuzz_envelopes_never_open_once_changed() {
    let mut rng = Rng(0xDEAD_BEEF_CAFE_F00D);
    let alice = Identity::generate().unwrap();
    let bob = Identity::generate().unwrap();
    let payload = json!({ "kind": "hello", "text": "hi there", "n": 7 });
    let known = |id: &str| (id == alice.id()).then(|| alice.keys().clone());
    let nobody = |_: &str| None::<PeerKeys>;
    // A known friend's envelope and a stranger's with its keys inside: each opens once.
    let plain = alice.seal(bob.id(), bob.keys(), &payload, false).unwrap();
    let introduced = alice.seal(bob.id(), bob.keys(), &payload, true).unwrap();
    assert!(bob.open(&plain, known).is_ok());
    assert!(bob.open(&introduced, nobody).is_ok());
    let mut opened_again = 0;
    for (envelope, count) in [(&plain, 900), (&introduced, 400)] {
        let valid = serde_json::to_value(envelope).unwrap();
        for input in json_inputs(&mut rng, &valid, count) {
            let Ok(parsed) = serde_json::from_slice::<Envelope>(&input) else {
                continue;
            };
            let result = bob.open(&parsed, known);
            let result2 = bob.open(&parsed, nobody);
            let _ = alice.open(&parsed, known);
            if parsed == *envelope {
                // The same message again is refused as a replay.
                opened_again += 1;
            }
            assert!(
                result.is_err() && result2.is_err(),
                "a changed (or replayed) envelope opened: {}",
                String::from_utf8_lossy(&input)
            );
        }
    }
    assert!(
        opened_again > 0,
        "no mutation left the envelope equal (checks the oracle)"
    );
    // Random envelopes aimed at us from random senders.
    for _ in 0..500 {
        let e = Envelope {
            from: if rng.below(2) == 0 {
                alice.id().into()
            } else {
                rng.text()
            },
            to: if rng.below(4) != 0 {
                bob.id().into()
            } else {
                rng.text()
            },
            keys: match rng.below(3) {
                0 => None,
                1 => Some(alice.keys().clone()),
                _ => Some(PeerKeys {
                    sign: rng.text(),
                    agree: rng.text(),
                }),
            },
            sid: if rng.below(2) == 0 {
                None
            } else {
                Some(rng.text())
            },
            nonce: rng.text(),
            body: rng.text(),
        };
        assert!(bob.open(&e, known).is_err());
        assert!(bob.open(&e, nobody).is_err());
    }
}

#[test]
fn fuzz_chat_messages_never_verify_once_changed() {
    let mut rng = Rng(0x0F0F_1234_ABCD_9999);
    let me = Identity::generate().unwrap();
    let other = Identity::generate().unwrap();
    let bodies = vec![
        Body::Text {
            text: "hello there".into(),
        },
        Body::Poll {
            title: "Lunch?".into(),
            options: vec!["yes".into(), "no".into()],
        },
        Body::Vote {
            poll: random_id(),
            choice: Some(1),
        },
        Body::Files {
            text: "the clip".into(),
            files: vec![crate::chat::Attached {
                name: "clip.mp4".into(),
                size: 1234,
                mime: "video/mp4".into(),
                hash: "a".repeat(64),
                thumb: None,
            }],
        },
        Body::Memo {
            size: 100,
            hash: "b".repeat(64),
            duration_ms: 1500,
            peaks: vec![1, 2, 3],
        },
        Body::Llm {
            provider: "claude".into(),
            text: "an answer".into(),
        },
        Body::Delete {
            target: random_id(),
        },
    ];
    let mut verified = 0;
    let mut parsed_count = 0;
    for body in bodies {
        let message = Message::new(&me, "dm/a-b", body, Some(random_id()));
        assert!(message.verify(me.keys()));
        let valid = serde_json::to_value(&message).unwrap();
        for input in json_inputs(&mut rng, &valid, 120) {
            let Ok(parsed) = serde_json::from_slice::<Message>(&input) else {
                continue;
            };
            parsed_count += 1;
            let _ = parsed.check();
            assert!(!parsed.verify(other.keys()));
            if parsed.verify(me.keys()) {
                verified += 1;
                let mut unsigned = parsed.clone();
                unsigned.sig = String::new();
                let mut original = message.clone();
                original.sig = String::new();
                assert_eq!(unsigned, original, "a changed message verified: {input:?}");
            }
        }
    }
    assert!(
        parsed_count > 200 && verified > 5,
        "{parsed_count} parsed, {verified} verified"
    );
}

#[test]
fn fuzz_invite_links_never_panic_and_round_trip() {
    let mut rng = Rng(0x7777_1111_2222_3333);
    let me = Identity::generate().unwrap();
    let link = InviteLink {
        id: me.id().into(),
        keys: me.keys().clone(),
        name: "Chris".into(),
        reach: reach(),
        token: "t".repeat(32),
        group: Some("Crew".into()),
        expires_ms: None,
    };
    let encoded = link.encode();
    assert_eq!(InviteLink::decode(&encoded).unwrap().id, link.id);
    let valid = serde_json::to_value(&link).unwrap();
    let mut decoded = 0;
    for _ in 0..1500 {
        let text = match rng.below(4) {
            0 => rng.text(),
            1 => String::from_utf8_lossy(&rng.mutate(encoded.as_bytes())).into_owned(),
            _ => {
                let json = serde_json::to_vec(&rng.mutate_json(&valid)).unwrap();
                let b64 = aw_proto::node::base64_encode(&json);
                format!(
                    "{}{}",
                    crate::social::LINK_PREFIX,
                    b64.trim_end_matches('=')
                )
            }
        };
        if let Ok(parsed) = InviteLink::decode(&text) {
            decoded += 1;
            assert!(parsed.keys.belong_to(&parsed.id));
            assert_eq!(parsed.reach, parsed.reach.clone().sanitized());
            assert_eq!(InviteLink::decode(&parsed.encode()).unwrap(), parsed);
        }
    }
    assert!(decoded > 50, "only {decoded} links decoded");
}
