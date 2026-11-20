//! The SRT listener devices and OBS call: `srt://<this PC>:9000` with the source's key as
//! the stream ID (OBS: `?streamid=<key>`), encrypted when the source has a passphrase.
//!
//! One UDP port takes every caller. Each connection is made as libsrt's listener makes
//! it (induction with a cookie, then the conclusion with the stream ID, latency and key
//! material) and received as live mode does: payloads handed over in order, missing
//! packets asked for again (NAK), what arrives acknowledged (ACK), and packets given up
//! on once they are too late to play. The payloads are an MPEG transport stream.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Result;

use super::demux::TsDemux;
use super::{Feed, Keys, bind_udp};
use crate::srt::conn::{
    MAX_AHEAD, REJ_BADSECRET, REJ_CRYPTO, REJ_ROGUE, REJ_UNSECURE, REJX_FORBIDDEN, first_present,
};
use crate::srt::crypto::{KeyError, StreamKey};
use crate::srt::packet::*;

/// libsrt's default latency; the caller's larger one wins.
const LATENCY_MS: u16 = 120;
const MAX_CALLERS: usize = 16;
const PEER_SILENCE: Duration = Duration::from_secs(5);
const KEEPALIVE_EVERY: Duration = Duration::from_secs(1);
const ACK_INTERVAL: Duration = Duration::from_millis(10);
const NAK_INTERVAL: Duration = Duration::from_millis(30);
/// Out-of-order packets kept while earlier ones are asked for again.
const MAX_WAITING: usize = 8192;
/// The sender's "these are gone, stop asking" message.
const DROP_REQUEST: u16 = 7;
/// SRT's own control messages (the subtype says which): here, new key material.
const USER_DEFINED: u16 = 0x7fff;

