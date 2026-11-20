//! Deterministic fuzzing of what takes bytes from the network: STUN/TURN message
//! decoding and the integrity and fingerprint checks, the embedded relay, the relay
//! server and the client. A fixed-seed PRNG makes random bytes and mutated copies of
//! valid messages; nothing here may panic, and a mutated signed message must never pass
//! the integrity check with the right key unless its signed part is unchanged.

use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use crate::client::Client;
use crate::embedded::{Config, PoolPort, Relay};
use crate::message::{self, Class, Message, fingerprint_ok, integrity_ok};
use crate::server::{PeerPolicy, RelayConfig, RelayServer};
use crate::{credentials, long_term_key};

const SECRET: &[u8] = b"a shared secret";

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
    /// deleted, truncation, a chunk doubled, and 16- or 32-bit fields (lengths, types)
    /// set to edge values.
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
}

/// A key the valid messages are signed with.
fn key() -> [u8; 16] {
    long_term_key("1900000000:host", "anchorwatch", "password")
}

/// Valid messages of every kind the relays and the client take.
fn samples() -> Vec<Vec<u8>> {
    let v4: SocketAddr = "203.0.113.7:47800".parse().unwrap();
    let v6: SocketAddr = "[2001:db8::1]:9".parse().unwrap();
    let key = key();
    let allocate = Message::request(message::ALLOCATE)
        .with(message::REQUESTED_TRANSPORT, vec![17, 0, 0, 0])
        .with(message::USERNAME, "1900000000:host")
        .with(message::REALM, "anchorwatch")
        .with(message::NONCE, "0000000065b8d0e0aabbccddeeff00112233")
        .with(message::LIFETIME, 600u32.to_be_bytes().to_vec());
    vec![
        Message::request(message::BINDING).encode(None, false),
        Message::request(message::BINDING).encode(None, true),
        Message::request(message::BINDING)
            .with(message::USERNAME, "ice:check")
            .encode(None, true),
        allocate.encode(Some(&key), true),
        allocate.encode(None, false),
        Message::request(message::REFRESH)
            .with(message::LIFETIME, 0u32.to_be_bytes().to_vec())
            .with(message::USERNAME, "1900000000:host")
            .with(message::NONCE, "0000000065b8d0e0aabbccddeeff00112233")
            .encode(Some(&key), true),
        Message::request(message::CREATE_PERMISSION)
            .with_address(message::XOR_PEER_ADDRESS, v4)
            .with_address(message::XOR_PEER_ADDRESS, v6)
            .with(message::USERNAME, "1900000000:host")
            .with(message::NONCE, "0000000065b8d0e0aabbccddeeff00112233")
            .encode(Some(&key), true),
        Message::new(message::SEND, Class::Indication, message::new_transaction())
            .with_address(message::XOR_PEER_ADDRESS, v4)
            .with(message::DATA_ATTR, vec![1, 2, 3, 4, 5])
            .encode(None, false),
        Message::new(message::DATA, Class::Indication, message::new_transaction())
            .with_address(message::XOR_PEER_ADDRESS, v6)
            .with(message::DATA_ATTR, vec![9; 300])
            .encode(None, false),
        Message::new(message::ALLOCATE, Class::Success, [3; 12])
            .with_address(message::XOR_RELAYED_ADDRESS, v4)
            .with_address(message::XOR_MAPPED_ADDRESS, v6)
            .with_address(message::MAPPED_ADDRESS, v4)
            .with(message::LIFETIME, 600u32.to_be_bytes().to_vec())
            .with(message::SOFTWARE, "test vector")
            .encode(Some(&key), true),
        Message::new(message::ALLOCATE, Class::Error, [4; 12])
            .with_error(401, "Unauthorized")
            .with(message::REALM, "anchorwatch")
            .with(message::NONCE, "0000000065b8d0e0aabbccddeeff00112233")
            .encode(None, true),
        Message::new(message::REFRESH, Class::Error, [5; 12])
            .with_error(438, "Stale Nonce")
            .encode(None, false),
    ]
}

/// Everything a parser may be asked about a decoded message, so no accessor panics.
fn poke(m: &Message) {
    for (kind, _) in &m.attributes {
        let _ = m.get(*kind);
        let _ = m.text(*kind);
        let _ = m.address(*kind);
        let _ = m.u32(*kind);
    }
    let _ = m.error();
    let _ = m.address(message::XOR_PEER_ADDRESS);
    let _ = m.address(message::MAPPED_ADDRESS);
    let _ = m.u32(message::LIFETIME);
}

