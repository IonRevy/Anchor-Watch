//! PCP (RFC 6887): NAT-PMP's successor, spoken by newer routers. The same UDP port 5351
//! on the default gateway, but larger messages: every request carries this PC's own
//! address and a random nonce that names the mapping, and the router's answer carries
//! its address on the internet side, so there is no separate address request.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};

use super::Protocol;

pub const PORT: u16 = 5351;

const VERSION: u8 = 2;
/// The MAP opcode: forward a port to this PC.
const MAP: u8 = 1;
/// The common header, then the MAP opcode's own data.
const HEADER: usize = 24;
const MAP_DATA: usize = 36;
const MESSAGE: usize = HEADER + MAP_DATA;

/// What the router gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mapping {
    pub external: u16,
    /// The router's address on the internet side, where the port is open.
    pub external_ip: IpAddr,
    /// Seconds until the router drops it unless it is asked again.
    pub lifetime: u32,
}

/// Forwards a port on the router (`external` is a wish; the router says what it gave)
/// to `internal` on `client_ip`, this PC's own address, for `lifetime` seconds. The
/// `nonce` names the mapping: asking again with the same one renews it rather than
/// making another.
#[allow(clippy::too_many_arguments)]
pub fn map(
    gateway: SocketAddr,
    client_ip: IpAddr,
    nonce: &[u8; 12],
    protocol: Protocol,
    internal: u16,
    external: u16,
    lifetime: u32,
    timeout: Duration,
) -> Result<Mapping> {
    let mut request = Vec::with_capacity(MESSAGE);
    request.extend_from_slice(&[VERSION, MAP, 0, 0]);
    request.extend_from_slice(&lifetime.to_be_bytes());
    request.extend_from_slice(&as_v6(client_ip).octets());
    request.extend_from_slice(nonce);
    request.extend_from_slice(&[protocol_number(protocol), 0, 0, 0]);
    request.extend_from_slice(&internal.to_be_bytes());
    request.extend_from_slice(&external.to_be_bytes());
    // No wish for the external address: the router's own.
    request.extend_from_slice(&as_v6(IpAddr::V4(Ipv4Addr::UNSPECIFIED)).octets());
    let reply = exchange(gateway, client_ip, &request, nonce, timeout)?;
    let mut ip = [0u8; 16];
    ip.copy_from_slice(&reply[44..60]);
    Ok(Mapping {
        external: u16::from_be_bytes([reply[42], reply[43]]),
        external_ip: from_v6(Ipv6Addr::from(ip)),
        lifetime: u32::from_be_bytes([reply[4], reply[5], reply[6], reply[7]]),
    })
}

/// Removes a mapping (a lifetime of 0 asks for that), by the same nonce it was made with.
pub fn unmap(
    gateway: SocketAddr,
    client_ip: IpAddr,
    nonce: &[u8; 12],
    protocol: Protocol,
    internal: u16,
    timeout: Duration,
) -> Result<()> {
    map(gateway, client_ip, nonce, protocol, internal, 0, 0, timeout).map(|_| ())
}

/// A fresh nonce to name a mapping by.
pub fn new_nonce() -> [u8; 12] {
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).expect("the OS random number generator failed");
    nonce
}

fn protocol_number(protocol: Protocol) -> u8 {
    match protocol {
        Protocol::Tcp => 6,
        Protocol::Udp => 17,
    }
}

/// PCP writes every address as 16 bytes: an IPv4 address as its IPv4-mapped form.
fn as_v6(ip: IpAddr) -> Ipv6Addr {
    match ip {
        IpAddr::V4(v4) => v4.to_ipv6_mapped(),
        IpAddr::V6(v6) => v6,
    }
}

fn from_v6(ip: Ipv6Addr) -> IpAddr {
    match ip.to_ipv4_mapped() {
        Some(v4) => IpAddr::V4(v4),
        None => IpAddr::V6(ip),
    }
}

