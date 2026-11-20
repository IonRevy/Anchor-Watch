//! Finding nodes on the LAN with mDNS (DNS-SD), so the app can try a friend whose node
//! is on this network at its address here.
//!
//! A node announces [`SERVICE_TYPE`] with its name, code and node ID in the TXT record.
//! The app browses for that type and each node heard about is checked with a quick
//! `GET /v1/info`, every few seconds, so nodes that went away without saying goodbye
//! (a crash, a pulled cable) drop off the list instead of lingering for the record's TTL.
//!
//! Nothing here proves who a host is: any device on the LAN can announce any name, code
//! or node ID, and `/v1/info` answers with the same unproven name. What a [`LanHost`]
//! says is a hint about where to look. A friend is only known to be at an address once
//! a sealed message to them has been answered there (the app's `hello`), and a code is
//! only known to be theirs once their node answered it.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use aw_proto::{PROTOCOL_VERSION, SERVICE_TYPE};
use mdns_sd::{RecvTimeoutError, ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::Serialize;

use crate::code::JoinCode;
use crate::signal;

/// How often a known host is checked, and how long a check may take.
const PROBE_EVERY: Duration = Duration::from_secs(3);
const PROBE_TIMEOUT: Duration = Duration::from_millis(600);
/// How many announced hosts are kept at once.
const MAX_CANDIDATES: usize = 64;

/// One mDNS daemon per process, shared by the advertiser and the browser.
fn daemon() -> Result<ServiceDaemon> {
    static DAEMON: OnceLock<Result<ServiceDaemon, String>> = OnceLock::new();
    DAEMON
        .get_or_init(|| ServiceDaemon::new().map_err(|e| e.to_string()))
        .clone()
        .map_err(|e| anyhow!("could not start network discovery: {e}"))
}

/// Announces a node until dropped.
pub struct Advertiser {
    daemon: ServiceDaemon,
    instance: String,
    host_name: String,
    ip: IpAddr,
    port: u16,
    code: JoinCode,
    /// The node's ID, so friends met before recognise it whatever its code this time.
    node: Option<String>,
    fullname: Mutex<String>,
}

impl Advertiser {
    pub fn start(
        code: JoinCode,
        name: &str,
        node: Option<&str>,
        ip: IpAddr,
        port: u16,
    ) -> Result<Self> {
        let compact = code.compact();
        let advertiser = Self {
            daemon: daemon()?,
            instance: format!("anchorwatch-{compact}"),
            host_name: format!("anchorwatch-{}.local.", compact.to_lowercase()),
            ip,
            port,
            code,
            node: node.map(str::to_string),
            fullname: Mutex::new(String::new()),
        };
        advertiser.register(name)?;
        Ok(advertiser)
    }

    /// Re-announces with a new display name.
    pub fn rename(&self, name: &str) -> Result<()> {
        self.register(name)
    }

    fn register(&self, name: &str) -> Result<()> {
        let version = PROTOCOL_VERSION.to_string();
        let compact = self.code.compact();
        let node = self.node.clone().unwrap_or_default();
        let properties = [
            ("v", version.as_str()),
            ("name", name),
            ("code", compact.as_str()),
            ("node", node.as_str()),
        ];
        let info = ServiceInfo::new(
            SERVICE_TYPE,
            &self.instance,
            &self.host_name,
            self.ip,
            self.port,
            &properties[..],
        )
        .map_err(|e| anyhow!("could not describe the stream for discovery: {e}"))?;
        *self.fullname.lock().unwrap() = info.get_fullname().to_string();
        self.daemon
            .register(info)
            .map_err(|e| anyhow!("could not announce the stream on the network: {e}"))
    }
}

impl Drop for Advertiser {
    fn drop(&mut self) {
        let fullname = self.fullname.lock().unwrap().clone();
        // Wait briefly so the goodbye packet goes out before the daemon forgets it.
        if let Ok(done) = self.daemon.unregister(&fullname) {
            let _ = done.recv_timeout(Duration::from_millis(500));
        }
    }
}

/// A node found on the LAN that answered its last check.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LanHost {
    pub name: String,
    #[serde(serialize_with = "display")]
    pub code: JoinCode,
    pub address: SocketAddr,
    /// Its node ID, when it announced one. A hint only: the announcement is not signed,
    /// so a friend's ID here says where to try first, not that the friend is there.
    pub node: Option<String>,
}

fn display<S: serde::Serializer>(code: &JoinCode, s: S) -> Result<S::Ok, S::Error> {
    s.collect_str(code)
}

