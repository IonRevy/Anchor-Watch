//! How signaling reaches the host: straight to its signaling server (the LAN, a link, a
//! forwarded port), or by code through a rendezvous server (`aw-rendezvous`), which
//! passes requests to the host over a connection the host keeps open to it.
//!
//! This module has both ends of the rendezvous: [`Route::Rendezvous`] for viewers, and
//! [`RendezvousHost`], which registers a node's code and answers what comes.

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use anyhow::Result;
use aw_proto::{HostInfo, JoinRequest, JoinResponse, LeaveRequest, Refusal, RefusalReason};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::code::JoinCode;
use crate::signal::{self, ClockSample, SignalError, SignalReply, SignalRequest};
use crate::udpsig::UdpSignal;
use crate::web::{Server, Web};

/// How long a host's poll may take: the server answers within 20 s.
const POLL_TIMEOUT: Duration = Duration::from_secs(30);
/// Waits between attempts to reach the server after it failed.
const BACKOFF: [u64; 4] = [1, 2, 5, 10];

/// A rendezvous server, for either end.
pub struct Rendezvous {
    server: Server,
    web: Web,
}

impl Rendezvous {
    /// `url` like `https://rdv.example.com`.
    pub fn new(url: &str) -> Result<Arc<Self>> {
        Ok(Arc::new(Self {
            server: Server::parse(url)?,
            web: Web::new()?,
        }))
    }

    /// For people: `rdv.example.com`.
    pub fn display(&self) -> String {
        self.server.display()
    }

    /// Whether the server answers, and how many hosts it has.
    pub fn health(&self, timeout: Duration) -> Result<u64, SignalError> {
        let (status, body) = self.call("GET", "/v1/health", &Value::Null, timeout)?;
        let health: Value = signal::decode(status, &body)?;
        Ok(health["hosts"].as_u64().unwrap_or(0))
    }

    fn call(
        &self,
        method: &str,
        path: &str,
        body: &Value,
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>), SignalError> {
        let body = if body.is_null() {
            Vec::new()
        } else {
            serde_json::to_vec(body).expect("serializable")
        };
        self.web
            .request(&self.server, method, path, &body, timeout)
            .map_err(|e| SignalError::Unreachable(format!("{e:#}")))
    }

    /// Credentials for the server's relay, for a viewer of `code` (None: the server has
    /// no relay, or no one is live with the code).
    pub fn relay(&self, code: &JoinCode) -> Option<aw_turn::Credentials> {
        let path = format!("/v1/codes/{}/relay", code.compact());
        let (status, body) = self
            .call("POST", &path, &json!({}), Duration::from_secs(5))
            .ok()?;
        let offered: RelayOffer = signal::decode(status, &body).ok()?;
        Some(offered.into())
    }

    /// A viewer's signaling request, passed to the host behind `code`.
    fn signal<T: DeserializeOwned>(
        &self,
        code: &JoinCode,
        kind: &str,
        body: &Value,
        timeout: Duration,
    ) -> Result<T, SignalError> {
        let path = format!("/v1/codes/{}/{kind}", code.compact());
        let (status, response) = self.call("POST", &path, body, timeout)?;
        signal::decode(status, &response)
    }
}

/// Carries a node's requests through someone else: a friend both sides reach, who
/// passes each request on (the app seals them hop by hop) and brings the answer back.
/// The transport does not know who that is; the app gives it one of these for a member
/// it can reach no other way.
pub trait Forward: Send + Sync {
    /// A request of `kind` (as the rendezvous server names them: "info", "join",
    /// "node", "peer"...) with `body`; the answer as an HTTP-like status and a body.
    fn call(
        &self,
        kind: &str,
        body: &Value,
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>), SignalError>;
    /// Whom it goes through (an ID, which the app turns into a name for people).
    fn describe(&self) -> String;
}

/// The way to the host for a viewer.
#[derive(Clone)]
pub enum Route {
    /// Its signaling server over TCP: the LAN, a link, a forwarded port.
    Direct(SocketAddr),
    Rendezvous(Arc<Rendezvous>),
    /// Over our media socket to its media socket (`udpsig`): the way through routers
    /// that forward nothing, once both sides have sent to each other.
    Udp(Arc<UdpSignal>, SocketAddr),
    /// Through a friend both sides reach (see [`Forward`]): the way when none of its
    /// addresses can be reached from here.
    Via(Arc<dyn Forward>),
}

