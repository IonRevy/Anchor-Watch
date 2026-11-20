//! Deterministic fuzzing of what takes bytes or JSON from the network: the UDP
//! signaling datagrams and the requests and replies inside them, STUN responses,
//! PCP and NAT-PMP replies (through a fake router), relayed requests, HTTP responses,
//! SDP candidates and join codes. A fixed-seed PRNG makes random bytes and mutated
//! copies of valid inputs; nothing here may panic.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use aw_proto::{HostInfo, Refusal};
use serde_json::{Value, json};

use crate::code::JoinCode;
use crate::nat::Protocol;
use crate::nat::{natpmp, pcp, stun};
use crate::route::candidate_ips;
use crate::rtc::Datagram;
use crate::signal::{self, SignalReply};
use crate::udpsig::{self, FRAGMENT, UdpSignal};
use crate::viewer::answer_is_from_this_pc;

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
    /// deleted, truncation, a chunk doubled, and 16- or 32-bit fields (lengths, counts)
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

    /// Text: random bytes read leniently, or a soup of tokens that mean something to
    /// the parsers under test.
    fn text(&mut self, tokens: &[&str]) -> String {
        if self.below(3) == 0 {
            let len = self.below(80);
            return String::from_utf8_lossy(&self.bytes(len)).into_owned();
        }
        let mut s = String::new();
        for _ in 0..self.below(12) {
            match self.below(6) {
                0 => s.push(' '),
                1 => s.push(char::from_u32(self.next_u64() as u32 % 0x11_0000).unwrap_or('x')),
                2 => s.push_str(&self.below(70000).to_string()),
                _ => s.push_str(tokens[self.below(tokens.len())]),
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
            3 => json!(self.text(JSON_TOKENS)),
            4 => json!("K7Q4MZ"),
            5 => Value::Array((0..self.below(5)).map(|_| self.json(depth - 1)).collect()),
            _ => {
                let mut o = serde_json::Map::new();
                for _ in 0..self.below(6) {
                    let key = if self.below(2) == 0 {
                        JSON_KEYS[self.below(JSON_KEYS.len())].to_string()
                    } else {
                        self.text(JSON_TOKENS)
                    };
                    o.insert(key, self.json(depth - 1));
                }
                Value::Object(o)
            }
        }
    }

    /// `valid` with a few JSON-level changes: a field set to a random value, dropped,
    /// renamed or added, at any depth.
    fn mutate_json(&mut self, valid: &Value) -> Value {
        let mut v = valid.clone();
        for _ in 0..=self.below(2) {
            self.mutate_json_in(&mut v, 3);
        }
        v
    }

    fn mutate_json_in(&mut self, v: &mut Value, depth: usize) {
        match v {
            Value::Object(o) if !o.is_empty() && depth > 0 && self.below(4) != 0 => {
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
                        let fresh = self.json(2);
                        o.insert(key, fresh);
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
            _ => *v = self.json(2),
        }
    }
}

const JSON_KEYS: &[&str] = &[
    "k",
    "c",
    "b",
    "s",
    "code",
    "from",
    "token",
    "version",
    "viewerName",
    "offer",
    "viewerId",
    "sessionToken",
    "channel",
    "streamer",
    "id",
    "name",
    "reason",
    "message",
    "state",
    "tracks",
    "video",
    "hostTimeMs",
    "sdp",
    "type",
];
const JSON_TOKENS: &[&str] = &[
    "node",
    "info",
    "join",
    "peer",
    "K7Q4MZ",
    "0123456789abcdef",
    "wrongCode",
    "busy",
    "",
    "x",
    "\u{0}",
    "a=candidate:",
    "\"",
    "\\",
];

/// A UDP signaling datagram as the wire has it: kind, version 1, an ID, the fragment
/// number and the count, then the payload (a cookie first, for kind 68).
fn datagram(kind: u8, id: [u8; 8], index: u16, count: u16, payload: &[u8]) -> Vec<u8> {
    let mut d = vec![kind, 1];
    d.extend_from_slice(&id);
    d.extend_from_slice(&index.to_be_bytes());
    d.extend_from_slice(&count.to_be_bytes());
    d.extend_from_slice(payload);
    d
}

fn request_json() -> Vec<u8> {
    serde_json::to_vec(&json!({
        "k": "node", "c": "K7Q4MZ", "b": { "code": "K7Q4MZ", "from": "0123456789abcdef" }
    }))
    .unwrap()
}

/// Valid datagrams of every kind.
fn udpsig_samples() -> Vec<Vec<u8>> {
    let request = request_json();
    let reply =
        serde_json::to_vec(&json!({ "s": 200, "b": { "from": "0123456789abcdef" } })).unwrap();
    let big = vec![b'x'; FRAGMENT];
    vec![
        datagram(64, [1; 8], 0, 1, &request),
        datagram(68, [2; 8], 0, 1, &[[7u8; 16].as_slice(), &request].concat()),
        datagram(64, [3; 8], 0, 3, &big),
        datagram(64, [3; 8], 2, 3, b"tail"),
        datagram(65, [4; 8], 0, 1, &reply),
        datagram(65, [5; 8], 1, 2, &big),
        datagram(66, [6; 8], 3, 4, &[]),
        datagram(67, [7; 8], 0, 1, &[9; 16]),
        datagram(66, [0; 8], 0, 1, &[]),
    ]
}

#[test]
fn fuzz_udpsig_parse_and_the_decoders_never_panic() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let samples = udpsig_samples();
    let mut inputs: Vec<Vec<u8>> = Vec::new();
    for _ in 0..1500 {
        let len = rng.below(1400);
        inputs.push(rng.bytes(len));
    }
    for s in &samples {
        for len in 0..=s.len().min(64) {
            inputs.push(s[..len].to_vec());
        }
        for _ in 0..300 {
            inputs.push(rng.mutate(s));
        }
    }
    let mut parsed = 0;
    for d in &inputs {
        if let Some((kind, _id, index, count, payload)) = udpsig::parse(d) {
            parsed += 1;
            assert_eq!(kind, d[0]);
            assert!(count > 0 && index < count);
            assert!(payload.len() <= FRAGMENT + 16);
            assert_eq!(payload.len() + 14, d.len());
        }
    }
    assert!(parsed > 100, "only {parsed} parsed");
    // The JSON inside, once assembled: random bytes, mutated bytes and mutated JSON.
    let request = request_json();
    let reply =
        serde_json::to_vec(&json!({ "s": 404, "b": { "reason": "wrongCode", "message": "no" } }))
            .unwrap();
    let request_value: Value = serde_json::from_slice(&request).unwrap();
    let reply_value: Value = serde_json::from_slice(&reply).unwrap();
    let mut decoded = 0;
    for _ in 0..1500 {
        let input = match rng.below(5) {
            0 => {
                let len = rng.below(200);
                rng.bytes(len)
            }
            1 => rng.mutate(&request),
            2 => rng.mutate(&reply),
            3 => serde_json::to_vec(&rng.mutate_json(&request_value)).unwrap(),
            _ => serde_json::to_vec(&rng.mutate_json(&reply_value)).unwrap(),
        };
        if udpsig::decode_request(&input).is_ok() {
            decoded += 1;
        }
        if let Ok((status, body)) = udpsig::decode_reply(&input) {
            let _ = signal::decode::<Value>(status, &body);
            let _ = signal::decode::<Refusal>(status, &body);
            decoded += 1;
        }
    }
    assert!(decoded > 50, "only {decoded} decoded");
}

