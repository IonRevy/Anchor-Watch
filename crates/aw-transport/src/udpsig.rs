//! Signaling over the media socket: the same requests the node's HTTP server answers
//! (`signal`), carried as UDP datagrams on the socket the media uses.
//!
//! Why: a TCP connection to a friend's signaling port never gets through their router
//! unless a port is forwarded. UDP does, once both sides have sent to each other's
//! address on the internet (the router then lets the answer in), and the media socket
//! already learns that address from a STUN server and keeps the router's mapping alive.
//! So the group's requests and the app's sealed messages ride this socket, and reach a
//! friend behind a router with nothing forwarded.
//!
//! The wire: WebRTC tells its packets apart by the first byte (STUN 0-3, DTLS 20-63,
//! RTP 128-191, RFC 7983). These datagrams start with a byte from 64 to 79. RFC 7983
//! gives that range to TURN channel data, which only ever comes from the relay server;
//! the session thread takes the relay's datagrams out by their source address before
//! anything reaches here, so the two never meet.
//!
//! A message (a request or a reply) is cut into fragments of [`FRAGMENT`] bytes, each
//! with the message's random ID, its number and the count; the other side acknowledges
//! every fragment it gets, and the sender sends again what was not acknowledged.
//!
//! Anyone can put any return address on a datagram. So before a request is read, let
//! alone answered or counted against anyone, its sender must prove it can receive at
//! that address: the first datagram from an address gets back a small **cookie**, and
//! only a request that carries the cookie is taken in (as DTLS and QUIC do). Until
//! then, one datagram in costs at most one datagram out, no bigger than itself, and
//! nothing is kept for the sender. The cookie stays good for a while, so a friend pays
//! the extra round trip once.
//!
//! Requests carry the request kind, the code and the JSON body, as the rendezvous
//! server passes them (`signal::relayed`); replies carry the status and the JSON body.

use std::collections::{HashMap, HashSet};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use aw_proto::{Refusal, RefusalReason};
use serde_json::{Value, json};

use crate::rtc::Datagram;
use crate::signal::{self, SignalError, SignalReply, SignalRequest};

/// A request fragment without a cookie (gets a challenge back), a reply fragment, an
/// acknowledgement, a challenge carrying a cookie, a request fragment with the cookie.
const REQUEST: u8 = 64;
const REPLY: u8 = 65;
const ACK: u8 = 66;
const CHALLENGE: u8 = 67;
const REQUEST_WITH_COOKIE: u8 = 68;
const VERSION: u8 = 1;
/// Kind, version, the message ID, the fragment number and the count.
const HEADER: usize = 1 + 1 + 8 + 2 + 2;
const COOKIE_LEN: usize = 16;
/// Payload bytes per fragment: with the header and a cookie under 1200 bytes, which
/// every path on the internet carries whole.
pub const FRAGMENT: usize = 1150;
/// A reply is at most this long: a thumbnail or a sound bite as JSON (`signal`'s reply
/// limit). A request at most this: a sealed 256 KB piece of a file, in base64 and JSON.
const MAX_REPLY: usize = 4 * 1024 * 1024;
const MAX_REQUEST: usize = 1024 * 1024;
const MAX_FRAGMENTS: usize = MAX_REPLY.div_ceil(FRAGMENT);
/// Fragments in flight at once, per message: what a message starts with, and the most
/// it grows to. It grows as fragments are acknowledged and is halved when one is lost
/// (as TCP does), so a file's pieces go as fast as the way between the two carries and
/// make room when it is full. A fixed 32 was 37 KB a round trip: 800 KB a second of
/// file at 25 ms, however fast the line (Chris measured that, 2026-11-25).
const WINDOW: usize = 32;
const MAX_WINDOW: usize = 512;
/// The next message to an address starts with the window the last one reached, up to
/// this (a burst of this many datagrams at once is what a home router still takes),
/// when that was no longer ago than `WINDOW_KEPT`.
const KEPT_WINDOW: usize = 128;
const WINDOW_KEPT: Duration = Duration::from_secs(10);
/// Unacknowledged fragments are sent again after these waits, then every two seconds.
const RESEND: [Duration; 4] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
];
/// A reply is kept this long: sent again while unacknowledged, and after that to answer
/// the same request sent again (the asker did not get it).
const REPLY_KEEP: Duration = Duration::from_secs(10);
/// A request that does not arrive whole in this long is forgotten.
const ASSEMBLY_LIMIT: Duration = Duration::from_secs(15);
/// Requests being answered at once; any more are asked to try again shortly.
const MAX_IN_FLIGHT: usize = 32;
/// Half-arrived requests kept at once: over all senders, and per sender.
const MAX_ASSEMBLING: usize = 256;
const MAX_ASSEMBLING_PER_SENDER: usize = 4;
/// Replies kept at once; past this the oldest go.
const MAX_OUTGOING: usize = 1024;
/// Addresses that showed a cookie, and how long one stays good.
const MAX_PROVEN: usize = 4096;
const PROVEN_FOR: Duration = Duration::from_secs(600);
/// Cookies handed out and not yet shown; past this the oldest go.
const MAX_CHALLENGED: usize = 4096;

/// Whether a datagram starting with `first` is one of these (and not media, STUN or DTLS).
pub fn is_signal(first: u8) -> bool {
    (64..=79).contains(&first)
}

/// Answers a request; the address is the one it came from (the way back to its sender).
pub type Handler = Arc<dyn Fn(SignalRequest, SocketAddr) -> SignalReply + Send + Sync>;

type Id = [u8; 8];
type Cookie = [u8; COOKIE_LEN];

/// A message arriving in fragments.
struct Assembly {
    parts: Vec<Option<Vec<u8>>>,
    have: usize,
    bytes: usize,
    limit: usize,
    started: Instant,
}

impl Assembly {
    fn new(count: usize, limit: usize) -> Self {
        Self {
            parts: vec![None; count],
            have: 0,
            bytes: 0,
            limit,
            started: Instant::now(),
        }
    }

