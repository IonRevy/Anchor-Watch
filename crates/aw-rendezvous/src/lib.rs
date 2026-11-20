//! The rendezvous server: lets viewers anywhere reach a host by its join code, without
//! the host opening a port.
//!
//! Hosts keep a long poll open to the server (an outbound connection, which every home
//! network allows). A viewer posts a signaling request (`info`, `join`, `leave`, `node`,
//! `thumb`, `sound`, `bite` or `peer`: the same JSON the host's own signaling server
//! takes) to the host's code; the server hands
//! it to the host on its poll and returns the host's answer, status and all. The server
//! never reads the SDP it carries; the media goes straight between host and viewer.
//!
//! It runs anywhere Rust does (a small VPS is plenty) as plain HTTP. Put it behind HTTPS
//! (Caddy, nginx) on the internet, so offers and answers cannot be changed on the way.
//!
//! Hosts prove a code is theirs with a secret they made up when they registered it.
//! Lookups of codes nobody has are counted per address, so codes cannot be guessed.
//!
//! With a relay (TURN, built in or another such as coturn sharing its secret), the
//! server hands out time-limited credentials for it: to hosts when they register, and to
//! viewers who ask for a code that is live, so nobody else can use it.

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use aw_proto::{Refusal, RefusalReason};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tiny_http::{Header, Method, Request, Response, Server as HttpServer};

/// How long a host's poll waits for a request before answering with none.
pub const POLL_WAIT: Duration = Duration::from_secs(20);
/// How long a viewer waits for the host to answer.
pub const ANSWER_WAIT: Duration = Duration::from_secs(10);
/// A host that has not polled for this long is gone.
pub const HOST_TIMEOUT: Duration = Duration::from_secs(45);

const MAX_BODY: u64 = 64 * 1024;
/// A host's answer can carry a channel thumbnail or a sound bite (base64 in JSON).
const MAX_REPLY_BODY: u64 = 1024 * 1024;
const MAX_HOSTS: usize = 10_000;
const MAX_CODES_PER_ADDRESS: usize = 5;
const MAX_WAITING_PER_HOST: usize = 32;
/// Waiting requests one address may have with one host at once. A viewer asks for a few
/// things at a time (info, thumbnails, sounds) and viewers behind one router share an
/// address, so it is more than one; but one viewer cannot take all of a host's slots.
const MAX_WAITING_PER_ADDRESS: usize = 8;
/// A request the same as two or more its address already has waiting waits less: it is a
/// retry at best, a flood at worst. One identical request keeps the full wait, because
/// viewers behind one router share an address and legitimately open the same stream at
/// the same moment, posting the same `info` or `thumb` for it.
const DUPLICATE_WAIT: Duration = Duration::from_secs(3);
const MAX_HANDLERS: usize = 1024;
/// How many polls of one code may wait at once.
const MAX_POLLS_PER_HOST: usize = 3;
/// Lookups of codes nobody has, per address, before it is turned away for a while.
const MAX_MISSES: u32 = 20;
const MISS_WINDOW: Duration = Duration::from_secs(600);
const ALPHABET: &str = "23456789ABCDEFGHJKMNPQRSTVWXYZ";

/// How long a host's relay credentials last (it registers again sooner), and a viewer's.
const HOST_RELAY_TTL: Duration = Duration::from_secs(24 * 3600);
const VIEWER_RELAY_TTL: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Take the viewer's address from `X-Forwarded-For`: set when behind a reverse proxy.
    /// The last address in that header is used, the one the proxy itself added for the
    /// connection it took; what a viewer put in the header before it is ignored. So
    /// there must be exactly one proxy in front, and it must add the connecting address.
    pub trust_proxy: bool,
    /// A relay to hand out credentials for.
    pub relay: Option<RelayOffer>,
}

/// A TURN relay and the secret its time-limited credentials are signed with.
#[derive(Debug, Clone)]
pub struct RelayOffer {
    /// `host:port`, as clients reach it.
    pub server: String,
    pub secret: Vec<u8>,
}

fn relay_json(relay: &RelayOffer, tag: &str, ttl: Duration) -> Value {
    let c = aw_turn::credentials(&relay.server, &relay.secret, tag, ttl);
    json!({ "server": c.server, "username": c.username, "password": c.password })
}

/// A running rendezvous server. Dropping it stops it.
pub struct Server {
    http: Arc<HttpServer>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    pub address: SocketAddr,
}