/// Sends `request` until a MAP reply carrying `nonce` comes, 250 ms apart and then
/// doubling. Replies naming another mapping are not ours and are skipped. The request
/// goes from `client_ip`, since the router checks that it matches the address inside.
fn exchange(
    gateway: SocketAddr,
    client_ip: IpAddr,
    request: &[u8],
    nonce: &[u8; 12],
    timeout: Duration,
) -> Result<[u8; MESSAGE]> {
    let socket = UdpSocket::bind((client_ip, 0)).or_else(|_| {
        let local = crate::rtc::route_to(gateway).unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        UdpSocket::bind((local, 0))
    })?;
    let deadline = Instant::now() + timeout;
    let mut wait = Duration::from_millis(250);
    let mut buf = [0u8; 1100];
    while Instant::now() < deadline {
        socket.send_to(request, gateway)?;
        let until = (Instant::now() + wait).min(deadline);
        // Doubled up to a cap, so a read that fails at once never runs this away.
        wait = (wait * 2).min(Duration::from_secs(2));
        while Instant::now() < until {
            socket.set_read_timeout(Some(
                until
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(1)),
            ))?;
            let (n, from) = match socket.recv_from(&mut buf) {
                Ok(got) => got,
                // The gateway says nothing listens there (ICMP port unreachable, which
                // Windows reports on the next read): no point asking again.
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {
                    bail!("nothing answers on the router's port {}", gateway.port());
                }
                // The wait ran out (or the read failed): ask again.
                Err(_) => break,
            };
            if from.ip() != gateway.ip() || n < 4 {
                continue;
            }
            // A router that only speaks NAT-PMP answers a version it does not know with
            // NAT-PMP's own "unsupported version": version 0.
            if buf[0] == 0 {
                bail!("the router speaks NAT-PMP, not PCP");
            }
            // Answers have the R bit set beside the opcode, and carry our nonce.
            if n < MESSAGE || buf[1] != MAP | 0x80 || buf[24..36] != nonce[..] {
                continue;
            }
            let result = buf[3];
            if result != 0 {
                bail!("the router refused (PCP: {})", describe(result));
            }
            let mut reply = [0u8; MESSAGE];
            reply.copy_from_slice(&buf[..MESSAGE]);
            return Ok(reply);
        }
    }
    Err(anyhow!("the router did not answer PCP"))
}

fn describe(result: u8) -> &'static str {
    match result {
        1 => "unsupported version",
        2 => "not allowed; it may be turned off",
        3 => "malformed request",
        4 => "unsupported request",
        5 => "unsupported option",
        6 => "malformed option",
        7 => "the router has no internet connection",
        8 => "the router has no ports to spare",
        9 => "unsupported protocol",
        10 => "this PC has used up its share of ports",
        11 => "the router cannot give that port or address",
        12 => "the request came from another address than it names",
        13 => "too many remote peers",
        _ => "unknown error",
    }
}

#[cfg(test)]
pub(crate) mod fake {
    //! A fake PCP router on 127.0.0.1.

    use std::collections::HashMap;
    use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use super::{MAP, MESSAGE, VERSION};

    #[derive(Default)]
    pub struct Router {
        /// (protocol number, internal port) -> (external port, lifetime)
        pub mappings: Mutex<HashMap<(u8, u16), (u16, u32)>>,
        pub external_ip: Option<Ipv4Addr>,
        /// Gives this external port instead of the one asked for.
        pub instead: Option<u16>,
        /// Answers as a router that speaks NAT-PMP only: version 0, unsupported version.
        pub natpmp_only: bool,
        /// Answers with a nonce other than the one asked with, as if for another mapping.
        pub wrong_nonce: bool,
    }