    /// Takes a fragment in: Some(true) once every fragment is there, None when the
    /// message would be longer than allowed (it is then dropped).
    fn take(&mut self, index: usize, payload: &[u8]) -> Option<bool> {
        if index < self.parts.len() && self.parts[index].is_none() {
            self.bytes += payload.len();
            if self.bytes > self.limit {
                return None;
            }
            self.parts[index] = Some(payload.to_vec());
            self.have += 1;
        }
        Some(self.have == self.parts.len())
    }

    fn bytes(self) -> Vec<u8> {
        self.parts.into_iter().flatten().flatten().collect()
    }
}

/// A message going out in fragments, with what has been acknowledged.
struct Sending {
    to: SocketAddr,
    fragments: Vec<Vec<u8>>,
    acked: Vec<bool>,
    /// Fragments up to here have been sent at least once.
    sent: usize,
    /// Fragments sent again early because a later one was acknowledged first.
    hurried: Vec<bool>,
    started: Instant,
    next_resend: Instant,
    resends: usize,
    /// How many are acknowledged.
    acked_count: usize,
    /// Fragments that may be in flight at once now.
    window: f64,
    /// Up to here the window doubles each round trip; past it, it grows by one.
    threshold: f64,
    /// A loss among the fragments before this one has been answered already (the
    /// window was halved for it): one burst of losses halves it once.
    cut_before: usize,
}

impl Sending {
    fn new(to: SocketAddr, fragments: Vec<Vec<u8>>, now: Instant, window: usize) -> Self {
        let n = fragments.len();
        Self {
            to,
            fragments,
            acked: vec![false; n],
            sent: 0,
            hurried: vec![false; n],
            started: now,
            next_resend: now + RESEND[0],
            resends: 0,
            acked_count: 0,
            window: window.clamp(WINDOW, MAX_WINDOW) as f64,
            threshold: MAX_WINDOW as f64,
            cut_before: 0,
        }
    }

    fn done(&self) -> bool {
        self.acked_count == self.acked.len()
    }

    /// A fragment was lost: half the window, once for the fragments sent so far.
    fn lost(&mut self, index: usize) {
        if index < self.cut_before {
            return;
        }
        self.cut_before = self.sent;
        self.threshold = (self.window / 2.0).max(WINDOW as f64);
        self.window = self.threshold;
    }

    /// Takes an acknowledgement in. Progress means the other side is there, so the
    /// waits between resends start over from the shortest; and a fragment sent before
    /// the one just acknowledged that has no acknowledgement of its own was most likely
    /// lost, so those are sent again at once rather than after the wait.
    fn ack(&mut self, index: usize, send: &dyn Fn(&[u8], SocketAddr), now: Instant) {
        if index >= self.acked.len() || self.acked[index] {
            return;
        }
        self.acked[index] = true;
        self.acked_count += 1;
        self.resends = 0;
        self.next_resend = now + RESEND[0];
        self.window = if self.window < self.threshold { self.window + 1.0 } else { self.window + 1.0 / self.window }.min(MAX_WINDOW as f64);
        let mut lost = None;
        for i in 0..index.min(self.sent) {
            if !self.acked[i] && !self.hurried[i] {
                self.hurried[i] = true;
                lost = Some(i);
                send(&self.fragments[i], self.to);
            }
        }
        if let Some(i) = lost {
            self.lost(i);
        }
    }

    /// Sends the fragments that may go now: those not yet sent within the window, which
    /// grows as fragments are acknowledged.
    fn advance(&mut self, send: &dyn Fn(&[u8], SocketAddr)) {
        let limit = (self.acked_count + self.window as usize).min(self.fragments.len());
        while self.sent < limit {
            send(&self.fragments[self.sent], self.to);
            self.sent += 1;
        }
    }

    /// Sends again every fragment sent before and not acknowledged.
    fn resend(&mut self, send: &dyn Fn(&[u8], SocketAddr), now: Instant) {
        if self.sent > 0 {
            self.lost(self.sent - 1);
        }
        for i in 0..self.sent {
            if !self.acked[i] {
                self.hurried[i] = false;
                send(&self.fragments[i], self.to);
            }
        }
        self.resends += 1;
        let wait = RESEND[self.resends.min(RESEND.len() - 1)];
        self.next_resend = now + wait;
    }

    /// Sends every fragment again, for an asker that says it got no answer.
    fn send_all(&mut self, send: &dyn Fn(&[u8], SocketAddr), now: Instant) {
        self.sent = self.fragments.len();
        for f in &self.fragments {
            send(f, self.to);
        }
        self.resends = 0;
        self.next_resend = now + RESEND[0];
    }
}

/// A request we sent and the reply we wait for.
struct Pending {
    sending: Sending,
    reply: Option<Assembly>,
    result: Option<Result<(u16, Vec<u8>), SignalError>>,
}

#[derive(Default)]
struct State {
    /// Requests we sent, by ID.
    pending: HashMap<Id, Pending>,
    /// The cookie each node we talk to gave us, to put on our requests to it.
    cookies: HashMap<SocketAddr, Cookie>,
    /// Requests arriving, by sender and ID.
    incoming: HashMap<(SocketAddr, Id), Assembly>,
    /// Replies going out (and finished ones, kept a while), by the asker and the ID.
    outgoing: HashMap<(SocketAddr, Id), Sending>,
    /// Requests that arrived whole and are with the handler now: fragments of them that
    /// arrive again meanwhile are not a new request.
    answering: HashSet<(SocketAddr, Id)>,
    /// Cookies handed out and not yet shown, by the address they went to.
    challenged: HashMap<SocketAddr, (Cookie, Instant)>,
    /// Addresses that showed their cookie, and when; their requests are taken in.
    proven: HashMap<SocketAddr, Instant>,
    /// The window the last message to an address ended with, and when.
    windows: HashMap<SocketAddr, (usize, Instant)>,
}

