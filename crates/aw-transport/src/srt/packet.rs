//! SRT packets: the 16-byte header (data or control), and the handshake with its SRT
//! extensions, as libsrt puts them on the wire.

use std::net::IpAddr;

pub(crate) const HEADER: usize = 16;
/// Seven TS packets: what every SRT sender puts in a data packet.
pub(crate) const MAX_PAYLOAD: usize = 1316;
pub(crate) const MTU: u32 = 1500;
pub(crate) const FLOW_WINDOW: u32 = 8192;

pub(crate) const HANDSHAKE: u16 = 0;
pub(crate) const KEEPALIVE: u16 = 1;
pub(crate) const ACK: u16 = 2;
pub(crate) const NAK: u16 = 3;
pub(crate) const SHUTDOWN: u16 = 5;
pub(crate) const ACKACK: u16 = 6;

/// Handshake types; from 1000 up to the high ones (conclusion, agreement, done) is a
/// rejection: 1000 + the reason.
pub(crate) const INDUCTION: u32 = 1;
pub(crate) const CONCLUSION: u32 = 0xffff_ffff;
pub(crate) const REJECTION: u32 = 1000;

pub(crate) fn is_rejection(kind: u32) -> bool {
    (REJECTION..0xffff_0000).contains(&kind)
}
/// The induction answer's extension field from an HSv5 listener.
pub(crate) const MAGIC: u16 = 0x4a17;

/// Extension flags in a conclusion's extension field.
pub(crate) const EXT_HSREQ: u16 = 1;
pub(crate) const EXT_KMREQ: u16 = 2;
pub(crate) const EXT_CONFIG: u16 = 4;

/// Handshake extension blocks.
pub(crate) const CMD_HSREQ: u16 = 1;
pub(crate) const CMD_HSRSP: u16 = 2;
pub(crate) const CMD_KMREQ: u16 = 3;
pub(crate) const CMD_KMRSP: u16 = 4;
pub(crate) const CMD_SID: u16 = 5;

/// SRT flags in HSREQ and HSRSP.
pub(crate) const FLAG_TSBPDSND: u32 = 0x01;
pub(crate) const FLAG_TSBPDRCV: u32 = 0x02;
pub(crate) const FLAG_CRYPT: u32 = 0x04;
pub(crate) const FLAG_TLPKTDROP: u32 = 0x08;
pub(crate) const FLAG_PERIODICNAK: u32 = 0x10;
pub(crate) const FLAG_REXMITFLG: u32 = 0x20;
pub(crate) const FLAGS: u32 =
    FLAG_TSBPDSND | FLAG_TSBPDRCV | FLAG_CRYPT | FLAG_TLPKTDROP | FLAG_PERIODICNAK | FLAG_REXMITFLG;
/// The SRT version this speaks: 1.5.3.
pub(crate) const VERSION: u32 = 0x0001_0503;