impl std::fmt::Debug for Route {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.describe())
    }
}

impl Route {
    /// For people: the host's address, or the rendezvous server's name.
    pub fn describe(&self) -> String {
        match self {
            Route::Direct(a) => a.to_string(),
            Route::Rendezvous(r) => format!("{} (rendezvous)", r.display()),
            Route::Udp(_, a) => format!("{a} (udp)"),
            Route::Via(f) => format!("via {}", f.describe()),
        }
    }

    /// A request carried as the rendezvous server carries them (kind, code and body):
    /// through the server, or over the media socket.
    fn carried<T: DeserializeOwned>(
        &self,
        code: &JoinCode,
        kind: &str,
        body: &Value,
        timeout: Duration,
    ) -> Result<T, SignalError> {
        match self {
            Route::Rendezvous(r) => r.signal(code, kind, body, timeout),
            Route::Udp(udp, a) => {
                let (status, response) = udp.call(*a, &code.compact(), kind, body, timeout)?;
                signal::decode(status, &response)
            }
            Route::Via(f) => {
                let (status, response) = f.call(kind, body, timeout)?;
                signal::decode(status, &response)
            }
            Route::Direct(_) => Err(SignalError::Protocol(
                "a direct route carries requests as HTTP".into(),
            )),
        }
    }

    /// A channel's info and a clock sample (the best of a few tries). `streamer` names a
    /// channel the node passes on for another.
    pub fn info(
        &self,
        code: &JoinCode,
        channel: u32,
        streamer: Option<&str>,
        timeout: Duration,
    ) -> Result<(HostInfo, ClockSample), SignalError> {
        match self {
            Route::Direct(a) => signal::info(*a, &code.compact(), channel, streamer, timeout),
            Route::Rendezvous(_) | Route::Udp(..) | Route::Via(_) => {
                let mut best: Option<(HostInfo, ClockSample)> = None;
                let body = json!({ "channel": channel, "streamer": streamer });
                for _ in 0..2 {
                    let sent = SystemTime::now();
                    let info: HostInfo = self.carried(code, "info", &body, timeout)?;
                    let sample = signal::clock_sample(sent, SystemTime::now(), info.host_time_ms);
                    if best
                        .as_ref()
                        .is_none_or(|(_, b)| sample.round_trip_ms < b.round_trip_ms)
                    {
                        best = Some((info, sample));
                    }
                }
                Ok(best.expect("two samples were taken"))
            }
        }
    }

    pub fn join(
        &self,
        request: &JoinRequest,
        timeout: Duration,
    ) -> Result<JoinResponse, SignalError> {
        match self {
            Route::Direct(a) => signal::join(*a, request, timeout),
            Route::Rendezvous(_) | Route::Udp(..) | Route::Via(_) => {
                let code: JoinCode = request
                    .code
                    .parse()
                    .map_err(|e| SignalError::Protocol(format!("{e}")))?;
                self.carried(
                    &code,
                    "join",
                    &serde_json::to_value(request).expect("serializable"),
                    timeout,
                )
            }
        }
    }

    /// One of the group's requests to the node behind `code` (`aw_proto::node`).
    pub fn call<T: DeserializeOwned>(
        &self,
        code: &JoinCode,
        kind: &str,
        body: &impl serde::Serialize,
        timeout: Duration,
    ) -> Result<T, SignalError> {
        match self {
            Route::Direct(a) => signal::call(*a, kind, body, timeout),
            Route::Rendezvous(_) | Route::Udp(..) | Route::Via(_) => self.carried(
                code,
                kind,
                &serde_json::to_value(body).expect("serializable"),
                timeout,
            ),
        }
    }