/// A message's type, transaction and the attributes a check covers.
type Covered = (u16, Class, [u8; 12], Vec<(u16, Vec<u8>)>);

/// The part of a raw message that MESSAGE-INTEGRITY covers: its type, transaction and
/// the attributes before the integrity attribute.
fn authenticated(m: &Message) -> Covered {
    let before: Vec<_> = m
        .attributes
        .iter()
        .take_while(|(k, _)| *k != message::MESSAGE_INTEGRITY)
        .cloned()
        .collect();
    (m.method, m.class, m.transaction, before)
}

/// The part of a raw message that FINGERPRINT covers: its type, transaction and the
/// attributes before the fingerprint.
fn fingerprinted(m: &Message) -> Covered {
    let before: Vec<_> = m
        .attributes
        .iter()
        .take_while(|(k, _)| *k != message::FINGERPRINT)
        .cloned()
        .collect();
    (m.method, m.class, m.transaction, before)
}

/// Random bytes and mutated samples: `n` of each per sample, plus every truncation.
fn inputs(rng: &mut Rng, n: usize) -> Vec<Vec<u8>> {
    let mut all = Vec::new();
    for _ in 0..n {
        let len = rng.below(600);
        all.push(rng.bytes(len));
    }
    for s in samples() {
        for len in 0..=s.len() {
            all.push(s[..len].to_vec());
        }
        for _ in 0..n {
            all.push(rng.mutate(&s));
        }
    }
    all
}

#[test]
fn fuzz_message_decode_never_panics_and_round_trips() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut decoded = 0;
    for input in inputs(&mut rng, 400) {
        let _ = message::is_stun(&input);
        let _ = fingerprint_ok(&input);
        let Some(m) = Message::decode(&input) else {
            continue;
        };
        decoded += 1;
        poke(&m);
        // Whatever decodes encodes again to something that decodes to the same.
        let again = Message::decode(&m.encode(None, false)).expect("encodable");
        assert_eq!(again, m);
        // Signing adds MESSAGE-INTEGRITY and FINGERPRINT after the attributes, so a
        // message that already carries them (a mutated signed sample) would end up with
        // two of each, the stale first one being what a check finds: callers never
        // sign one of those, so only the others are expected to verify.
        let carries_checks = m
            .attributes
            .iter()
            .any(|(k, _)| *k == message::MESSAGE_INTEGRITY || *k == message::FINGERPRINT);
        let signed = m.encode(Some(&key()), true);
        if !carries_checks {
            assert!(integrity_ok(&signed, &key()) && fingerprint_ok(&signed));
        }
        assert_eq!(
            Message::decode(&signed).map(|s| s.transaction),
            Some(m.transaction)
        );
    }
    assert!(
        decoded > 100,
        "only {decoded} inputs decoded; the mutations are too harsh"
    );
}

#[test]
fn fuzz_mutated_signed_messages_never_pass_integrity_unchanged() {
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let key = key();
    let wrong = long_term_key("1900000000:host", "anchorwatch", "other");
    let mut passed = 0;
    for sample in samples() {
        let Some(original) = Message::decode(&sample) else {
            unreachable!("samples are valid");
        };
        let signed_sample = integrity_ok(&sample, &key);
        let fingerprinted_sample = fingerprint_ok(&sample);
        for _ in 0..500 {
            let m = rng.mutate(&sample);
            assert!(!integrity_ok(&m, &wrong), "the wrong key passed");
            if integrity_ok(&m, &key) {
                assert!(
                    signed_sample,
                    "an unsigned sample's mutation passed integrity"
                );
                // Like the fingerprint, the HMAC covers everything before it but the
                // header's length: the relays decode first, so a message that passes
                // and decodes must be the sample up to the integrity attribute.
                if let Some(decoded) = Message::decode(&m) {
                    assert_eq!(
                        authenticated(&decoded),
                        authenticated(&original),
                        "a changed message passed integrity: {m:02x?}"
                    );
                    passed += 1;
                }
            }
            if fingerprint_ok(&m) {
                // The fingerprint covers everything before it but the header's length
                // (patched while checking), so a length-tampered message may keep a
                // good fingerprint and still be refused by `decode`; one that decodes
                // must be the sample up to the fingerprint.
                assert!(
                    fingerprinted_sample,
                    "an unfingerprinted sample's mutation passed"
                );
                if let Some(decoded) = Message::decode(&m) {
                    assert_eq!(
                        fingerprinted(&decoded),
                        fingerprinted(&original),
                        "a changed message kept its fingerprint: {m:02x?}"
                    );
                }
            }
        }
    }
    assert!(
        passed > 0,
        "no mutation left the signed part alone (checks the oracle)"
    );
}

