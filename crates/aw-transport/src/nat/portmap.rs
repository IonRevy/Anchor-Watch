//! Port forwards on the router for as long as we need them: asked for with UPnP, or PCP
//! or NAT-PMP when the router has no UPnP, renewed before their lease runs out, and
//! removed when we are done. When renewing fails for good (the router restarted, or gave the
//! port to another device), the forwards count as lost and whoever asked for them is
//! told, so a public address that no longer works is not handed out.

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};

use super::upnp::{self, Gateway, UpnpError};
use super::{Protocol, natpmp, pcp};

/// How long a forward lasts unless renewed: an hour, renewed every half hour, so a
/// crashed app's forwards go away on their own.
pub const LEASE: u32 = 3600;
/// External ports tried when the wanted one is forwarded to another device.
const ALTERNATIVES: u16 = 10;
/// After a renewal the router did not answer, the next try comes this soon.
const RETRY_AFTER: Duration = Duration::from_secs(60);
/// This many renewals in a row without an answer, and the forwards count as lost.
const LOST_AFTER_FAILURES: u32 = 2;

/// Where to look for routers. Tests point these at fakes.
#[derive(Debug, Clone)]
pub struct Routers {
    pub ssdp: SocketAddr,
    /// None: the default gateway on port 5351.
    pub pcp: Option<SocketAddr>,
    /// None: the default gateway on port 5351.
    pub natpmp: Option<SocketAddr>,
    pub timeout: Duration,
}

impl Default for Routers {
    fn default() -> Self {
        Self {
            ssdp: upnp::SSDP,
            pcp: None,
            natpmp: None,
            timeout: Duration::from_secs(3),
        }
    }
}

/// How the router was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Method {
    /// UPnP, and the router's name for itself.
    Upnp {
        router: String,
    },
    Pcp,
    NatPmp,
}

/// TCP and UDP ports forwarded to this PC. Dropping it removes the forwards.
pub struct PortMap {
    pub method: Method,
    /// The router's address on the internet side.
    pub external_ip: IpAddr,
    /// The forwarded ports on that address, for the signaling (TCP) and media (UDP) ports.
    pub tcp: u16,
    pub udp: u16,
    /// Other UDP ports forwarded (on this PC, on the router): a relay's pool. Those the
    /// router would not forward are left out.
    pub extra: Vec<(u16, u16)>,
    inner: Arc<Inner>,
    stop: Arc<AtomicBool>,
    renew: Option<JoinHandle<()>>,
    /// Leave the forwards on the router when dropped (see [`PortMap::leave_in_place`]).
    keep: AtomicBool,
}

struct Inner {
    backend: Backend,
    /// (protocol, internal port, external port)
    ports: Vec<(Protocol, u16, u16)>,
    lease: u32,
    /// The router's address on the internet side when the forwards were made.
    external_ip: IpAddr,
    /// Set once renewing failed for good: the router no longer forwards our ports.
    lost: AtomicBool,
    /// Told once when that happens, on the renewing thread.
    on_lost: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

/// How one round of renewals went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Renewal {
    Renewed,
    /// The router did not answer, or (PCP, NAT-PMP) its refusal could not be told from
    /// silence; it may be busy or restarting, so the renewal is tried again soon.
    NoAnswer,
    /// The router answered and refused (UPnP), or its address changed: these forwards
    /// are gone.
    Lost,
}

enum Backend {
    Upnp(Gateway),
    /// The router, this PC's address the forwards lead to, and the nonce that names them
    /// on the router: asking again with it renews them, and a lifetime of 0 removes them.
    Pcp {
        gateway: SocketAddr,
        client_ip: IpAddr,
        nonce: [u8; 12],
    },
    NatPmp(SocketAddr),
}