    pub fn leave(&self, code: &JoinCode, viewer_id: u64, session_token: &str) {
        match self {
            Route::Direct(a) => signal::leave(*a, viewer_id, session_token),
            Route::Rendezvous(_) | Route::Udp(..) | Route::Via(_) => {
                let body = serde_json::to_value(LeaveRequest {
                    viewer_id,
                    session_token: session_token.into(),
                })
                .expect("serializable");
                let _: Result<Value, _> =
                    self.carried(code, "leave", &body, Duration::from_secs(2));
            }
        }
    }
}

/// A host on a rendezvous server: whether its code is registered there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RendezvousStatus {
    Connecting,
    /// Viewers anywhere can find the host by its code.
    Registered,
    /// The server refused or could not be reached; tried again shortly.
    Trouble(String),
}

/// Relay credentials as the rendezvous server gives them.
#[derive(Deserialize)]
struct RelayOffer {
    server: String,
    username: String,
    password: String,
}

impl From<RelayOffer> for aw_turn::Credentials {
    fn from(o: RelayOffer) -> Self {
        Self {
            server: o.server,
            username: o.username,
            password: o.password,
        }
    }
}

#[derive(Deserialize)]
struct Registered {
    relay: Option<RelayOffer>,
}

#[derive(Deserialize)]
struct Relayed {
    id: u64,
    kind: String,
    from: Option<IpAddr>,
    body: Value,
}

#[derive(Deserialize)]
struct Polled {
    requests: Vec<Relayed>,
}

/// Keeps a host's code registered on a rendezvous server and answers the requests that
/// come through it, with `handler` (the same one the host's own signaling server uses).
/// Dropping it takes the code off the server, unless [`RendezvousHost::keep_registered`]
/// was called because another registration of the same code takes over.
pub struct RendezvousHost {
    rendezvous: Arc<Rendezvous>,
    code: JoinCode,
    secret: String,
    stop: Arc<AtomicBool>,
    keep_registration: AtomicBool,
    status: Arc<Mutex<RendezvousStatus>>,
    _thread: JoinHandle<()>,
}

/// A secret for registering on a rendezvous server: 32 random hex digits. A node makes
/// one and keeps it, so that registering again (after the PC woke, or its address
/// changed) refreshes its registration instead of being refused as another host.
pub fn new_secret() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no random numbers: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

impl RendezvousHost {
    /// `secret` is what the server knows the host by ([`new_secret`]); `on_relay` hears
    /// of the server's relay (or that it has none) each time the code is registered.
    pub fn start(
        rendezvous: Arc<Rendezvous>,
        code: JoinCode,
        secret: String,
        handler: impl FnMut(SignalRequest, Option<IpAddr>) -> SignalReply + Send + 'static,
        on_relay: impl Fn(Option<aw_turn::Credentials>) + Send + 'static,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(RendezvousStatus::Connecting));
        let thread = {
            let (rendezvous, secret, stop, status) = (
                rendezvous.clone(),
                secret.clone(),
                stop.clone(),
                status.clone(),
            );
            thread::Builder::new()
                .name("rendezvous host".into())
                .spawn(move || {
                    serve(
                        &rendezvous,
                        code,
                        &secret,
                        &stop,
                        &status,
                        handler,
                        on_relay,
                    )
                })?
        };
        Ok(Self {
            rendezvous,
            code,
            secret,
            stop,
            keep_registration: AtomicBool::new(false),
            status,
            _thread: thread,
        })
    }

    /// Says a new registration of the same code and secret is taking over, so dropping
    /// this one must not take the code off the server (it would end the new one too).
    pub fn keep_registered(&self) {
        self.keep_registration.store(true, Ordering::Relaxed);
    }

    pub fn status(&self) -> RendezvousStatus {
        self.status.lock().unwrap().clone()
    }

    pub fn server(&self) -> String {
        self.rendezvous.display()
    }
}

impl Drop for RendezvousHost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if self.keep_registration.load(Ordering::Relaxed) {
            // The poll thread ends on its own when its poll returns.
            return;
        }
        // Taking the code off ends the poll at once; the thread then sees `stop`.
        let path = format!("/v1/hosts/{}/end", self.code.compact());
        let _ = self.rendezvous.call(
            "POST",
            &path,
            &json!({ "secret": self.secret }),
            Duration::from_secs(2),
        );
    }
}

