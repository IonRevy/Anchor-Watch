//! STUN messages (RFC 8489) with the TURN methods and attributes (RFC 8656).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use crate::crypto;

pub const MAGIC_COOKIE: u32 = 0x2112_A442;

// Methods.
pub const BINDING: u16 = 0x001;
pub const ALLOCATE: u16 = 0x003;
pub const REFRESH: u16 = 0x004;
pub const SEND: u16 = 0x006;
pub const DATA: u16 = 0x007;
pub const CREATE_PERMISSION: u16 = 0x008;

/// Message classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Request,
    Indication,
    Success,
    Error,
}

// Attributes.
pub const MAPPED_ADDRESS: u16 = 0x0001;
pub const USERNAME: u16 = 0x0006;
pub const MESSAGE_INTEGRITY: u16 = 0x0008;
pub const ERROR_CODE: u16 = 0x0009;
pub const LIFETIME: u16 = 0x000D;
pub const XOR_PEER_ADDRESS: u16 = 0x0012;
pub const DATA_ATTR: u16 = 0x0013;
pub const REALM: u16 = 0x0014;
pub const NONCE: u16 = 0x0015;
pub const XOR_RELAYED_ADDRESS: u16 = 0x0016;
pub const REQUESTED_TRANSPORT: u16 = 0x0019;
pub const XOR_MAPPED_ADDRESS: u16 = 0x0020;
#[cfg(test)]
pub(crate) const SOFTWARE: u16 = 0x8022;
pub const FINGERPRINT: u16 = 0x8028;

/// UDP, for REQUESTED-TRANSPORT.
pub const TRANSPORT_UDP: u8 = 17;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub method: u16,
    pub class: Class,
    pub transaction: [u8; 12],
    pub attributes: Vec<(u16, Vec<u8>)>,
}

impl Message {
    pub fn new(method: u16, class: Class, transaction: [u8; 12]) -> Self {
        Self {
            method,
            class,
            transaction,
            attributes: Vec::new(),
        }
    }

    /// A request with a fresh transaction id.
    pub fn request(method: u16) -> Self {
        Self::new(method, Class::Request, new_transaction())
    }

    /// The answer to `self`: same method and transaction.
    pub fn reply(&self, class: Class) -> Self {
        Self::new(self.method, class, self.transaction)
    }

    pub fn with(mut self, kind: u16, value: impl Into<Vec<u8>>) -> Self {
        self.attributes.push((kind, value.into()));
        self
    }

    pub fn with_address(self, kind: u16, address: SocketAddr) -> Self {
        let value = encode_address(address, kind != MAPPED_ADDRESS, &self.transaction);
        self.with(kind, value)
    }

    pub fn with_error(self, code: u16, reason: &str) -> Self {
        let mut value = vec![0, 0, (code / 100) as u8, (code % 100) as u8];
        value.extend_from_slice(reason.as_bytes());
        self.with(ERROR_CODE, value)
    }