impl State {
    /// The window a message to `to` starts with: what the last one reached, if lately.
    fn window_for(&self, to: SocketAddr, now: Instant) -> usize {
        match self.windows.get(&to) {
            Some((window, at)) if now.duration_since(*at) < WINDOW_KEPT => (*window).min(KEPT_WINDOW),
            _ => WINDOW,
        }
    }

    /// Whether `from` has shown a cookie lately. Expired entries fall out.
    fn is_proven(&mut self, from: SocketAddr, now: Instant) -> bool {
        match self.proven.get(&from) {
            Some(at) if now.duration_since(*at) < PROVEN_FOR => true,
            Some(_) => {
                self.proven.remove(&from);
                false
            }
            None => false,
        }
    }

    /// A cookie for `from`: the one already handed out, or a new one. The oldest go
    /// when too many are out at once.
    fn cookie_for(&mut self, from: SocketAddr, now: Instant) -> Cookie {
        if let Some((cookie, _)) = self.challenged.get(&from) {
            return *cookie;
        }
        if self.challenged.len() >= MAX_CHALLENGED {
            evict_oldest(&mut self.challenged, |(_, at)| *at);
        }
        let mut cookie = [0u8; COOKIE_LEN];
        getrandom::fill(&mut cookie).expect("the OS random number generator failed");
        self.challenged.insert(from, (cookie, now));
        cookie
    }

    /// Takes the cookie `from` shows: true when it is the one handed out to that address.
    fn prove(&mut self, from: SocketAddr, cookie: &[u8], now: Instant) -> bool {
        let Some((expected, _)) = self.challenged.get(&from) else {
            return false;
        };
        if !same_bytes(expected, cookie) {
            return false;
        }
        self.challenged.remove(&from);
        if self.proven.len() >= MAX_PROVEN {
            evict_oldest(&mut self.proven, |at| *at);
        }
        self.proven.insert(from, now);
        true
    }
}

/// Drops the entry with the smallest time from a map, when it is over its size.
fn evict_oldest<K: Clone + std::hash::Hash + Eq, V>(
    map: &mut HashMap<K, V>,
    time: impl Fn(&V) -> Instant,
) {
    if let Some(oldest) = map
        .iter()
        .min_by_key(|(_, v)| time(v))
        .map(|(k, _)| k.clone())
    {
        map.remove(&oldest);
    }
}

/// Equal, taking the same time whatever differs.
fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    let mut differs = (a.len() != b.len()) as u8;
    for i in 0..a.len().max(b.len()) {
        differs |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0);
    }
    differs == 0
}

/// Both ends of signaling over one media socket: sends requests and answers them.
pub struct UdpSignal {
    state: Mutex<State>,
    /// Woken when a reply arrives or a request is given up.
    replies: Condvar,
    socket: Mutex<UdpSocket>,
    /// The IPv6 media socket, when there is one: datagrams to IPv6 addresses go on it.
    socket6: Mutex<Option<UdpSocket>>,
    handler: Mutex<Option<Handler>>,
    in_flight: AtomicUsize,
    /// For tests: drop every datagram sent whose number (counting from 1) divides by
    /// this, to see the resending work.
    lose_every: AtomicUsize,
    sent_count: AtomicUsize,
}

/// Keeps the count of requests being answered right while one is, and takes the
/// request out of `answering` when its reply is on its way (or the handler panicked).
struct Answering {
    signal: Arc<UdpSignal>,
    key: (SocketAddr, Id),
}

impl Drop for Answering {
    fn drop(&mut self) {
        self.signal.in_flight.fetch_sub(1, Ordering::Relaxed);
        self.signal
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .answering
            .remove(&self.key);
    }
}