/// Two signaling ends on loopback, each with its socket read by a thread, as the
/// session thread does, and a handler on `b` that answers everything.
fn pair() -> (
    Arc<UdpSignal>,
    SocketAddr,
    Arc<UdpSignal>,
    SocketAddr,
    Arc<AtomicBool>,
) {
    let a = UdpSocket::bind("127.0.0.1:0").unwrap();
    let b = UdpSocket::bind("127.0.0.1:0").unwrap();
    let (a_addr, b_addr) = (a.local_addr().unwrap(), b.local_addr().unwrap());
    let sa = UdpSignal::new(a.try_clone().unwrap());
    let sb = UdpSignal::new(b.try_clone().unwrap());
    sb.set_handler(Arc::new(|_, _| SignalReply::Done));
    let stop = Arc::new(AtomicBool::new(false));
    for (socket, signal) in [(a, sa.clone()), (b, sb.clone())] {
        crate::rtc::spawn_reader(socket, stop.clone(), "fuzz pump", move |d| {
            signal.receive(&d);
            true
        })
        .unwrap();
    }
    let ticking = stop.clone();
    let (ta, tb) = (sa.clone(), sb.clone());
    thread::spawn(move || {
        while !ticking.load(Ordering::Relaxed) {
            ta.tick(Instant::now());
            tb.tick(Instant::now());
            thread::sleep(Duration::from_millis(20));
        }
    });
    (sa, a_addr, sb, b_addr, stop)
}

