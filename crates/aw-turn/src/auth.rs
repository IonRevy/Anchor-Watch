//! What the relay servers share: the long-term credential check, with the challenges
//! that ask for credentials and the nonces that go in them, the limit on how often one
//! address is challenged, the lifetimes of allocations and permissions, and the Data
//! indication that carries a peer's bytes to the client.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::message::{self, Class, Message};
use crate::{crypto, long_term_key, password_for, unexpired};

pub(crate) const DEFAULT_LIFETIME: u32 = 600;
pub(crate) const MAX_LIFETIME: u32 = 3600;
pub(crate) const PERMISSION_LIFETIME: Duration = Duration::from_secs(300);
/// The most peers one allocation may have permissions for at a time: far more than a
/// viewer or a host has addresses to try, and a bound on what one client can make the
/// relay remember.
pub(crate) const MAX_PERMISSIONS: usize = 64;
const NONCE_LIFETIME: Duration = Duration::from_secs(600);
/// A request without credentials is answered with a nonce to sign the next one with.
/// That answer is bigger than the request, so only so many go to one address in a
/// window: someone sending requests with a made-up sender address cannot make the relay
/// flood that address.
const MAX_CHALLENGES_PER_ADDRESS: u32 = 60;
const CHALLENGE_WINDOW: Duration = Duration::from_secs(10);
/// Addresses whose challenges are counted at once. Past this, new addresses are answered
/// uncounted until old entries expire, so the table cannot grow without bound either.
const MAX_CHALLENGED_ADDRESSES: usize = 4096;

/// Checks requests against the shared secret and asks for credentials when a request
/// carries none, or stale ones: what a relay server does with a request before acting
/// on it.
pub(crate) struct Authenticator {
    secret: Vec<u8>,
    realm: String,
    /// Challenges sent to each address in its current window, and when the window began.
    challenges: Mutex<HashMap<IpAddr, (u32, Instant)>>,
}

impl Authenticator {
    pub(crate) fn new(secret: Vec<u8>, realm: String) -> Self {
        Self {
            secret,
            realm,
            challenges: Mutex::new(HashMap::new()),
        }
    }

    /// The username and key of a correctly signed request, or the answer that asks for
    /// credentials (with the realm and a fresh nonce), or None when the sender gets no
    /// answer.
    pub(crate) fn authenticate(
        &self,
        from: SocketAddr,
        raw: &[u8],
        m: &Message,
    ) -> Result<(String, [u8; 16]), Option<Vec<u8>>> {
        let challenge = |code: u16, reason: &str| {
            if !self.may_challenge(from.ip()) {
                return Err(None);
            }
            let nonce = new_nonce(&self.secret, from, unix_now());
            Err(Some(
                m.reply(Class::Error)
                    .with_error(code, reason)
                    .with(message::REALM, self.realm.as_bytes().to_vec())
                    .with(message::NONCE, nonce.into_bytes())
                    .encode(None, true),
            ))
        };
        let (Some(username), Some(nonce)) = (m.text(message::USERNAME), m.get(message::NONCE))
        else {
            return challenge(401, "Unauthorized");
        };
        if m.get(message::MESSAGE_INTEGRITY).is_none() {
            return challenge(401, "Unauthorized");
        }
        if !nonce_ok(&self.secret, from, nonce, unix_now()) {
            return challenge(438, "Stale Nonce");
        }
        if !unexpired(&username) {
            return challenge(401, "Unauthorized");
        }
        let password = password_for(&self.secret, &username);
        let key = long_term_key(&username, &self.realm, &password);
        if !message::integrity_ok(raw, &key) {
            return challenge(401, "Unauthorized");
        }
        Ok((username, key))
    }

    /// Whether `ip` may be asked for credentials once more now: only so many times in a
    /// window (see [`MAX_CHALLENGES_PER_ADDRESS`]).
    fn may_challenge(&self, ip: IpAddr) -> bool {
        let mut challenges = self.challenges.lock().unwrap();
        let now = Instant::now();
        match challenges.get_mut(&ip) {
            Some((count, since)) => {
                if now.duration_since(*since) >= CHALLENGE_WINDOW {
                    *count = 0;
                    *since = now;
                }
                *count += 1;
                *count <= MAX_CHALLENGES_PER_ADDRESS
            }
            None => {
                if challenges.len() < MAX_CHALLENGED_ADDRESSES {
                    challenges.insert(ip, (1, now));
                }
                true
            }
        }
    }