impl UdpSignal {
    /// Sends and receives on `socket` (a clone of the media socket; the session thread
    /// hands over what it reads with [`UdpSignal::receive`]).
    pub fn new(socket: UdpSocket) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State::default()),
            replies: Condvar::new(),
            socket: Mutex::new(socket),
            socket6: Mutex::new(None),
            handler: Mutex::new(None),
            in_flight: AtomicUsize::new(0),
            lose_every: AtomicUsize::new(0),
            sent_count: AtomicUsize::new(0),
        })
    }

    /// Answers requests with `handler` from now on (the node's, the same one its HTTP
    /// server uses). Until one is set, requests are asked to try again shortly.
    pub fn set_handler(&self, handler: Handler) {
        *self.handler.lock().unwrap() = Some(handler);
    }

    /// Uses `socket` from now on: the media moved to a new address. Requests in flight
    /// were sent from the old address; their answers may still find the new one (the
    /// other side answers to the address it saw), else they time out.
    pub fn set_socket(&self, socket: UdpSocket) {
        *self.socket.lock().unwrap() = socket;
    }

    /// Sends to IPv6 addresses on `socket` from now on (a clone of the IPv6 media socket).
    pub fn set_socket6(&self, socket: Option<UdpSocket>) {
        *self.socket6.lock().unwrap() = socket;
    }

    /// For tests: lose every `n`th datagram sent (0: none).
    pub fn lose_every(&self, n: usize) {
        self.lose_every.store(n, Ordering::Relaxed);
    }

    fn send(&self, fragment: &[u8], to: SocketAddr) {
        let n = self.sent_count.fetch_add(1, Ordering::Relaxed) + 1;
        let lose = self.lose_every.load(Ordering::Relaxed);
        if lose != 0 && n.is_multiple_of(lose) {
            return;
        }
        if to.is_ipv6()
            && let Some(s6) = self.socket6.lock().unwrap().as_ref()
        {
            let _ = s6.send_to(fragment, to);
            return;
        }
        let _ = self.socket.lock().unwrap().send_to(fragment, to);
    }

    /// How a [`Sending`] sends: through [`UdpSignal::send`], so a test can lose some.
    fn sender(&self) -> impl Fn(&[u8], SocketAddr) + '_ {
        move |fragment, to| self.send(fragment, to)
    }

    /// Sends `kind` with `body` to the node at `to`, which must know `code`, and waits
    /// for its answer: the status and the JSON body, as the HTTP client gets them. The
    /// first request to an address takes one more round trip (the cookie).
    pub fn call(
        &self,
        to: SocketAddr,
        code: &str,
        kind: &str,
        body: &Value,
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>), SignalError> {
        let message = serde_json::to_vec(&json!({ "k": kind, "c": code, "b": body }))
            .map_err(|e| SignalError::Protocol(e.to_string()))?;
        if message.len() > MAX_REQUEST {
            return Err(SignalError::Protocol("the request is too large".into()));
        }
        let id = new_id();
        let now = Instant::now();
        let deadline = now + timeout;
        // The request goes out only once it is on the list, so an answer that comes
        // straight back finds it.
        let mut state = self.state.lock().unwrap();
        let cookie = state.cookies.get(&to).copied();
        let window = state.window_for(to, now);
        let mut sending = Sending::new(to, request_fragments(id, &message, cookie), now, window);
        sending.advance(&self.sender());
        state.pending.insert(
            id,
            Pending {
                sending,
                reply: None,
                result: None,
            },
        );
        loop {
            let now = Instant::now();
            let Some(p) = state.pending.get_mut(&id) else {
                return Err(SignalError::Unreachable("the request was dropped".into()));
            };
            if let Some(result) = p.result.take() {
                state.pending.remove(&id);
                return result;
            }
            if now >= deadline {
                state.pending.remove(&id);
                return Err(SignalError::Unreachable(format!(
                    "no answer from {to} within {timeout:?}"
                )));
            }
            if now >= p.sending.next_resend && !p.sending.done() {
                p.sending.resend(&self.sender(), now);
            }
            let wait = p
                .sending
                .next_resend
                .min(deadline)
                .saturating_duration_since(now)
                .max(Duration::from_millis(10));
            state = self.replies.wait_timeout(state, wait).unwrap().0;
        }
    }

    /// Takes in a datagram read from the socket, if it is one of these (first byte 64
    /// to 79): true when it was. Requests that arrive whole are answered on a thread of
    /// their own, so this never waits on the handler.
    pub fn receive(self: &Arc<Self>, d: &Datagram) -> bool {
        let Some(&first) = d.contents.first() else {
            return false;
        };
        if !is_signal(first) {
            return false;
        }
        let Some((kind, id, index, count, payload)) = parse(&d.contents) else {
            return true;
        };
        match kind {
            ACK => self.on_ack(d.source, id, index),
            REPLY => self.on_reply(d.source, id, index, count, payload),
            CHALLENGE => self.on_challenge(d.source, id, payload),
            REQUEST => self.on_request(d.source, id, index, count, None, payload),
            REQUEST_WITH_COOKIE if payload.len() >= COOKIE_LEN => {
                let (cookie, payload) = payload.split_at(COOKIE_LEN);
                self.on_request(d.source, id, index, count, Some(cookie), payload);
            }
            _ => {}
        }
        true
    }

    fn on_ack(&self, from: SocketAddr, id: Id, index: usize) {
        let now = Instant::now();
        let mut state = self.state.lock().unwrap();
        if let Some(p) = state.pending.get_mut(&id)
            && p.sending.to == from
        {
            p.sending.ack(index, &self.sender(), now);
            if !p.sending.done() {
                p.sending.advance(&self.sender());
            }
            return;
        }
        let mut learned = None;
        if let Some(s) = state.outgoing.get_mut(&(from, id)) {
            let was_done = s.done();
            s.ack(index, &self.sender(), now);
            if !s.done() {
                s.advance(&self.sender());
            } else if !was_done && s.fragments.len() > WINDOW {
                // A message that filled its window says what the way to there carries.
                learned = Some(s.window as usize);
            }
        }
        if let Some(window) = learned {
            state.windows.insert(from, (window, now));
        }
    }

    /// The other side wants a cookie on our request: keep it for that address and send
    /// the request again with it.
    fn on_challenge(&self, from: SocketAddr, id: Id, payload: &[u8]) {
        let Ok(cookie) = Cookie::try_from(payload) else {
            return;
        };
        let now = Instant::now();
        let mut state = self.state.lock().unwrap();
        let Some(p) = state.pending.get_mut(&id) else {
            return;
        };
        if p.sending.to != from || p.sending.acked_count > 0 {
            return;
        }
        state.cookies.insert(from, cookie);
        let p = state.pending.get_mut(&id).expect("still there");
        for f in &mut p.sending.fragments {
            with_cookie(f, &cookie);
        }
        // Sent again because it now has its cookie, not because anything was lost.
        let (window, threshold) = (p.sending.window, p.sending.threshold);
        p.sending.resend(&self.sender(), now);
        (p.sending.window, p.sending.threshold, p.sending.cut_before) = (window, threshold, 0);
    }

    fn on_reply(&self, from: SocketAddr, id: Id, index: usize, count: usize, payload: &[u8]) {
        let mut state = self.state.lock().unwrap();
        let Some(p) = state.pending.get_mut(&id) else {
            return;
        };
        if p.sending.to != from || count == 0 || count > MAX_FRAGMENTS {
            return;
        }
        // Acknowledged only once it is known to be ours (nothing is reflected to an
        // address that did not ask).
        self.send(&ack(id, index), from);
        let reply = p
            .reply
            .get_or_insert_with(|| Assembly::new(count, MAX_REPLY));
        if reply.parts.len() != count {
            return;
        }
        match reply.take(index, payload) {
            Some(true) => {}
            Some(false) => return,
            None => {
                p.result = Some(Err(SignalError::Protocol("the answer is too large".into())));
                drop(state);
                self.replies.notify_all();
                return;
            }
        }
        let bytes = p.reply.take().expect("just filled").bytes();
        p.result = Some(decode_reply(&bytes));
        drop(state);
        self.replies.notify_all();
    }

    fn on_request(
        self: &Arc<Self>,
        from: SocketAddr,
        id: Id,
        index: usize,
        count: usize,
        cookie: Option<&[u8]>,
        payload: &[u8],
    ) {
        if count == 0 || count > MAX_REQUEST.div_ceil(FRAGMENT) {
            return;
        }
        let now = Instant::now();
        let mut state = self.state.lock().unwrap();
        // First, the sender must have proven it receives at its address: a cookie it
        // shows now, or one it showed lately. Else it gets one, and nothing more.
        let proven =
            state.is_proven(from, now) || cookie.is_some_and(|c| state.prove(from, c, now));
        if !proven {
            let cookie = state.cookie_for(from, now);
            drop(state);
            self.send(&challenge(id, &cookie), from);
            return;
        }
        self.send(&ack(id, index), from);
        // The same request again: the asker did not get our answer. Send it again, all
        // of it if it was all acknowledged before.
        if let Some(s) = state.outgoing.get_mut(&(from, id)) {
            if s.done() {
                s.send_all(&self.sender(), now);
            } else {
                s.resend(&self.sender(), now);
            }
            return;
        }
        // Still being answered: the asker sent it again before the answer was ready.
        if state.answering.contains(&(from, id)) {
            return;
        }
        // One fragment is the whole request.
        if count == 1 {
            if payload.len() > MAX_REQUEST {
                return;
            }
            state.answering.insert((from, id));
            drop(state);
            self.answer(from, id, payload.to_vec());
            return;
        }
        state
            .incoming
            .retain(|_, a| now.duration_since(a.started) < ASSEMBLY_LIMIT);
        if !state.incoming.contains_key(&(from, id)) {
            let from_sender = state.incoming.keys().filter(|(s, _)| *s == from).count();
            if state.incoming.len() >= MAX_ASSEMBLING || from_sender >= MAX_ASSEMBLING_PER_SENDER {
                return;
            }
        }
        let assembly = state
            .incoming
            .entry((from, id))
            .or_insert_with(|| Assembly::new(count, MAX_REQUEST));
        if assembly.parts.len() != count {
            return;
        }
        match assembly.take(index, payload) {
            Some(true) => {}
            Some(false) => return,
            None => {
                state.incoming.remove(&(from, id));
                return;
            }
        }
        let bytes = state
            .incoming
            .remove(&(from, id))
            .expect("just filled")
            .bytes();
        state.answering.insert((from, id));
        drop(state);
        self.answer(from, id, bytes);
    }

    /// Answers a request that arrived whole, on a thread of its own: reading it, the
    /// handler and the reply all happen there, so the media thread never waits.
    fn answer(self: &Arc<Self>, from: SocketAddr, id: Id, bytes: Vec<u8>) {
        if self.in_flight.fetch_add(1, Ordering::Relaxed) >= MAX_IN_FLIGHT {
            self.in_flight.fetch_sub(1, Ordering::Relaxed);
            self.state.lock().unwrap().answering.remove(&(from, id));
            let (status, body) = signal::reply_parts(SignalReply::Refused(Refusal {
                reason: RefusalReason::Busy,
                message: "This node is answering as many requests as it can; try again shortly."
                    .into(),
            }));
            self.reply(from, id, status, &body);
            return;
        }
        let guard = Answering {
            signal: self.clone(),
            key: (from, id),
        };
        let this = self.clone();
        let spawned = thread::Builder::new()
            .name("udp signaling".into())
            .spawn(move || {
                let _guard = guard;
                let handler = this.handler.lock().unwrap().clone();
                let reply = match (decode_request(&bytes), handler) {
                    (Err(message), _) => SignalReply::Refused(Refusal {
                        reason: RefusalReason::BadRequest,
                        message,
                    }),
                    (Ok(_), None) => SignalReply::Refused(Refusal {
                        reason: RefusalReason::Busy,
                        message: "This node is still starting.".into(),
                    }),
                    (Ok(request), Some(handler)) => handler(request, from),
                };
                let (status, body) = signal::reply_parts(reply);
                this.reply(from, id, status, &body);
            });
        if spawned.is_err() {
            // The closure never ran, so its guard was dropped with it, which undid the
            // count and the `answering` entry; the asker will ask again.
            eprintln!("udp signaling: could not start a thread to answer a request");
        }
    }

    /// Starts sending a reply: the first window now, [`UdpSignal::tick`] sending again
    /// what gets lost. The asker proved its address with a cookie, so nothing here can
    /// be aimed at someone else.
    fn reply(&self, to: SocketAddr, id: Id, status: u16, body: &Value) {
        let message = serde_json::to_vec(&json!({ "s": status, "b": body })).unwrap_or_default();
        let message = if message.len() > MAX_REPLY {
            let (status, body) = signal::reply_parts(SignalReply::Refused(Refusal {
                reason: RefusalReason::BadRequest,
                message: "the answer is too large to send this way".into(),
            }));
            serde_json::to_vec(&json!({ "s": status, "b": body })).unwrap_or_default()
        } else {
            message
        };
        let now = Instant::now();
        let mut state = self.state.lock().unwrap();
        if state.outgoing.len() >= MAX_OUTGOING {
            evict_oldest(&mut state.outgoing, |s| s.started);
        }
        let window = state.window_for(to, now);
        let mut sending = Sending::new(to, fragments(REPLY, id, &message), now, window);
        sending.advance(&self.sender());
        state.outgoing.insert((to, id), sending);
    }

    /// Sends again what was not acknowledged and forgets what is finished or given up.
    /// The session thread calls it every so often (about every 100 ms).
    pub fn tick(&self, now: Instant) {
        let mut state = self.state.lock().unwrap();
        state
            .incoming
            .retain(|_, a| now.duration_since(a.started) < ASSEMBLY_LIMIT);
        state
            .challenged
            .retain(|_, (_, at)| now.duration_since(*at) < ASSEMBLY_LIMIT);
        state.windows.retain(|_, (_, at)| now.duration_since(*at) < WINDOW_KEPT);
        let send = self.sender();
        state.outgoing.retain(|_, s| {
            if now.duration_since(s.started) >= REPLY_KEEP {
                return false;
            }
            if !s.done() && now >= s.next_resend {
                s.resend(&send, now);
            }
            true
        });
    }

    /// Sends one small datagram to `to` that means nothing (an acknowledgement of no
    /// message): it keeps our router's mapping toward that address open, so the other
    /// side's datagrams keep getting through to us, whichever way our own traffic to
    /// it goes.
    pub fn knock(&self, to: SocketAddr) {
        self.send(&ack([0; 8], 0), to);
    }

    /// How many requests are being answered right now (for tests).
    pub fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::Relaxed)
    }
}

