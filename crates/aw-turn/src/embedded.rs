//! A TURN relay embedded in the app. Its control traffic (Allocate, Refresh,
//! CreatePermission, Send indications, plain STUN binding requests) arrives on a socket
//! someone else owns and reads: the media socket, which carries WebRTC media and the
//! app's own signaling too. Whoever reads it hands the relay each datagram
//! ([`Relay::handle`]), and the relay says whether that was for it. The relayed
//! addresses come from a pool of sockets bound beforehand, so a router can be told to
//! forward them, one allocation per socket.
//!
//! Compared with [`crate::server`]: no socket of its own, a fixed pool instead of a fresh
//! socket per allocation, and a cap on the bytes relayed per second, since this relay
//! shares the host's connection with the stream itself.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::auth::{self, Authenticator, MAX_PERMISSIONS, PERMISSION_LIFETIME};
use crate::message::{self, Class, Message};
use crate::server::PeerPolicy;

/// How many seconds [`Usage::rate`] looks back over.
const RATE_WINDOW: u64 = 5;

#[derive(Debug, Clone)]
pub struct Config {
    /// Signs the time-limited credentials (as `RelayConfig::secret`).
    pub secret: Vec<u8>,
    pub realm: String,
    /// The address the control socket is reached at from the internet (what clients
    /// send Allocate to). Given out in XOR-MAPPED-ADDRESS is the client's own address,
    /// not this; this is used to refuse Send indications aimed at ourselves.
    pub control: SocketAddr,
    /// Whom the relay sends to on a client's behalf.
    pub peers: PeerPolicy,
    /// All relayed bytes (both directions, over all allocations) per second; None: no
    /// cap.
    pub cap_bytes_per_second: Option<u64>,
}

/// One pool socket and the address peers reach it at (the forwarded public address, or
/// the socket's own address when there is no router).
pub struct PoolPort {
    pub socket: UdpSocket,
    pub reached_at: SocketAddr,
}

/// One allocation, as seen by whoever shows the relay's users.
#[derive(Debug, Clone, PartialEq)]
pub struct Usage {
    /// The `tag` part of the username (`<expiry>:<tag>`), e.g. a friend's node id.
    pub tag: String,
    pub client: SocketAddr,
    pub relayed: SocketAddr,
    /// Bytes relayed for it so far, both directions.
    pub bytes: u64,
    /// Over roughly the last 5 seconds, bytes per second.
    pub rate: f64,
    pub expires_in: Duration,
}

/// A running embedded relay. Dropping it stops the pool readers and forgets the
/// allocations.
pub struct Relay {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

struct Shared {
    config: Config,
    control: UdpSocket,
    auth: Authenticator,
    ports: Vec<Port>,
    /// The control socket and every pool port, as peers reach them and as bound: the
    /// relay never sends to any of these on a client's behalf.
    own: Vec<SocketAddr>,
    own_ips: Vec<IpAddr>,
    state: Mutex<State>,
    /// Datagrams the cap could not cover, both directions.
    dropped: AtomicU64,
    stop: AtomicBool,
}

struct Port {
    socket: UdpSocket,
    reached_at: SocketAddr,
}

struct State {
    /// By the client's address.
    allocations: HashMap<SocketAddr, Allocation>,
    /// The client each pool port is allocated to, by the port's index.
    by_port: Vec<Option<SocketAddr>>,
    bucket: Bucket,
    /// When the challenge table was last swept.
    swept: Instant,
}

struct Allocation {
    username: String,
    /// Its pool port's index.
    port: usize,
    expires: Instant,
    permissions: HashMap<IpAddr, Instant>,
    bytes: u64,
    window: Window,
}

impl Relay {
    /// `control` is a clone of the control socket, used only to send Data indications and
    /// replies to clients (whoever owns the socket reads it and calls [`Relay::handle`]).
    /// Each pool socket gets a reader thread for the life of the relay.
    pub fn start(config: Config, control: UdpSocket, pool: Vec<PoolPort>) -> io::Result<Self> {
        let mut ports = Vec::with_capacity(pool.len());
        let mut own = vec![config.control, control.local_addr()?];
        for p in pool {
            p.socket
                .set_read_timeout(Some(Duration::from_millis(250)))?;
            own.push(p.reached_at);
            own.push(p.socket.local_addr()?);
            ports.push(Port {
                socket: p.socket,
                reached_at: p.reached_at,
            });
        }
        let mut own_ips: Vec<IpAddr> = own.iter().map(|a| a.ip()).collect();
        own_ips.sort();
        own_ips.dedup();
        let now = Instant::now();
        let shared = Arc::new(Shared {
            auth: Authenticator::new(config.secret.clone(), config.realm.clone()),
            state: Mutex::new(State {
                allocations: HashMap::new(),
                by_port: vec![None; ports.len()],
                bucket: Bucket::new(config.cap_bytes_per_second, now),
                swept: now,
            }),
            config,
            control,
            ports,
            own,
            own_ips,
            dropped: AtomicU64::new(0),
            stop: AtomicBool::new(false),
        });
        // Threads already started are stopped by Drop should a later one fail to start.
        let mut relay = Self {
            shared,
            threads: Vec::new(),
        };
        for index in 0..relay.shared.ports.len() {
            let shared = relay.shared.clone();
            let thread = thread::Builder::new()
                .name(format!("relay pool {index}"))
                .spawn(move || read_pool_port(&shared, index))?;
            relay.threads.push(thread);
        }
        Ok(relay)
    }

