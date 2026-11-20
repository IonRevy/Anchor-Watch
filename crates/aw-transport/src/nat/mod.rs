//! Reaching the host from the internet: the address the internet sees (STUN), and the
//! router forwarding our signaling and media ports to us (UPnP, else PCP or NAT-PMP).
//!
//! When the router forwards them, viewers anywhere reach the host at its public address
//! with the same signaling and the same ICE-lite media as on the LAN: the host simply
//! offers its public address as a second candidate. The way is only called open when a
//! STUN server confirms the address the router gave: the router's word alone is not
//! taken, since anything on the LAN can answer a UPnP search. When it cannot — no UPnP,
//! PCP or NAT-PMP, or an internet provider that shares one address among many customers
//! (CGNAT), where forwarding on the home router does not help — the host is told why,
//! and what a manual port forward would need.

mod http;
pub mod natpmp;
pub mod pcp;
mod portmap;
pub mod stun;
pub mod upnp;

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

pub use portmap::{LEASE, Method, PortMap, Routers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Tcp,
    Udp,
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Protocol::Tcp => "TCP",
            Protocol::Udp => "UDP",
        })
    }
}

/// Whether viewers on the internet can reach the host, and if not, why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The router forwards our ports, and a STUN server confirmed its address is the one
    /// the internet sees: viewers anywhere reach signaling at `signal`.
    Open {
        signal: SocketAddr,
        media: SocketAddr,
        method: Method,
        /// The extra UDP ports asked for (a relay's pool): each port on this PC and the
        /// address it is reached at. Those the router would not forward are missing.
        pool: Vec<(u16, SocketAddr)>,
    },
    /// The router forwards, but its own address is not the internet's: the internet
    /// provider, or a second router, shares one address among many (CGNAT, double NAT).
    Shared {
        router_ip: IpAddr,
        public_ip: Option<IpAddr>,
    },
    /// The router did not forward our ports (no UPnP, PCP or NAT-PMP, or it refused).
    /// Forwarding them by hand to `local_ip` would work.
    NotForwarded {
        public_ip: IpAddr,
        local_ip: IpAddr,
        reason: String,
    },
    /// No answer from the internet or a router.
    Offline { reason: String },
}

/// The outcome of opening the way in: what viewers can do, and the forwards to keep
/// while they do it (dropping them closes the ports again).
pub struct Internet {
    pub verdict: Verdict,
    pub ports: Option<PortMap>,
}

/// Asks the router to forward `tcp` (signaling) and `udp` (media) on `local_ip`, plus
/// `extra_udp` as far as it will (a relay's pool), and checks the router's address
/// against the one the internet sees.
pub fn open(
    local_ip: IpAddr,
    tcp: u16,
    udp: u16,
    extra_udp: &[u16],
    stun_servers: &[String],
    routers: &Routers,
) -> Internet {
    let public_ip = stun::public_address(local_ip, stun_servers, Duration::from_secs(3))
        .ok()
        .map(|a| a.ip());
    match PortMap::open(local_ip, tcp, udp, extra_udp, routers) {
        Ok(ports) => {
            let router_ip = ports.external_ip;
            // Without a STUN answer the router's address cannot be checked, and a
            // device on the LAN could have answered the UPnP search in its place; do
            // not send viewers to an address nobody confirmed. Dropping `ports` takes
            // the forwards down again.
            let Some(public_ip) = public_ip else {
                return Internet {
                    verdict: Verdict::Offline {
                        reason: format!(
                            "the router forwarded the ports to {router_ip}, but no STUN server answered to confirm that address"
                        ),
                    },
                    ports: None,
                };
            };
            if !is_public(router_ip) || public_ip != router_ip {
                // Forwarding on this router leads nowhere; take the forwards down again.
                return Internet {
                    verdict: Verdict::Shared {
                        router_ip,
                        public_ip: Some(public_ip),
                    },
                    ports: None,
                };
            }
            Internet {
                verdict: Verdict::Open {
                    signal: SocketAddr::new(router_ip, ports.tcp),
                    media: SocketAddr::new(router_ip, ports.udp),
                    method: ports.method.clone(),
                    pool: ports
                        .extra
                        .iter()
                        .map(|(internal, external)| {
                            (*internal, SocketAddr::new(router_ip, *external))
                        })
                        .collect(),
                },
                ports: Some(ports),
            }
        }
        Err(e) => Internet {
            verdict: match public_ip {
                Some(public_ip) => Verdict::NotForwarded {
                    public_ip,
                    local_ip,
                    reason: format!("{e:#}"),
                },
                None => Verdict::Offline {
                    reason: format!("no STUN server answered, and {e:#}"),
                },
            },
            ports: None,
        },
    }
}

/// An address on the internet (not private, loopback, link-local, shared, reserved,
/// multicast or unspecified): the relay's own rule, so the two never disagree.
pub use aw_turn::server::is_public;