fn new_id() -> Id {
    let mut id = [0u8; 8];
    getrandom::fill(&mut id).expect("the OS random number generator failed");
    id
}

/// Cuts `message` into datagrams of `kind` with `id`.
fn fragments(kind: u8, id: Id, message: &[u8]) -> Vec<Vec<u8>> {
    let count = message.len().div_ceil(FRAGMENT).max(1);
    (0..count)
        .map(|i| {
            let start = i * FRAGMENT;
            let end = (start + FRAGMENT).min(message.len());
            let mut d = Vec::with_capacity(HEADER + COOKIE_LEN + end - start);
            d.push(kind);
            d.push(VERSION);
            d.extend_from_slice(&id);
            d.extend_from_slice(&(i as u16).to_be_bytes());
            d.extend_from_slice(&(count as u16).to_be_bytes());
            d.extend_from_slice(&message[start..end]);
            d
        })
        .collect()
}

/// A request's datagrams, with `cookie` when the other side gave us one.
fn request_fragments(id: Id, message: &[u8], cookie: Option<Cookie>) -> Vec<Vec<u8>> {
    let mut out = fragments(REQUEST, id, message);
    if let Some(cookie) = cookie {
        for f in &mut out {
            with_cookie(f, &cookie);
        }
    }
    out
}

