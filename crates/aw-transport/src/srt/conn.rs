//! An SRT connection: making it (as the caller, or as the listener a caller reaches),
//! then sending (the output) or receiving (the test server).
//!
//! Live mode as libsrt runs it: every packet carries the time it was sent, the receiver
//! plays it that long after plus the latency, asks again for what is missing (NAK), and
//! acknowledges what it has (ACK, which the sender acknowledges back with ACKACK so the
//! receiver can measure the round trip). What arrives too late is skipped.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::crypto::{KeyError, StreamKey};
use super::packet::*;
use crate::output::{Failure, Pacer};

/// How often a handshake is sent until it is answered, and for how long.
const HANDSHAKE_REPEAT: Duration = Duration::from_millis(250);
const HANDSHAKE_LIMIT: Duration = Duration::from_secs(3);
/// Nothing from the peer for this long: the connection is gone (libsrt's default).
const PEER_SILENCE: Duration = Duration::from_secs(5);
const KEEPALIVE: Duration = Duration::from_secs(1);
#[cfg(feature = "test-sinks")]
const ACK_INTERVAL: Duration = Duration::from_millis(10);
#[cfg(feature = "test-sinks")]
const NAK_INTERVAL: Duration = Duration::from_millis(30);
/// A packet asked for again within this long of its last resend is not sent twice:
/// the receiver asks every NAK_INTERVAL, so a real repeat still gets through.
const RESEND_GAP: Duration = Duration::from_millis(15);
/// Media waits in the channel (where lateness is measured) while this much waits for
/// the pacer.
pub(crate) const BACKLOG: usize = 512 * 1024;
/// Retransmissions stop being queued once this much waits for the pacer: in live mode
/// what cannot go out within the latency is of no use to the receiver anyway.
const MAX_QUEUED: usize = 2 * BACKLOG;
/// A data packet this far past the next one expected is outside any receive window a
/// real sender keeps: it is dropped rather than stored, so a forged or wildly wrong
/// sequence number cannot make the receiver skip ahead a billion numbers to reach it.
pub(crate) const MAX_AHEAD: i32 = 2 * FLOW_WINDOW as i32;

/// Rejection reasons (sent as 1000 + reason).
pub(crate) const REJ_ROGUE: u32 = 4;
pub(crate) const REJ_BADSECRET: u32 = 10;
pub(crate) const REJ_UNSECURE: u32 = 11;
pub(crate) const REJ_CRYPTO: u32 = 17;
/// HTTP-like codes from a server's own checks: 1000 + the status.
pub(crate) const REJX_FORBIDDEN: u32 = 1403;

#[derive(Debug, Clone)]
pub(crate) struct Options {
    pub(crate) passphrase: Option<String>,
    /// AES key length for a caller that encrypts: 16, 24 or 32.
    pub(crate) key_len: usize,
    pub(crate) latency_ms: u16,
    pub(crate) stream_id: Option<String>,
}

/// A connection made: who the peer is, and what was agreed.
pub(crate) struct Connected {
    pub(crate) socket: UdpSocket,
    pub(crate) peer: SocketAddr,
    pub(crate) peer_id: u32,
    pub(crate) our_id: u32,
    /// Where both directions' sequence numbers start.
    pub(crate) isn: u32,
    /// Packet times count from here.
    pub(crate) start: Instant,
    pub(crate) key: Option<StreamKey>,
    pub(crate) latency: Duration,
    /// The stream ID the caller gave, for the test server's count.
    #[cfg(feature = "test-sinks")]
    pub(crate) stream_id: String,
    /// The listener's answer to the caller's conclusion, sent again if the caller
    /// repeats it (its copy of the answer was lost).
    pub(crate) answer: Option<Vec<u8>>,
}

impl Connected {
    fn stamp(&self) -> u32 {
        self.start.elapsed().as_micros() as u32
    }

    fn control(&self, kind: u16, info: u32, cif: Vec<u8>) -> Vec<u8> {
        Packet::Control(Control {
            kind,
            subtype: 0,
            info,
            timestamp: self.stamp(),
            dest: self.peer_id,
            cif,
        })
        .encode()
    }

