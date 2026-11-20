//! NAT-PMP (RFC 6886): port forwarding on Apple routers and others without UPnP. Small
//! fixed-size UDP messages to the default gateway on port 5351.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};

use super::Protocol;

pub const PORT: u16 = 5351;

/// What the router gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mapping {
    pub external: u16,
    /// Seconds until the router drops it unless it is asked again.
    pub lifetime: u32,
}

/// The router's address on the internet side.
pub fn external_ip(gateway: SocketAddr, timeout: Duration) -> Result<Ipv4Addr> {
    let reply = exchange(gateway, &[0, 0], 12, timeout)?;
    Ok(Ipv4Addr::new(reply[8], reply[9], reply[10], reply[11]))
}

/// Forwards a port on the router (`external` is a wish; the router says what it gave)
/// to `internal` on this PC, for `lifetime` seconds.
pub fn map(
    gateway: SocketAddr,
    protocol: Protocol,
    internal: u16,
    external: u16,
    lifetime: u32,
    timeout: Duration,
) -> Result<Mapping> {
    let mut request = vec![0, opcode(protocol), 0, 0];
    request.extend_from_slice(&internal.to_be_bytes());
    request.extend_from_slice(&external.to_be_bytes());
    request.extend_from_slice(&lifetime.to_be_bytes());
    let reply = exchange(gateway, &request, 16, timeout)?;
    Ok(Mapping {
        external: u16::from_be_bytes([reply[10], reply[11]]),
        lifetime: u32::from_be_bytes([reply[12], reply[13], reply[14], reply[15]]),
    })
}

/// Removes a mapping (a lifetime of 0 asks for that).
pub fn unmap(
    gateway: SocketAddr,
    protocol: Protocol,
    internal: u16,
    timeout: Duration,
) -> Result<()> {
    map(gateway, protocol, internal, 0, 0, timeout).map(|_| ())
}

fn opcode(protocol: Protocol) -> u8 {
    match protocol {
        Protocol::Udp => 1,
        Protocol::Tcp => 2,
    }
}

/// Sends `request` until a reply of `len` bytes comes, 250 ms apart and then doubling,
/// as RFC 6886 asks.
fn exchange(gateway: SocketAddr, request: &[u8], len: usize, timeout: Duration) -> Result<Vec<u8>> {
    let local = crate::rtc::route_to(gateway).unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let socket = UdpSocket::bind((local, 0))?;
    let deadline = Instant::now() + timeout;
    let mut wait = Duration::from_millis(250);
    let mut buf = [0u8; 64];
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
            // Answers come from the gateway, opcode + 128.
            if from.ip() != gateway.ip() || n < len || buf[1] != request[1] + 128 {
                continue;
            }
            let result = u16::from_be_bytes([buf[2], buf[3]]);
            if result != 0 {
                bail!("the router refused (NAT-PMP: {})", describe(result));
            }
            return Ok(buf[..n].to_vec());
        }
    }
    Err(anyhow!("the router did not answer NAT-PMP"))
}

fn describe(result: u16) -> &'static str {
    match result {
        1 => "unsupported version",
        2 => "not allowed; it may be turned off",
        3 => "the router has no internet connection",
        4 => "the router has no ports to spare",
        5 => "unsupported request",
        _ => "unknown error",
    }
}

/// The default gateway: where this PC sends traffic for the internet, and where both
/// NAT-PMP and PCP are spoken to.
#[cfg(windows)]
pub fn default_gateway() -> Result<Ipv4Addr> {
    use windows::Win32::NetworkManagement::IpHelper::{GetBestRoute, MIB_IPFORWARDROW};
    let destination = u32::from_ne_bytes([8, 8, 8, 8]);
    let mut row = MIB_IPFORWARDROW::default();
    let error = unsafe { GetBestRoute(destination, None, &mut row) };
    if error != 0 {
        bail!("Windows has no route to the internet (error {error})");
    }
    let hop = Ipv4Addr::from(row.dwForwardNextHop.to_ne_bytes());
    if hop.is_unspecified() {
        bail!("there is no router between this PC and the internet");
    }
    Ok(hop)
}

