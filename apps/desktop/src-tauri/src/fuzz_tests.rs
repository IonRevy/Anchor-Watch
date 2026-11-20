//! Deterministic fuzzing of what the app reads off the DHT: sealed records and notes,
//! with mutated sealed bytes, wrong keys, and mutated JSON inside a good seal. A
//! fixed-seed PRNG makes the inputs; nothing here may panic, and a changed sealed value
//! never opens.

use aw_dht::DiscoveryKey;
use aw_social::crypto;
use aw_social::identity::{Identity, now_ms};
use aw_social::social::{AddressRecord, Reach};
use serde_json::{Value, json};

use crate::dht::{open_note, open_record, seal, seal_record};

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

    /// `valid` with a few JSON-level changes: a field set to a random value, dropped,
    /// renamed or doubled, at any depth.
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
                match self.below(5) {
                    0 => {
                        o.remove(&key);
                    }
                    1 => {
                        let moved = o.remove(&key).unwrap_or(Value::Null);
                        o.insert(format!("{key}x"), moved);
                    }
                    2 => {
                        let dup = o.get(&key).cloned().unwrap_or(Value::Null);
                        let other = keys[self.below(keys.len())].clone();
                        o.insert(other, dup);
                    }
                    _ => self.mutate_json_in(o.get_mut(&key).expect("just chosen"), depth - 1),
                }
            }
            Value::Array(a) if !a.is_empty() && depth > 0 && self.below(3) != 0 => {
                let i = self.below(a.len());
                if self.below(2) == 0 {
                    a.remove(i);
                } else {
                    self.mutate_json_in(&mut a[i], depth - 1);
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
            _ => {
                *v = match self.below(4) {
                    0 => Value::Null,
                    1 => json!(self.next_u64()),
                    2 => json!(String::from_utf8_lossy(&self.bytes(10)).into_owned()),
                    _ => json!([]),
                }
            }
        }
    }
}

fn reach() -> Reach {
    Reach {
        addresses: vec!["192.168.1.5:47800".into(), "203.0.113.7:47800".into()],
        rendezvous: Some("https://rdv.example.com".into()),
        media: vec!["203.0.113.7:47800".into(), "[2001:db8::1]:47800".into()],
        relays: Vec::new(),
    }
}

#[test]
fn fuzz_sealed_records_and_notes_never_open_once_changed() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let me = Identity::generate().unwrap();
    let key = crypto::random::<32>();
    let find = DiscoveryKey::from_seed(&[1; 32]).public();
    let record = AddressRecord::make(&me, 5, reach(), find, Some(key));
    let sealed_record = seal_record(&record, &key, &find).unwrap();
    let note = json!({ "ts_ms": now_ms(), "record": record.for_dht() });
    let sealed_note = seal(&serde_json::to_vec(&note).unwrap(), &key, &find).unwrap();
    assert!(open_record(&sealed_record, &key, &find).is_some());
    assert!(open_note(&sealed_note, &key, &find).is_some());
    let wrong_key = crypto::random::<32>();
    let wrong_find = DiscoveryKey::from_seed(&[2; 32]).public();
    let mut unchanged = 0;
    for (sealed, is_note) in [(&sealed_record, false), (&sealed_note, true)] {
        let mut inputs: Vec<Vec<u8>> = (0..=sealed.len()).map(|n| sealed[..n].to_vec()).collect();
        for _ in 0..1200 {
            inputs.push(rng.mutate(sealed));
            let len = rng.below(400);
            inputs.push(rng.bytes(len));
        }
        for input in inputs {
            let opened = if is_note {
                open_note(&input, &key, &find)
            } else {
                open_record(&input, &key, &find)
            };
            if opened.is_some() {
                assert_eq!(
                    input, *sealed,
                    "a changed sealed value opened: {input:02x?}"
                );
                unchanged += 1;
            }
            assert!(open_record(&input, &wrong_key, &find).is_none());
            assert!(open_record(&input, &key, &wrong_find).is_none());
            assert!(open_note(&input, &wrong_key, &find).is_none());
            assert!(open_note(&input, &key, &wrong_find).is_none());
        }
    }
    assert!(
        unchanged >= 2,
        "the unmutated values must open (checks the oracle)"
    );
}

#[test]
fn fuzz_json_inside_a_good_seal_never_panics_or_verifies_changed() {
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let me = Identity::generate().unwrap();
    let key = crypto::random::<32>();
    let find = DiscoveryKey::from_seed(&[1; 32]).public();
    let record = AddressRecord::make(&me, 5, reach(), find, Some(key));
    let record_json = serde_json::to_value(record.for_dht()).unwrap();
    let note_json = json!({ "ts_ms": now_ms(), "record": record.for_dht() });
    let record_bytes = serde_json::to_vec(&record_json).unwrap();
    let note_bytes = serde_json::to_vec(&note_json).unwrap();
    let signed = |r: &AddressRecord| (r.seq, r.ts_ms, r.reach.clone(), r.find.clone());
    let mut opened = 0;
    for _ in 0..1500 {
        let is_note = rng.below(2) == 0;
        let (valid, bytes) = if is_note {
            (&note_json, &note_bytes)
        } else {
            (&record_json, &record_bytes)
        };
        let plain = match rng.below(3) {
            0 => rng.mutate(bytes),
            1 => serde_json::to_vec(&rng.mutate_json(valid)).unwrap(),
            _ => {
                let len = rng.below(300);
                rng.bytes(len)
            }
        };
        let sealed = seal(&plain, &key, &find).unwrap();
        let found = if is_note {
            open_note(&sealed, &key, &find)
        } else {
            open_record(&sealed, &key, &find)
        };
        if let Some(found) = found {
            opened += 1;
            let _ = found.is_sound();
            if found.is_signed_by(me.id(), me.keys()) {
                assert_eq!(signed(&found), signed(&record), "a changed record verified");
            }
        }
    }
    assert!(opened > 50, "only {opened} mutated payloads still parsed");
    // A note's freshness: the same record far in the past or future is not a note.
    for ts in [0.0, now_ms() - 1.0e9, now_ms() + 1.0e9, f64::MAX, -1.0] {
        let stale = json!({ "ts_ms": ts, "record": record.for_dht() });
        let sealed = seal(&serde_json::to_vec(&stale).unwrap(), &key, &find).unwrap();
        assert!(
            open_note(&sealed, &key, &find).is_none(),
            "ts {ts} counted as fresh"
        );
    }
}