    pub fn get(&self, kind: u16) -> Option<&[u8]> {
        self.attributes
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, v)| v.as_slice())
    }

    pub fn text(&self, kind: u16) -> Option<String> {
        self.get(kind)
            .map(|v| String::from_utf8_lossy(v).into_owned())
    }

    pub fn address(&self, kind: u16) -> Option<SocketAddr> {
        decode_address(self.get(kind)?, kind != MAPPED_ADDRESS, &self.transaction)
    }

    pub fn u32(&self, kind: u16) -> Option<u32> {
        let v = self.get(kind)?;
        Some(u32::from_be_bytes(v.get(..4)?.try_into().ok()?))
    }

    /// The error code and reason of an error response.
    pub fn error(&self) -> Option<(u16, String)> {
        let v = self.get(ERROR_CODE)?;
        let code = (*v.get(2)? as u16 & 7) * 100 + *v.get(3)? as u16;
        Some((code, String::from_utf8_lossy(&v[4..]).into_owned()))
    }

    /// The message on the wire, signed with `key` (MESSAGE-INTEGRITY) if given, and
    /// with a FINGERPRINT if asked.
    pub fn encode(&self, key: Option<&[u8]>, fingerprint: bool) -> Vec<u8> {
        let mut m = Vec::with_capacity(128);
        m.extend_from_slice(&message_type(self.method, self.class).to_be_bytes());
        m.extend_from_slice(&[0, 0]);
        m.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
        m.extend_from_slice(&self.transaction);
        for (kind, value) in &self.attributes {
            push_attribute(&mut m, *kind, value);
        }
        if let Some(key) = key {
            // The length covers the integrity attribute while it is computed.
            set_length(&mut m, 24);
            let mac = crypto::hmac_sha1(key, &m);
            push_attribute(&mut m, MESSAGE_INTEGRITY, &mac);
        }
        if fingerprint {
            set_length(&mut m, 8);
            let crc = crypto::crc32(&m) ^ 0x5354_554E;
            push_attribute(&mut m, FINGERPRINT, &crc.to_be_bytes());
        }
        set_length(&mut m, 0);
        m
    }

    /// Reads a message; None if it is not STUN.
    pub fn decode(m: &[u8]) -> Option<Self> {
        if m.len() < 20 || m[0] & 0xC0 != 0 {
            return None;
        }
        if u32::from_be_bytes(m[4..8].try_into().ok()?) != MAGIC_COOKIE {
            return None;
        }
        let length = u16::from_be_bytes([m[2], m[3]]) as usize;
        if m.len() < 20 + length || !length.is_multiple_of(4) {
            return None;
        }
        let kind = u16::from_be_bytes([m[0], m[1]]);
        let (method, class) = split_type(kind);
        let mut attributes = Vec::new();
        let mut at = 20;
        // MESSAGE-INTEGRITY signs what comes before it. Anything after it but the
        // FINGERPRINT is unsigned: someone on the way could have added it, so it is
        // left out (RFC 8489, section 14.5).
        let mut signed_off = false;
        while at + 4 <= 20 + length {
            let k = u16::from_be_bytes([m[at], m[at + 1]]);
            let len = u16::from_be_bytes([m[at + 2], m[at + 3]]) as usize;
            let value = m.get(at + 4..at + 4 + len)?;
            if !signed_off || k == FINGERPRINT {
                attributes.push((k, value.to_vec()));
            }
            signed_off |= k == MESSAGE_INTEGRITY;
            at += 4 + len.div_ceil(4) * 4;
        }
        Some(Self {
            method,
            class,
            transaction: m[8..20].try_into().ok()?,
            attributes,
        })
    }
}

/// Whether the raw message `m` carries a MESSAGE-INTEGRITY made with `key`.
pub fn integrity_ok(m: &[u8], key: &[u8]) -> bool {
    let Some(at) = attribute_offset(m, MESSAGE_INTEGRITY) else {
        return false;
    };
    let Some(mac) = m.get(at + 4..at + 24) else {
        return false;
    };
    let mut covered = m[..at].to_vec();
    let length = (at + 24 - 20) as u16;
    covered[2..4].copy_from_slice(&length.to_be_bytes());
    crypto::same(&crypto::hmac_sha1(key, &covered), mac)
}

/// Whether the raw message `m` has a FINGERPRINT that matches it: the tests check what
/// `encode` writes with it.
#[cfg(test)]
pub(crate) fn fingerprint_ok(m: &[u8]) -> bool {
    let Some(at) = attribute_offset(m, FINGERPRINT) else {
        return false;
    };
    let Some(value) = m.get(at + 4..at + 8) else {
        return false;
    };
    let mut covered = m[..at].to_vec();
    let length = (at + 8 - 20) as u16;
    covered[2..4].copy_from_slice(&length.to_be_bytes());
    (crypto::crc32(&covered) ^ 0x5354_554E).to_be_bytes() == value
}