pub struct SrtServer {
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl SrtServer {
    /// Listens on `ip` at `port`, or a free port if another program has it.
    pub fn start(ip: IpAddr, port: u16, keys: Keys) -> Result<Self> {
        let socket = bind_udp(ip, port)?;
        socket.set_read_timeout(Some(Duration::from_millis(5)))?;
        let port = socket.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = stop.clone();
            thread::Builder::new()
                .name("srt ingest".into())
                .spawn(move || Listener::new(socket, keys).run(&stop))?
        };
        Ok(Self {
            port,
            stop,
            thread: Some(thread),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for SrtServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Listener {
    socket: UdpSocket,
    keys: Keys,
    start: Instant,
    secret: u32,
    /// By our socket ID.
    peers: HashMap<u32, Peer>,
}

struct Peer {
    addr: SocketAddr,
    peer_id: u32,
    our_id: u32,
    /// The source's passphrase, when it has one: the call is encrypted then, and every
    /// data packet must be.
    passphrase: Option<String>,
    /// The sender's even and odd keys. It encrypts with one, and now and then (libsrt:
    /// every 2^24 packets) sends the other anew and changes over to it.
    keys: (Option<StreamKey>, Option<StreamKey>),
    latency: Duration,
    /// Our answer to its conclusion, sent again if it asks again.
    answer: Vec<u8>,
    feed: Arc<Feed>,
    session: u64,
    demux: TsDemux,
    reported: (bool, bool),
    expected: u32,
    waiting: HashMap<u32, Vec<u8>>,
    /// Missing: since when, and when last asked for.
    missing: HashMap<u32, (Instant, Instant)>,
    ack_number: u32,
    last_ack: Instant,
    new_since_ack: bool,
    last_heard: Instant,
    last_sent: Instant,
}

fn random_u32() -> u32 {
    let mut b = [0u8; 4];
    let _ = getrandom::fill(&mut b);
    u32::from_le_bytes(b)
}

impl Listener {
    fn new(socket: UdpSocket, keys: Keys) -> Self {
        Self {
            socket,
            keys,
            start: Instant::now(),
            secret: random_u32(),
            peers: HashMap::new(),
        }
    }

    fn run(mut self, stop: &AtomicBool) {
        let mut buf = [0u8; 2048];
        while !stop.load(Ordering::Relaxed) {
            // Everything that waits, then the timers.
            for _ in 0..256 {
                match self.socket.recv_from(&mut buf) {
                    Ok((n, from)) => self.received(&buf[..n], from),
                    Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
                    Err(_) => break,
                }
            }
            self.tick();
        }
        for (_, peer) in self.peers.drain() {
            let p = control(self.start, peer.peer_id, SHUTDOWN, 0, vec![0; 4]);
            let _ = self.socket.send_to(&p, peer.addr);
            peer.feed.end(peer.session, None);
        }
    }

    fn received(&mut self, bytes: &[u8], from: SocketAddr) {
        let Some(packet) = Packet::decode(bytes) else {
            return;
        };
        let dest = match &packet {
            Packet::Data(d) => d.dest,
            Packet::Control(c) => c.dest,
        };
        if let Packet::Control(c) = &packet
            && c.kind == HANDSHAKE
        {
            let Some(hs) = Handshake::decode(&c.cif) else {
                return;
            };
            // A repeated conclusion from a caller already connected: its copy of the
            // answer was lost.
            if let Some(peer) = self
                .peers
                .values()
                .find(|p| p.addr == from && p.peer_id == hs.socket_id)
            {
                if hs.kind == CONCLUSION {
                    let _ = self.socket.send_to(&peer.answer, from);
                }
                return;
            }
            if dest == 0 {
                self.handshake(hs, from);
            }
            return;
        }
        let start = self.start;
        let Some(peer) = self.peers.get_mut(&dest).filter(|p| p.addr == from) else {
            return;
        };
        peer.last_heard = Instant::now();
        let mut out = Vec::new();
        let keep = match packet {
            Packet::Data(d) => {
                peer.data(d, &mut out);
                true
            }
            Packet::Control(c) => {
                if c.kind == USER_DEFINED && c.subtype == CMD_KMREQ {
                    peer.new_keys(&c.cif, &mut out);
                }
                if c.kind == DROP_REQUEST && c.cif.len() >= 8 {
                    let lo = u32::from_be_bytes(c.cif[..4].try_into().unwrap()) & 0x7fff_ffff;
                    let hi = u32::from_be_bytes(c.cif[4..8].try_into().unwrap()) & 0x7fff_ffff;
                    peer.dropped(lo, hi);
                }
                c.kind != SHUTDOWN
            }
        };
        for p in out {
            let _ = self.socket.send_to(&p.finish(start, peer.peer_id), from);
        }
        if !keep && let Some(peer) = self.peers.remove(&dest) {
            peer.feed.end(peer.session, None);
        }
    }

    fn cookie(&self, from: SocketAddr) -> u32 {
        let text = format!("{}{from}", self.secret);
        let h = aw_turn::crypto::sha1(text.as_bytes());
        u32::from_be_bytes(h[..4].try_into().unwrap())
    }

    fn handshake(&mut self, hs: Handshake, from: SocketAddr) {
        let our_id = (random_u32() & 0x3fff_ffff).max(1);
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
        let send = |answer: &Handshake| {
            let p = handshake_packet(self.start, hs.socket_id, answer);
            let _ = self.socket.send_to(&p, from);
            p
        };
        if hs.kind == INDUCTION {
            answer.extension = MAGIC;
            answer.cookie = self.cookie(from);
            send(&answer);
            return;
        }
        if hs.kind != CONCLUSION || hs.version != 5 || hs.cookie != self.cookie(from) {
            return;
        }
        let stream_id = hs
            .extension(CMD_SID)
            .map(read_stream_id)
            .unwrap_or_default();
        let decided = (|| {
            if self.peers.len() >= MAX_CALLERS {
                // SRT_REJ_RESOURCE: callers hear that the server is busy.
                return Err(3);
            }
            let entry = self.keys.find(&stream_id).ok_or(REJX_FORBIDDEN)?;
            let (_, _, receive, send) = hs
                .extension(CMD_HSREQ)
                .and_then(read_srt_options)
                .ok_or(REJ_ROGUE)?;
            let latency = LATENCY_MS.max(receive).max(send);
            let key = match (hs.extension(CMD_KMREQ), &entry.passphrase) {
                (Some(message), Some(passphrase)) => {
                    match StreamKey::keys_from_message(message, passphrase) {
                        Ok(keys) => Some((keys, message.to_vec(), passphrase.clone())),
                        Err(KeyError::BadSecret) => return Err(REJ_BADSECRET),
                        Err(KeyError::Unreadable) => return Err(REJ_CRYPTO),
                    }
                }
                (None, None) => None,
                _ => return Err(REJ_UNSECURE),
            };
            Ok((entry.feed, latency, key))
        })();
        match decided {
            Err(reason) => {
                answer.kind = REJECTION + reason;
                send(&answer);
            }
            Ok((feed, latency, key)) => {
                answer.extension = EXT_HSREQ;
                answer.extensions = vec![(CMD_HSRSP, srt_options(latency, latency))];
                let (keys, passphrase) = match key {
                    Some((keys, message, passphrase)) => {
                        answer.encryption = hs.encryption;
                        answer.extension |= EXT_KMREQ;
                        answer.extensions.push((CMD_KMRSP, message));
                        (keys, Some(passphrase))
                    }
                    None => ((None, None), None),
                };
                let packet = send(&answer);
                // The same source calling again (a restarted sender) replaces the old call.
                let old: Vec<u32> = self
                    .peers
                    .iter()
                    .filter(|(_, p)| Arc::ptr_eq(&p.feed, &feed))
                    .map(|(id, _)| *id)
                    .collect();
                for id in old {
                    self.peers.remove(&id);
                }
                let session = feed.begin(&from.to_string());
                let now = Instant::now();
                self.peers.insert(
                    our_id,
                    Peer {
                        addr: from,
                        peer_id: hs.socket_id,
                        our_id,
                        passphrase,
                        keys,
                        latency: Duration::from_millis(latency as u64),
                        answer: packet,
                        feed,
                        session,
                        demux: TsDemux::default(),
                        reported: (false, false),
                        expected: hs.isn,
                        waiting: HashMap::new(),
                        missing: HashMap::new(),
                        ack_number: 1,
                        last_ack: now,
                        new_since_ack: false,
                        last_heard: now,
                        last_sent: now,
                    },
                );
            }
        }
    }

    /// Acknowledgements, requests for what is missing, keepalives, and callers gone quiet.
    fn tick(&mut self) {
        let mut gone = Vec::new();
        for (id, peer) in self.peers.iter_mut() {
            let mut out = Vec::new();
            peer.tick(&mut out);
            for p in out {
                let _ = self
                    .socket
                    .send_to(&p.finish(self.start, peer.peer_id), peer.addr);
            }
            if peer.last_heard.elapsed() > PEER_SILENCE || !peer.feed.is_current(peer.session) {
                gone.push(*id);
            }
        }
        for id in gone {
            if let Some(peer) = self.peers.remove(&id) {
                peer.feed.end(peer.session, None);
            }
        }
    }
}

/// A control packet to send, before it is stamped.
struct Out {
    kind: u16,
    subtype: u16,
    info: u32,
    cif: Vec<u8>,
}

impl Out {
    fn finish(self, start: Instant, dest: u32) -> Vec<u8> {
        let mut packet = Control {
            kind: self.kind,
            subtype: self.subtype,
            info: self.info,
            timestamp: start.elapsed().as_micros() as u32,
            dest,
            cif: self.cif,
        };
        // Only SRT's own messages have a subtype.
        if packet.kind != USER_DEFINED {
            packet.subtype = 0;
        }
        Packet::Control(packet).encode()
    }
}

fn control(start: Instant, dest: u32, kind: u16, info: u32, cif: Vec<u8>) -> Vec<u8> {
    Packet::Control(Control {
        kind,
        subtype: 0,
        info,
        timestamp: start.elapsed().as_micros() as u32,
        dest,
        cif,
    })
    .encode()
}

fn handshake_packet(start: Instant, dest: u32, hs: &Handshake) -> Vec<u8> {
    control(start, dest, HANDSHAKE, 0, hs.encode())
}

impl Peer {
    fn data(&mut self, mut d: Data, out: &mut Vec<Out>) {
        if d.dest != self.our_id {
            return;
        }
        if self.passphrase.is_some() {
            // An encrypted call: a packet that is not encrypted, or is marked with a key
            // the sender never gave, is not the sender's (anyone can send to this port
            // with its address) and is not let into the picture.
            let key = match d.key {
                1 => self.keys.0.as_ref(),
                2 => self.keys.1.as_ref(),
                _ => None,
            };
            let Some(key) = key else {
                return;
            };
            key.apply(d.seq, &mut d.payload);
        }
        let ahead = seq_diff(d.seq, self.expected);
        // Far outside any receive window: not from a working sender, and not worth
        // skipping a billion sequence numbers to reach later.
        if ahead > MAX_AHEAD {
            return;
        }
        self.new_since_ack = true;
        if ahead < 0 {
            return;
        }
        self.missing.remove(&d.seq);
        if ahead == 0 {
            self.deliver(&d.payload);
            self.expected = seq_add(self.expected, 1);
            self.deliver_waiting();
            return;
        }
        if self.waiting.len() >= MAX_WAITING {
            return;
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
            self.nak(&fresh, out);
        }
    }

    /// The sender gave up on `lo..=hi` (too late to send): stop waiting for them.
    /// The sender's next key (or keys), sent while the call runs: kept beside the one in
    /// use, and answered with the same message, as libsrt expects. One that does not
    /// open with the passphrase changes nothing.
    fn new_keys(&mut self, message: &[u8], out: &mut Vec<Out>) {
        let Some(passphrase) = &self.passphrase else {
            return;
        };
        let Ok((even, odd)) = StreamKey::keys_from_message(message, passphrase) else {
            return;
        };
        if even.is_some() {
            self.keys.0 = even;
        }
        if odd.is_some() {
            self.keys.1 = odd;
        }
        out.push(Out {
            kind: USER_DEFINED,
            subtype: CMD_KMRSP,
            info: 0,
            cif: message.to_vec(),
        });
    }

    fn dropped(&mut self, lo: u32, hi: u32) {
        if seq_diff(hi, lo) < 0 || seq_diff(hi, lo) > 1 << 20 {
            return;
        }
        self.missing
            .retain(|s, _| seq_diff(*s, lo) < 0 || seq_diff(*s, hi) > 0);
        if seq_diff(self.expected, lo) >= 0 && seq_diff(hi, self.expected) >= 0 {
            self.expected = seq_add(hi, 1);
            let expected = self.expected;
            self.waiting.retain(|s, _| seq_diff(*s, expected) >= 0);
            self.deliver_waiting();
        }
    }

    fn deliver_waiting(&mut self) {
        while let Some(p) = self.waiting.remove(&self.expected) {
            self.deliver(&p);
            self.missing.remove(&self.expected);
            self.expected = seq_add(self.expected, 1);
        }
    }

    /// A payload in order: transport stream packets.
    fn deliver(&mut self, payload: &[u8]) {
        for media in self.demux.push(payload) {
            self.feed.push(media);
        }
        if self.demux.problem.is_some() && !self.reported.0 {
            self.reported.0 = true;
            self.feed
                .fail(self.demux.problem.clone().unwrap_or_default());
        }
        if self.demux.note.is_some() && !self.reported.1 {
            self.reported.1 = true;
            self.feed.set_note(self.demux.note.clone());
        }
    }

    fn nak(&mut self, seqs: &[u32], out: &mut Vec<Out>) {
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
        out.push(Out {
            subtype: 0,
            kind: NAK,
            info: 0,
            cif: loss_list(&ranges),
        });
        self.last_sent = Instant::now();
    }

    fn tick(&mut self, out: &mut Vec<Out>) {
        let now = Instant::now();
        // Give up on what is now too late to play, and carry on after it.
        let late = self.latency + Duration::from_millis(100);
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
            self.expected = next;
            self.deliver_waiting();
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
            out.push(Out {
                subtype: 0,
                kind: ACK,
                info: self.ack_number,
                cif,
            });
            self.ack_number = self.ack_number.wrapping_add(1).max(1);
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
            self.nak(&due, out);
        }
        if self.last_sent.elapsed() >= KEEPALIVE_EVERY {
            out.push(Out {
                subtype: 0,
                kind: KEEPALIVE,
                info: 0,
                cif: vec![0; 4],
            });
            self.last_sent = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer() -> Peer {
        let feed = Feed::new();
        let session = feed.begin("test");
        Peer {
            addr: "127.0.0.1:1".parse().unwrap(),
            peer_id: 1,
            our_id: 2,
            passphrase: None,
            keys: (None, None),
            latency: Duration::from_millis(120),
            answer: Vec::new(),
            feed,
            session,
            demux: TsDemux::default(),
            reported: (false, false),
            expected: 1000,
            waiting: HashMap::new(),
            missing: HashMap::new(),
            ack_number: 1,
            last_ack: Instant::now(),
            new_since_ack: false,
            last_heard: Instant::now(),
            last_sent: Instant::now(),
        }
    }

    fn packet(seq: u32) -> Data {
        Data {
            seq,
            msgno: 1,
            key: 0,
            retransmitted: false,
            timestamp: 0,
            dest: 2,
            payload: vec![0x47; 188],
        }
    }

    #[test]
    fn a_packet_far_outside_the_window_is_dropped_and_giving_up_jumps_ahead() {
        let mut p = peer();
        let mut out = Vec::new();
        p.data(packet(seq_add(1000, MAX_AHEAD + 1)), &mut out);
        assert!(p.waiting.is_empty() && p.missing.is_empty() && out.is_empty());
        // Within the window: kept, and the gap before it asked for.
        p.data(packet(1003), &mut out);
        assert_eq!((p.waiting.len(), p.missing.len(), out.len()), (1, 3, 1));
        assert_eq!(out[0].kind, NAK);
        // Once the gap has been missing for longer than the latency allows, the next
        // expected number jumps straight to the kept packet, which is then delivered.
        for (since, _) in p.missing.values_mut() {
            *since = Instant::now() - Duration::from_secs(10);
        }
        out.clear();
        p.tick(&mut out);
        assert_eq!((p.expected, p.waiting.len(), p.missing.len()), (1004, 0, 0));
    }

    #[test]
    fn a_sender_that_changes_its_key_is_still_read() {
        let passphrase = "correct horse battery";
        let even = StreamKey::random(16).unwrap();
        let odd = StreamKey::random(16).unwrap();
        let mut p = peer();
        p.passphrase = Some(passphrase.into());
        p.keys =
            StreamKey::keys_from_message(&even.message(passphrase).unwrap(), passphrase).unwrap();
        assert!(p.keys.0.is_some() && p.keys.1.is_none());
        let sealed = |key: &StreamKey, flag: u8, seq: u32| {
            let mut d = packet(seq);
            d.key = flag;
            key.apply(seq, &mut d.payload);
            d
        };
        let mut out = Vec::new();
        // With the even key: read.
        p.data(sealed(&even, 1, 1000), &mut out);
        assert_eq!(p.expected, 1001);
        // Marked odd before the odd key was given, or not encrypted at all: not taken.
        p.data(sealed(&odd, 2, 1001), &mut out);
        p.data(packet(1001), &mut out);
        assert_eq!(p.expected, 1001);
        // The odd key arrives while the call runs, and is acknowledged with the same
        // message; a message sealed with another passphrase changes nothing.
        p.new_keys(
            &StreamKey::random(16)
                .unwrap()
                .message_as("wrong", true)
                .unwrap(),
            &mut out,
        );
        assert!(p.keys.1.is_none() && out.is_empty());
        let message = odd.message_as(passphrase, true).unwrap();
        p.new_keys(&message, &mut out);
        assert_eq!(
            (out[0].kind, out[0].subtype, &out[0].cif),
            (USER_DEFINED, CMD_KMRSP, &message)
        );
        // From then on packets under either key are read.
        p.data(sealed(&odd, 2, 1001), &mut out);
        p.data(sealed(&even, 1, 1002), &mut out);
        assert_eq!(p.expected, 1003);
    }
}