/// A request for a host, waiting to be picked up.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Relayed {
    pub id: u64,
    /// `info`, `join` or `leave`.
    pub kind: String,
    /// The viewer's address, as the server saw it.
    pub from: Option<IpAddr>,
    pub body: Value,
}

/// A host's answer to one relayed request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostReply {
    pub secret: String,
    pub id: u64,
    pub status: u16,
    pub body: Value,
}

#[derive(Deserialize)]
struct Secret {
    secret: String,
}

#[derive(Deserialize)]
struct Register {
    code: String,
    secret: String,
}

struct Host {
    secret: String,
    registered_by: Option<IpAddr>,
    queue: VecDeque<Relayed>,
    /// Viewers waiting for an answer, and the answers that came.
    waiting: Vec<Waiting>,
    replies: HashMap<u64, (u16, Value)>,
    polls: usize,
    last_poll: Instant,
}

/// A viewer's request the host has not answered yet: enough to tell how many a viewer
/// has waiting, and whether a new one is the same again.
struct Waiting {
    id: u64,
    from: Option<IpAddr>,
    kind: String,
    body: Value,
}

#[derive(Default)]
struct State {
    hosts: HashMap<String, Host>,
    misses: HashMap<IpAddr, (u32, Instant)>,
    next_id: u64,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    options: Options,
    handlers: AtomicUsize,
}

