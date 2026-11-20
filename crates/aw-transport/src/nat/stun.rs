//! STUN binding requests (RFC 5389): the address and port the internet sees for one of
//! our UDP sockets. Only the binding request is needed; no credentials, no TURN.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};

/// Public STUN servers tried in turn. Only the binding request is sent: an empty message
/// that asks "what address do you see me at?".
pub const DEFAULT_SERVERS: &[&str] = &["stun.cloudflare.com:3478", "stun.l.google.com:19302"];

const MAGIC_COOKIE: u32 = 0x2112_A442;
const BINDING_REQUEST: u16 = 0x0001;
const BINDING_SUCCESS: u16 = 0x0101;
const MAPPED_ADDRESS: u16 = 0x0001;
const XOR_MAPPED_ADDRESS: u16 = 0x0020;

/// The public address of a fresh UDP socket on `local_ip`, from the first of `servers`
/// that answers. The IP is the one viewers on the internet would reach; the port is only
/// that socket's.
pub fn public_address(
    local_ip: IpAddr,
    servers: &[String],
    timeout: Duration,
) -> Result<SocketAddr> {
    let socket = UdpSocket::bind((local_ip, 0)).context("could not open a socket for STUN")?;
    let mut last_error = anyhow!("no STUN server given");
    for server in servers {
        let resolved = server
            .to_socket_addrs()
            .ok()
            .and_then(|mut all| all.find(|a| a.is_ipv4() == local_ip.is_ipv4()));
        let Some(server_addr) = resolved else {
            last_error = anyhow!("could not find {server}");
            continue;
        };
        match binding(&socket, server_addr, timeout) {
            Ok(addr) => return Ok(addr),
            Err(e) => last_error = e.context(format!("{server} did not answer")),
        }
    }
    Err(last_error)
}

/// One binding request from `socket` to `server`, sent again after 250 and 750 ms if no
/// answer comes, as RFC 5389 asks of clients on lossy links.
pub fn binding(socket: &UdpSocket, server: SocketAddr, timeout: Duration) -> Result<SocketAddr> {
    let mut transaction = [0u8; 12];
    getrandom::fill(&mut transaction).map_err(|e| anyhow!("no random numbers: {e}"))?;
    let request = encode_request(&transaction);
    let deadline = Instant::now() + timeout;
    let mut resend_at = Instant::now();
    let mut wait = Duration::from_millis(250);
    let mut buf = [0u8; 576];
    while Instant::now() < deadline {
        if Instant::now() >= resend_at {
            socket.send_to(&request, server)?;
            resend_at = Instant::now() + wait;
            wait *= 2;
        }
        let until = resend_at.min(deadline);
        socket.set_read_timeout(Some(
            until
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(1)),
        ))?;
        match socket.recv_from(&mut buf) {
            Ok((n, from)) if from == server => {
                if let Some(mapped) = parse_response(&buf[..n], &transaction) {
                    return Ok(mapped);
                }
            }
            Ok(_) => {}
            Err(e) if is_timeout(&e) => {}
            Err(e) => return Err(e.into()),
        }
    }
    bail!("no answer in {} ms", timeout.as_millis())
}

fn is_timeout(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::TimedOut
            // Windows: ICMP port unreachable from an earlier send.
            | std::io::ErrorKind::ConnectionReset
    )
}

pub fn encode_request(transaction: &[u8; 12]) -> [u8; 20] {
    let mut m = [0u8; 20];
    m[0..2].copy_from_slice(&BINDING_REQUEST.to_be_bytes());
    // Length 0: no attributes.
    m[4..8].copy_from_slice(&MAGIC_COOKIE.to_be_bytes());
    m[8..20].copy_from_slice(transaction);
    m
}