impl PortMap {
    /// Forwards `tcp` and `udp` (ports on this PC) on the router, by UPnP, else PCP,
    /// else NAT-PMP, and `extra_udp` as far as the router allows (one of those failing
    /// does not fail the rest). Fails with every reason if no way works.
    pub fn open(
        local_ip: IpAddr,
        tcp: u16,
        udp: u16,
        extra_udp: &[u16],
        routers: &Routers,
    ) -> Result<Self> {
        let upnp_error = match open_upnp(local_ip, tcp, udp, extra_udp, routers) {
            Ok(map) => return Ok(map),
            Err(e) => e,
        };
        let pcp_error = match open_pcp(local_ip, tcp, udp, extra_udp, routers) {
            Ok(map) => return Ok(map),
            Err(e) => e,
        };
        match open_natpmp(tcp, udp, extra_udp, routers) {
            Ok(map) => Ok(map),
            Err(natpmp_error) => Err(anyhow!(
                "UPnP: {upnp_error:#}. PCP: {pcp_error:#}. NAT-PMP: {natpmp_error:#}."
            )),
        }
    }

    /// Whether the router stopped forwarding our ports: renewing them failed, or its
    /// address on the internet changed. The forwards are no longer renewed then.
    pub fn is_lost(&self) -> bool {
        self.inner.lost.load(Ordering::Relaxed)
    }

    /// Stops renewing the forwards but leaves them on the router, for when a later
    /// opening asked for the same ports (UPnP and NAT-PMP remove by port, so taking
    /// these down would take the later ones down too); they expire with their lease.
    pub fn leave_in_place(self) {
        self.keep.store(true, Ordering::Relaxed);
    }

    /// Runs `f` once when the forwards are lost (at once, if they already are).
    pub fn on_lost(&self, f: impl FnOnce() + Send + 'static) {
        if self.is_lost() {
            f();
            return;
        }
        *self.inner.on_lost.lock().unwrap() = Some(Box::new(f));
        // They may have been lost between the look above and the line before this one,
        // with nothing to call yet: then it is called now.
        if self.is_lost()
            && let Some(f) = self.inner.on_lost.lock().unwrap().take()
        {
            f();
        }
    }

    fn start(method: Method, external_ip: IpAddr, inner: Inner) -> Self {
        let tcp = port_of(&inner, Protocol::Tcp);
        let udp = port_of(&inner, Protocol::Udp);
        let extra: Vec<(u16, u16)> = inner
            .ports
            .iter()
            .filter(|(p, ..)| *p == Protocol::Udp)
            .skip(1)
            .map(|(_, internal, external)| (*internal, *external))
            .collect();
        let inner = Arc::new(inner);
        let stop = Arc::new(AtomicBool::new(false));
        let renew = (inner.lease > 0).then(|| {
            let (inner, stop) = (inner.clone(), stop.clone());
            thread::Builder::new()
                .name("port forwards".into())
                .spawn(move || renew_until(&inner, &stop))
                .ok()
        });
        Self {
            method,
            external_ip,
            tcp,
            udp,
            extra,
            inner,
            stop,
            renew: renew.flatten(),
            keep: AtomicBool::new(false),
        }
    }
}

impl Drop for PortMap {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.renew.take() {
            let _ = t.join();
        }
        if !self.keep.load(Ordering::Relaxed) {
            remove_all(&self.inner);
        }
    }
}

/// The ports to ask for: the two the app needs, then the extra ones it would like.
fn wanted(tcp: u16, udp: u16, extra_udp: &[u16]) -> Vec<(Protocol, u16, bool)> {
    let mut all = vec![(Protocol::Tcp, tcp, true), (Protocol::Udp, udp, true)];
    all.extend(extra_udp.iter().map(|p| (Protocol::Udp, *p, false)));
    all
}

fn port_of(inner: &Inner, protocol: Protocol) -> u16 {
    inner
        .ports
        .iter()
        .find(|(p, ..)| *p == protocol)
        .map_or(0, |(.., external)| *external)
}

