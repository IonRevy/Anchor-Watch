//! A small TURN relay server: enough of RFC 8656 for Anchor Watch and other clients that
//! use Send and Data indications. Each allocation gets a UDP socket of its own (the
//! relayed address); what peers with a permission send there goes to the client, and
//! what the client sends to a peer leaves from there. It also answers plain STUN binding
//! requests, so it can be the STUN server too.
//!
//! Requests are signed with time-limited credentials (see the crate docs), checked
//! against the shared secret; nothing is relayed for anyone else.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::auth::{self, Authenticator, MAX_PERMISSIONS, PERMISSION_LIFETIME};
use crate::message::{self, Class, Message};

#[derive(Debug, Clone)]
pub struct RelayConfig {
    pub listen: SocketAddr,
    /// The address the relay is reached at, given out in relayed addresses. Whom the
    /// relay sends to is decided by `peers`, not by this address.
    pub public_ip: IpAddr,
    /// Whom the relay sends to on a client's behalf.
    pub peers: PeerPolicy,
    pub realm: String,
    /// Signs the time-limited credentials.
    pub secret: Vec<u8>,
    pub max_allocations: usize,
}

/// Whom a relay may send to. The policy is set explicitly rather than inferred from the
/// relay's address: a LAN relay or a friend's relay can sit on a PC whose interface has
/// an address on the internet and still be meant for the peers next to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerPolicy {
    /// Only addresses on the internet, never the relay's own (`public_ip`, the listen
    /// address), its network or other local addresses: otherwise anyone with credentials
    /// could use the relay to reach services next to it. For a relay on the internet.
    InternetOnly,
    /// Every peer. For a relay serving its own LAN, a friend's relay that also relays
    /// among local friends, and tests on one PC.
    Any,
}

impl PeerPolicy {
    /// Whether a relay with this policy may send to `ip` on a client's behalf. `own` are
    /// the relay's own addresses, which a relay on the internet never sends to.
    pub fn allows(self, ip: IpAddr, own: &[IpAddr]) -> bool {
        match self {
            PeerPolicy::Any => true,
            PeerPolicy::InternetOnly => is_public(ip) && !own.contains(&ip),
        }
    }
}

/// A running relay. Dropping it stops it.
pub struct RelayServer {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    pub address: SocketAddr,
}

struct Shared {
    socket: UdpSocket,
    config: RelayConfig,
    auth: Authenticator,
    allocations: Mutex<HashMap<SocketAddr, Allocation>>,
    stop: AtomicBool,
}

struct Allocation {
    username: String,
    relay: Arc<UdpSocket>,
    expires: Instant,
    permissions: Arc<Mutex<HashMap<IpAddr, Instant>>>,
    alive: Arc<AtomicBool>,
}

impl Drop for Allocation {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
    }
}

impl RelayServer {
    pub fn start(config: RelayConfig) -> io::Result<Self> {
        let socket = UdpSocket::bind(config.listen)?;
        socket.set_read_timeout(Some(Duration::from_millis(250)))?;
        let address = socket.local_addr()?;
        let shared = Arc::new(Shared {
            socket,
            auth: Authenticator::new(config.secret.clone(), config.realm.clone()),
            config,
            allocations: Mutex::new(HashMap::new()),
            stop: AtomicBool::new(false),
        });
        let thread = {
            let shared = shared.clone();
            thread::Builder::new()
                .name("relay".into())
                .spawn(move || serve(&shared))?
        };
        Ok(Self {
            shared,
            thread: Some(thread),
            address,
        })
    }

    pub fn allocations(&self) -> usize {
        self.shared.allocations.lock().unwrap().len()
    }
}

impl Drop for RelayServer {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        self.shared.allocations.lock().unwrap().clear();
    }
}

fn serve(shared: &Arc<Shared>) {
    let mut buf = vec![0u8; 4096];
    let mut swept = Instant::now();
    while !shared.stop.load(Ordering::Relaxed) {
        if swept.elapsed() > Duration::from_secs(1) {
            swept = Instant::now();
            let now = Instant::now();
            shared
                .allocations
                .lock()
                .unwrap()
                .retain(|_, a| a.expires > now);
            shared.auth.sweep(now);
        }
        let Ok((n, from)) = shared.socket.recv_from(&mut buf) else {
            continue;
        };
        let raw = &buf[..n];
        let Some(m) = Message::decode(raw) else {
            continue;
        };
        let reply = match (m.method, m.class) {
            (message::BINDING, Class::Request) => Some(
                m.reply(Class::Success)
                    .with_address(message::XOR_MAPPED_ADDRESS, from)
                    .encode(None, true),
            ),
            (message::SEND, Class::Indication) => {
                relay_out(shared, from, &m);
                None
            }
            (message::ALLOCATE | message::REFRESH | message::CREATE_PERMISSION, Class::Request) => {
                answer(shared, from, raw, &m)
            }
            _ => None,
        };
        if let Some(reply) = reply {
            let _ = shared.socket.send_to(&reply, from);
        }
    }
}