    fn send(&self, packet: &[u8]) {
        let _ = self.socket.send_to(packet, self.peer);
    }

    /// Answers a repeated conclusion; true if it was one.
    fn handshake_again(&self, c: &Control) -> bool {
        if c.kind != HANDSHAKE {
            return false;
        }
        if let Some(answer) = &self.answer
            && Handshake::decode(&c.cif).is_some_and(|hs| hs.kind == CONCLUSION)
        {
            self.send(answer);
        }
        true
    }
}

fn random_u32() -> u32 {
    let mut b = [0u8; 4];
    let _ = getrandom::fill(&mut b);
    u32::from_le_bytes(b)
}

fn handshake_packet(start: Instant, dest: u32, hs: &Handshake) -> Vec<u8> {
    Packet::Control(Control {
        kind: HANDSHAKE,
        subtype: 0,
        info: 0,
        timestamp: start.elapsed().as_micros() as u32,
        dest,
        cif: hs.encode(),
    })
    .encode()
}

/// A rejection from the listener, in words: retried for a busy server, refused for
/// good otherwise.
pub(crate) fn rejection(reason: u32) -> Failure {
    let refused = |s: &str| Failure::Refused(s.into());
    match reason {
        1 | 3 | 5 | 16 => Failure::Retry(format!("the server is busy (SRT reason {reason})")),
        // What MediaMTX (gosrt) sends for any refusal: a wrong stream ID or passphrase.
        2 => {
            refused("the server turned the connection away: check the stream ID and the passphrase")
        }
        REJ_BADSECRET => refused("the server refused the passphrase"),
        REJ_UNSECURE => {
            refused("the passphrases do not match: one side has one and the other does not")
        }
        8 => refused("the server's SRT is too old for this"),
        1400 => refused("the server did not understand the stream ID"),
        1401 | REJX_FORBIDDEN => refused("the server refused the stream ID"),
        1404 => refused("the server has no such stream (check the stream ID)"),
        1409 => refused("the server says the stream is already being sent"),
        r => Failure::Refused(format!(
            "the server refused the connection (SRT reason {r})"
        )),
    }
}

/// Waits for a handshake from `peer` that `want` takes, sending `packet` again and
/// again meanwhile.
fn exchange(
    socket: &UdpSocket,
    peer: SocketAddr,
    packet: &[u8],
    stop: &AtomicBool,
    silence: &str,
    want: impl Fn(&Handshake) -> bool,
) -> Result<Handshake, Failure> {
    let started = Instant::now();
    let mut sent: Option<Instant> = None;
    let mut buf = [0u8; 2048];
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(Failure::Retry("stopped".into()));
        }
        if started.elapsed() > HANDSHAKE_LIMIT {
            return Err(Failure::Retry(silence.into()));
        }
        if sent.is_none_or(|t| t.elapsed() >= HANDSHAKE_REPEAT) {
            let _ = socket.send_to(packet, peer);
            sent = Some(Instant::now());
        }
        match socket.recv_from(&mut buf) {
            Ok((n, from)) if from == peer => {
                if let Some(Packet::Control(c)) = Packet::decode(&buf[..n])
                    && c.kind == HANDSHAKE
                    && let Some(hs) = Handshake::decode(&c.cif)
                    && want(&hs)
                {
                    return Ok(hs);
                }
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {
                // Windows reports the ICMP "port unreachable" this way.
                return Err(Failure::Retry(
                    "nothing is listening at that address and port".into(),
                ));
            }
            Err(_) => {}
        }
    }
}