fn open_upnp(
    local_ip: IpAddr,
    tcp: u16,
    udp: u16,
    extra_udp: &[u16],
    routers: &Routers,
) -> Result<PortMap> {
    let gateway = upnp::discover_at(local_ip, routers.ssdp, routers.timeout)?;
    let external_ip = gateway.external_ip()?;
    let mut lease = LEASE;
    let mut ports = Vec::new();
    for (protocol, internal, required) in wanted(tcp, udp, extra_udp) {
        match add_upnp(&gateway, protocol, internal, &mut lease) {
            Ok(external) => ports.push((protocol, internal, external)),
            Err(e) if !required => {
                eprintln!("port forwards: UPnP would not forward UDP {internal} too: {e}");
            }
            Err(e) => {
                for &(p, _, external) in &ports {
                    let _ = gateway.remove_port(p, external);
                }
                return Err(e.into());
            }
        }
    }
    let router = gateway.name.clone();
    Ok(PortMap::start(
        Method::Upnp { router },
        external_ip,
        Inner::new(Backend::Upnp(gateway), ports, lease, external_ip),
    ))
}

impl Inner {
    fn new(
        backend: Backend,
        ports: Vec<(Protocol, u16, u16)>,
        lease: u32,
        external_ip: IpAddr,
    ) -> Self {
        Self {
            backend,
            ports,
            lease,
            external_ip,
            lost: AtomicBool::new(false),
            on_lost: Mutex::new(None),
        }
    }

    /// Marks the forwards lost and tells whoever asked to be told.
    fn mark_lost(&self) {
        self.lost.store(true, Ordering::Relaxed);
        if let Some(f) = self.on_lost.lock().unwrap().take() {
            f();
        }
    }
}

/// Forwards the same port number if it is free on the router, or one of the next few.
fn add_upnp(
    gateway: &Gateway,
    protocol: Protocol,
    internal: u16,
    lease: &mut u32,
) -> Result<u16, UpnpError> {
    let mut last = None;
    for external in (0..ALTERNATIVES).map(|i| internal.wrapping_add(i).max(1024)) {
        match gateway.add_port(protocol, external, internal, *lease) {
            Ok(()) => return Ok(external),
            Err(UpnpError::Fault { code, .. }) if code == upnp::ONLY_PERMANENT && *lease != 0 => {
                *lease = 0;
                if gateway.add_port(protocol, external, internal, 0).is_ok() {
                    return Ok(external);
                }
            }
            Err(
                e @ UpnpError::Fault {
                    code: upnp::CONFLICT,
                    ..
                },
            ) => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| UpnpError::Failed(anyhow!("no port could be forwarded"))))
}

/// Where PCP and NAT-PMP are spoken to: the address a test gave, or the default gateway.
fn gateway_or_default(given: Option<SocketAddr>, port: u16) -> Result<SocketAddr> {
    match given {
        Some(g) => Ok(g),
        None => Ok(SocketAddr::new(
            IpAddr::V4(natpmp::default_gateway()?),
            port,
        )),
    }
}

fn open_pcp(
    local_ip: IpAddr,
    tcp: u16,
    udp: u16,
    extra_udp: &[u16],
    routers: &Routers,
) -> Result<PortMap> {
    let gateway = gateway_or_default(routers.pcp, pcp::PORT)?;
    let nonce = pcp::new_nonce();
    let mut ports = Vec::new();
    let mut lease = LEASE;
    // The router's address comes with its first answer; there is no separate request.
    let mut external_ip = None;
    for (protocol, internal, required) in wanted(tcp, udp, extra_udp) {
        let mapping = match pcp::map(
            gateway,
            local_ip,
            &nonce,
            protocol,
            internal,
            internal,
            LEASE,
            routers.timeout,
        ) {
            Ok(m) => m,
            Err(e) if !required => {
                eprintln!("port forwards: PCP would not forward UDP {internal} too: {e}");
                continue;
            }
            Err(e) => {
                for &(p, internal, _) in &ports {
                    let _ = pcp::unmap(gateway, local_ip, &nonce, p, internal, routers.timeout);
                }
                return Err(e);
            }
        };
        lease = lease.min(mapping.lifetime.max(60));
        external_ip.get_or_insert(mapping.external_ip);
        ports.push((protocol, internal, mapping.external));
    }
    let external_ip = external_ip.ok_or_else(|| anyhow!("no port was asked for"))?;
    Ok(PortMap::start(
        Method::Pcp,
        external_ip,
        Inner::new(
            Backend::Pcp {
                gateway,
                client_ip: local_ip,
                nonce,
            },
            ports,
            lease,
            external_ip,
        ),
    ))
}