/// An embedded relay on loopback: the control socket is ours to read.
fn embedded_relay() -> (Relay, UdpSocket) {
    let control = UdpSocket::bind("127.0.0.1:0").unwrap();
    let ports: Vec<PoolPort> = (0..2)
        .map(|_| {
            let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
            let reached_at = socket.local_addr().unwrap();
            PoolPort { socket, reached_at }
        })
        .collect();
    let config = Config {
        secret: SECRET.to_vec(),
        realm: "anchorwatch".into(),
        control: control.local_addr().unwrap(),
        peers: PeerPolicy::Any,
        cap_bytes_per_second: Some(1_000_000),
    };
    let relay = Relay::start(config, control.try_clone().unwrap(), ports).unwrap();
    (relay, control)
}

/// What came back on `socket` so far, without waiting.
fn drain(socket: &UdpSocket, into: &mut Vec<Vec<u8>>) {
    let mut buf = [0u8; 2048];
    while let Ok((n, _)) = socket.recv_from(&mut buf) {
        into.push(buf[..n].to_vec());
    }
}

/// Replies to junk are STUN, small, and answer the transaction that was sent.
fn check_replies(replies: &[Vec<u8>], sent: &[Vec<u8>]) {
    for r in replies {
        assert!(r.len() <= 160, "a {}-byte reply to junk", r.len());
        let m = Message::decode(r).expect("replies are STUN");
        assert!(matches!(m.class, Class::Success | Class::Error));
        assert!(
            sent.iter()
                .any(|s| s.len() >= 20 && s[8..20] == m.transaction),
            "a reply to a transaction nobody sent"
        );
    }
}

#[test]
fn fuzz_embedded_relay_handles_junk_without_panicking() {
    let (relay, control) = embedded_relay();
    control.set_nonblocking(true).unwrap();
    // The "client": somewhere on loopback the relay's answers can go.
    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    client.set_nonblocking(true).unwrap();
    let from = client.local_addr().unwrap();
    let mut rng = Rng(0x1234_5678_9ABC_DEF1);
    let all = inputs(&mut rng, 150);
    let mut replies = Vec::new();
    let mut sent = Vec::new();
    for input in &all {
        let handled = relay.handle(from, input);
        if let Some(m) = Message::decode(input) {
            // The relay's own kinds are always taken; nothing else ever is.
            let ours = matches!(
                (m.method, m.class),
                (
                    message::ALLOCATE | message::REFRESH | message::CREATE_PERMISSION,
                    Class::Request
                ) | (message::SEND, Class::Indication)
            ) || (m.method == message::BINDING
                && m.class == Class::Request
                && m.get(message::USERNAME).is_none());
            assert_eq!(handled, ours);
        } else {
            assert!(!handled, "junk that is not STUN was taken");
        }
        sent.push(input.clone());
        drain(&client, &mut replies);
    }
    // Junk from other senders too, including ourselves (the control address).
    let control_addr = control.local_addr().unwrap();
    for input in all.iter().take(300) {
        relay.handle(control_addr, input);
        relay.handle("198.51.100.9:1".parse().unwrap(), input);
        relay.handle("[2001:db8::9]:1".parse().unwrap(), input);
    }
    std::thread::sleep(Duration::from_millis(100));
    drain(&client, &mut replies);
    assert!(replies.len() <= all.len(), "more replies than datagrams");
    check_replies(&replies, &sent);
    assert_eq!(relay.allocations(), 0, "junk made an allocation");
    assert_eq!(relay.users().len(), 0);
    // Still alive and answering.
    let request = Message::request(message::BINDING).encode(None, false);
    assert!(relay.handle(from, &request));
    std::thread::sleep(Duration::from_millis(50));
    let mut last = Vec::new();
    drain(&client, &mut last);
    assert!(
        last.iter()
            .any(|r| Message::decode(r).is_some_and(|m| m.transaction == request[8..20])),
        "the relay stopped answering after junk"
    );
}