/// Connects to the listener at `peer` (the socket needs a short read timeout).
pub(crate) fn call(
    socket: UdpSocket,
    peer: SocketAddr,
    options: &Options,
    stop: &AtomicBool,
) -> Result<Connected, Failure> {
    let start = Instant::now();
    let our_id = (random_u32() & 0x3fff_ffff).max(1);
    let isn = random_u32() & 0x7fff_ffff;
    let key = match &options.passphrase {
        Some(_) => Some(
            StreamKey::random(options.key_len)
                .map_err(|e| Failure::Retry(format!("could not make a key: {e:#}")))?,
        ),
        None => None,
    };
    let mut hs = Handshake {
        version: 4,
        encryption: 0,
        extension: 2,
        isn,
        mtu: MTU,
        flow_window: FLOW_WINDOW,
        kind: INDUCTION,
        socket_id: our_id,
        cookie: 0,
        peer_ip: peer_ip(peer.ip()),
        extensions: Vec::new(),
    };
    let answer = exchange(
        &socket,
        peer,
        &handshake_packet(start, 0, &hs),
        stop,
        "the server did not answer (check the address and port)",
        |a| a.kind == INDUCTION || is_rejection(a.kind),
    )?;
    if is_rejection(answer.kind) {
        return Err(rejection(answer.kind - REJECTION));
    }
    if answer.version < 5 || answer.extension != MAGIC {
        return Err(Failure::Refused(
            "the server speaks an old SRT (before 1.3) that this does not".into(),
        ));
    }

    hs.version = 5;
    hs.kind = CONCLUSION;
    hs.cookie = answer.cookie;
    hs.extension = EXT_HSREQ;
    hs.extensions = vec![(
        CMD_HSREQ,
        srt_options(options.latency_ms, options.latency_ms),
    )];
    if let (Some(key), Some(passphrase)) = (&key, &options.passphrase) {
        let message = key
            .message(passphrase)
            .map_err(|e| Failure::Retry(format!("could not wrap the key: {e:#}")))?;
        hs.encryption = (key.key_len() / 8) as u16;
        hs.extension |= EXT_KMREQ;
        hs.extensions.push((CMD_KMREQ, message));
    }
    if let Some(id) = options.stream_id.as_deref().filter(|s| !s.is_empty()) {
        hs.extension |= EXT_CONFIG;
        hs.extensions.push((CMD_SID, stream_id_block(id)));
    }
    let answer = exchange(
        &socket,
        peer,
        &handshake_packet(start, 0, &hs),
        stop,
        "the server stopped answering while connecting",
        |a| a.kind == CONCLUSION || is_rejection(a.kind),
    )?;
    if is_rejection(answer.kind) {
        return Err(rejection(answer.kind - REJECTION));
    }
    let mut latency = options.latency_ms;
    if let Some((_, _, receive, send)) = answer.extension(CMD_HSRSP).and_then(read_srt_options) {
        latency = latency.max(receive).max(send);
    }
    if key.is_some() {
        match answer.extension(CMD_KMRSP) {
            Some(km) if km.len() > 4 => {}
            Some([0, 0, 0, 4]) => return Err(rejection(REJ_BADSECRET)),
            _ => {
                return Err(Failure::Refused(
                    "the server does not use a passphrase: leave it empty".into(),
                ));
            }
        }
    }
    Ok(Connected {
        socket,
        peer,
        peer_id: answer.socket_id,
        our_id,
        isn,
        start,
        key,
        latency: Duration::from_millis(latency as u64),
        #[cfg(feature = "test-sinks")]
        stream_id: options.stream_id.clone().unwrap_or_default(),
        answer: None,
    })
}