struct Candidate {
    host: LanHost,
    checked: Option<Instant>,
    answered: bool,
}

/// Keeps a list of the nodes on the LAN until dropped.
pub struct LanBrowser {
    candidates: Arc<Mutex<HashMap<String, Candidate>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl LanBrowser {
    pub fn start() -> Result<Self> {
        let daemon = daemon()?;
        let events = daemon
            .browse(SERVICE_TYPE)
            .map_err(|e| anyhow!("could not look for streams on the network: {e}"))?;
        let candidates: Arc<Mutex<HashMap<String, Candidate>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (candidates, stop) = (candidates.clone(), stop.clone());
            thread::Builder::new()
                .name("lan browser".into())
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        match events.recv_timeout(Duration::from_millis(200)) {
                            Ok(ServiceEvent::ServiceResolved(service)) => {
                                if let Some(host) = lan_host(&service) {
                                    let mut c = candidates.lock().unwrap();
                                    let fresh = c
                                        .get(&service.fullname)
                                        .is_none_or(|old| old.host.address != host.address);
                                    // Anyone on the network can announce: no more are
                                    // kept than a home could have, so a flood of them
                                    // costs neither memory nor a probe each.
                                    let room = c.len() < MAX_CANDIDATES
                                        || c.contains_key(&service.fullname);
                                    if fresh && room {
                                        c.insert(
                                            service.fullname.clone(),
                                            Candidate {
                                                host,
                                                checked: None,
                                                answered: false,
                                            },
                                        );
                                    }
                                }
                            }
                            Ok(ServiceEvent::ServiceRemoved(_, fullname)) => {
                                candidates.lock().unwrap().remove(&fullname);
                            }
                            Ok(_) => {}
                            Err(RecvTimeoutError::Timeout) => {}
                            Err(_) => break,
                        }
                        probe_due(&candidates, &stop);
                    }
                    let _ = daemon.stop_browse(SERVICE_TYPE);
                })?
        };
        Ok(Self {
            candidates,
            stop,
            thread: Some(thread),
        })
    }

    /// Hosts that answered their latest check, sorted by name.
    pub fn hosts(&self) -> Vec<LanHost> {
        let mut hosts: Vec<LanHost> = self
            .candidates
            .lock()
            .unwrap()
            .values()
            .filter(|c| c.answered)
            .map(|c| c.host.clone())
            .collect();
        hosts.sort_by_key(|h| h.name.to_lowercase());
        hosts
    }
}

impl Drop for LanBrowser {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn lan_host(service: &mdns_sd::ResolvedService) -> Option<LanHost> {
    let version: u32 = service.get_property_val_str("v")?.parse().ok()?;
    if version != PROTOCOL_VERSION {
        return None;
    }
    let code: JoinCode = service.get_property_val_str("code")?.parse().ok()?;
    let name = service
        .get_property_val_str("name")
        .unwrap_or("Host")
        .to_string();
    // Only an address on the local network is taken: an announcement is anyone's to
    // make, and one naming an address on the internet would send the viewer there.
    let ip = service
        .get_addresses_v4()
        .into_iter()
        .filter(|ip| crate::nat::is_local_network(IpAddr::V4(*ip)))
        .min()?;
    let node = service
        .get_property_val_str("node")
        .filter(|n| aw_proto::node::is_node_id(n))
        .map(str::to_string);
    Some(LanHost {
        name,
        code,
        address: SocketAddr::new(IpAddr::V4(ip), service.port),
        node,
    })
}

/// Checks hosts that were never checked or not for a while. The current name comes from
/// the host itself, which is fresher than the TXT record.
fn probe_due(candidates: &Mutex<HashMap<String, Candidate>>, stop: &AtomicBool) {
    let due: Vec<(String, SocketAddr)> = candidates
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, c)| c.checked.is_none_or(|t| t.elapsed() >= PROBE_EVERY))
        .map(|(k, c)| (k.clone(), c.host.address))
        .collect();
    for (key, address) in due {
        // Each probe can take its whole timeout: stopping does not wait for the rest.
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let result = signal::probe(address, PROBE_TIMEOUT);
        let mut c = candidates.lock().unwrap();
        if let Some(candidate) = c.get_mut(&key) {
            candidate.checked = Some(Instant::now());
            candidate.answered = result.is_ok();
            if let Ok(info) = result {
                candidate.host.name = info.state.name;
            }
        }
    }
}