#[test]
fn fuzz_udpsig_receive_takes_junk_without_panicking() {
    let (sa, a_addr, sb, b_addr, stop) = pair();
    let ask = json!({ "code": "K7Q4MZ", "from": "0123456789abcdef" });
    // One real exchange first, so A has proven its address to B and B's requests path
    // (acknowledgements, assembly, the answering thread) is open to what "A" sends.
    let (status, _) = sa
        .call(b_addr, "K7Q4MZ", "node", &ask, Duration::from_secs(3))
        .unwrap();
    assert_eq!(status, 200);
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let samples = udpsig_samples();
    let stranger: SocketAddr = "127.0.0.1:9".parse().unwrap();
    let v6: SocketAddr = "[2001:db8::7]:4000".parse().unwrap();
    for i in 0..3000 {
        let mut contents = match rng.below(3) {
            0 => {
                let len = rng.below(1300);
                rng.bytes(len)
            }
            _ => {
                let s = rng.below(samples.len());
                rng.mutate(&samples[s])
            }
        };
        // Half the random junk is made to look like signaling by its first byte.
        if !contents.is_empty() && rng.below(2) == 0 {
            contents[0] = 64 + rng.below(16) as u8;
        }
        let source = match rng.below(4) {
            0 => stranger,
            1 => v6,
            _ => a_addr,
        };
        let d = Datagram {
            contents,
            source,
            local: b_addr,
            at: Instant::now(),
        };
        let taken = sb.receive(&d);
        assert_eq!(
            taken,
            d.contents.first().is_some_and(|&f| udpsig::is_signal(f)),
            "receive took (or refused) by something other than the first byte"
        );
        // A too, which has a request's worth of state (cookies) and no handler.
        if i % 3 == 0 {
            let d = Datagram {
                contents: d.contents.clone(),
                source: b_addr,
                local: a_addr,
                at: Instant::now(),
            };
            sa.receive(&d);
        }
    }
    // Both ends still work after all that.
    let (status, _) = sa
        .call(b_addr, "K7Q4MZ", "node", &ask, Duration::from_secs(3))
        .unwrap();
    assert_eq!(status, 200);
    stop.store(true, Ordering::Relaxed);
}

/// A STUN binding success response to `transaction` with the given address attributes.
fn stun_response(transaction: &[u8; 12], attributes: &[(u16, Vec<u8>)]) -> Vec<u8> {
    let mut body = Vec::new();
    for (kind, value) in attributes {
        body.extend_from_slice(&kind.to_be_bytes());
        body.extend_from_slice(&(value.len() as u16).to_be_bytes());
        body.extend_from_slice(value);
        while !body.len().is_multiple_of(4) {
            body.push(0);
        }
    }
    let mut m = vec![0x01, 0x01];
    m.extend_from_slice(&(body.len() as u16).to_be_bytes());
    m.extend_from_slice(&0x2112_A442u32.to_be_bytes());
    m.extend_from_slice(transaction);
    m.extend(body);
    m
}