/// Waits for a caller and makes the connection (the socket needs a short read
/// timeout). `idle` runs between packets; `allow` says whether a stream ID may connect
/// (or the reason to turn it away).
pub(crate) fn accept(
    socket: UdpSocket,
    options: &Options,
    stop: &AtomicBool,
    idle: &mut dyn FnMut(),
    allow: &dyn Fn(&str) -> Result<(), u32>,
) -> Option<Connected> {
    let start = Instant::now();
    let our_id = (random_u32() & 0x3fff_ffff).max(1);
    let secret = random_u32();
    let cookie_for = |from: SocketAddr| {
        let text = format!("{secret}{from}");
        let h = aw_turn::crypto::sha1(text.as_bytes());
        u32::from_be_bytes(h[..4].try_into().unwrap())
    };
    let mut buf = [0u8; 2048];
    while !stop.load(Ordering::Relaxed) {
        idle();
        let Ok((n, from)) = socket.recv_from(&mut buf) else {
            continue;
        };
        let Some(Packet::Control(c)) = Packet::decode(&buf[..n]) else {
            continue;
        };
        let Some(hs) = Handshake::decode(&c.cif).filter(|_| c.kind == HANDSHAKE) else {
            continue;
        };
        let mut answer = Handshake {
            version: 5,
            encryption: 0,
            extension: 0,
            isn: hs.isn,
            mtu: MTU,
            flow_window: FLOW_WINDOW,
            kind: hs.kind,
            socket_id: our_id,
            cookie: 0,
            peer_ip: peer_ip(from.ip()),
            extensions: Vec::new(),
        };
        if hs.kind == INDUCTION {
            answer.extension = MAGIC;
            answer.cookie = cookie_for(from);
            let _ = socket.send_to(&handshake_packet(start, hs.socket_id, &answer), from);
            continue;
        }
        if hs.kind != CONCLUSION || hs.version != 5 || hs.cookie != cookie_for(from) {
            continue;
        }
        let stream_id = hs
            .extension(CMD_SID)
            .map(read_stream_id)
            .unwrap_or_default();
        let decided = (|| {
            allow(&stream_id)?;
            let (_, _, receive, send) = hs
                .extension(CMD_HSREQ)
                .and_then(read_srt_options)
                .ok_or(REJ_ROGUE)?;
            let latency = options.latency_ms.max(receive).max(send);
            let key = match (hs.extension(CMD_KMREQ), &options.passphrase) {
                (Some(message), Some(passphrase)) => {
                    match StreamKey::from_message(message, passphrase) {
                        Ok(key) => Some((key, message.to_vec())),
                        Err(KeyError::BadSecret) => return Err(REJ_BADSECRET),
                        Err(KeyError::Unreadable) => return Err(REJ_CRYPTO),
                    }
                }
                (None, None) => None,
                _ => return Err(REJ_UNSECURE),
            };
            Ok((latency, key))
        })();
        match decided {
            Err(reason) => {
                answer.kind = REJECTION + reason;
                let _ = socket.send_to(&handshake_packet(start, hs.socket_id, &answer), from);
            }
            Ok((latency, key)) => {
                answer.extension = EXT_HSREQ;
                answer.extensions = vec![(CMD_HSRSP, srt_options(latency, latency))];
                let key = key.map(|(key, message)| {
                    answer.encryption = hs.encryption;
                    answer.extension |= EXT_KMREQ;
                    answer.extensions.push((CMD_KMRSP, message));
                    key
                });
                let packet = handshake_packet(start, hs.socket_id, &answer);
                let _ = socket.send_to(&packet, from);
                return Some(Connected {
                    socket,
                    peer: from,
                    peer_id: hs.socket_id,
                    our_id,
                    isn: hs.isn,
                    start,
                    key,
                    latency: Duration::from_millis(latency as u64),
                    #[cfg(feature = "test-sinks")]
                    stream_id,
                    answer: Some(packet),
                });
            }
        }
    }
    None
}

struct Sent {
    seq: u32,
    msgno: u32,
    timestamp: u32,
    /// As sent (encrypted, if it is).
    payload: Vec<u8>,
    at: Instant,
    /// When it was last queued again for a NAK.
    resent: Option<Instant>,
}

/// The sending side of a connection.
pub(crate) struct Sender {
    pub(crate) c: Connected,
    next_seq: u32,
    next_msgno: u32,
    /// What was sent and not yet acknowledged, in order.
    unacked: VecDeque<Sent>,
    /// Packets waiting for the pacer; retransmissions go first.
    queue: VecDeque<Vec<u8>>,
    queued_bytes: usize,
    pacer: Pacer,
    last_heard: Instant,
    last_sent: Instant,
    pub(crate) retransmitted: u64,
}

impl Sender {
    pub(crate) fn new(c: Connected) -> io::Result<Self> {
        c.socket.set_nonblocking(true)?;
        Ok(Self {
            next_seq: c.isn,
            next_msgno: 1,
            c,
            unacked: VecDeque::new(),
            queue: VecDeque::new(),
            queued_bytes: 0,
            pacer: Pacer::default(),
            last_heard: Instant::now(),
            last_sent: Instant::now(),
            retransmitted: 0,
        })
    }