    /// A datagram that arrived on the control socket. True when it was a message for the
    /// relay, now dealt with (a reply, if any, was sent on the control socket); false
    /// when it is not the relay's and the caller goes on to the socket's other users.
    /// The relay's are: an Allocate, Refresh or CreatePermission request, a Send
    /// indication, and a binding request without a USERNAME (plain STUN, answered with
    /// the sender's address). A binding request with a USERNAME is an ICE check for
    /// someone else's session.
    pub fn handle(&self, from: SocketAddr, raw: &[u8]) -> bool {
        self.shared.sweep(Instant::now());
        let Some(m) = Message::decode(raw) else {
            return false;
        };
        let reply = match (m.method, m.class) {
            (message::BINDING, Class::Request) if m.get(message::USERNAME).is_none() => Some(
                m.reply(Class::Success)
                    .with_address(message::XOR_MAPPED_ADDRESS, from)
                    .encode(None, true),
            ),
            (message::SEND, Class::Indication) => {
                relay_out(&self.shared, from, &m);
                None
            }
            (message::ALLOCATE | message::REFRESH | message::CREATE_PERMISSION, Class::Request) => {
                answer(&self.shared, from, raw, &m)
            }
            _ => return false,
        };
        if let Some(reply) = reply {
            let _ = self.shared.control.send_to(&reply, from);
        }
        true
    }

    /// Current users: one per allocation.
    pub fn users(&self) -> Vec<Usage> {
        let now = Instant::now();
        let state = self.shared.state.lock().unwrap();
        state
            .allocations
            .iter()
            .map(|(client, a)| Usage {
                tag: a
                    .username
                    .split_once(':')
                    .map_or(a.username.as_str(), |(_, tag)| tag)
                    .to_string(),
                client: *client,
                relayed: self.shared.ports[a.port].reached_at,
                bytes: a.bytes,
                rate: a.window.rate(now),
                expires_in: a.expires.saturating_duration_since(now),
            })
            .collect()
    }

    pub fn allocations(&self) -> usize {
        self.shared.state.lock().unwrap().allocations.len()
    }

    /// Datagrams dropped so far because the cap could not cover them, both directions.
    pub fn dropped(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }

    /// Changes the cap on the fly.
    pub fn set_cap(&self, cap_bytes_per_second: Option<u64>) {
        self.shared
            .state
            .lock()
            .unwrap()
            .bucket
            .set_cap(cap_bytes_per_second, Instant::now());
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        let mut state = self.shared.state.lock().unwrap();
        state.allocations.clear();
        state.by_port.fill(None);
    }
}

impl Shared {
    /// Frees the pool ports of expired allocations, and now and then forgets old
    /// challenge windows. Called wherever the relay does work, since nothing ticks it.
    fn sweep(&self, now: Instant) {
        let mut state = self.state.lock().unwrap();
        state.expire(now);
        if now.duration_since(state.swept) >= Duration::from_secs(1) {
            state.swept = now;
            self.auth.sweep(now);
        }
    }

    /// Whether this relay may send to `ip` on a client's behalf: see [`PeerPolicy`].
    fn peer_allowed(&self, ip: IpAddr) -> bool {
        self.config.peers.allows(ip, &self.own_ips)
    }
}

impl State {
    fn expire(&mut self, now: Instant) {
        let by_port = &mut self.by_port;
        self.allocations.retain(|_, a| {
            let live = a.expires > now;
            if !live {
                by_port[a.port] = None;
            }
            live
        });
    }

    /// Gives up `client`'s allocation and its pool port.
    fn release(&mut self, client: SocketAddr) {
        if let Some(a) = self.allocations.remove(&client) {
            self.by_port[a.port] = None;
        }
    }