#[test]
fn fuzz_stun_parse_response_never_panics() {
    let mut rng = Rng(0x1234_5678_9ABC_DEF1);
    let transaction = [
        0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34, 0xd6, 0x86, 0xfa, 0x87, 0xdf, 0xae,
    ];
    let v4 = vec![0, 1, 0xa1, 0x47, 0xe1, 0x12, 0xa6, 0x43];
    let mut v6 = vec![0, 2, 0xa1, 0x47];
    v6.extend_from_slice(&[0x20; 16]);
    let samples = vec![
        stun_response(
            &transaction,
            &[(0x8022, b"test vector".to_vec()), (0x0020, v4.clone())],
        ),
        stun_response(&transaction, &[(0x0001, v4.clone()), (0x0020, v6.clone())]),
        stun_response(&transaction, &[(0x0001, v6), (0x0009, vec![0, 0, 4, 1])]),
        stun_response(&transaction, &[(0x0020, vec![0, 3, 1, 2, 3, 4, 5, 6])]),
        stun_response(&transaction, &[]),
    ];
    let mut found = 0;
    for s in &samples {
        for len in 0..=s.len() {
            let _ = stun::parse_response(&s[..len], &transaction);
        }
        for _ in 0..600 {
            let m = rng.mutate(s);
            if stun::parse_response(&m, &transaction).is_some() {
                found += 1;
            }
            let _ = stun::parse_response(&m, &[0; 12]);
        }
    }
    for _ in 0..1500 {
        let len = rng.below(200);
        let mut m = rng.bytes(len);
        if m.len() >= 20 && rng.below(2) == 0 {
            m[..2].copy_from_slice(&[1, 1]);
            m[4..8].copy_from_slice(&0x2112_A442u32.to_be_bytes());
            m[8..20].copy_from_slice(&transaction);
        }
        let _ = stun::parse_response(&m, &transaction);
    }
    assert!(found > 50, "only {found} mutated responses still parsed");
}

/// A fake router on loopback that answers each request with `reply(request)` mutated
/// by `rng`, then unmutated, so every call ends quickly whichever the client takes.
fn mutating_router(seed: u64, reply: impl Fn(&[u8]) -> Vec<u8> + Send + 'static) -> SocketAddr {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = socket.local_addr().unwrap();
    thread::spawn(move || {
        let mut rng = Rng(seed);
        let mut buf = [0u8; 1100];
        loop {
            // A reply that reaches a client socket already closed comes back as an
            // ICMP error on the next read (Windows: ConnectionReset): not the end.
            let Ok((n, from)) = socket.recv_from(&mut buf) else {
                continue;
            };
            let valid = reply(&buf[..n]);
            let mutated = match rng.below(4) {
                0 => {
                    let len = rng.below(100);
                    rng.bytes(len)
                }
                _ => rng.mutate(&valid),
            };
            if !mutated.is_empty() {
                let _ = socket.send_to(&mutated, from);
            }
            let _ = socket.send_to(&valid, from);
        }
    });
    addr
}