/// The mapped address in a binding success response to `transaction`.
pub fn parse_response(m: &[u8], transaction: &[u8; 12]) -> Option<SocketAddr> {
    if m.len() < 20
        || u16::from_be_bytes([m[0], m[1]]) != BINDING_SUCCESS
        || u32::from_be_bytes([m[4], m[5], m[6], m[7]]) != MAGIC_COOKIE
        || &m[8..20] != transaction
    {
        return None;
    }
    let length = u16::from_be_bytes([m[2], m[3]]) as usize;
    let attributes = m.get(20..20 + length)?;
    let mut plain = None;
    let mut at = 0;
    while at + 4 <= attributes.len() {
        let kind = u16::from_be_bytes([attributes[at], attributes[at + 1]]);
        let len = u16::from_be_bytes([attributes[at + 2], attributes[at + 3]]) as usize;
        let value = attributes.get(at + 4..at + 4 + len)?;
        match kind {
            XOR_MAPPED_ADDRESS => return address(value, Some(transaction)),
            MAPPED_ADDRESS => plain = address(value, None),
            _ => {}
        }
        // Values are padded to four bytes.
        at += 4 + len.div_ceil(4) * 4;
    }
    plain
}

/// An address attribute's value; `xor` with the transaction for XOR-MAPPED-ADDRESS.
fn address(v: &[u8], xor: Option<&[u8; 12]>) -> Option<SocketAddr> {
    let cookie = MAGIC_COOKIE.to_be_bytes();
    let mut port = u16::from_be_bytes([*v.get(2)?, *v.get(3)?]);
    if xor.is_some() {
        port ^= (MAGIC_COOKIE >> 16) as u16;
    }
    let ip = match v.get(1)? {
        0x01 => {
            let mut b: [u8; 4] = v.get(4..8)?.try_into().ok()?;
            if xor.is_some() {
                for (x, c) in b.iter_mut().zip(cookie) {
                    *x ^= c;
                }
            }
            IpAddr::V4(Ipv4Addr::from(b))
        }
        0x02 => {
            let mut b: [u8; 16] = v.get(4..20)?.try_into().ok()?;
            if let Some(t) = xor {
                let key: Vec<u8> = cookie.iter().chain(t.iter()).copied().collect();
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
    use std::thread;

    #[test]
    fn reads_the_rfc_5769_sample_response() {
        let transaction = [
            0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34, 0xd6, 0x86, 0xfa, 0x87, 0xdf, 0xae,
        ];
        let response: Vec<u8> = [
            "0101003c2112a442b7e7a701bc34d686fa87dfae",
            "8022000b7465737420766563746f7220",
            "002000080001a147e112a643",
            "000800142b91f599fd9e90c38c7489f92af9ba53f06be7d7",
            "80280004c07d4c96",
        ]
        .concat()
        .as_bytes()
        .chunks(2)
        .map(|h| u8::from_str_radix(std::str::from_utf8(h).unwrap(), 16).unwrap())
        .collect();
        assert_eq!(
            parse_response(&response, &transaction),
            Some("192.0.2.1:32853".parse().unwrap())
        );
        // Another transaction's answer is not ours.
        assert_eq!(parse_response(&response, &[0; 12]), None);
    }

    #[test]
    fn asks_a_server_for_our_address() {
        // A fake server that answers with the address it saw, after ignoring the first
        // request, as a lossy link would.
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let server_addr = server.local_addr().unwrap();
        thread::spawn(move || {
            let mut buf = [0u8; 64];
            let mut seen = 0;
            while let Ok((n, from)) = server.recv_from(&mut buf) {
                seen += 1;
                if n < 20 || seen == 1 {
                    continue;
                }
                let mut reply = vec![0x01, 0x01, 0, 12];
                reply.extend_from_slice(&buf[4..20]);
                let SocketAddr::V4(v4) = from else { continue };
                let port = v4.port() ^ (MAGIC_COOKIE >> 16) as u16;
                let ip = u32::from(*v4.ip()) ^ MAGIC_COOKIE;
                reply.extend_from_slice(&[0x00, 0x20, 0, 8, 0, 1]);
                reply.extend_from_slice(&port.to_be_bytes());
                reply.extend_from_slice(&ip.to_be_bytes());
                let _ = server.send_to(&reply, from);
            }
        });
        let local: IpAddr = "127.0.0.1".parse().unwrap();
        let found = public_address(
            local,
            &["127.0.0.1:1".into(), server_addr.to_string()],
            Duration::from_millis(1500),
        )
        .unwrap();
        assert_eq!(found.ip(), local);
        assert_ne!(found.port(), 0);
    }
}