/// An address on this side of the router: the LAN, or this PC.
pub fn is_local_network(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            // An IPv4 address written as IPv6 is judged as the IPv4 address.
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_local_network(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            v6.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::UdpSocket;
    use std::sync::Arc;
    use std::thread;

    use super::*;

    /// A fake STUN server that says the internet sees us at `seen`.
    fn stun_saying(seen: SocketAddr) -> String {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        thread::spawn(move || {
            let mut buf = [0u8; 64];
            while let Ok((n, from)) = server.recv_from(&mut buf) {
                if n < 20 {
                    continue;
                }
                let SocketAddr::V4(v4) = seen else { return };
                let mut reply = vec![0x01, 0x01, 0, 12];
                reply.extend_from_slice(&buf[4..20]);
                reply.extend_from_slice(&[0x00, 0x01, 0, 8, 0, 1]);
                reply.extend_from_slice(&v4.port().to_be_bytes());
                reply.extend_from_slice(&v4.ip().octets());
                let _ = server.send_to(&reply, from);
            }
        });
        addr.to_string()
    }

    fn fake_routers(external_ip: &str) -> (Routers, Arc<upnp::fake::Router>) {
        let router = Arc::new(upnp::fake::Router {
            external_ip: external_ip.into(),
            ..Default::default()
        });
        let silent = Box::leak(Box::new(UdpSocket::bind("127.0.0.1:0").unwrap()));
        (
            Routers {
                ssdp: upnp::fake::start(router.clone()),
                pcp: Some(silent.local_addr().unwrap()),
                natpmp: Some(silent.local_addr().unwrap()),
                timeout: Duration::from_millis(1500),
            },
            router,
        )
    }

    #[test]
    fn a_forwarding_router_on_the_internet_opens_the_way() {
        let (routers, router) = fake_routers("203.0.113.7");
        let stun = stun_saying("203.0.113.7:61000".parse().unwrap());
        let internet = open(
            "127.0.0.1".parse().unwrap(),
            47800,
            47800,
            &[],
            &[stun],
            &routers,
        );
        assert_eq!(
            internet.verdict,
            Verdict::Open {
                signal: "203.0.113.7:47800".parse().unwrap(),
                media: "203.0.113.7:47800".parse().unwrap(),
                method: Method::Upnp {
                    router: "Test Router".into()
                },
                pool: Vec::new(),
            }
        );
        assert_eq!(router.mappings.lock().unwrap().len(), 2);
        drop(internet);
        assert!(router.mappings.lock().unwrap().is_empty());
    }

    #[test]
    fn a_router_nobody_confirmed_is_not_trusted() {
        // The router says it is 203.0.113.7, but no STUN server answers: the forwards
        // are taken down again, and the way is not called open.
        let (routers, router) = fake_routers("203.0.113.7");
        let internet = open(
            "127.0.0.1".parse().unwrap(),
            47800,
            47800,
            &[],
            &["127.0.0.1:1".into()],
            &routers,
        );
        assert!(
            matches!(internet.verdict, Verdict::Offline { .. }),
            "{:?}",
            internet.verdict
        );
        assert!(internet.ports.is_none());
        assert!(router.mappings.lock().unwrap().is_empty());
    }

    #[test]
    fn a_shared_address_is_told_apart_and_nothing_stays_forwarded() {
        // The router's own address is in the CGNAT range.
        let (routers, router) = fake_routers("100.72.1.9");
        let stun = stun_saying("198.51.100.4:61000".parse().unwrap());
        let internet = open(
            "127.0.0.1".parse().unwrap(),
            47800,
            47800,
            &[],
            &[stun],
            &routers,
        );
        assert!(
            matches!(internet.verdict, Verdict::Shared { .. }),
            "{:?}",
            internet.verdict
        );
        assert!(internet.ports.is_none());
        assert!(router.mappings.lock().unwrap().is_empty());

        // A public router address that is not the one the internet sees: a second router.
        let (routers, _) = fake_routers("203.0.113.7");
        let stun = stun_saying("198.51.100.4:61000".parse().unwrap());
        let internet = open(
            "127.0.0.1".parse().unwrap(),
            47800,
            47800,
            &[],
            &[stun],
            &routers,
        );
        assert!(matches!(internet.verdict, Verdict::Shared { .. }));
    }

    #[test]
    fn without_a_router_the_host_learns_what_to_forward() {
        let silent = Box::leak(Box::new(UdpSocket::bind("127.0.0.1:0").unwrap()));
        let none = Routers {
            ssdp: silent.local_addr().unwrap(),
            pcp: Some(silent.local_addr().unwrap()),
            natpmp: Some(silent.local_addr().unwrap()),
            timeout: Duration::from_millis(400),
        };
        let stun = stun_saying("198.51.100.4:61000".parse().unwrap());
        let internet = open(
            "127.0.0.1".parse().unwrap(),
            47800,
            47800,
            &[],
            &[stun],
            &none,
        );
        match internet.verdict {
            Verdict::NotForwarded {
                public_ip,
                local_ip,
                ..
            } => {
                assert_eq!(public_ip, "198.51.100.4".parse::<IpAddr>().unwrap());
                assert_eq!(local_ip, "127.0.0.1".parse::<IpAddr>().unwrap());
            }
            other => panic!("{other:?}"),
        }
        let offline = open(
            "127.0.0.1".parse().unwrap(),
            47800,
            47800,
            &[],
            &["127.0.0.1:1".into()],
            &none,
        );
        assert!(matches!(offline.verdict, Verdict::Offline { .. }));
    }

    #[test]
    fn addresses_are_sorted_into_internet_and_local() {
        for ip in ["203.0.113.7", "8.8.8.8", "2001:db8::1"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "192.168.1.20",
            "10.0.0.82",
            "172.16.5.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.1.1",
            "fe80::1",
            "fd00::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        assert!(is_local_network("192.168.1.20".parse().unwrap()));
        assert!(
            !is_local_network("100.64.0.1".parse().unwrap()),
            "CGNAT is the provider's side"
        );
        assert!(!is_local_network("203.0.113.7".parse().unwrap()));
    }
}