#[test]
fn fuzz_pcp_replies_from_a_router_never_panic() {
    let gateway = mutating_router(0xDEAD_BEEF_CAFE_F00D, |request| {
        // As `pcp::fake` answers a MAP request: the nonce and ports echoed, an address.
        let mut reply = vec![0u8; 60];
        reply[0] = 2;
        reply[1] = request.get(1).copied().unwrap_or(1) | 0x80;
        reply[11] = 7;
        if request.len() >= 60 {
            reply[4..8].copy_from_slice(&request[4..8]);
            reply[24..36].copy_from_slice(&request[24..36]);
            reply[36] = request[36];
            reply[40..44].copy_from_slice(&request[40..44]);
        }
        reply[44..60].copy_from_slice(&Ipv4Addr::new(203, 0, 113, 9).to_ipv6_mapped().octets());
        reply
    });
    let local = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let mut outcomes = (0, 0);
    for i in 0..150u32 {
        let nonce = [i as u8; 12];
        let result = pcp::map(
            gateway,
            local,
            &nonce,
            Protocol::Udp,
            47800,
            47800,
            3600,
            Duration::from_millis(1500),
        );
        match result {
            Ok(m) => {
                assert!(m.lifetime <= 3600 || m.lifetime > 0, "{m:?}");
                outcomes.0 += 1;
            }
            Err(_) => outcomes.1 += 1,
        }
    }
    assert!(outcomes.0 > 0, "no mapping ever succeeded: {outcomes:?}");
}

#[test]
fn fuzz_natpmp_replies_from_a_router_never_panic() {
    let gateway = mutating_router(0x0F0F_1234_ABCD_9999, |request| {
        // As `natpmp::fake` answers: the address, or the ports and lifetime echoed.
        let op = request.get(1).copied().unwrap_or(0);
        let mut reply = vec![0, op.wrapping_add(128), 0, 0, 0, 0, 0, 7];
        if op == 0 {
            reply.extend_from_slice(&[203, 0, 113, 9]);
        } else if request.len() >= 12 {
            reply.extend_from_slice(&request[4..12]);
        } else {
            reply[3] = 5;
        }
        reply
    });
    let mut ok = 0;
    for i in 0..150 {
        let timeout = Duration::from_millis(1500);
        let result = if i % 2 == 0 {
            natpmp::external_ip(gateway, timeout).map(|_| ())
        } else {
            natpmp::map(gateway, Protocol::Tcp, 47800, 47800, 3600, timeout).map(|_| ())
        };
        if result.is_ok() {
            ok += 1;
        }
    }
    assert!(ok > 0, "no request ever succeeded");
}

/// A router that answers its first request (with `reply`) and then goes away, closing
/// its port, as the fuzz routers' threads did when a reply of theirs reached a client
/// socket already closed. Sending to the closed port then gets an ICMP port
/// unreachable, which Windows reports as `ConnectionReset` on the sender's next read.
fn router_that_answers_once(reply: impl Fn(&[u8]) -> Vec<u8> + Send + 'static) -> SocketAddr {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = socket.local_addr().unwrap();
    let closed = {
        let s = UdpSocket::bind("127.0.0.1:0").unwrap();
        s.local_addr().unwrap()
    };
    thread::spawn(move || {
        let mut buf = [0u8; 1100];
        // As the fuzz routers went: a reply to a port that is closed, then the ICMP
        // error for it on the next read ends the loop.
        while let Ok((n, from)) = socket.recv_from(&mut buf) {
            let _ = socket.send_to(&reply(&buf[..n]), from);
            let _ = socket.send_to(&reply(&buf[..n]), closed);
        }
    });
    addr
}

/// Found by `fuzz_pcp_replies_from_a_router_never_panic`: `pcp::exchange` leaves its
/// read loop on any read error, not just a timeout, and sends again at once, doubling
/// `wait` each time with no cap and no sleep; a read that fails at once every time
/// (the ICMP error above) doubles it some 66 times within a millisecond, and
/// `Duration * 2` overflows. A gateway that answers port 5351 with ICMP port
/// unreachable does the same to the app.
#[test]
fn pcp_map_after_the_router_went_away_does_not_panic() {
    let gateway = router_that_answers_once(|request| {
        let mut reply = vec![0u8; 60];
        reply[0] = 2;
        reply[1] = 0x81;
        if request.len() >= 36 {
            reply[24..36].copy_from_slice(&request[24..36]);
        }
        reply
    });
    let local = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let timeout = Duration::from_millis(600);
    pcp::map(gateway, local, &[1; 12], Protocol::Udp, 1, 1, 1, timeout).unwrap();
    let second = pcp::map(gateway, local, &[2; 12], Protocol::Udp, 1, 1, 1, timeout);
    assert!(second.is_err());
}