/// Turns a request datagram into one carrying `cookie` (once).
fn with_cookie(d: &mut Vec<u8>, cookie: &Cookie) {
    if d[0] == REQUEST {
        d[0] = REQUEST_WITH_COOKIE;
        d.splice(HEADER..HEADER, cookie.iter().copied());
    }
}

/// An acknowledgement of fragment `index`. Its count field says `index + 1`, so it
/// passes the same check as a fragment (the number is below the count).
fn ack(id: Id, index: usize) -> Vec<u8> {
    let mut d = Vec::with_capacity(HEADER);
    d.push(ACK);
    d.push(VERSION);
    d.extend_from_slice(&id);
    d.extend_from_slice(&(index as u16).to_be_bytes());
    d.extend_from_slice(&((index as u16).saturating_add(1)).to_be_bytes());
    d
}

/// A challenge for the request `id`: the cookie its sender must show.
fn challenge(id: Id, cookie: &Cookie) -> Vec<u8> {
    let mut d = Vec::with_capacity(HEADER + COOKIE_LEN);
    d.push(CHALLENGE);
    d.push(VERSION);
    d.extend_from_slice(&id);
    d.extend_from_slice(&0u16.to_be_bytes());
    d.extend_from_slice(&1u16.to_be_bytes());
    d.extend_from_slice(cookie);
    d
}

/// The kind, ID, fragment number, count and payload of a datagram, if it is well formed
/// (a payload no longer than a fragment may be).
pub(crate) fn parse(d: &[u8]) -> Option<(u8, Id, usize, usize, &[u8])> {
    if d.len() < HEADER || d[1] != VERSION {
        return None;
    }
    let id: Id = d[2..10].try_into().ok()?;
    let index = u16::from_be_bytes([d[10], d[11]]) as usize;
    let count = u16::from_be_bytes([d[12], d[13]]) as usize;
    if count == 0 || index >= count {
        return None;
    }
    let payload = &d[HEADER..];
    if payload.len() > FRAGMENT + COOKIE_LEN {
        return None;
    }
    Some((d[0], id, index, count, payload))
}

/// The request in an assembled message: its kind, code and body as JSON.
pub(crate) fn decode_request(bytes: &[u8]) -> Result<SignalRequest, String> {
    let v: Value = serde_json::from_slice(bytes).map_err(|e| format!("malformed request: {e}"))?;
    let kind = v["k"].as_str().ok_or("a request without a kind")?;
    let code = v["c"].as_str().unwrap_or("");
    signal::relayed(kind, v["b"].clone(), code)
}