    /// Charges `n` relayed bytes to the cap and to `client`'s allocation. False, with
    /// nothing charged, when the cap cannot cover them: the datagram is dropped.
    fn account(&mut self, client: SocketAddr, n: u64, now: Instant) -> bool {
        if !self.bucket.take(n, now) {
            return false;
        }
        if let Some(a) = self.allocations.get_mut(&client) {
            a.bytes += n;
            a.window.add(n, now);
        }
        true
    }
}

/// A client's Send indication: the data leaves from its pool port to the peer, if the
/// peer has a permission, is one this relay may send to at all, and is not the relay
/// itself.
fn relay_out(shared: &Shared, from: SocketAddr, m: &Message) {
    let (Some(peer), Some(data)) = (
        m.address(message::XOR_PEER_ADDRESS),
        m.get(message::DATA_ATTR),
    ) else {
        return;
    };
    if shared.own.contains(&peer) || !shared.peer_allowed(peer.ip()) {
        return;
    }
    let now = Instant::now();
    let mut state = shared.state.lock().unwrap();
    let Some(a) = state.allocations.get(&from) else {
        return;
    };
    if !auth::permitted(&a.permissions, peer.ip(), now) {
        return;
    }
    let port = a.port;
    if !state.account(from, data.len() as u64, now) {
        shared.dropped.fetch_add(1, Ordering::Relaxed);
        return;
    }
    drop(state);
    let _ = shared.ports[port].socket.send_to(data, peer);
}

/// Answers an authenticated request, or asks for credentials. None: no answer at all,
/// for a sender that has been asked for credentials too often lately.
fn answer(shared: &Shared, from: SocketAddr, raw: &[u8], m: &Message) -> Option<Vec<u8>> {
    let (username, key) = match shared.auth.authenticate(from, raw, m) {
        Ok(found) => found,
        Err(reply) => return reply,
    };
    let signed = |reply: Message| Some(reply.encode(Some(&key), true));
    let error = |code: u16, reason: &str| signed(m.reply(Class::Error).with_error(code, reason));
    let now = Instant::now();
    let mut state = shared.state.lock().unwrap();
    if let Some(a) = state.allocations.get(&from)
        && a.username != username
    {
        return error(441, "Wrong Credentials");
    }
    match m.method {
        message::ALLOCATE => {
            // The same client asking again (wrong credentials were turned away above):
            // its answer was lost on the way, or it started again on the same port. It
            // has its allocation: it is told so again, rather than locked out until the
            // allocation runs out.
            if let Some(a) = state.allocations.get_mut(&from) {
                let lifetime = auth::lifetime_of(m);
                a.expires = now + Duration::from_secs(lifetime as u64);
                let relayed = shared.ports[a.port].reached_at;
                return signed(
                    m.reply(Class::Success)
                        .with_address(message::XOR_RELAYED_ADDRESS, relayed)
                        .with_address(message::XOR_MAPPED_ADDRESS, from)
                        .with(message::LIFETIME, lifetime.to_be_bytes().to_vec()),
                );
            }
            if m.get(message::REQUESTED_TRANSPORT).and_then(|v| v.first())
                != Some(&message::TRANSPORT_UDP)
            {
                return error(442, "Unsupported Transport Protocol");
            }
            let Some(port) = state.by_port.iter().position(Option::is_none) else {
                return error(486, "Allocation Quota Reached");
            };
            let lifetime = auth::lifetime_of(m);
            state.by_port[port] = Some(from);
            state.allocations.insert(
                from,
                Allocation {
                    username,
                    port,
                    expires: now + Duration::from_secs(lifetime as u64),
                    permissions: HashMap::new(),
                    bytes: 0,
                    window: Window::new(now),
                },
            );
            signed(
                m.reply(Class::Success)
                    .with_address(message::XOR_RELAYED_ADDRESS, shared.ports[port].reached_at)
                    .with_address(message::XOR_MAPPED_ADDRESS, from)
                    .with(message::LIFETIME, lifetime.to_be_bytes().to_vec()),
            )
        }
        message::REFRESH => {
            if !state.allocations.contains_key(&from) {
                return error(437, "Allocation Mismatch");
            }
            let lifetime = match m.u32(message::LIFETIME) {
                Some(0) => 0,
                _ => auth::lifetime_of(m),
            };
            if lifetime == 0 {
                state.release(from);
            } else if let Some(a) = state.allocations.get_mut(&from) {
                a.expires = now + Duration::from_secs(lifetime as u64);
            }
            signed(
                m.reply(Class::Success)
                    .with(message::LIFETIME, lifetime.to_be_bytes().to_vec()),
            )
        }
        _ => {
            let peers = auth::peer_addresses(m);
            if peers.is_empty() {
                return error(400, "Bad Request");
            }
            // One peer the relay must not send to refuses the whole request (RFC 8656,
            // section 9.2), so the client knows none of them was permitted.
            if peers.iter().any(|ip| !shared.peer_allowed(*ip)) {
                return error(403, "Forbidden IP");
            }
            let Some(a) = state.allocations.get_mut(&from) else {
                return error(437, "Allocation Mismatch");
            };
            // Ones that ran out go, and there is a most: a client cannot make the relay
            // remember peers without end.
            a.permissions.retain(|_, until| *until > now);
            let new = peers
                .iter()
                .filter(|ip| !a.permissions.contains_key(ip))
                .count();
            if a.permissions.len() + new > MAX_PERMISSIONS {
                return error(508, "Insufficient Capacity");
            }
            for ip in peers {
                a.permissions.insert(ip, now + PERMISSION_LIFETIME);
            }
            signed(m.reply(Class::Success))
        }
    }
}

/// Passes what peers with a permission send to pool port `index` on to the client it is
/// allocated to, as a Data indication over the control socket.
fn read_pool_port(shared: &Shared, index: usize) {
    let port = &shared.ports[index];
    let mut buf = vec![0u8; 2048];
    while !shared.stop.load(Ordering::Relaxed) {
        let Ok((n, peer)) = port.socket.recv_from(&mut buf) else {
            shared.sweep(Instant::now());
            continue;
        };
        let now = Instant::now();
        let mut state = shared.state.lock().unwrap();
        state.expire(now);
        let Some(client) = state.by_port[index] else {
            continue;
        };
        let permitted = state
            .allocations
            .get(&client)
            .is_some_and(|a| auth::permitted(&a.permissions, peer.ip(), now));
        if !permitted {
            continue;
        }
        if !state.account(client, n as u64, now) {
            shared.dropped.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        drop(state);
        let _ = shared
            .control
            .send_to(&auth::data_indication(peer, &buf[..n]), client);
    }
}

/// The cap on relayed bytes: a token bucket holding one second's worth, refilled as
/// time passes. A datagram it cannot cover whole is dropped rather than delayed.
struct Bucket {
    cap: Option<u64>,
    tokens: f64,
    filled: Instant,
}

impl Bucket {
    fn new(cap: Option<u64>, now: Instant) -> Self {
        Self {
            cap,
            tokens: cap.unwrap_or(0) as f64,
            filled: now,
        }
    }

    fn set_cap(&mut self, cap: Option<u64>, now: Instant) {
        self.cap = cap;
        self.tokens = cap.unwrap_or(0) as f64;
        self.filled = now;
    }

    /// Takes `n` bytes' worth if there is that much; false, and nothing taken, if not.
    fn take(&mut self, n: u64, now: Instant) -> bool {
        let Some(cap) = self.cap else {
            return true;
        };
        let cap = cap as f64;
        let refill = now.duration_since(self.filled).as_secs_f64() * cap;
        self.tokens = (self.tokens + refill).min(cap);
        self.filled = now;
        if self.tokens < n as f64 {
            return false;
        }
        self.tokens -= n as f64;
        true
    }
}

/// Bytes relayed in each of the last [`RATE_WINDOW`] seconds, for [`Usage::rate`]: one
/// slot per second, reused once it is older than the window.
struct Window {
    since: Instant,
    /// Which second (counted from `since`) each slot holds, and its bytes.
    slots: [(u64, u64); RATE_WINDOW as usize],
}

impl Window {
    fn new(now: Instant) -> Self {
        Self {
            since: now,
            slots: [(0, 0); RATE_WINDOW as usize],
        }
    }

    fn add(&mut self, n: u64, now: Instant) {
        let second = now.duration_since(self.since).as_secs();
        let slot = &mut self.slots[(second % RATE_WINDOW) as usize];
        if slot.0 != second {
            *slot = (second, 0);
        }
        slot.1 += n;
    }

    /// Bytes per second over the window.
    fn rate(&self, now: Instant) -> f64 {
        let second = now.duration_since(self.since).as_secs();
        let bytes: u64 = self
            .slots
            .iter()
            .filter(|(s, _)| second.saturating_sub(*s) < RATE_WINDOW)
            .map(|(_, b)| b)
            .sum();
        bytes as f64 / RATE_WINDOW as f64
    }
}