impl Server {
    pub fn start(listen: SocketAddr, options: Options) -> Result<Self> {
        let http =
            HttpServer::http(listen).map_err(|e| anyhow!("could not listen on {listen}: {e}"))?;
        let address = http
            .server_addr()
            .to_ip()
            .ok_or_else(|| anyhow!("the server has no IP address"))?;
        let http = Arc::new(http);
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            options,
            handlers: AtomicUsize::new(0),
        });
        let accept = {
            let (http, stop, shared) = (http.clone(), stop.clone(), shared.clone());
            thread::Builder::new()
                .name("rendezvous".into())
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        let Ok(Some(request)) = http.recv_timeout(Duration::from_millis(250))
                        else {
                            continue;
                        };
                        if shared.handlers.fetch_add(1, Ordering::Relaxed) >= MAX_HANDLERS {
                            shared.handlers.fetch_sub(1, Ordering::Relaxed);
                            let _ = request.respond(refusal(
                                503,
                                RefusalReason::Busy,
                                "The server is busy. Try again in a moment.",
                            ));
                            continue;
                        }
                        let shared = shared.clone();
                        let counted = shared.clone();
                        let spawned = thread::Builder::new()
                            .name("rendezvous request".into())
                            .spawn(move || {
                                handle(request, &shared);
                                shared.handlers.fetch_sub(1, Ordering::Relaxed);
                            });
                        if spawned.is_err() {
                            // The request went with the thread that never started: its
                            // place is given back, or each failure would cost one for good.
                            counted.handlers.fetch_sub(1, Ordering::Relaxed);
                            eprintln!("rendezvous: could not start a request thread");
                        }
                    }
                })?
        };
        let janitor = {
            let (stop, shared) = (stop.clone(), shared.clone());
            thread::Builder::new()
                .name("rendezvous janitor".into())
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        thread::sleep(Duration::from_millis(500));
                        let mut state = shared.state.lock().unwrap();
                        let before = state.hosts.len();
                        state
                            .hosts
                            .retain(|_, h| h.polls > 0 || h.last_poll.elapsed() < HOST_TIMEOUT);
                        state
                            .misses
                            .retain(|_, (_, since)| since.elapsed() < MISS_WINDOW);
                        if state.hosts.len() != before {
                            shared.changed.notify_all();
                        }
                    }
                })?
        };
        Ok(Self {
            http,
            stop,
            threads: vec![accept, janitor],
            address,
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.http.unblock();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

type Reply = Response<std::io::Cursor<Vec<u8>>>;

fn handle(mut request: Request, shared: &Shared) {
    let from = client_address(&request, shared.options.trust_proxy);
    let path = request.url().split('?').next().unwrap_or("/").to_string();
    let method = request.method().clone();
    // Only a host's answer may be large; everything else stays small.
    let limit = if path.starts_with("/v1/hosts/") && path.ends_with("/reply") {
        MAX_REPLY_BODY
    } else {
        MAX_BODY
    };
    let mut body = Vec::new();
    if method == Method::Post
        && request
            .as_reader()
            .take(limit + 1)
            .read_to_end(&mut body)
            .is_err()
    {
        let _ = request.respond(refusal(
            400,
            RefusalReason::BadRequest,
            "could not read the request",
        ));
        return;
    }
    if body.len() as u64 > limit {
        let _ = request.respond(refusal(
            413,
            RefusalReason::BadRequest,
            "the request is too large",
        ));
        return;
    }
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    let reply = match (method, parts.as_slice()) {
        (Method::Get, ["v1", "health"]) => {
            let hosts = shared.state.lock().unwrap().hosts.len();
            json_reply(200, &json!({ "ok": true, "hosts": hosts }))
        }
        (Method::Post, ["v1", "hosts"]) => register(shared, &body, from),
        (Method::Post, ["v1", "hosts", code, "poll"]) => poll(shared, code, &body),
        (Method::Post, ["v1", "hosts", code, "reply"]) => reply(shared, code, &body),
        (Method::Post, ["v1", "hosts", code, "end"]) => end(shared, code, &body),
        (Method::Post, ["v1", "codes", code, "relay"]) => relay_for_viewer(shared, code, from),
        (
            Method::Post,
            [
                "v1",
                "codes",
                code,
                kind @ ("info" | "join" | "leave" | "node" | "thumb" | "sound" | "bite" | "peer"),
            ],
        ) => relay(shared, code, kind, &body, from),
        _ => json_reply(404, &json!({ "error": "not found" })),
    };
    let _ = request.respond(reply);
}

fn client_address(request: &Request, trust_proxy: bool) -> Option<IpAddr> {
    // A proxy adds the address it took the connection from at the end of the header.
    // Anything before that came from the viewer and could say anything, so it is not
    // used: otherwise a viewer could pick a new address for each request and nothing
    // counted per address (code guesses, waiting requests) would hold.
    if trust_proxy
        && let Some(forwarded) = request
            .headers()
            .iter()
            // The last such header: a proxy that adds a line of its own, rather than
            // adding to the viewer's, leaves the viewer's line first.
            .rfind(|h| h.field.equiv("X-Forwarded-For"))
        && let Some(last) = forwarded.value.as_str().rsplit(',').next()
        && let Ok(ip) = last.trim().parse()
    {
        return Some(ip);
    }
    request.remote_addr().map(|a| a.ip())
}

/// A join code as sent on the wire: six characters of the code alphabet.
fn valid_code(code: &str) -> bool {
    code.len() == 6 && code.chars().all(|c| ALPHABET.contains(c))
}

fn register(shared: &Shared, body: &[u8], from: Option<IpAddr>) -> Reply {
    let Ok(r) = serde_json::from_slice::<Register>(body) else {
        return refusal(400, RefusalReason::BadRequest, "malformed registration");
    };
    if !valid_code(&r.code) || r.secret.len() < 16 || r.secret.len() > 128 {
        return refusal(
            400,
            RefusalReason::BadRequest,
            "not a join code, or a weak secret",
        );
    }
    let mut state = shared.state.lock().unwrap();
    if let Some(existing) = state.hosts.get_mut(&r.code) {
        if !same_secret(&existing.secret, &r.secret) {
            return refusal(
                409,
                RefusalReason::Busy,
                "Another host is live with this code.",
            );
        }
        existing.last_poll = Instant::now();
        return registered(shared, &r.code);
    }
    let by_address = state
        .hosts
        .values()
        .filter(|h| h.registered_by.is_some() && h.registered_by == from)
        .count();
    if by_address >= MAX_CODES_PER_ADDRESS || state.hosts.len() >= MAX_HOSTS {
        return refusal(
            429,
            RefusalReason::Busy,
            "Too many streams from your address.",
        );
    }
    let code = r.code.clone();
    state.hosts.insert(
        r.code,
        Host {
            secret: r.secret,
            registered_by: from,
            queue: VecDeque::new(),
            waiting: Vec::new(),
            replies: HashMap::new(),
            polls: 0,
            last_poll: Instant::now(),
        },
    );
    registered(shared, &code)
}

/// The answer to a registration: with credentials for the relay, if there is one.
fn registered(shared: &Shared, code: &str) -> Reply {
    let relay = shared
        .options
        .relay
        .as_ref()
        .map(|r| relay_json(r, &format!("host-{code}"), HOST_RELAY_TTL));
    json_reply(200, &json!({ "ok": true, "relay": relay }))
}

/// Relay credentials for a viewer of a code that is live.
fn relay_for_viewer(shared: &Shared, code: &str, from: Option<IpAddr>) -> Reply {
    let mut state = shared.state.lock().unwrap();
    let blocked = from.is_some_and(|ip| {
        state
            .misses
            .get(&ip)
            .is_some_and(|(n, since)| *n >= MAX_MISSES && since.elapsed() < MISS_WINDOW)
    });
    if blocked {
        return refusal(
            429,
            RefusalReason::WrongCode,
            "Too many codes that nobody has, from your address. Wait ten minutes, then try again.",
        );
    }
    if !state.hosts.contains_key(code) {
        if let Some(ip) = from {
            state.misses.entry(ip).or_insert((0, Instant::now())).0 += 1;
        }
        return refusal(
            404,
            RefusalReason::WrongCode,
            "No one is live with that code.",
        );
    }
    match &shared.options.relay {
        Some(relay) => json_reply(
            200,
            &relay_json(relay, &format!("viewer-{code}"), VIEWER_RELAY_TTL),
        ),
        None => json_reply(404, &json!({ "error": "this server has no relay" })),
    }
}

/// Compares two secrets taking the same time whether they differ early or late, so the
/// time an answer takes gives nothing away.
fn same_secret(a: &str, b: &str) -> bool {
    aw_turn::crypto::same(a.as_bytes(), b.as_bytes())
}

/// The host behind `code`, if `body` carries its secret.
fn host_with_secret<'a>(
    state: &'a mut MutexGuard<'_, State>,
    code: &str,
    secret: &str,
) -> Result<&'a mut Host, Reply> {
    match state.hosts.get_mut(code) {
        None => Err(refusal(
            404,
            RefusalReason::WrongCode,
            "This code is not registered.",
        )),
        Some(h) if !same_secret(&h.secret, secret) => Err(refusal(
            403,
            RefusalReason::WrongCode,
            "That is not this code's secret.",
        )),
        Some(h) => Ok(h),
    }
}