fn serve(
    rendezvous: &Rendezvous,
    code: JoinCode,
    secret: &str,
    stop: &AtomicBool,
    status: &Mutex<RendezvousStatus>,
    mut handler: impl FnMut(SignalRequest, Option<IpAddr>) -> SignalReply,
    on_relay: impl Fn(Option<aw_turn::Credentials>),
) {
    let compact = code.compact();
    let set = |s: RendezvousStatus| *status.lock().unwrap() = s;
    let mut failures = 0usize;
    let trouble = |message: String, failures: &mut usize| {
        set(RendezvousStatus::Trouble(message));
        let wait = Duration::from_secs(BACKOFF[(*failures).min(BACKOFF.len() - 1)]);
        *failures += 1;
        let until = Instant::now() + wait;
        while Instant::now() < until && !stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(100));
        }
    };
    while !stop.load(Ordering::Relaxed) {
        let registration = json!({ "code": compact, "secret": secret });
        match rendezvous.call("POST", "/v1/hosts", &registration, Duration::from_secs(10)) {
            Ok((200, body)) => {
                set(RendezvousStatus::Registered);
                failures = 0;
                let relay = serde_json::from_slice::<Registered>(&body)
                    .ok()
                    .and_then(|r| r.relay);
                on_relay(relay.map(Into::into));
            }
            Ok((status, body)) => {
                trouble(refusal_message(status, &body), &mut failures);
                continue;
            }
            Err(e) => {
                trouble(e.to_string(), &mut failures);
                continue;
            }
        }
        let poll_path = format!("/v1/hosts/{compact}/poll");
        let reply_path = format!("/v1/hosts/{compact}/reply");
        while !stop.load(Ordering::Relaxed) {
            match rendezvous.call(
                "POST",
                &poll_path,
                &json!({ "secret": secret }),
                POLL_TIMEOUT,
            ) {
                Ok((200, body)) => {
                    let Ok(polled) = serde_json::from_slice::<Polled>(&body) else {
                        continue;
                    };
                    for request in polled.requests {
                        let reply = match signal::relayed(&request.kind, request.body, &compact) {
                            Ok(r) => handler(r, request.from),
                            Err(message) => SignalReply::Refused(Refusal {
                                reason: RefusalReason::BadRequest,
                                message,
                            }),
                        };
                        let (status, body) = signal::reply_parts(reply);
                        let answer = json!({ "secret": secret, "id": request.id, "status": status, "body": body });
                        let _ =
                            rendezvous.call("POST", &reply_path, &answer, Duration::from_secs(5));
                    }
                }
                // The server forgot us (it restarted, or we were away too long).
                Ok((404, _)) => break,
                Ok((status, body)) => {
                    trouble(refusal_message(status, &body), &mut failures);
                    break;
                }
                Err(e) => {
                    trouble(e.to_string(), &mut failures);
                    break;
                }
            }
        }
    }
}

fn refusal_message(status: u16, body: &[u8]) -> String {
    match serde_json::from_slice::<Refusal>(body) {
        Ok(r) => r.message,
        Err(_) => format!("the rendezvous server answered HTTP {status}"),
    }
}

/// The addresses a description offers, for the console: `203.0.113.7:47800 srflx, ...`.
pub fn candidate_list(sdp: &str) -> String {
    let list: Vec<String> = sdp
        .lines()
        .filter(|l| l.starts_with("a=candidate:"))
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            let (ip, port) = (w.nth(4)?, w.next()?);
            let kind = w.nth(1)?;
            Some(if ip.contains(':') {
                format!("[{ip}]:{port} {kind}")
            } else {
                format!("{ip}:{port} {kind}")
            })
        })
        .collect();
    if list.is_empty() {
        "nothing".into()
    } else {
        list.join(", ")
    }
}

/// The addresses of every candidate in an offer or answer, of any kind.
pub fn candidate_ips(sdp: &str) -> Vec<IpAddr> {
    let mut ips: Vec<IpAddr> = sdp
        .lines()
        .filter(|l| l.starts_with("a=candidate:"))
        .filter_map(|l| l.split_whitespace().nth(4)?.parse::<IpAddr>().ok())
        .collect();
    ips.sort();
    ips.dedup();
    ips
}