/// Where attribute `kind` starts in the raw message.
fn attribute_offset(m: &[u8], kind: u16) -> Option<usize> {
    let length = u16::from_be_bytes([*m.get(2)?, *m.get(3)?]) as usize;
    let mut at = 20;
    while at + 4 <= (20 + length).min(m.len()) {
        let k = u16::from_be_bytes([m[at], m[at + 1]]);
        let len = u16::from_be_bytes([m[at + 2], m[at + 3]]) as usize;
        if k == kind {
            return Some(at);
        }
        at += 4 + len.div_ceil(4) * 4;
    }
    None
}

pub fn new_transaction() -> [u8; 12] {
    let mut t = [0u8; 12];
    getrandom::fill(&mut t).expect("the OS random number generator failed");
    t
}

/// Whether `m` looks like STUN (the first two bits zero and the magic cookie), as
/// opposed to DTLS or RTP on the same socket.
pub fn is_stun(m: &[u8]) -> bool {
    m.len() >= 20 && m[0] & 0xC0 == 0 && m[4..8] == MAGIC_COOKIE.to_be_bytes()
}

fn message_type(method: u16, class: Class) -> u16 {
    let c = match class {
        Class::Request => 0b00,
        Class::Indication => 0b01,
        Class::Success => 0b10,
        Class::Error => 0b11,
    };
    (method & 0x000F)
        | ((method & 0x0070) << 1)
        | ((method & 0x0F80) << 2)
        | ((c & 1) << 4)
        | ((c & 2) << 7)
}

fn split_type(kind: u16) -> (u16, Class) {
    let method = (kind & 0x000F) | ((kind >> 1) & 0x0070) | ((kind >> 2) & 0x0F80);
    let class = match ((kind >> 4) & 1) | ((kind >> 7) & 2) {
        0 => Class::Request,
        1 => Class::Indication,
        2 => Class::Success,
        _ => Class::Error,
    };
    (method, class)
}

fn push_attribute(m: &mut Vec<u8>, kind: u16, value: &[u8]) {
    m.extend_from_slice(&kind.to_be_bytes());
    m.extend_from_slice(&(value.len() as u16).to_be_bytes());
    m.extend_from_slice(value);
    while !m.len().is_multiple_of(4) {
        m.push(0);
    }
}

/// Sets the header's length to what follows it, plus `extra` bytes still to come.
fn set_length(m: &mut [u8], extra: usize) {
    let length = (m.len() - 20 + extra) as u16;
    m[2..4].copy_from_slice(&length.to_be_bytes());
}

fn encode_address(address: SocketAddr, xor: bool, transaction: &[u8; 12]) -> Vec<u8> {
    let cookie = MAGIC_COOKIE.to_be_bytes();
    let mut port = address.port();
    if xor {
        port ^= (MAGIC_COOKIE >> 16) as u16;
    }
    let mut v = vec![0];
    match address.ip() {
        IpAddr::V4(ip) => {
            v.push(1);
            v.extend_from_slice(&port.to_be_bytes());
            let mut b = ip.octets();
            if xor {
                for (x, c) in b.iter_mut().zip(cookie) {
                    *x ^= c;
                }
            }
            v.extend_from_slice(&b);
        }
        IpAddr::V6(ip) => {
            v.push(2);
            v.extend_from_slice(&port.to_be_bytes());
            let mut b = ip.octets();
            if xor {
                let key: Vec<u8> = cookie.iter().chain(transaction).copied().collect();
                for (x, k) in b.iter_mut().zip(key) {
                    *x ^= k;
                }
            }
            v.extend_from_slice(&b);
        }
    }
    v
}