fn poll(shared: &Shared, code: &str, body: &[u8]) -> Reply {
    let Ok(Secret { secret }) = serde_json::from_slice(body) else {
        return refusal(400, RefusalReason::BadRequest, "malformed poll");
    };
    let mut state = shared.state.lock().unwrap();
    match host_with_secret(&mut state, code, &secret) {
        // A host polls once at a time (twice for a moment, when one poll's answer and
        // the next cross). More than that is one client holding request threads that
        // everyone else needs.
        Ok(host) if host.polls >= MAX_POLLS_PER_HOST => {
            return refusal(
                429,
                RefusalReason::Busy,
                "This code is being polled already.",
            );
        }
        Ok(host) => host.polls += 1,
        Err(reply) => return reply,
    }
    let deadline = Instant::now() + POLL_WAIT;
    let requests = loop {
        // The host this poll is for: the code may have been given up and registered
        // again (with a new secret) while it waited, and that host's requests are not
        // this poller's, nor is its count of polls.
        let Some(host) = state
            .hosts
            .get_mut(code)
            .filter(|h| same_secret(&h.secret, &secret))
        else {
            return refusal(
                404,
                RefusalReason::WrongCode,
                "This code is not registered.",
            );
        };
        if !host.queue.is_empty() || Instant::now() >= deadline {
            let n = host.queue.len().min(16);
            break host.queue.drain(..n).collect::<Vec<_>>();
        }
        let wait = deadline.saturating_duration_since(Instant::now());
        state = shared.changed.wait_timeout(state, wait).unwrap().0;
    };
    if let Some(host) = state
        .hosts
        .get_mut(code)
        .filter(|h| same_secret(&h.secret, &secret))
    {
        host.polls = host.polls.saturating_sub(1);
        host.last_poll = Instant::now();
    }
    json_reply(200, &json!({ "requests": requests }))
}

fn reply(shared: &Shared, code: &str, body: &[u8]) -> Reply {
    let Ok(r) = serde_json::from_slice::<HostReply>(body) else {
        return refusal(400, RefusalReason::BadRequest, "malformed reply");
    };
    let mut state = shared.state.lock().unwrap();
    let host = match host_with_secret(&mut state, code, &r.secret) {
        Ok(h) => h,
        Err(reply) => return reply,
    };
    if !host.waiting.iter().any(|w| w.id == r.id) {
        return json_reply(404, &json!({ "error": "the viewer stopped waiting" }));
    }
    host.replies.insert(r.id, (r.status, r.body));
    shared.changed.notify_all();
    json_reply(200, &json!({}))
}