    /// One payload of at most [`MAX_PAYLOAD`] bytes, sent as the pacer allows.
    pub(crate) fn send(&mut self, payload: &[u8]) {
        let seq = self.next_seq;
        self.next_seq = seq_add(seq, 1);
        let msgno = self.next_msgno;
        self.next_msgno = self.next_msgno % 0x03ff_ffff + 1;
        let mut payload = payload.to_vec();
        if let Some(key) = &self.c.key {
            key.apply(seq, &mut payload);
        }
        let timestamp = self.c.stamp();
        let packet = self.data(seq, msgno, timestamp, &payload, false);
        self.queued_bytes += packet.len();
        self.queue.push_back(packet);
        self.pacer.media(payload.len());
        self.unacked.push_back(Sent {
            seq,
            msgno,
            timestamp,
            payload,
            at: Instant::now(),
            resent: None,
        });
    }

    fn data(&self, seq: u32, msgno: u32, timestamp: u32, payload: &[u8], again: bool) -> Vec<u8> {
        Packet::Data(Data {
            seq,
            msgno,
            key: self.c.key.is_some() as u8,
            retransmitted: again,
            timestamp,
            dest: self.c.peer_id,
            payload: payload.to_vec(),
        })
        .encode()
    }

    /// Bytes waiting for the pacer.
    pub(crate) fn queued(&self) -> usize {
        self.queued_bytes
    }

