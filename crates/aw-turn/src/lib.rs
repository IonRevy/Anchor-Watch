//! A TURN relay (RFC 8656, the parts the app needs) for when host and viewer cannot reach
//! each other directly, for example both behind routers that give every destination a
//! new port (symmetric NAT), or an internet provider's shared address (CGNAT).
//!
//! - [`message`]: STUN and TURN messages, with message integrity and fingerprints.
//! - [`server`]: a small relay server: allocations of relayed UDP addresses,
//!   permissions, and data passed both ways in Send and Data indications.
//! - [`embedded`]: the same relay embedded in the app: control traffic on a socket
//!   someone else reads, relayed addresses from a pool of sockets bound beforehand, and
//!   a cap on what it relays.
//! - [`client`]: a TURN client that works over a socket it shares with other traffic
//!   (the media socket), without doing any I/O itself.
//!
//! Credentials are the time-limited kind that TURN servers commonly take (coturn's
//! `use-auth-secret`): the username is `<expiry>:<tag>` and the password is
//! `base64(HMAC-SHA1(secret, username))`, so whoever holds the secret (the rendezvous
//! server) can hand out credentials without the relay keeping a list.

mod auth;
pub mod client;
pub mod crypto;
pub mod embedded;
pub mod message;
pub mod server;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A relay and credentials to use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credentials {
    /// `host:port` of the relay.
    pub server: String,
    pub username: String,
    pub password: String,
}

/// Credentials valid for `ttl`, signed with `secret`. `tag` says whom they are for.
pub fn credentials(server: &str, secret: &[u8], tag: &str, ttl: Duration) -> Credentials {
    let expiry = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        + ttl.as_secs();
    let username = format!("{expiry}:{tag}");
    Credentials {
        server: server.to_string(),
        password: password_for(secret, &username),
        username,
    }
}

/// The password that goes with `username` under `secret`.
pub fn password_for(secret: &[u8], username: &str) -> String {
    crypto::base64(&crypto::hmac_sha1(secret, username.as_bytes()))
}

/// Whether `username` names a time that has not passed.
pub fn unexpired(username: &str) -> bool {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    username
        .split(':')
        .next()
        .and_then(|e| e.parse::<u64>().ok())
        .is_some_and(|expiry| expiry > now)
}

/// The long-term credential key: MD5 of `username:realm:password`.
pub fn long_term_key(username: &str, realm: &str, password: &str) -> [u8; 16] {
    crypto::md5(format!("{username}:{realm}:{password}").as_bytes())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod fuzz_tests;