/// A client's Send indication: the data leaves from its relayed address to the peer,
/// if the peer has a permission (and is one this relay may send to at all).
fn relay_out(shared: &Shared, from: SocketAddr, m: &Message) {
    let (Some(peer), Some(data)) = (
        m.address(message::XOR_PEER_ADDRESS),
        m.get(message::DATA_ATTR),
    ) else {
        return;
    };
    let allocations = shared.allocations.lock().unwrap();
    let Some(a) = allocations.get(&from) else {
        return;
    };
    let allowed = auth::permitted(&a.permissions.lock().unwrap(), peer.ip(), Instant::now());
    if allowed && peer_allowed(&shared.config, peer.ip()) {
        let _ = a.relay.send_to(data, peer);
    }
}

/// Whether this relay may send to `ip` on a client's behalf: see [`PeerPolicy`].
fn peer_allowed(config: &RelayConfig, ip: IpAddr) -> bool {
    config
        .peers
        .allows(ip, &[config.public_ip, config.listen.ip()])
}

/// An address on the internet: not private, loopback, link-local, shared (CGNAT),
/// reserved, multicast, broadcast or unspecified.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.is_unspecified()
                // 100.64.0.0/10, shared by internet providers (CGNAT).
                || (a == 100 && (64..128).contains(&b))
                // 0.0.0.0/8 (this network) and 240.0.0.0/4 (reserved).
                || a == 0
                || a >= 240)
        }
        IpAddr::V6(v6) => {
            // An IPv4 address written the IPv6 way is judged as the IPv4 address.
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80)
        }
    }
}

/// Answers an authenticated request, or asks for credentials. None: no answer at all,
/// for a sender that has been asked for credentials too often lately.
fn answer(shared: &Arc<Shared>, from: SocketAddr, raw: &[u8], m: &Message) -> Option<Vec<u8>> {
    let (username, key) = match shared.auth.authenticate(from, raw, m) {
        Ok(found) => found,
        Err(reply) => return reply,
    };
    let signed = |reply: Message| Some(reply.encode(Some(&key), true));
    let error = |code: u16, reason: &str| signed(m.reply(Class::Error).with_error(code, reason));
    let mut allocations = shared.allocations.lock().unwrap();
    if let Some(a) = allocations.get(&from)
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
            if let Some(a) = allocations.get_mut(&from) {
                let Ok(port) = a.relay.local_addr().map(|a| a.port()) else {
                    return error(508, "Insufficient Capacity");
                };
                let lifetime = auth::lifetime_of(m);
                a.expires = Instant::now() + Duration::from_secs(lifetime as u64);
                return signed(
                    m.reply(Class::Success)
                        .with_address(
                            message::XOR_RELAYED_ADDRESS,
                            SocketAddr::new(shared.config.public_ip, port),
                        )
                        .with_address(message::XOR_MAPPED_ADDRESS, from)
                        .with(message::LIFETIME, lifetime.to_be_bytes().to_vec()),
                );
            }
            if m.get(message::REQUESTED_TRANSPORT).and_then(|v| v.first())
                != Some(&message::TRANSPORT_UDP)
            {
                return error(442, "Unsupported Transport Protocol");
            }
            if allocations.len() >= shared.config.max_allocations {
                return error(486, "Allocation Quota Reached");
            }
            let Ok(relay) = UdpSocket::bind((shared.config.listen.ip(), 0)) else {
                return error(508, "Insufficient Capacity");
            };
            let Ok(port) = relay.local_addr().map(|a| a.port()) else {
                return error(508, "Insufficient Capacity");
            };
            let relayed = SocketAddr::new(shared.config.public_ip, port);
            let lifetime = auth::lifetime_of(m);
            let relay = Arc::new(relay);
            let permissions = Arc::new(Mutex::new(HashMap::new()));
            let alive = Arc::new(AtomicBool::new(true));
            spawn_relay_in(
                shared,
                from,
                relay.clone(),
                permissions.clone(),
                alive.clone(),
            );
            allocations.insert(
                from,
                Allocation {
                    username,
                    relay,
                    expires: Instant::now() + Duration::from_secs(lifetime as u64),
                    permissions,
                    alive,
                },
            );
            signed(
                m.reply(Class::Success)
                    .with_address(message::XOR_RELAYED_ADDRESS, relayed)
                    .with_address(message::XOR_MAPPED_ADDRESS, from)
                    .with(message::LIFETIME, lifetime.to_be_bytes().to_vec()),
            )
        }
        message::REFRESH => {
            let Some(a) = allocations.get_mut(&from) else {
                return error(437, "Allocation Mismatch");
            };
            let lifetime = match m.u32(message::LIFETIME) {
                Some(0) => 0,
                _ => auth::lifetime_of(m),
            };
            if lifetime == 0 {
                allocations.remove(&from);
            } else {
                a.expires = Instant::now() + Duration::from_secs(lifetime as u64);
            }
            signed(
                m.reply(Class::Success)
                    .with(message::LIFETIME, lifetime.to_be_bytes().to_vec()),
            )
        }
        _ => {
            let Some(a) = allocations.get(&from) else {
                return error(437, "Allocation Mismatch");
            };
            let peers = auth::peer_addresses(m);
            if peers.is_empty() {
                return error(400, "Bad Request");
            }
            // One peer the relay must not send to refuses the whole request (RFC 8656,
            // section 9.2), so the client knows none of them was permitted.
            if peers.iter().any(|ip| !peer_allowed(&shared.config, *ip)) {
                return error(403, "Forbidden IP");
            }
            let mut permissions = a.permissions.lock().unwrap();
            // Ones that ran out go, and there is a most: a client cannot make the relay
            // remember peers without end.
            let now = Instant::now();
            permissions.retain(|_, until| *until > now);
            let new = peers
                .iter()
                .filter(|ip| !permissions.contains_key(ip))
                .count();
            if permissions.len() + new > MAX_PERMISSIONS {
                return error(508, "Insufficient Capacity");
            }
            for ip in peers {
                permissions.insert(ip, now + PERMISSION_LIFETIME);
            }
            signed(m.reply(Class::Success))
        }
    }
}