    /// Reads what the receiver sent, sends what the pacer allows, keeps the connection
    /// alive. An error says why the connection ended.
    pub(crate) fn pump(&mut self) -> Result<(), String> {
        let mut buf = [0u8; 2048];
        loop {
            match self.c.socket.recv_from(&mut buf) {
                Ok((n, from)) if from == self.c.peer => self.handle(&buf[..n])?,
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                // ICMP "unreachable" for an earlier packet; silence will tell.
                Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        self.pace();
        if self.last_sent.elapsed() >= KEEPALIVE {
            let p = self.c.control(KEEPALIVE_KIND, 0, vec![0; 4]);
            self.c.send(&p);
            self.last_sent = Instant::now();
        }
        if self.last_heard.elapsed() > PEER_SILENCE {
            return Err("the receiver stopped answering".into());
        }
        // The receiver skips what is later than its latency; keep a second more.
        let keep = self.c.latency + Duration::from_secs(1);
        while self.unacked.front().is_some_and(|s| s.at.elapsed() > keep)
            || self.unacked.len() > 16_384
        {
            self.unacked.pop_front();
        }
        Ok(())
    }

    fn pace(&mut self) {
        while self.pacer.ready()
            && let Some(packet) = self.queue.pop_front()
        {
            self.pacer.sent(packet.len());
            self.queued_bytes -= packet.len();
            self.c.send(&packet);
            self.last_sent = Instant::now();
        }
    }

    fn handle(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.last_heard = Instant::now();
        let Some(Packet::Control(c)) = Packet::decode(bytes) else {
            return Ok(());
        };
        if c.dest != self.c.our_id && c.kind != HANDSHAKE {
            return Ok(());
        }
        if self.c.handshake_again(&c) {
            return Ok(());
        }
        match c.kind {
            ACK if c.cif.len() >= 4 => {
                let acked = u32::from_be_bytes(c.cif[..4].try_into().unwrap()) & 0x7fff_ffff;
                while self
                    .unacked
                    .front()
                    .is_some_and(|s| seq_diff(s.seq, acked) < 0)
                {
                    self.unacked.pop_front();
                }
                // Light ACKs (just the number) get no ACKACK.
                if c.cif.len() > 4 {
                    let p = self.c.control(ACKACK, c.info, vec![0; 4]);
                    self.c.send(&p);
                }
            }
            NAK => {
                let Some(first) = self.unacked.front().map(|s| s.seq) else {
                    return Ok(());
                };
                // Each packet goes at most once per NAK, however the ranges overlap, and
                // not again within RESEND_GAP of its last resend; and no more once the
                // pacer's queue is full. So a receiver cannot make the sender queue more
                // than it has unacknowledged, nor more than MAX_QUEUED bytes.
                let now = Instant::now();
                let mut listed = vec![false; self.unacked.len()];
                let mut again = Vec::new();
                let mut again_bytes = 0;
                'ranges: for (lo, hi) in read_loss_list(&c.cif) {
                    let span = seq_diff(hi, lo).clamp(0, 4096);
                    for i in 0..=span {
                        let seq = seq_add(lo, i);
                        let at = seq_diff(seq, first);
                        if at < 0 || at as usize >= listed.len() || listed[at as usize] {
                            continue;
                        }
                        let at = at as usize;
                        listed[at] = true;
                        let s = &self.unacked[at];
                        if s.seq != seq || s.resent.is_some_and(|t| now < t + RESEND_GAP) {
                            continue;
                        }
                        let packet = self.data(s.seq, s.msgno, s.timestamp, &s.payload, true);
                        if self.queued_bytes + again_bytes + packet.len() > MAX_QUEUED {
                            break 'ranges;
                        }
                        again_bytes += packet.len();
                        again.push(packet);
                        self.unacked[at].resent = Some(now);
                    }
                }
                self.retransmitted += again.len() as u64;
                for p in again.into_iter().rev() {
                    self.queued_bytes += p.len();
                    self.queue.push_front(p);
                }
            }
            SHUTDOWN => return Err("the receiver ended the connection".into()),
            _ => {}
        }
        Ok(())
    }

    /// Tells the receiver the connection is over.
    pub(crate) fn close(&mut self) {
        while let Some(p) = self.queue.pop_front() {
            self.c.send(&p);
        }
        let p = self.c.control(SHUTDOWN, 0, vec![0; 4]);
        self.c.send(&p);
    }
}

const KEEPALIVE_KIND: u16 = super::packet::KEEPALIVE;

/// The receiving side of a connection, for the test server.
#[cfg(feature = "test-sinks")]
pub(crate) struct Receiver {
    pub(crate) c: Connected,
    expected: u32,
    waiting: HashMap<u32, Vec<u8>>,
    /// Missing: since when, and when last asked for.
    missing: HashMap<u32, (Instant, Instant)>,
    ack_number: u32,
    last_ack: Instant,
    new_since_ack: bool,
    last_heard: Instant,
    last_sent: Instant,
    seen: u64,
    /// Tests: every this many new packets, one is thrown away as if lost.
    pub(crate) drop_every: Option<u64>,
    pub(crate) packets: u64,
    pub(crate) retransmits: u64,
    pub(crate) lost: u64,
}

#[cfg(feature = "test-sinks")]
impl Receiver {
    pub(crate) fn new(c: Connected) -> io::Result<Self> {
        c.socket.set_nonblocking(true)?;
        Ok(Self {
            expected: c.isn,
            c,
            waiting: HashMap::new(),
            missing: HashMap::new(),
            ack_number: 1,
            last_ack: Instant::now(),
            new_since_ack: false,
            last_heard: Instant::now(),
            last_sent: Instant::now(),
            seen: 0,
            drop_every: None,
            packets: 0,
            retransmits: 0,
            lost: 0,
        })
    }