fn open_natpmp(tcp: u16, udp: u16, extra_udp: &[u16], routers: &Routers) -> Result<PortMap> {
    let gateway = gateway_or_default(routers.natpmp, natpmp::PORT)?;
    let external_ip = IpAddr::V4(natpmp::external_ip(gateway, routers.timeout)?);
    let mut ports = Vec::new();
    let mut lease = LEASE;
    for (protocol, internal, required) in wanted(tcp, udp, extra_udp) {
        let mapping = match natpmp::map(
            gateway,
            protocol,
            internal,
            internal,
            LEASE,
            routers.timeout,
        ) {
            Ok(m) => m,
            Err(e) if !required => {
                eprintln!("port forwards: NAT-PMP would not forward UDP {internal} too: {e}");
                continue;
            }
            Err(e) => {
                // What was opened so far is closed again, as with PCP and UPnP: the app
                // says "not forwarded", and a port left open would say otherwise.
                for &(p, internal, _) in &ports {
                    let _ = natpmp::unmap(gateway, p, internal, routers.timeout);
                }
                return Err(e);
            }
        };
        lease = lease.min(mapping.lifetime.max(60));
        ports.push((protocol, internal, mapping.external));
    }
    Ok(PortMap::start(
        Method::NatPmp,
        external_ip,
        Inner::new(Backend::NatPmp(gateway), ports, lease, external_ip),
    ))
}

/// Asks again at half the lease until stopped, or until the forwards are lost: the
/// router refused outright or changed its address, or did not answer a few times in a
/// row.
fn renew_until(inner: &Inner, stop: &AtomicBool) {
    let every = Duration::from_secs(u64::from(inner.lease / 2).max(30));
    let mut next = Instant::now() + every;
    let mut failures = 0u32;
    while !stop.load(Ordering::Relaxed) {
        if Instant::now() >= next {
            match renew_once(inner) {
                Renewal::Renewed => {
                    failures = 0;
                    next = Instant::now() + every;
                }
                Renewal::NoAnswer => {
                    failures += 1;
                    if failures >= LOST_AFTER_FAILURES {
                        eprintln!(
                            "port forwards: the router stopped answering; the forwards count as lost"
                        );
                        inner.mark_lost();
                        return;
                    }
                    next = Instant::now() + RETRY_AFTER.min(every);
                }
                Renewal::Lost => {
                    inner.mark_lost();
                    return;
                }
            }
        }
        thread::sleep(Duration::from_millis(200));
    }
}