    pub fn start(router: Arc<Router>) -> SocketAddr {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        thread::spawn(move || {
            let mut buf = [0u8; 1100];
            while let Ok((n, from)) = socket.recv_from(&mut buf) {
                if n < 2 {
                    continue;
                }
                if router.natpmp_only {
                    let _ = socket.send_to(&[0, buf[1] | 0x80, 0, 1], from);
                    continue;
                }
                let op = buf[1];
                let mut reply = [0u8; MESSAGE];
                reply[0] = VERSION;
                reply[1] = op | 0x80;
                reply[11] = 7; // epoch
                let result = if buf[0] != VERSION {
                    1
                } else if op != MAP {
                    4
                } else if n < MESSAGE {
                    3
                } else {
                    0
                };
                if result != 0 {
                    reply[3] = result;
                    let _ = socket.send_to(&reply, from);
                    continue;
                }
                let lifetime = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
                let protocol = buf[36];
                let internal = u16::from_be_bytes([buf[40], buf[41]]);
                let wanted = u16::from_be_bytes([buf[42], buf[43]]);
                let mut mappings = router.mappings.lock().unwrap();
                let external = if lifetime == 0 {
                    mappings.remove(&(protocol, internal));
                    0
                } else {
                    let external = router.instead.unwrap_or(wanted);
                    mappings.insert((protocol, internal), (external, lifetime));
                    external
                };
                reply[4..8].copy_from_slice(&lifetime.to_be_bytes());
                reply[24..36].copy_from_slice(&buf[24..36]);
                if router.wrong_nonce {
                    reply[24] ^= 0xff;
                }
                reply[36] = protocol;
                reply[40..42].copy_from_slice(&internal.to_be_bytes());
                reply[42..44].copy_from_slice(&external.to_be_bytes());
                let ip = router
                    .external_ip
                    .unwrap_or(Ipv4Addr::new(203, 0, 113, 9))
                    .to_ipv6_mapped();
                reply[44..60].copy_from_slice(&ip.octets());
                let _ = socket.send_to(&reply, from);
            }
        });
        addr
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    const LOCAL: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

    #[test]
    fn maps_and_unmaps_ports_on_a_router() {
        let router = Arc::new(fake::Router {
            instead: Some(51000),
            ..Default::default()
        });
        let gateway = fake::start(router.clone());
        let timeout = Duration::from_secs(2);
        let nonce = new_nonce();
        assert_ne!(nonce, new_nonce());
        let mapping = map(
            gateway,
            LOCAL,
            &nonce,
            Protocol::Udp,
            47800,
            47800,
            3600,
            timeout,
        )
        .unwrap();
        // The router may give another port than the one asked for, and says where it is.
        assert_eq!(
            mapping,
            Mapping {
                external: 51000,
                external_ip: "203.0.113.9".parse().unwrap(),
                lifetime: 3600
            }
        );
        assert_eq!(
            router.mappings.lock().unwrap().get(&(17, 47800)),
            Some(&(51000, 3600))
        );
        unmap(gateway, LOCAL, &nonce, Protocol::Udp, 47800, timeout).unwrap();
        assert!(router.mappings.lock().unwrap().is_empty());
    }

    #[test]
    fn a_reply_for_another_mapping_is_not_taken() {
        let router = Arc::new(fake::Router {
            wrong_nonce: true,
            ..Default::default()
        });
        let gateway = fake::start(router);
        let started = Instant::now();
        let error = map(
            gateway,
            LOCAL,
            &new_nonce(),
            Protocol::Tcp,
            47800,
            47800,
            3600,
            Duration::from_millis(600),
        )
        .unwrap_err();
        assert!(error.to_string().contains("did not answer"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_router_that_only_speaks_nat_pmp_is_told_apart() {
        let router = Arc::new(fake::Router {
            natpmp_only: true,
            ..Default::default()
        });
        let gateway = fake::start(router);
        let error = map(
            gateway,
            LOCAL,
            &new_nonce(),
            Protocol::Tcp,
            47800,
            47800,
            3600,
            Duration::from_secs(2),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("speaks NAT-PMP, not PCP"),
            "{error}"
        );
    }

    #[test]
    fn a_silent_router_is_given_up_on() {
        let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
        let started = Instant::now();
        let error = map(
            silent.local_addr().unwrap(),
            LOCAL,
            &new_nonce(),
            Protocol::Udp,
            47800,
            47800,
            3600,
            Duration::from_millis(600),
        )
        .unwrap_err();
        assert!(error.to_string().contains("did not answer"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