/// "Solo" packet position: each data packet is a whole message.
const POSITION_SOLO: u32 = 3 << 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Data {
    pub(crate) seq: u32,
    pub(crate) msgno: u32,
    /// Which key encrypted it: 0 none, 1 even, 2 odd.
    pub(crate) key: u8,
    pub(crate) retransmitted: bool,
    pub(crate) timestamp: u32,
    pub(crate) dest: u32,
    pub(crate) payload: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Control {
    pub(crate) kind: u16,
    pub(crate) subtype: u16,
    pub(crate) info: u32,
    pub(crate) timestamp: u32,
    pub(crate) dest: u32,
    pub(crate) cif: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Packet {
    Data(Data),
    Control(Control),
}

fn word(b: &[u8], i: usize) -> u32 {
    u32::from_be_bytes(b[i..i + 4].try_into().unwrap())
}

impl Packet {
    pub(crate) fn decode(b: &[u8]) -> Option<Packet> {
        if b.len() < HEADER {
            return None;
        }
        let (w0, w1, timestamp, dest) = (word(b, 0), word(b, 4), word(b, 8), word(b, 12));
        Some(if w0 & 0x8000_0000 == 0 {
            Packet::Data(Data {
                seq: w0,
                msgno: w1 & 0x03ff_ffff,
                key: ((w1 >> 27) & 3) as u8,
                retransmitted: w1 & (1 << 26) != 0,
                timestamp,
                dest,
                payload: b[HEADER..].to_vec(),
            })
        } else {
            Packet::Control(Control {
                kind: ((w0 >> 16) & 0x7fff) as u16,
                subtype: w0 as u16,
                info: w1,
                timestamp,
                dest,
                cif: b[HEADER..].to_vec(),
            })
        })
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(HEADER + MAX_PAYLOAD);
        match self {
            Packet::Data(d) => {
                b.extend((d.seq & 0x7fff_ffff).to_be_bytes());
                let w1 = POSITION_SOLO
                    | (d.key as u32 & 3) << 27
                    | (d.retransmitted as u32) << 26
                    | (d.msgno & 0x03ff_ffff);
                b.extend(w1.to_be_bytes());
                b.extend(d.timestamp.to_be_bytes());
                b.extend(d.dest.to_be_bytes());
                b.extend(&d.payload);
            }
            Packet::Control(c) => {
                b.extend((0x8000_0000 | (c.kind as u32) << 16 | c.subtype as u32).to_be_bytes());
                b.extend(c.info.to_be_bytes());
                b.extend(c.timestamp.to_be_bytes());
                b.extend(c.dest.to_be_bytes());
                b.extend(&c.cif);
            }
        }
        b
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Handshake {
    pub(crate) version: u32,
    pub(crate) encryption: u16,
    pub(crate) extension: u16,
    pub(crate) isn: u32,
    pub(crate) mtu: u32,
    pub(crate) flow_window: u32,
    pub(crate) kind: u32,
    pub(crate) socket_id: u32,
    pub(crate) cookie: u32,
    pub(crate) peer_ip: [u8; 16],
    /// (block type, its content).
    pub(crate) extensions: Vec<(u16, Vec<u8>)>,
}

impl Handshake {
    pub(crate) fn decode(cif: &[u8]) -> Option<Self> {
        if cif.len() < 48 {
            return None;
        }
        let mut extensions = Vec::new();
        let mut at = 48;
        while at + 4 <= cif.len() {
            let kind = u16::from_be_bytes([cif[at], cif[at + 1]]);
            let len = u16::from_be_bytes([cif[at + 2], cif[at + 3]]) as usize * 4;
            let content = cif.get(at + 4..at + 4 + len)?.to_vec();
            extensions.push((kind, content));
            at += 4 + len;
        }
        Some(Self {
            version: word(cif, 0),
            encryption: (word(cif, 4) >> 16) as u16,
            extension: word(cif, 4) as u16,
            isn: word(cif, 8),
            mtu: word(cif, 12),
            flow_window: word(cif, 16),
            kind: word(cif, 20),
            socket_id: word(cif, 24),
            cookie: word(cif, 28),
            peer_ip: cif[32..48].try_into().unwrap(),
            extensions,
        })
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(48 + 64);
        for w in [
            self.version,
            (self.encryption as u32) << 16 | self.extension as u32,
            self.isn,
            self.mtu,
            self.flow_window,
            self.kind,
            self.socket_id,
            self.cookie,
        ] {
            b.extend(w.to_be_bytes());
        }
        b.extend(self.peer_ip);
        for (kind, content) in &self.extensions {
            b.extend(kind.to_be_bytes());
            b.extend(((content.len() / 4) as u16).to_be_bytes());
            b.extend(content);
        }
        b
    }

    pub(crate) fn extension(&self, kind: u16) -> Option<&[u8]> {
        self.extensions
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, c)| c.as_slice())
    }
}

/// HSREQ or HSRSP: the version, the flags, and the latencies (ms) each way.
pub(crate) fn srt_options(receive_latency: u16, send_latency: u16) -> Vec<u8> {
    let mut b = Vec::with_capacity(12);
    b.extend(VERSION.to_be_bytes());
    b.extend(FLAGS.to_be_bytes());
    b.extend(((receive_latency as u32) << 16 | send_latency as u32).to_be_bytes());
    b
}

/// (version, flags, receive latency, send latency) from HSREQ or HSRSP.
pub(crate) fn read_srt_options(b: &[u8]) -> Option<(u32, u32, u16, u16)> {
    if b.len() < 12 {
        return None;
    }
    let delays = word(b, 8);
    Some((word(b, 0), word(b, 4), (delays >> 16) as u16, delays as u16))
}

/// A stream ID as libsrt sends it: the bytes of every 4 reversed (it writes the string
/// as host-order words), padded with zeros.
pub(crate) fn stream_id_block(id: &str) -> Vec<u8> {
    let mut b = id.as_bytes()[..id.len().min(512)].to_vec();
    b.resize(b.len().div_ceil(4) * 4, 0);
    for chunk in b.chunks_mut(4) {
        chunk.reverse();
    }
    b
}

pub(crate) fn read_stream_id(b: &[u8]) -> String {
    let mut b = b.to_vec();
    for chunk in b.chunks_mut(4) {
        chunk.reverse();
    }
    while b.last() == Some(&0) {
        b.pop();
    }
    String::from_utf8_lossy(&b).into_owned()
}

/// The handshake's peer address field, as libsrt writes it: an IPv4 address's bytes
/// reversed (a network-order word written as a host-order one).
pub(crate) fn peer_ip(ip: IpAddr) -> [u8; 16] {
    let mut b = [0u8; 16];
    match ip {
        IpAddr::V4(v4) => {
            let mut o = v4.octets();
            o.reverse();
            b[..4].copy_from_slice(&o);
        }
        IpAddr::V6(v6) => {
            let o = v6.octets();
            for (i, chunk) in o.chunks(4).enumerate() {
                for (j, byte) in chunk.iter().rev().enumerate() {
                    b[i * 4 + j] = *byte;
                }
            }
        }
    }
    b
}

/// How far `a` is after `b` in 31-bit sequence numbers (negative if before).
pub(crate) fn seq_diff(a: u32, b: u32) -> i32 {
    (a.wrapping_sub(b) << 1) as i32 >> 1
}

pub(crate) fn seq_add(a: u32, n: i32) -> u32 {
    a.wrapping_add(n as u32) & 0x7fff_ffff
}

/// A NAK's loss list: single sequence numbers, and ranges (first with the top bit set,
/// then last).
pub(crate) fn loss_list(ranges: &[(u32, u32)]) -> Vec<u8> {
    let mut b = Vec::new();
    for &(first, last) in ranges {
        if first == last {
            b.extend(first.to_be_bytes());
        } else {
            b.extend((first | 0x8000_0000).to_be_bytes());
            b.extend(last.to_be_bytes());
        }
    }
    b
}

pub(crate) fn read_loss_list(b: &[u8]) -> Vec<(u32, u32)> {
    let mut ranges = Vec::new();
    let mut words = b.as_chunks::<4>().0.iter().map(|w| u32::from_be_bytes(*w));
    while let Some(w) = words.next() {
        if w & 0x8000_0000 != 0 {
            let first = w & 0x7fff_ffff;
            let last = words.next().unwrap_or(first) & 0x7fff_ffff;
            ranges.push((first, last));
        } else {
            ranges.push((w, w));
        }
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_survive_a_round_trip() {
        let data = Packet::Data(Data {
            seq: 0x7fff_fffe,
            msgno: 42,
            key: 1,
            retransmitted: true,
            timestamp: 123_456,
            dest: 0xdead_beef,
            payload: vec![0x47; 188],
        });
        let bytes = data.encode();
        // PP = 11 (solo), O = 0, KK = 01, R = 1.
        assert_eq!(bytes[4], 0b1100_1100);
        assert_eq!(Packet::decode(&bytes), Some(data));
        let control = Packet::Control(Control {
            kind: ACK,
            subtype: 0,
            info: 7,
            timestamp: 1,
            dest: 2,
            cif: vec![0, 0, 0, 9],
        });
        let bytes = control.encode();
        assert_eq!(&bytes[..4], &[0x80, 0x02, 0, 0]);
        assert_eq!(Packet::decode(&bytes), Some(control));
        assert_eq!(Packet::decode(&bytes[..15]), None);
    }

    #[test]
    fn handshakes_and_their_extensions_survive_a_round_trip() {
        let hs = Handshake {
            version: 5,
            encryption: 2,
            extension: EXT_HSREQ | EXT_KMREQ | EXT_CONFIG,
            isn: 12345,
            mtu: MTU,
            flow_window: FLOW_WINDOW,
            kind: CONCLUSION,
            socket_id: 99,
            cookie: 0x1234_5678,
            peer_ip: peer_ip("127.0.0.1".parse().unwrap()),
            extensions: vec![
                (CMD_HSREQ, srt_options(120, 200)),
                (CMD_SID, stream_id_block("publish:live")),
            ],
        };
        let bytes = hs.encode();
        assert_eq!(&bytes[32..36], &[1, 0, 0, 127], "IPv4 as libsrt writes it");
        let back = Handshake::decode(&bytes).unwrap();
        assert_eq!(back, hs);
        assert_eq!(
            read_srt_options(back.extension(CMD_HSREQ).unwrap()),
            Some((VERSION, FLAGS, 120, 200))
        );
        assert_eq!(
            read_stream_id(back.extension(CMD_SID).unwrap()),
            "publish:live"
        );
    }

    #[test]
    fn stream_ids_go_in_reversed_words() {
        assert_eq!(stream_id_block("abcdef"), b"dcba\0\0fe");
        assert_eq!(read_stream_id(b"dcba\0\0fe"), "abcdef");
    }

    #[test]
    fn sequence_numbers_wrap_at_31_bits() {
        assert_eq!(seq_diff(5, 3), 2);
        assert_eq!(seq_diff(3, 5), -2);
        assert_eq!(seq_diff(1, 0x7fff_ffff), 2);
        assert_eq!(seq_add(0x7fff_ffff, 1), 0);
        let ranges = vec![(5, 5), (10, 20), (0x7fff_ffff, 0x7fff_ffff)];
        assert_eq!(read_loss_list(&loss_list(&ranges)), ranges);
    }
}