    /// Reads what came, hands over payloads in order, and acknowledges and asks again
    /// as live mode does. Ok(false) once the sender ended the connection.
    pub(crate) fn pump(&mut self, deliver: &mut dyn FnMut(&[u8])) -> Result<bool, String> {
        let mut buf = [0u8; 2048];
        loop {
            match self.c.socket.recv_from(&mut buf) {
                Ok((n, from)) if from == self.c.peer => {
                    if !self.handle(&buf[..n], deliver) {
                        return Ok(false);
                    }
                }
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        let now = Instant::now();
        // Give up on what is now too late to play, and carry on after it.
        let late = self.c.latency + Duration::from_millis(100);
        let mut gave_up = false;
        self.missing.retain(|_, (since, _)| {
            let keep = since.elapsed() < late;
            gave_up |= !keep;
            keep
        });
        if gave_up
            && !self.waiting.is_empty()
            && let Some(next) = first_present(self.expected, &self.waiting, &self.missing)
        {
            self.lost += seq_diff(next, self.expected) as u64;
            self.expected = next;
            self.deliver_waiting(deliver);
        }
        if self.new_since_ack && self.last_ack.elapsed() >= ACK_INTERVAL {
            let mut cif = Vec::with_capacity(28);
            for w in [
                self.expected,
                20_000,
                10_000,
                8192,
                1000,
                100_000,
                1_000_000,
            ] {
                cif.extend(u32::to_be_bytes(w));
            }
            let p = self.c.control(ACK, self.ack_number, cif);
            self.ack_number = self.ack_number.wrapping_add(1).max(1);
            self.c.send(&p);
            self.last_ack = now;
            self.last_sent = now;
            self.new_since_ack = false;
        }
        let due: Vec<u32> = self
            .missing
            .iter()
            .filter(|(_, (_, asked))| asked.elapsed() >= NAK_INTERVAL)
            .map(|(s, _)| *s)
            .collect();
        if !due.is_empty() {
            self.nak(&due);
        }
        if self.last_sent.elapsed() >= KEEPALIVE {
            let p = self.c.control(KEEPALIVE_KIND, 0, vec![0; 4]);
            self.c.send(&p);
            self.last_sent = now;
        }
        if self.last_heard.elapsed() > PEER_SILENCE {
            return Err("the sender went quiet".into());
        }
        Ok(true)
    }

    fn nak(&mut self, seqs: &[u32]) {
        let mut seqs = seqs.to_vec();
        seqs.sort_by_key(|s| seq_diff(*s, self.expected));
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        for s in seqs {
            if let Some(last) = self.missing.get_mut(&s) {
                last.1 = Instant::now();
            }
            match ranges.last_mut() {
                Some((_, hi)) if seq_add(*hi, 1) == s => *hi = s,
                _ => ranges.push((s, s)),
            }
        }
        let p = self.c.control(NAK, 0, loss_list(&ranges));
        self.c.send(&p);
        self.last_sent = Instant::now();
    }

    /// False when the sender ended the connection.
    fn handle(&mut self, bytes: &[u8], deliver: &mut dyn FnMut(&[u8])) -> bool {
        self.last_heard = Instant::now();
        match Packet::decode(bytes) {
            Some(Packet::Data(mut d)) => {
                if d.dest != self.c.our_id {
                    return true;
                }
                if !d.retransmitted {
                    self.seen += 1;
                    if self.drop_every.is_some_and(|n| self.seen.is_multiple_of(n)) {
                        return true;
                    }
                }
                self.packets += 1;
                self.retransmits += d.retransmitted as u64;
                if d.key != 0
                    && let Some(key) = &self.c.key
                {
                    key.apply(d.seq, &mut d.payload);
                }
                let ahead = seq_diff(d.seq, self.expected);
                if ahead > MAX_AHEAD {
                    return true;
                }
                self.new_since_ack = true;
                if ahead < 0 {
                    return true;
                }
                self.missing.remove(&d.seq);
                if ahead == 0 {
                    deliver(&d.payload);
                    self.expected = seq_add(self.expected, 1);
                    self.deliver_waiting(deliver);
                    return true;
                }
                let mut fresh = Vec::new();
                for i in 0..ahead.min(4096) {
                    let s = seq_add(self.expected, i);
                    if !self.waiting.contains_key(&s) && !self.missing.contains_key(&s) {
                        let long_ago = Instant::now() - NAK_INTERVAL;
                        self.missing.insert(s, (Instant::now(), long_ago));
                        fresh.push(s);
                    }
                }
                self.waiting.insert(d.seq, d.payload);
                if !fresh.is_empty() {
                    self.nak(&fresh);
                }
                true
            }
            Some(Packet::Control(c)) => {
                if self.c.handshake_again(&c) {
                    return true;
                }
                c.kind != SHUTDOWN
            }
            None => true,
        }
    }

    fn deliver_waiting(&mut self, deliver: &mut dyn FnMut(&[u8])) {
        while let Some(p) = self.waiting.remove(&self.expected) {
            deliver(&p);
            self.missing.remove(&self.expected);
            self.expected = seq_add(self.expected, 1);
        }
    }
}

/// After giving up on missing packets: the first sequence number from `expected` on
/// that is either here (`waiting`) or still being asked for (`missing`), found by
/// looking at what is kept rather than counting up to it. Numbers behind `expected`
/// are over with and ignored.
pub(crate) fn first_present<A, B>(
    expected: u32,
    waiting: &HashMap<u32, A>,
    missing: &HashMap<u32, B>,
) -> Option<u32> {
    waiting
        .keys()
        .chain(missing.keys())
        .map(|s| seq_diff(*s, expected))
        .filter(|d| *d >= 0)
        .min()
        .map(|d| seq_add(expected, d))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected(isn: u32) -> Connected {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        Connected {
            peer: UdpSocket::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap(),
            socket,
            peer_id: 1,
            our_id: 2,
            isn,
            start: Instant::now(),
            key: None,
            latency: Duration::from_millis(120),
            #[cfg(feature = "test-sinks")]
            stream_id: String::new(),
            answer: None,
        }
    }

    fn nak(ranges: &[(u32, u32)]) -> Vec<u8> {
        Packet::Control(Control {
            kind: NAK,
            subtype: 0,
            info: 0,
            timestamp: 0,
            dest: 2,
            cif: loss_list(ranges),
        })
        .encode()
    }

    #[test]
    fn a_nak_queues_each_packet_once_and_only_within_the_queue_limit() {
        let mut sender = Sender::new(connected(100)).unwrap();
        for _ in 0..10 {
            sender.send(&[7u8; 100]);
        }
        // Three overlapping ranges naming every packet, and numbers never sent.
        sender
            .handle(&nak(&[(100, 109), (95, 200), (100, 100), (0x3fff_fff0, 5)]))
            .unwrap();
        assert_eq!((sender.retransmitted, sender.queue.len()), (10, 20));
        // Asked again right away: nothing is queued twice.
        sender.handle(&nak(&[(100, 109)])).unwrap();
        assert_eq!((sender.retransmitted, sender.queue.len()), (10, 20));
        let bytes: usize = sender.queue.iter().map(Vec::len).sum();
        assert_eq!(bytes, sender.queued());

        // With the pacer's queue already past the limit, a NAK adds nothing.
        let mut sender = Sender::new(connected(0)).unwrap();
        let mut seq = 0;
        while sender.queued() <= MAX_QUEUED {
            sender.send(&[1u8; MAX_PAYLOAD]);
            seq += 1;
        }
        sender.handle(&nak(&[(0, seq - 1)])).unwrap();
        assert_eq!(sender.retransmitted, 0);
    }

    #[test]
    fn giving_up_jumps_to_what_is_kept_rather_than_counting_to_it() {
        let mut waiting: HashMap<u32, ()> = HashMap::new();
        let mut missing: HashMap<u32, ()> = HashMap::new();
        assert_eq!(first_present(10, &waiting, &missing), None);
        // A packet almost a full sequence space ahead would take a billion steps.
        waiting.insert(seq_add(10, (1 << 30) - 1), ());
        assert_eq!(
            first_present(10, &waiting, &missing),
            Some(seq_add(10, (1 << 30) - 1))
        );
        waiting.insert(5000, ());
        missing.insert(4000, ());
        assert_eq!(
            first_present(10, &waiting, &missing),
            Some(4000),
            "a number still being asked for comes first"
        );
        // Numbers behind the expected one are over with.
        missing.insert(3, ());
        assert_eq!(first_present(10, &waiting, &missing), Some(4000));
        // Across the wrap of the 31-bit sequence space.
        waiting.clear();
        missing.clear();
        waiting.insert(2, ());
        assert_eq!(first_present(0x7fff_fffe, &waiting, &missing), Some(2));
    }
}