fn end(shared: &Shared, code: &str, body: &[u8]) -> Reply {
    let Ok(Secret { secret }) = serde_json::from_slice(body) else {
        return refusal(400, RefusalReason::BadRequest, "malformed request");
    };
    let mut state = shared.state.lock().unwrap();
    if let Err(reply) = host_with_secret(&mut state, code, &secret) {
        return reply;
    }
    state.hosts.remove(code);
    shared.changed.notify_all();
    json_reply(200, &json!({}))
}

/// Hands a viewer's request to the host and waits for its answer.
fn relay(shared: &Shared, code: &str, kind: &str, body: &[u8], from: Option<IpAddr>) -> Reply {
    let body: Value = if body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(_) => return refusal(400, RefusalReason::BadRequest, "malformed request"),
        }
    };
    let mut state = shared.state.lock().unwrap();
    let blocked = from.is_some_and(|ip| {
        state
            .misses
            .get(&ip)
            .is_some_and(|(n, since)| *n >= MAX_MISSES && since.elapsed() < MISS_WINDOW)
    });
    if blocked {
        return refusal(
            429,
            RefusalReason::WrongCode,
            "Too many codes that nobody has, from your address. Wait ten minutes, then try again.",
        );
    }
    let id = state.next_id;
    state.next_id += 1;
    let Some(host) = state.hosts.get_mut(code) else {
        if let Some(ip) = from {
            let entry = state.misses.entry(ip).or_insert((0, Instant::now()));
            entry.0 += 1;
        }
        return refusal(
            404,
            RefusalReason::WrongCode,
            "No one is live with that code.",
        );
    };
    if host.waiting.len() >= MAX_WAITING_PER_HOST {
        return refusal(
            503,
            RefusalReason::Busy,
            "The host is busy. Try again in a moment.",
        );
    }
    // A host that has stopped polling cannot answer: say so now, instead of after the
    // wait, so unanswered codes do not hold a connection each. (It is removed a little
    // later.)
    if host.polls == 0 && host.last_poll.elapsed() > POLL_WAIT + Duration::from_secs(5) {
        return refusal(
            504,
            RefusalReason::Busy,
            "The host is not listening right now. Try again.",
        );
    }
    let mut from_same_address = 0;
    let mut identical = 0;
    if from.is_some() {
        for w in host.waiting.iter().filter(|w| w.from == from) {
            from_same_address += 1;
            if w.kind == kind && w.body == body {
                identical += 1;
            }
        }
    }
    if from_same_address >= MAX_WAITING_PER_ADDRESS {
        return refusal(
            429,
            RefusalReason::Busy,
            "Too many requests from your address for this host. Try again in a moment.",
        );
    }
    host.queue.push_back(Relayed {
        id,
        kind: kind.to_string(),
        from,
        body: body.clone(),
    });
    host.waiting.push(Waiting {
        id,
        from,
        kind: kind.to_string(),
        body,
    });
    shared.changed.notify_all();
    // Only a third identical copy is shortened: the second is plausibly another viewer
    // behind the same router (see DUPLICATE_WAIT).
    let wait = if identical >= 2 {
        DUPLICATE_WAIT
    } else {
        ANSWER_WAIT
    };
    let deadline = Instant::now() + wait;
    loop {
        let Some(host) = state.hosts.get_mut(code) else {
            return refusal(410, RefusalReason::Ended, "The host ended the stream.");
        };
        if let Some((status, body)) = host.replies.remove(&id) {
            host.waiting.retain(|w| w.id != id);
            return json_reply(status, &body);
        }
        if Instant::now() >= deadline {
            host.waiting.retain(|w| w.id != id);
            host.queue.retain(|r| r.id != id);
            return refusal(
                504,
                RefusalReason::Busy,
                "The host did not answer in time. Try again.",
            );
        }
        let wait = deadline.saturating_duration_since(Instant::now());
        state = shared.changed.wait_timeout(state, wait).unwrap().0;
    }
}

fn json_reply(status: u16, value: &Value) -> Reply {
    let body = serde_json::to_vec(value).unwrap_or_default();
    Response::from_data(body)
        .with_status_code(status)
        .with_header(Header::from_bytes("Content-Type", "application/json").expect("valid header"))
}

fn refusal(status: u16, reason: RefusalReason, message: &str) -> Reply {
    json_reply(
        status,
        &serde_json::to_value(Refusal {
            reason,
            message: message.into(),
        })
        .unwrap_or_default(),
    )
}

#[cfg(test)]
mod tests;