/// The same loop in `natpmp::exchange`, found by
/// `fuzz_natpmp_replies_from_a_router_never_panic`.
#[test]
fn natpmp_after_the_router_went_away_does_not_panic() {
    let gateway = router_that_answers_once(|_| vec![0, 128, 0, 0, 0, 0, 0, 7, 203, 0, 113, 9]);
    let timeout = Duration::from_millis(600);
    natpmp::external_ip(gateway, timeout).unwrap();
    assert!(natpmp::external_ip(gateway, timeout).is_err());
}

#[test]
fn fuzz_relayed_requests_and_http_responses_never_panic() {
    let mut rng = Rng(0xA5A5_5A5A_1357_9BDF);
    // What the rendezvous server passes on, and kinds nobody knows.
    let kinds: Vec<String> = [
        "info", "join", "leave", "node", "thumb", "sound", "bite", "peer",
    ]
    .iter()
    .map(|k| k.to_string())
    .chain((0..20).map(|_| rng.text(JSON_TOKENS)))
    .collect();
    let valid_bodies = [
        json!({ "code": "K7Q4MZ", "from": "0123456789abcdef" }),
        json!({
            "version": 1, "code": "K7Q4MZ", "viewerName": "v",
            "offer": { "type": "offer", "sdp": "v=0" },
            "sessionToken": null, "channel": 1, "streamer": null, "dedicated": false,
            "node": null, "token": null
        }),
        json!({ "viewerId": 7, "sessionToken": "t" }),
        json!({ "channel": 2, "streamer": "0123456789abcdef" }),
    ];
    let mut accepted = 0;
    for _ in 0..3000 {
        let kind = &kinds[rng.below(kinds.len())];
        let valid = &valid_bodies[rng.below(valid_bodies.len())];
        let body = match rng.below(3) {
            0 => rng.json(4),
            1 => rng.mutate_json(valid),
            _ => valid.clone(),
        };
        let code = rng.text(&["K7Q4MZ", "k7q-4mz", "", "x"]);
        if signal::relayed(kind, body, &code).is_ok() {
            accepted += 1;
        }
    }
    assert!(accepted > 100, "only {accepted} relayed requests accepted");
    // Answers as the HTTP client reads them.
    let refusal = serde_json::to_vec(&json!({ "reason": "full", "message": "No room." })).unwrap();
    let info = serde_json::to_vec(&json!({
        "version": 1, "state": { "name": "Chris", "tracks": [], "video": null }, "hostTimeMs": 1.0e12
    }))
    .unwrap();
    let responses = [
        [
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: ".to_vec(),
            info.len().to_string().into_bytes(),
            b"\r\n\r\n".to_vec(),
            info.clone(),
        ]
        .concat(),
        [
            b"HTTP/1.1 503 Service Unavailable\r\nconnection: close\r\ncontent-length: ".to_vec(),
            refusal.len().to_string().into_bytes(),
            b"\r\n\r\n".to_vec(),
            refusal.clone(),
        ]
        .concat(),
        b"HTTP/1.1 204 No Content\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n".to_vec(),
    ];
    let mut parsed = 0;
    for r in &responses {
        for len in 0..=r.len() {
            let _ = signal::parse_response(&r[..len]);
        }
        for _ in 0..400 {
            let m = rng.mutate(r);
            if let Ok((status, body)) = signal::parse_response(&m) {
                parsed += 1;
                let _ = signal::decode::<HostInfo>(status, &body);
                let _ = signal::decode::<Refusal>(status, &body);
                let _ = signal::decode::<Value>(status, &body);
            }
        }
    }
    for _ in 0..1000 {
        let len = rng.below(300);
        let _ = signal::parse_response(&rng.bytes(len));
        let status = rng.next_u64() as u16;
        let _ = signal::decode::<Value>(status, &rng.mutate(&info));
        let _ = signal::decode::<Refusal>(status, &rng.mutate(&refusal));
    }
    assert!(parsed > 100, "only {parsed} mutated responses parsed");
}

