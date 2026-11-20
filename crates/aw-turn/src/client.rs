//! A TURN client that shares a UDP socket with other traffic. It does no I/O: hand it
//! what arrives from the relay ([`Client::handle`]), send what it gives back to the relay
//! ([`Client::poll`], [`Client::send`]), and it keeps the allocation and permissions
//! alive and turns data into Send indications and Data indications back into data.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use crate::long_term_key;
use crate::message::{self, Class, Message};

const RETRY_AFTER: Duration = Duration::from_millis(500);
const MAX_TRIES: u32 = 5;
/// Permissions last 5 minutes; ask again a minute before.
const PERMISSION_REFRESH: Duration = Duration::from_secs(240);
/// A peer not sent to for this long stops being kept permitted.
const PEER_IDLE: Duration = Duration::from_secs(300);

/// What came of a message from the relay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The relayed address peers can send to.
    Allocated(SocketAddr),
    /// The relay refused, or stopped answering.
    Failed(String),
    /// Data a peer sent to the relayed address.
    Data { peer: SocketAddr, data: Vec<u8> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum What {
    Allocate,
    Refresh,
    Permission(IpAddr),
}

struct Pending {
    what: What,
    /// Unsigned: signed again when sent again, with the latest nonce.
    message: Message,
    sent: Instant,
    tries: u32,
    signed: bool,
}

struct Permission {
    granted: bool,
    refresh_at: Instant,
    used: Instant,
}

pub struct Client {
    server: SocketAddr,
    username: String,
    password: String,
    realm: Option<String>,
    nonce: Option<Vec<u8>>,
    key: Option<[u8; 16]>,
    relayed: Option<SocketAddr>,
    failed: Option<String>,
    refresh_at: Option<Instant>,
    lifetime: u32,
    pending: HashMap<[u8; 12], Pending>,
    permissions: HashMap<IpAddr, Permission>,
    outbox: VecDeque<Vec<u8>>,
}

impl Client {
    /// Starts allocating a relayed address on `server`.
    pub fn new(server: SocketAddr, username: &str, password: &str, now: Instant) -> Self {
        let mut client = Self {
            server,
            username: username.into(),
            password: password.into(),
            realm: None,
            nonce: None,
            key: None,
            relayed: None,
            failed: None,
            refresh_at: None,
            lifetime: 600,
            pending: HashMap::new(),
            permissions: HashMap::new(),
            outbox: VecDeque::new(),
        };
        let allocate = Message::request(message::ALLOCATE).with(
            message::REQUESTED_TRANSPORT,
            vec![message::TRANSPORT_UDP, 0, 0, 0],
        );
        client.request(What::Allocate, allocate, now);
        client
    }

    pub fn server(&self) -> SocketAddr {
        self.server
    }

    pub fn relayed(&self) -> Option<SocketAddr> {
        self.relayed
    }

    /// Why the allocation was lost, if it was: the relay refused, or stopped answering.
    /// Stopping is noticed by [`Client::poll`], which has no [`Event`] to return, so
    /// whoever owns the client checks this after polling, stops offering the relayed
    /// address, and makes a new client to allocate again.
    pub fn failed(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    /// A message that came from the relay.
    pub fn handle(&mut self, raw: &[u8], now: Instant) -> Option<Event> {
        let m = Message::decode(raw)?;
        if m.method == message::DATA && m.class == Class::Indication {
            return Some(Event::Data {
                peer: m.address(message::XOR_PEER_ADDRESS)?,
                data: m.get(message::DATA_ATTR)?.to_vec(),
            });
        }
        let pending = self.pending.remove(&m.transaction)?;
        // Successful answers to signed requests are signed too: anything else is not the
        // relay's. (Errors such as a stale nonce come unsigned.)
        if pending.signed
            && m.class == Class::Success
            && let Some(key) = self.key
            && !message::integrity_ok(raw, &key)
        {
            self.pending.insert(m.transaction, pending);
            return None;
        }
        match m.class {
            Class::Success => self.succeeded(pending.what, &m, now),
            Class::Error => self.refused(pending, &m, now),
            _ => None,
        }
    }

    fn succeeded(&mut self, what: What, m: &Message, now: Instant) -> Option<Event> {
        match what {
            What::Allocate => {
                let relayed = m.address(message::XOR_RELAYED_ADDRESS)?;
                self.lifetime = m.u32(message::LIFETIME).unwrap_or(600).max(60);
                self.relayed = Some(relayed);
                self.refresh_at = Some(now + Duration::from_secs(self.lifetime as u64 * 4 / 5));
                Some(Event::Allocated(relayed))
            }
            What::Refresh => {
                let lifetime = m.u32(message::LIFETIME).unwrap_or(self.lifetime).max(60);
                self.refresh_at = Some(now + Duration::from_secs(lifetime as u64 * 4 / 5));
                None
            }
            What::Permission(ip) => {
                if let Some(p) = self.permissions.get_mut(&ip) {
                    p.granted = true;
                    p.refresh_at = now + PERMISSION_REFRESH;
                }
                None
            }
        }
    }

    fn refused(&mut self, pending: Pending, m: &Message, now: Instant) -> Option<Event> {
        let (code, reason) = m.error().unwrap_or((0, String::new()));
        let challenge = (code == 401 && !pending.signed) || code == 438;
        if challenge
            && let (Some(realm), Some(nonce)) = (m.text(message::REALM), m.get(message::NONCE))
        {
            self.key = Some(long_term_key(&self.username, &realm, &self.password));
            self.realm = Some(realm);
            self.nonce = Some(nonce.to_vec());
            self.request(pending.what, pending.message, now);
            return None;
        }
        match pending.what {
            What::Allocate | What::Refresh => {
                let message = match code {
                    401 => "the relay refused the credentials".to_string(),
                    _ => format!("the relay refused ({code} {reason})"),
                };
                self.give_up(&message);
                Some(Event::Failed(message))
            }
            What::Permission(ip) => {
                self.permissions.remove(&ip);
                None
            }
        }
    }

    /// `data` for `peer`, as a Send indication to give to the relay. The first time a
    /// peer's address is used, a permission for it is asked for too (from `poll`).
    pub fn send(&mut self, peer: SocketAddr, data: &[u8], now: Instant) -> Option<Vec<u8>> {
        self.relayed?;
        match self.permissions.get_mut(&peer.ip()) {
            Some(p) => p.used = now,
            None => {
                self.permissions.insert(
                    peer.ip(),
                    Permission {
                        granted: false,
                        refresh_at: now + PERMISSION_REFRESH,
                        used: now,
                    },
                );
                let permission = Message::request(message::CREATE_PERMISSION)
                    .with_address(message::XOR_PEER_ADDRESS, peer);
                self.request(What::Permission(peer.ip()), permission, now);
            }
        }
        Some(
            Message::new(message::SEND, Class::Indication, message::new_transaction())
                .with_address(message::XOR_PEER_ADDRESS, peer)
                .with(message::DATA_ATTR, data.to_vec())
                .encode(None, false),
        )
    }

    /// Lets `ip` send to the relayed address before we have sent to it: the other side's
    /// checks may come first, and an ICE agent that is not controlling waits for them.
    pub fn permit(&mut self, ip: IpAddr, now: Instant) {
        if self.relayed.is_none() || self.permissions.contains_key(&ip) {
            return;
        }
        self.permissions.insert(
            ip,
            Permission {
                granted: false,
                refresh_at: now + PERMISSION_REFRESH,
                used: now,
            },
        );
        let permission = Message::request(message::CREATE_PERMISSION)
            .with_address(message::XOR_PEER_ADDRESS, SocketAddr::new(ip, 0));
        self.request(What::Permission(ip), permission, now);
    }

    /// The next message for the relay, if one is due: requests, retries, and the
    /// refreshes that keep the allocation and permissions alive.
    pub fn poll(&mut self, now: Instant) -> Option<Vec<u8>> {
        if self.outbox.is_empty() {
            self.timers(now);
        }
        self.outbox.pop_front()
    }

    /// Gives up the allocation: the message to send the relay.
    pub fn close(&mut self, now: Instant) -> Option<Vec<u8>> {
        self.relayed?;
        self.relayed = None;
        let refresh =
            Message::request(message::REFRESH).with(message::LIFETIME, 0u32.to_be_bytes().to_vec());
        self.request(What::Refresh, refresh, now);
        self.outbox.pop_back()
    }

    fn timers(&mut self, now: Instant) {
        let late: Vec<[u8; 12]> = self
            .pending
            .iter()
            .filter(|(_, p)| now.duration_since(p.sent) >= RETRY_AFTER * 2u32.pow(p.tries.min(4)))
            .map(|(t, _)| *t)
            .collect();
        for t in late {
            let Some(mut p) = self.pending.remove(&t) else {
                continue;
            };
            if p.tries >= MAX_TRIES {
                if matches!(p.what, What::Allocate | What::Refresh) {
                    self.give_up("the relay did not answer");
                }
                continue;
            }
            p.tries += 1;
            p.sent = now;
            let wire = self.sign(&p.message);
            self.outbox.push_back(wire);
            self.pending.insert(t, p);
        }
        if self.relayed.is_some() && self.refresh_at.is_some_and(|t| now >= t) {
            self.refresh_at = Some(now + Duration::from_secs(60));
            let refresh = Message::request(message::REFRESH)
                .with(message::LIFETIME, self.lifetime.to_be_bytes().to_vec());
            self.request(What::Refresh, refresh, now);
        }
        self.permissions
            .retain(|_, p| now.duration_since(p.used) < PEER_IDLE);
        let due: Vec<IpAddr> = self
            .permissions
            .iter()
            .filter(|(_, p)| p.granted && now >= p.refresh_at)
            .map(|(ip, _)| *ip)
            .collect();
        for ip in due {
            if let Some(p) = self.permissions.get_mut(&ip) {
                p.refresh_at = now + PERMISSION_REFRESH;
            }
            let permission = Message::request(message::CREATE_PERMISSION)
                .with_address(message::XOR_PEER_ADDRESS, SocketAddr::new(ip, 0));
            self.request(What::Permission(ip), permission, now);
        }
    }

    /// The allocation is lost: the relay refused, or stopped answering. Nothing more is
    /// sent to it (no retries, refreshes or permissions); see [`Client::failed`].
    fn give_up(&mut self, why: &str) {
        self.relayed = None;
        self.failed = Some(why.into());
        self.refresh_at = None;
        self.pending.clear();
        self.permissions.clear();
        self.outbox.clear();
    }

    /// Sends a request (signed once the relay has asked for credentials) and waits for
    /// its answer, sending it again if none comes.
    fn request(&mut self, what: What, message: Message, now: Instant) {
        // A new transaction each time: the relay remembers nonces, not transactions.
        let message = Message {
            transaction: message::new_transaction(),
            ..message
        };
        let wire = self.sign(&message);
        self.outbox.push_back(wire);
        self.pending.insert(
            message.transaction,
            Pending {
                what,
                signed: self.key.is_some(),
                message,
                sent: now,
                tries: 0,
            },
        );
    }

    fn sign(&self, message: &Message) -> Vec<u8> {
        match (&self.key, &self.realm, &self.nonce) {
            (Some(key), Some(realm), Some(nonce)) => message
                .clone()
                .with(message::USERNAME, self.username.as_bytes().to_vec())
                .with(message::REALM, realm.as_bytes().to_vec())
                .with(message::NONCE, nonce.clone())
                .encode(Some(key), true),
            _ => message.encode(None, true),
        }
    }
}