/// The status and JSON body in an assembled reply.
pub(crate) fn decode_reply(bytes: &[u8]) -> Result<(u16, Vec<u8>), SignalError> {
    let v: Value =
        serde_json::from_slice(bytes).map_err(|e| SignalError::Protocol(e.to_string()))?;
    let status = v["s"]
        .as_u64()
        .ok_or_else(|| SignalError::Protocol("a reply without a status".into()))?
        as u16;
    let body = serde_json::to_vec(&v["b"]).map_err(|e| SignalError::Protocol(e.to_string()))?;
    Ok((status, body))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use aw_proto::node::{Blob, NodeAsk};

    use super::*;

    /// A socket read on its own thread that hands everything to `signal`, like the
    /// session thread does.
    fn pump(socket: &UdpSocket, signal: Arc<UdpSignal>, stop: Arc<AtomicBool>) {
        let socket = socket.try_clone().unwrap();
        crate::rtc::spawn_reader(socket, stop, "test pump", move |d| {
            signal.receive(&d);
            true
        })
        .unwrap();
    }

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
        let stop = Arc::new(AtomicBool::new(false));
        pump(&a, sa.clone(), stop.clone());
        pump(&b, sb.clone(), stop.clone());
        (sa, a_addr, sb, b_addr, stop)
    }

    /// Answers `node` with the asker's own ID echoed, and `bite` with a big blob.
    fn echo_handler(size: usize) -> Handler {
        Arc::new(move |request, from| match request {
            SignalRequest::Node(ask) => SignalReply::Peer(json!({
                "from": ask.from, "code": ask.code, "ip": from.ip().to_string()
            })),
            SignalRequest::Bite(_) => SignalReply::Blob(Blob::new("audio/ogg", &vec![7u8; size])),
            _ => SignalReply::Done,
        })
    }

    /// Runs `tick` on both ends every 20 ms while the test goes.
    fn ticking(signals: Vec<Arc<UdpSignal>>, stop: Arc<AtomicBool>) {
        thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                for s in &signals {
                    s.tick(Instant::now());
                }
                thread::sleep(Duration::from_millis(20));
            }
        });
    }

    #[test]
    fn a_small_request_is_answered_and_the_second_needs_no_cookie_round() {
        let (sa, _a_addr, sb, b_addr, stop) = pair();
        sb.set_handler(echo_handler(0));
        ticking(vec![sa.clone(), sb.clone()], stop.clone());
        let ask = json!({ "code": "K7Q4MZ", "from": "0123456789abcdef" });
        let (status, body) = sa
            .call(b_addr, "K7Q4MZ", "node", &ask, Duration::from_secs(2))
            .unwrap();
        assert_eq!(status, 200);
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["from"], "0123456789abcdef");
        assert_eq!(v["ip"], "127.0.0.1");
        // The first call took the cookie round; the second carries the cookie.
        let before = sb.sent_count.load(Ordering::Relaxed);
        sa.call(b_addr, "K7Q4MZ", "node", &ask, Duration::from_secs(2))
            .unwrap();
        let sent = sb.sent_count.load(Ordering::Relaxed) - before;
        assert_eq!(sent, 2, "an acknowledgement and the reply, no challenge");
        assert!(sa.state.lock().unwrap().cookies.contains_key(&b_addr));
        stop.store(true, Ordering::Relaxed);
    }

    #[test]
    fn big_messages_arrive_whole_even_when_datagrams_get_lost() {
        let (sa, _a_addr, sb, b_addr, stop) = pair();
        // A 300 KB bite: about 350 reply fragments, with every 7th datagram lost on
        // both sides (requests, replies, acknowledgements and challenges alike).
        sb.set_handler(echo_handler(300 * 1024));
        sa.lose_every(7);
        sb.lose_every(7);
        ticking(vec![sa.clone(), sb.clone()], stop.clone());
        let ask = json!({ "code": "K7Q4MZ", "id": "Chris_000" });
        let started = Instant::now();
        let (status, body) = sa
            .call(b_addr, "K7Q4MZ", "bite", &ask, Duration::from_secs(20))
            .unwrap();
        assert_eq!(status, 200);
        let blob: Blob = serde_json::from_slice(&body).unwrap();
        assert_eq!(blob.bytes().unwrap(), vec![7u8; 300 * 1024]);
        println!("300 KB with losses in {:?}", started.elapsed());
        // A big request the other way too.
        let big =
            json!({ "code": "K7Q4MZ", "from": "0123456789abcdef", "pad": "x".repeat(200_000) });
        let (status, _) = sa
            .call(b_addr, "K7Q4MZ", "node", &big, Duration::from_secs(20))
            .unwrap();
        assert_eq!(status, 200);
        stop.store(true, Ordering::Relaxed);
    }

    /// Like `pump`, with everything arriving `delay` late: a way across the internet.
    fn slow_pump(socket: &UdpSocket, signal: Arc<UdpSignal>, stop: Arc<AtomicBool>, delay: Duration) {
        let socket = socket.try_clone().unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<Datagram>();
        thread::spawn(move || {
            for d in rx {
                if let Some(left) = (d.at + delay).checked_duration_since(Instant::now()) {
                    thread::sleep(left);
                }
                signal.receive(&d);
            }
        });
        crate::rtc::spawn_reader(socket, stop, "test pump", move |d| tx.send(d).is_ok()).unwrap();
    }

    #[test]
    fn pieces_of_a_file_go_faster_than_one_small_window_a_round_trip() {
        // 20 ms each way. A 256 KB piece is about 300 fragments: at 32 a round trip
        // that was ten round trips a piece, 1.6 s for four of them.
        let a = UdpSocket::bind("127.0.0.1:0").unwrap();
        let b = UdpSocket::bind("127.0.0.1:0").unwrap();
        let b_addr = b.local_addr().unwrap();
        let sa = UdpSignal::new(a.try_clone().unwrap());
        let sb = UdpSignal::new(b.try_clone().unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        slow_pump(&a, sa.clone(), stop.clone(), Duration::from_millis(20));
        slow_pump(&b, sb.clone(), stop.clone(), Duration::from_millis(20));
        sb.set_handler(echo_handler(256 * 1024));
        ticking(vec![sa.clone(), sb.clone()], stop.clone());
        let ask = json!({ "code": "K7Q4MZ", "id": "Chris_000" });
        // The cookie round is not what is measured.
        sa.call(b_addr, "K7Q4MZ", "bite", &ask, Duration::from_secs(20)).unwrap();
        let started = Instant::now();
        for _ in 0..4 {
            let (status, body) = sa.call(b_addr, "K7Q4MZ", "bite", &ask, Duration::from_secs(20)).unwrap();
            assert_eq!(status, 200);
            let blob: Blob = serde_json::from_slice(&body).unwrap();
            assert_eq!(blob.bytes().unwrap().len(), 256 * 1024);
        }
        let took = started.elapsed();
        println!("four 256 KB pieces at a 40 ms round trip in {took:?}");
        assert!(took < Duration::from_millis(1300), "{took:?}");
        stop.store(true, Ordering::Relaxed);
    }

    #[test]
    fn nobody_there_times_out_and_a_refusal_comes_back_as_one() {
        let (sa, _a_addr, sb, b_addr, stop) = pair();
        ticking(vec![sa.clone(), sb.clone()], stop.clone());
        let nowhere: SocketAddr = "127.0.0.1:9".parse().unwrap();
        let started = Instant::now();
        let err = sa
            .call(
                nowhere,
                "K7Q4MZ",
                "node",
                &json!({}),
                Duration::from_millis(600),
            )
            .unwrap_err();
        assert!(matches!(err, SignalError::Unreachable(_)), "{err}");
        assert!(started.elapsed() < Duration::from_secs(2));
        // Without a handler the other side says it is still starting (a refusal).
        let (status, body) = sa
            .call(
                b_addr,
                "K7Q4MZ",
                "node",
                &json!({ "code": "K7Q4MZ" }),
                Duration::from_secs(2),
            )
            .unwrap();
        let err = signal::decode::<NodeAsk>(status, &body).unwrap_err();
        assert!(matches!(err, SignalError::Refused(r) if r.reason == RefusalReason::Busy));
        stop.store(true, Ordering::Relaxed);
    }

    /// A datagram with a made-up return address: one small answer, nothing kept.
    #[test]
    fn a_stranger_gets_one_cookie_and_nothing_else() {
        let (sa, _a_addr, sb, b_addr, stop) = pair();
        sb.set_handler(echo_handler(100 * 1024));
        ticking(vec![sa.clone(), sb.clone()], stop.clone());
        // Straight to B's socket, from a plain socket that never answers challenges:
        // a complete one-fragment request for a 100 KB bite, sent three times, and a
        // two-fragment request that never completes.
        let raw = UdpSocket::bind("127.0.0.1:0").unwrap();
        raw.set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        let message = serde_json::to_vec(
            &json!({ "k": "bite", "c": "K7Q4MZ", "b": { "code": "K7Q4MZ", "id": "x" } }),
        )
        .unwrap();
        let request = &fragments(REQUEST, [9; 8], &message)[0];
        let half = &fragments(REQUEST, [8; 8], &vec![b'x'; 2000])[0];
        let before = sb.sent_count.load(Ordering::Relaxed);
        for _ in 0..3 {
            raw.send_to(request, b_addr).unwrap();
            raw.send_to(half, b_addr).unwrap();
        }
        let mut got = Vec::new();
        let mut buf = [0u8; 2048];
        while let Ok((n, _)) = raw.recv_from(&mut buf) {
            got.push(buf[..n].to_vec());
        }
        thread::sleep(Duration::from_millis(600));
        assert_eq!(got.len(), 6, "one challenge per datagram, no more");
        assert!(
            got.iter()
                .all(|d| d[0] == CHALLENGE && d.len() == HEADER + COOKIE_LEN)
        );
        assert!(
            got.iter().all(|d| d.len() <= request.len()),
            "no amplification"
        );
        assert_eq!(sb.sent_count.load(Ordering::Relaxed) - before, 6);
        {
            let state = sb.state.lock().unwrap();
            assert!(
                state.incoming.is_empty(),
                "nothing assembled for a stranger"
            );
            assert!(state.outgoing.is_empty(), "nothing answered for a stranger");
            assert_eq!(
                state.challenged.len(),
                1,
                "one cookie out, for that address"
            );
        }
        assert_eq!(sb.in_flight(), 0);
        // While a real asker, which answers the challenge, is served.
        let (status, _) = sa
            .call(
                b_addr,
                "K7Q4MZ",
                "bite",
                &json!({ "code": "K7Q4MZ", "id": "x" }),
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(status, 200);
        stop.store(true, Ordering::Relaxed);
    }

    /// A node with both kinds of socket reaches an IPv6-only node on the right one.
    #[test]
    fn requests_to_an_ipv6_address_go_out_on_the_ipv6_socket() {
        let Ok(b6) = UdpSocket::bind("[::1]:0") else {
            println!("no IPv6 loopback here; skipped");
            return;
        };
        let a4 = UdpSocket::bind("127.0.0.1:0").unwrap();
        let a6 = UdpSocket::bind("[::1]:0").unwrap();
        let b_addr = b6.local_addr().unwrap();
        let sa = UdpSignal::new(a4.try_clone().unwrap());
        sa.set_socket6(Some(a6.try_clone().unwrap()));
        let sb = UdpSignal::new(b6.try_clone().unwrap());
        sb.set_handler(echo_handler(0));
        let stop = Arc::new(AtomicBool::new(false));
        pump(&a4, sa.clone(), stop.clone());
        pump(&a6, sa.clone(), stop.clone());
        pump(&b6, sb.clone(), stop.clone());
        ticking(vec![sa.clone(), sb.clone()], stop.clone());
        let ask = json!({ "code": "K7Q4MZ", "from": "0123456789abcdef" });
        let (status, body) = sa
            .call(b_addr, "K7Q4MZ", "node", &ask, Duration::from_secs(2))
            .unwrap();
        assert_eq!(status, 200);
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["ip"], "::1");
        stop.store(true, Ordering::Relaxed);
    }

    #[test]
    fn media_and_stun_are_not_mistaken_for_signaling() {
        assert!(!is_signal(0));
        assert!(!is_signal(1));
        assert!(!is_signal(22));
        assert!(!is_signal(128));
        assert!(!is_signal(200));
        assert!(is_signal(64));
        assert!(is_signal(79));
        assert!(parse(&[REQUEST, VERSION, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]).is_none());
        assert!(parse(&[REQUEST, VERSION, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1]).is_none());
        let f = fragments(REQUEST, [1; 8], b"hello");
        assert_eq!(f.len(), 1);
        let (kind, id, index, count, payload) = parse(&f[0]).unwrap();
        assert_eq!(
            (kind, id, index, count, payload),
            (REQUEST, [1; 8], 0, 1, &b"hello"[..])
        );
        // Too long a payload is not a fragment.
        let mut long = f[0].clone();
        long.extend(vec![0u8; FRAGMENT + COOKIE_LEN]);
        assert!(parse(&long).is_none());
        // A cookie goes in once.
        let mut d = f[0].clone();
        with_cookie(&mut d, &[5; COOKIE_LEN]);
        with_cookie(&mut d, &[6; COOKIE_LEN]);
        assert_eq!(d[0], REQUEST_WITH_COOKIE);
        assert_eq!(d.len(), HEADER + COOKIE_LEN + 5);
        assert_eq!(&d[HEADER..HEADER + COOKIE_LEN], &[5; COOKIE_LEN]);
    }
}