    /// Forgets the addresses whose challenge window has passed.
    pub(crate) fn sweep(&self, now: Instant) {
        self.challenges
            .lock()
            .unwrap()
            .retain(|_, (_, since)| now.duration_since(*since) < CHALLENGE_WINDOW);
    }
}

/// The lifetime an Allocate or Refresh asks for, kept within what the relay gives.
pub(crate) fn lifetime_of(m: &Message) -> u32 {
    m.u32(message::LIFETIME)
        .unwrap_or(DEFAULT_LIFETIME)
        .clamp(60, MAX_LIFETIME)
}

/// The peers a CreatePermission names: every XOR-PEER-ADDRESS in it.
pub(crate) fn peer_addresses(m: &Message) -> Vec<IpAddr> {
    m.attributes
        .iter()
        .filter(|(k, _)| *k == message::XOR_PEER_ADDRESS)
        .filter_map(|(_, v)| {
            Message {
                attributes: vec![(message::XOR_PEER_ADDRESS, v.clone())],
                ..m.clone()
            }
            .address(message::XOR_PEER_ADDRESS)
        })
        .map(|a| a.ip())
        .collect()
}

/// Whether `permissions` (each with the time it lasts until) let `ip` through now.
pub(crate) fn permitted(permissions: &HashMap<IpAddr, Instant>, ip: IpAddr, now: Instant) -> bool {
    permissions.get(&ip).is_some_and(|until| *until > now)
}

/// The Data indication that carries what `peer` sent to the client, on the wire.
pub(crate) fn data_indication(peer: SocketAddr, data: &[u8]) -> Vec<u8> {
    Message::new(message::DATA, Class::Indication, message::new_transaction())
        .with_address(message::XOR_PEER_ADDRESS, peer)
        .with(message::DATA_ATTR, data.to_vec())
        .encode(None, false)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// A nonce for `from`: when it was made (seconds since 1970, in hex) and a signature over
/// that time and the sender's address. The relay can then tell its own fresh nonces
/// apart without remembering any, so unanswered challenges cost it no memory.
fn new_nonce(secret: &[u8], from: SocketAddr, now: u64) -> String {
    format!("{now:016x}{}", hex(&nonce_tag(secret, from, now)))
}

fn nonce_tag(secret: &[u8], from: SocketAddr, made: u64) -> [u8; 8] {
    // "nonce:" keeps this apart from the signature over a username that makes a password.
    let mac = crypto::hmac_sha1(secret, format!("nonce:{made}:{from}").as_bytes());
    mac[..8].try_into().expect("eight bytes of twenty")
}

/// Whether `nonce` is one this relay made for `from` less than [`NONCE_LIFETIME`] ago.
fn nonce_ok(secret: &[u8], from: SocketAddr, nonce: &[u8], now: u64) -> bool {
    let Ok(text) = std::str::from_utf8(nonce) else {
        return false;
    };
    if text.len() != 32 || !text.is_ascii() {
        return false;
    }
    let Ok(made) = u64::from_str_radix(&text[..16], 16) else {
        return false;
    };
    if made > now || now - made >= NONCE_LIFETIME.as_secs() {
        return false;
    }
    let expected = hex(&nonce_tag(secret, from, made));
    crypto::same(&text.as_bytes()[16..], expected.as_bytes())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonces_are_checked_without_being_remembered() {
        let secret = b"a shared secret";
        let from: SocketAddr = "198.51.100.7:40000".parse().unwrap();
        let nonce = new_nonce(secret, from, 1_700_000_000);
        assert_eq!(nonce.len(), 32);
        assert!(nonce_ok(secret, from, nonce.as_bytes(), 1_700_000_000));
        assert!(nonce_ok(secret, from, nonce.as_bytes(), 1_700_000_599));
        // Too old, from someone else, for another secret, or tampered with.
        assert!(!nonce_ok(secret, from, nonce.as_bytes(), 1_700_000_600));
        let other: SocketAddr = "198.51.100.7:40001".parse().unwrap();
        assert!(!nonce_ok(secret, other, nonce.as_bytes(), 1_700_000_000));
        assert!(!nonce_ok(b"another", from, nonce.as_bytes(), 1_700_000_000));
        let mut tampered = nonce.clone().into_bytes();
        tampered[31] ^= 1;
        assert!(!nonce_ok(secret, from, &tampered, 1_700_000_000));
        assert!(!nonce_ok(secret, from, b"abc", 1_700_000_000));
        assert!(!nonce_ok(secret, from, &[0xff; 32], 1_700_000_000));
    }
}