#[test]
fn fuzz_sdp_candidate_lines_never_panic() {
    let mut rng = Rng(0x7777_1111_2222_3333);
    let tokens = [
        "a=candidate:",
        "1 1 udp 2130706431 ",
        "192.168.1.20",
        " 47800 typ host",
        "\n",
        "\r\n",
        "127.0.0.1",
        "::1",
        "2001:db8::1",
        "typ srflx",
        " typ host",
        "0.0.0.0",
        "999.1.1.1",
        "a=",
        "m=video 9 UDP/TLS/RTP/SAVPF 96",
        "c=IN IP4 ",
        "\u{feff}",
        "\t",
    ];
    let valid = "v=0\r\na=candidate:1 1 udp 2130706431 192.168.1.20 47800 typ host\r\n\
                 a=candidate:2 1 udp 1694498815 203.0.113.7 47800 typ srflx raddr 192.168.1.20 rport 47800\r\n\
                 a=candidate:3 1 udp 2130706431 ::1 47800 typ host\r\n";
    let mut had_ips = 0;
    for _ in 0..2000 {
        let sdp = match rng.below(3) {
            0 => rng.text(&tokens),
            1 => String::from_utf8_lossy(&rng.mutate(valid.as_bytes())).into_owned(),
            _ => {
                let mut s = String::new();
                for _ in 0..rng.below(6) {
                    s.push_str("a=candidate:");
                    s.push_str(&rng.text(&tokens));
                    s.push('\n');
                }
                s
            }
        };
        let ips = candidate_ips(&sdp);
        if !ips.is_empty() {
            had_ips += 1;
        }
        assert!(
            ips.windows(2).all(|w| w[0] < w[1]),
            "sorted and without duplicates"
        );
        let _ = answer_is_from_this_pc(&sdp);
    }
    assert!(had_ips > 100, "only {had_ips} inputs had candidates");
    assert!(answer_is_from_this_pc(
        "a=candidate:3 1 udp 2130706431 127.0.0.1 47800 typ host\n"
    ));
}

#[test]
fn fuzz_join_codes_never_panic_and_round_trip() {
    let mut rng = Rng(0x4242_4242_4242_4243);
    let tokens = [
        "anchorwatch://",
        "ANCHORWATCH://",
        "join/",
        "K7Q4MZ",
        "k7q-4mz",
        "K7Q 4MZ",
        "?at=",
        "&",
        "192.168.1.20:47800",
        "[2001:db8::1]:47800",
        "chris-pc",
        "-",
        " ",
        "/",
        "?",
        "=",
        "0",
        "O",
        "I",
        "1",
        "U",
        "\u{130}",
        "ß",
        "\u{feff}",
    ];
    let mut codes = 0;
    for _ in 0..4000 {
        let input = match rng.below(3) {
            0 => rng.text(&tokens),
            1 => String::from_utf8_lossy(&rng.mutate(b"K7Q-4MZ")).into_owned(),
            _ => {
                let valid = "anchorwatch://join/K7Q4MZ?at=192.168.1.20:47800";
                String::from_utf8_lossy(&rng.mutate(valid.as_bytes())).into_owned()
            }
        };
        if let Ok(code) = input.parse::<JoinCode>() {
            codes += 1;
            assert_eq!(code.to_string().parse::<JoinCode>().unwrap(), code);
            assert_eq!(code.compact().parse::<JoinCode>().unwrap(), code);
            assert_eq!(code.compact().len(), 6);
        }
    }
    assert!(codes > 20, "{codes} codes parsed");
}