/// One round of renewals, for every forwarded port.
fn renew_once(inner: &Inner) -> Renewal {
    let mut outcome = Renewal::Renewed;
    for &(protocol, internal, external) in &inner.ports {
        let result = match &inner.backend {
            Backend::Upnp(g) => match g.add_port(protocol, external, internal, inner.lease) {
                Ok(()) => Ok(()),
                // The router answered and said no: the port went to another device, or
                // forwarding was turned off.
                Err(e @ UpnpError::Fault { .. }) => Err((Renewal::Lost, anyhow!("{e}"))),
                Err(e) => Err((Renewal::NoAnswer, anyhow!("{e}"))),
            },
            // PCP and NAT-PMP errors are plain messages, so a refusal (forwarding turned
            // off, no ports to spare) cannot be told from silence here: both take the
            // retry path and count as lost after LOST_AFTER_FAILURES rounds in a row.
            // The PCP answer does say where the forward is now: a router that restarted
            // with another address, or gave the port away, leaves the old address dead.
            Backend::Pcp {
                gateway,
                client_ip,
                nonce,
            } => match pcp::map(
                *gateway,
                *client_ip,
                nonce,
                protocol,
                internal,
                external,
                inner.lease,
                Duration::from_secs(3),
            ) {
                Ok(m) if m.external != external => Err((
                    Renewal::Lost,
                    anyhow!("the router moved it to port {}", m.external),
                )),
                Ok(m) if !m.external_ip.is_unspecified() && m.external_ip != inner.external_ip => {
                    Err((
                        Renewal::Lost,
                        anyhow!(
                            "the router's address changed from {} to {}",
                            inner.external_ip,
                            m.external_ip
                        ),
                    ))
                }
                Ok(_) => Ok(()),
                Err(e) => Err((Renewal::NoAnswer, e)),
            },
            Backend::NatPmp(g) => natpmp::map(
                *g,
                protocol,
                internal,
                external,
                inner.lease,
                Duration::from_secs(3),
            )
            .map(|_| ())
            .map_err(|e| (Renewal::NoAnswer, e)),
        };
        if let Err((how, e)) = result {
            eprintln!("port forwards: renewing {protocol} {external}: {e:#}");
            if how == Renewal::Lost || outcome == Renewal::Renewed {
                outcome = how;
            }
        }
    }
    // A router that restarted may have a new address on the internet, which the old
    // forwards' address no longer reaches. A router whose internet link is down answers
    // 0.0.0.0 (no address yet): that is not a change, the forwards on it are intact, and
    // it usually comes back with the same address, so it is left alone until it reports
    // a different real address, refuses a renewal, or stops answering.
    if outcome == Renewal::Renewed
        && let Backend::Upnp(g) = &inner.backend
        && let Ok(now) = g.external_ip()
        && !now.is_unspecified()
        && now != inner.external_ip
    {
        eprintln!(
            "port forwards: the router's address changed from {} to {now}",
            inner.external_ip
        );
        outcome = Renewal::Lost;
    }
    outcome
}