/// The default gateway, as macOS' own `route` tells it: reading the routing table
/// directly means a socket of a kind (and message layouts) that differ between versions
/// of macOS, where the tool's "gateway:" line has not changed.
#[cfg(target_os = "macos")]
pub fn default_gateway() -> Result<Ipv4Addr> {
    let output = std::process::Command::new("/sbin/route")
        .args(["-n", "get", "default"])
        .output()
        .map_err(|e| anyhow::anyhow!("macOS would not say its route to the internet: {e}"))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let gateway = text.lines().find_map(|line| line.trim().strip_prefix("gateway:")).map(str::trim);
    match gateway.map(str::parse::<Ipv4Addr>) {
        Some(Ok(hop)) if !hop.is_unspecified() => Ok(hop),
        // Named by interface, not address: a link with no router on it (a VPN, a tether).
        Some(_) => bail!("there is no router between this Mac and the internet"),
        None => bail!("macOS has no route to the internet"),
    }
}

#[cfg(test)]
pub(crate) mod fake {
    //! A fake NAT-PMP router on 127.0.0.1.

    use std::collections::HashMap;
    use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
    use std::sync::{Arc, Mutex};
    use std::thread;

    #[derive(Default)]
    pub struct Router {
        /// (opcode, internal port) -> (external port, lifetime)
        pub mappings: Mutex<HashMap<(u8, u16), (u16, u32)>>,
        pub external_ip: Option<Ipv4Addr>,
        /// Gives this external port instead of the one asked for.
        pub instead: Option<u16>,
    }

    pub fn start(router: Arc<Router>) -> SocketAddr {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        thread::spawn(move || {
            let mut buf = [0u8; 64];
            while let Ok((n, from)) = socket.recv_from(&mut buf) {
                let op = buf[1];
                let mut reply = vec![0, op + 128, 0, 0, 0, 0, 0, 7];
                if op == 0 && n >= 2 {
                    reply.extend_from_slice(
                        &router
                            .external_ip
                            .unwrap_or(Ipv4Addr::new(203, 0, 113, 9))
                            .octets(),
                    );
                } else if (op == 1 || op == 2) && n >= 12 {
                    let internal = u16::from_be_bytes([buf[4], buf[5]]);
                    let wanted = u16::from_be_bytes([buf[6], buf[7]]);
                    let lifetime = u32::from_be_bytes([buf[8], buf[9], buf[10], buf[11]]);
                    let mut mappings = router.mappings.lock().unwrap();
                    let external = if lifetime == 0 {
                        mappings.remove(&(op, internal));
                        0
                    } else {
                        let external = router.instead.unwrap_or(wanted);
                        mappings.insert((op, internal), (external, lifetime));
                        external
                    };
                    reply.extend_from_slice(&internal.to_be_bytes());
                    reply.extend_from_slice(&external.to_be_bytes());
                    reply.extend_from_slice(&lifetime.to_be_bytes());
                } else {
                    reply[3] = 5;
                }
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

    #[test]
    fn maps_and_unmaps_ports_on_a_router() {
        let router = Arc::new(fake::Router {
            instead: Some(51000),
            ..Default::default()
        });
        let gateway = fake::start(router.clone());
        let timeout = Duration::from_secs(2);
        assert_eq!(
            external_ip(gateway, timeout).unwrap(),
            Ipv4Addr::new(203, 0, 113, 9)
        );
        let mapping = map(gateway, Protocol::Udp, 47800, 47800, 3600, timeout).unwrap();
        // The router may give another port than the one asked for.
        assert_eq!(
            mapping,
            Mapping {
                external: 51000,
                lifetime: 3600
            }
        );
        assert_eq!(
            router.mappings.lock().unwrap().get(&(1, 47800)),
            Some(&(51000, 3600))
        );
        unmap(gateway, Protocol::Udp, 47800, timeout).unwrap();
        assert!(router.mappings.lock().unwrap().is_empty());
    }

    #[test]
    fn a_silent_router_is_given_up_on() {
        let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
        let started = Instant::now();
        let error =
            external_ip(silent.local_addr().unwrap(), Duration::from_millis(600)).unwrap_err();
        assert!(error.to_string().contains("did not answer"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