fn decode_address(v: &[u8], xor: bool, transaction: &[u8; 12]) -> Option<SocketAddr> {
    let cookie = MAGIC_COOKIE.to_be_bytes();
    let mut port = u16::from_be_bytes([*v.get(2)?, *v.get(3)?]);
    if xor {
        port ^= (MAGIC_COOKIE >> 16) as u16;
    }
    let ip = match v.get(1)? {
        1 => {
            let mut b: [u8; 4] = v.get(4..8)?.try_into().ok()?;
            if xor {
                for (x, c) in b.iter_mut().zip(cookie) {
                    *x ^= c;
                }
            }
            IpAddr::V4(Ipv4Addr::from(b))
        }
        2 => {
            let mut b: [u8; 16] = v.get(4..20)?.try_into().ok()?;
            if xor {
                let key: Vec<u8> = cookie.iter().chain(transaction).copied().collect();
                for (x, k) in b.iter_mut().zip(key) {
                    *x ^= k;
                }
            }
            IpAddr::V6(Ipv6Addr::from(b))
        }
        _ => return None,
    };
    Some(SocketAddr::new(ip, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(hex: &str) -> Vec<u8> {
        hex.as_bytes()
            .chunks(2)
            .map(|h| u8::from_str_radix(std::str::from_utf8(h).unwrap(), 16).unwrap())
            .collect()
    }

    /// RFC 5769, 2.2: an IPv4 response signed with the short-term password.
    #[test]
    fn reads_and_checks_the_rfc_5769_response() {
        let m = bytes(concat!(
            "0101003c2112a442b7e7a701bc34d686fa87dfae",
            "8022000b7465737420766563746f7220",
            "002000080001a147e112a643",
            "000800142b91f599fd9e90c38c7489f92af9ba53f06be7d7",
            "80280004c07d4c96",
        ));
        let message = Message::decode(&m).unwrap();
        assert_eq!((message.method, message.class), (BINDING, Class::Success));
        assert_eq!(message.text(SOFTWARE).as_deref(), Some("test vector"));
        assert_eq!(
            message.address(XOR_MAPPED_ADDRESS),
            Some("192.0.2.1:32853".parse().unwrap())
        );
        assert!(integrity_ok(&m, b"VOkJxbRl1RmTxUk/WvJxBt"));
        assert!(!integrity_ok(&m, b"another password"));
        assert!(fingerprint_ok(&m));
        let mut tampered = m.clone();
        tampered[45] ^= 1;
        assert!(!integrity_ok(&tampered, b"VOkJxbRl1RmTxUk/WvJxBt") && !fingerprint_ok(&tampered));
    }

    #[test]
    fn messages_survive_a_round_trip_signed_and_fingerprinted() {
        let peer: SocketAddr = "203.0.113.7:47800".parse().unwrap();
        let v6: SocketAddr = "[2001:db8::1]:9".parse().unwrap();
        let message = Message::request(CREATE_PERMISSION)
            .with(USERNAME, "1700000000:host")
            .with_address(XOR_PEER_ADDRESS, peer)
            .with_address(XOR_RELAYED_ADDRESS, v6)
            .with(DATA_ATTR, vec![1, 2, 3]);
        let key = [7u8; 16];
        let wire = message.encode(Some(&key), true);
        assert!(integrity_ok(&wire, &key) && fingerprint_ok(&wire));
        let back = Message::decode(&wire).unwrap();
        assert_eq!(back.address(XOR_PEER_ADDRESS), Some(peer));
        assert_eq!(back.address(XOR_RELAYED_ADDRESS), Some(v6));
        assert_eq!(back.get(DATA_ATTR), Some(&[1u8, 2, 3][..]));
        assert_eq!(
            (back.method, back.class),
            (CREATE_PERMISSION, Class::Request)
        );
        let error = message.reply(Class::Error).with_error(438, "Stale Nonce");
        let decoded = Message::decode(&error.encode(None, false)).unwrap();
        assert_eq!(decoded.class, Class::Error);
        assert_eq!(decoded.error(), Some((438, "Stale Nonce".into())));
        // Every method and class keeps its bits.
        for method in [BINDING, ALLOCATE, REFRESH, SEND, DATA, CREATE_PERMISSION] {
            for class in [
                Class::Request,
                Class::Indication,
                Class::Success,
                Class::Error,
            ] {
                assert_eq!(split_type(message_type(method, class)), (method, class));
            }
        }
        assert!(is_stun(&wire) && !is_stun(&[0x80; 40]) && !is_stun(&[22; 40]));
    }
}