fn remove_all(inner: &Inner) {
    for &(protocol, internal, external) in &inner.ports {
        let result = match &inner.backend {
            Backend::Upnp(g) => g
                .remove_port(protocol, external)
                .map_err(|e| anyhow!("{e}")),
            Backend::Pcp {
                gateway,
                client_ip,
                nonce,
            } => pcp::unmap(
                *gateway,
                *client_ip,
                nonce,
                protocol,
                internal,
                Duration::from_secs(2),
            ),
            Backend::NatPmp(g) => natpmp::unmap(*g, protocol, internal, Duration::from_secs(2)),
        };
        // A forward left behind expires with its lease; say so rather than stay silent.
        if let Err(e) = result {
            eprintln!("port forwards: could not remove {protocol} {external}: {e:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::UdpSocket;

    use super::super::{natpmp, pcp, upnp};
    use super::*;

    fn silent() -> SocketAddr {
        // A bound socket that never answers; kept open for the test's length by leaking.
        let s = Box::leak(Box::new(UdpSocket::bind("127.0.0.1:0").unwrap()));
        s.local_addr().unwrap()
    }

    #[test]
    fn upnp_forwards_both_ports_and_removes_them_after() {
        let router = Arc::new(upnp::fake::Router {
            external_ip: "203.0.113.7".into(),
            ..Default::default()
        });
        // Another device already has TCP 47800 on the router.
        router.taken.lock().unwrap().push(("TCP".into(), 47800));
        let routers = Routers {
            ssdp: upnp::fake::start(router.clone()),
            pcp: Some(silent()),
            natpmp: Some(silent()),
            timeout: Duration::from_secs(2),
        };
        let map = PortMap::open("127.0.0.1".parse().unwrap(), 47800, 47800, &[], &routers).unwrap();
        assert_eq!(
            map.method,
            Method::Upnp {
                router: "Test Router".into()
            }
        );
        assert_eq!(map.external_ip, "203.0.113.7".parse::<IpAddr>().unwrap());
        assert_eq!((map.tcp, map.udp), (47801, 47800));
        {
            let mappings = router.mappings.lock().unwrap();
            assert_eq!(mappings.get(&("TCP".into(), 47801)), Some(&(47800, LEASE)));
            assert_eq!(mappings.get(&("UDP".into(), 47800)), Some(&(47800, LEASE)));
        }
        drop(map);
        assert!(router.mappings.lock().unwrap().is_empty());
    }

    #[test]
    fn routers_that_only_keep_permanent_forwards_get_them() {
        let router = Arc::new(upnp::fake::Router {
            external_ip: "203.0.113.7".into(),
            only_permanent: true,
            ..Default::default()
        });
        let routers = Routers {
            ssdp: upnp::fake::start(router.clone()),
            pcp: Some(silent()),
            natpmp: Some(silent()),
            timeout: Duration::from_secs(2),
        };
        let map = PortMap::open("127.0.0.1".parse().unwrap(), 47800, 47800, &[], &routers).unwrap();
        assert_eq!(
            router.mappings.lock().unwrap().get(&("UDP".into(), 47800)),
            Some(&(47800, 0))
        );
        drop(map);
        assert!(
            router.mappings.lock().unwrap().is_empty(),
            "removed, since they never expire"
        );
    }

    #[test]
    fn pcp_is_used_when_there_is_no_upnp() {
        let router = Arc::new(pcp::fake::Router::default());
        let routers = Routers {
            ssdp: silent(),
            pcp: Some(pcp::fake::start(router.clone())),
            natpmp: Some(silent()),
            timeout: Duration::from_millis(800),
        };
        let map = PortMap::open("127.0.0.1".parse().unwrap(), 47800, 47800, &[], &routers).unwrap();
        assert_eq!(map.method, Method::Pcp);
        // The address came with the MAP answer itself.
        assert_eq!(map.external_ip, "203.0.113.9".parse::<IpAddr>().unwrap());
        assert_eq!((map.tcp, map.udp), (47800, 47800));
        {
            let mappings = router.mappings.lock().unwrap();
            assert_eq!(mappings.get(&(6, 47800)), Some(&(47800, LEASE)));
            assert_eq!(mappings.get(&(17, 47800)), Some(&(47800, LEASE)));
        }
        drop(map);
        assert!(router.mappings.lock().unwrap().is_empty());
    }

    #[test]
    fn nat_pmp_is_used_when_there_is_no_upnp() {
        let router = Arc::new(natpmp::fake::Router::default());
        let routers = Routers {
            ssdp: silent(),
            pcp: Some(silent()),
            natpmp: Some(natpmp::fake::start(router.clone())),
            timeout: Duration::from_millis(800),
        };
        let map = PortMap::open("127.0.0.1".parse().unwrap(), 47800, 47800, &[], &routers).unwrap();
        assert_eq!(map.method, Method::NatPmp);
        assert_eq!(map.external_ip, "203.0.113.9".parse::<IpAddr>().unwrap());
        assert_eq!(router.mappings.lock().unwrap().len(), 2);
        drop(map);
        assert!(router.mappings.lock().unwrap().is_empty());
    }

    #[test]
    fn a_router_that_only_speaks_nat_pmp_is_asked_in_nat_pmp() {
        // On a real router both live at the same address; here the PCP fake answers the
        // way such a router does, with NAT-PMP's "unsupported version".
        let old = Arc::new(pcp::fake::Router {
            natpmp_only: true,
            ..Default::default()
        });
        let router = Arc::new(natpmp::fake::Router::default());
        let routers = Routers {
            ssdp: silent(),
            pcp: Some(pcp::fake::start(old.clone())),
            natpmp: Some(natpmp::fake::start(router.clone())),
            timeout: Duration::from_millis(800),
        };
        let started = Instant::now();
        let map = PortMap::open("127.0.0.1".parse().unwrap(), 47800, 47800, &[], &routers).unwrap();
        assert_eq!(map.method, Method::NatPmp);
        assert!(
            started.elapsed() < Duration::from_millis(1600),
            "PCP gave up at the first answer, without waiting out its timeout"
        );
        assert!(old.mappings.lock().unwrap().is_empty());
        assert_eq!(router.mappings.lock().unwrap().len(), 2);
    }

    #[test]
    fn pcp_renewals_notice_a_moved_forward() {
        let router = Arc::new(pcp::fake::Router::default());
        let gateway = pcp::fake::start(router.clone());
        let make = |external_ip: &str| {
            Inner::new(
                Backend::Pcp {
                    gateway,
                    client_ip: "127.0.0.1".parse().unwrap(),
                    nonce: pcp::new_nonce(),
                },
                vec![(Protocol::Tcp, 47800, 47800), (Protocol::Udp, 47800, 47800)],
                LEASE,
                external_ip.parse().unwrap(),
            )
        };
        // All well: the router answers with the same port and address.
        assert_eq!(renew_once(&make("203.0.113.9")), Renewal::Renewed);
        // The router's address changed since the forwards were made.
        assert_eq!(renew_once(&make("198.51.100.4")), Renewal::Lost);
    }

    #[test]
    fn lost_forwards_are_noticed_and_told() {
        let router = Arc::new(upnp::fake::Router {
            external_ip: "203.0.113.7".into(),
            ..Default::default()
        });
        let ssdp = upnp::fake::start(router.clone());
        let gateway =
            upnp::discover_at("127.0.0.1".parse().unwrap(), ssdp, Duration::from_secs(2)).unwrap();
        let ports = vec![(Protocol::Tcp, 47800, 47800), (Protocol::Udp, 47800, 47800)];
        let make = |external_ip: &str| {
            let gateway = gateway.clone();
            Inner::new(
                Backend::Upnp(gateway),
                ports.clone(),
                LEASE,
                external_ip.parse().unwrap(),
            )
        };
        // All well: the router still answers and has the same address.
        assert_eq!(renew_once(&make("203.0.113.7")), Renewal::Renewed);
        // The router's address changed since the forwards were made.
        assert_eq!(renew_once(&make("198.51.100.4")), Renewal::Lost);
        // The router's internet link is down and it answers 0.0.0.0: no address yet is
        // not a change, so the forwards stay and keep being renewed.
        {
            let offline = Arc::new(upnp::fake::Router {
                external_ip: "0.0.0.0".into(),
                ..Default::default()
            });
            let ssdp = upnp::fake::start(offline.clone());
            let offline_gateway =
                upnp::discover_at("127.0.0.1".parse().unwrap(), ssdp, Duration::from_secs(2))
                    .unwrap();
            let inner = Inner::new(
                Backend::Upnp(offline_gateway),
                ports.clone(),
                LEASE,
                "203.0.113.7".parse().unwrap(),
            );
            assert_eq!(renew_once(&inner), Renewal::Renewed);
        }
        // Another device took the port: the router refuses, and the forwards are lost.
        router.taken.lock().unwrap().push(("TCP".into(), 47800));
        assert_eq!(renew_once(&make("203.0.113.7")), Renewal::Lost);
        // Whoever asked is told once, and `is_lost` says so from then on.
        let told = Arc::new(AtomicBool::new(false));
        let map = PortMap::start(
            Method::Upnp {
                router: "Test Router".into(),
            },
            "203.0.113.7".parse().unwrap(),
            make("203.0.113.7"),
        );
        let flag = told.clone();
        map.on_lost(move || flag.store(true, Ordering::Relaxed));
        assert!(!map.is_lost());
        map.inner.mark_lost();
        assert!(map.is_lost() && told.load(Ordering::Relaxed));
        // Asked after the fact, the answer comes at once.
        let again = Arc::new(AtomicBool::new(false));
        let flag = again.clone();
        map.on_lost(move || flag.store(true, Ordering::Relaxed));
        assert!(again.load(Ordering::Relaxed));
    }

    #[test]
    fn no_router_gives_all_three_reasons() {
        let routers = Routers {
            ssdp: silent(),
            pcp: Some(silent()),
            natpmp: Some(silent()),
            timeout: Duration::from_millis(500),
        };
        let error = PortMap::open("127.0.0.1".parse().unwrap(), 47800, 47800, &[], &routers)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("UPnP: no router answered")
                && error.contains("PCP: the router did not answer")
                && error.contains("NAT-PMP: the router did not answer"),
            "{error}"
        );
    }
}