/// Passes what peers with a permission send to the relayed address on to the client.
fn spawn_relay_in(
    shared: &Arc<Shared>,
    client: SocketAddr,
    relay: Arc<UdpSocket>,
    permissions: Arc<Mutex<HashMap<IpAddr, Instant>>>,
    alive: Arc<AtomicBool>,
) {
    let shared = shared.clone();
    let _ = relay.set_read_timeout(Some(Duration::from_millis(250)));
    let _ = thread::Builder::new()
        .name("relay allocation".into())
        .spawn(move || {
            let mut buf = vec![0u8; 2048];
            while alive.load(Ordering::Relaxed) && !shared.stop.load(Ordering::Relaxed) {
                let Ok((n, peer)) = relay.recv_from(&mut buf) else {
                    continue;
                };
                if !auth::permitted(&permissions.lock().unwrap(), peer.ip(), Instant::now()) {
                    continue;
                }
                let _ = shared
                    .socket
                    .send_to(&auth::data_indication(peer, &buf[..n]), client);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn only_addresses_on_the_internet_are_public() {
        for local in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.5.5",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "240.0.0.1",
            "::1",
            "::",
            "fe80::1",
            "fd00::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
        ] {
            assert!(!is_public(ip(local)), "{local}");
        }
        for public in [
            "203.0.113.9",
            "8.8.8.8",
            "100.128.0.1",
            "2001:db8::1",
            "::ffff:8.8.8.8",
        ] {
            assert!(is_public(ip(public)), "{public}");
        }
    }

    #[test]
    fn a_relay_on_the_internet_sends_only_to_the_internet_and_never_to_itself() {
        let internet = RelayConfig {
            listen: "10.0.0.5:3478".parse().unwrap(),
            public_ip: ip("203.0.113.9"),
            peers: PeerPolicy::InternetOnly,
            realm: "anchorwatch".into(),
            secret: b"s".to_vec(),
            max_allocations: 1,
        };
        assert!(peer_allowed(&internet, ip("198.51.100.7")));
        for refused in [
            "127.0.0.1",
            "10.0.0.1",
            "169.254.169.254",
            "203.0.113.9",
            "10.0.0.5",
        ] {
            assert!(!peer_allowed(&internet, ip(refused)), "{refused}");
        }
        // The policy, not the address, decides: a relay for local peers takes them all
        // even when its own address is on the internet (a PC with a public interface).
        let local = RelayConfig {
            peers: PeerPolicy::Any,
            ..internet
        };
        for taken in ["127.0.0.1", "192.168.1.9", "203.0.113.9", "198.51.100.7"] {
            assert!(peer_allowed(&local, ip(taken)), "{taken}");
        }
    }
}