#[test]
fn fuzz_relay_server_survives_junk_on_its_socket() {
    let server = RelayServer::start(RelayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        public_ip: "127.0.0.1".parse().unwrap(),
        realm: "anchorwatch".into(),
        secret: SECRET.to_vec(),
        max_allocations: 4,
        peers: PeerPolicy::Any,
    })
    .unwrap();
    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    client.set_nonblocking(true).unwrap();
    let mut rng = Rng(0x0F0F_1234_ABCD_9999);
    let all = inputs(&mut rng, 120);
    let mut replies = Vec::new();
    for input in &all {
        if input.is_empty() {
            continue;
        }
        client.send_to(input, server.address).unwrap();
        drain(&client, &mut replies);
    }
    // Give the server time to get through everything, then ask it something.
    std::thread::sleep(Duration::from_millis(200));
    drain(&client, &mut replies);
    check_replies(&replies, &all);
    assert_eq!(server.allocations(), 0, "junk made an allocation");
    let request = Message::request(message::BINDING).encode(None, false);
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    client.set_nonblocking(false).unwrap();
    let mut answered = false;
    for _ in 0..3 {
        client.send_to(&request, server.address).unwrap();
        let mut buf = [0u8; 256];
        while let Ok((n, _)) = client.recv_from(&mut buf) {
            if Message::decode(&buf[..n]).is_some_and(|m| m.transaction == request[8..20]) {
                answered = true;
                break;
            }
        }
        if answered {
            break;
        }
    }
    assert!(answered, "the relay server stopped answering after junk");
}

#[test]
fn fuzz_client_handles_junk_from_the_relay() {
    let server: SocketAddr = "127.0.0.1:3478".parse().unwrap();
    let creds = credentials("relay", SECRET, "host", Duration::from_secs(3600));
    let mut rng = Rng(0xDEAD_BEEF_CAFE_F00D);
    let v4: SocketAddr = "203.0.113.7:47800".parse().unwrap();
    let samples = samples();
    let mut events = 0;
    for round in 0..40 {
        let now = Instant::now();
        let mut client = Client::new(server, &creds.username, &creds.password, now);
        let outgoing = client.poll(now).expect("the allocate goes out");
        let request = Message::decode(&outgoing).unwrap();
        let t = request.transaction;
        // Answers to the request in flight, valid and then mutated.
        let answers = [
            Message::new(message::ALLOCATE, Class::Error, t)
                .with_error(401, "Unauthorized")
                .with(message::REALM, "anchorwatch")
                .with(message::NONCE, "0000000065b8d0e0aabbccddeeff00112233")
                .encode(None, true),
            Message::new(message::ALLOCATE, Class::Success, t)
                .with_address(message::XOR_RELAYED_ADDRESS, v4)
                .with_address(message::XOR_MAPPED_ADDRESS, v4)
                .with(message::LIFETIME, 600u32.to_be_bytes().to_vec())
                .encode(None, true),
            Message::new(message::ALLOCATE, Class::Error, t)
                .with_error(438, "Stale Nonce")
                .encode(None, false),
            Message::new(message::ALLOCATE, Class::Error, t)
                .with_error(486, "Allocation Quota Reached")
                .encode(None, false),
            Message::new(message::DATA, Class::Indication, t)
                .with_address(message::XOR_PEER_ADDRESS, v4)
                .with(message::DATA_ATTR, vec![1, 2, 3])
                .encode(None, false),
        ];
        for _ in 0..60 {
            let input = match rng.below(4) {
                0 => {
                    let len = rng.below(300);
                    rng.bytes(len)
                }
                1 => {
                    let i = rng.below(samples.len());
                    rng.mutate(&samples[i])
                }
                _ => {
                    let i = rng.below(answers.len());
                    rng.mutate(&answers[i])
                }
            };
            let later = now + Duration::from_millis(rng.below(5000) as u64);
            if client.handle(&input, later).is_some() {
                events += 1;
            }
            let _ = client.poll(later);
            let _ = client.send(v4, b"hi", later);
            let _ = client.failed();
            let _ = client.relayed();
        }
        if round % 2 == 0 {
            let _ = client.close(now + Duration::from_secs(1));
        }
    }
    assert!(events > 0, "no answer was ever taken (checks the oracle)");
}
