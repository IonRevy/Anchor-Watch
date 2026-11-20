//! HTTP signaling between nodes: a channel's info, join (SDP offer/answer) and leave,
//! and the group's requests between members (`aw_proto::node`).
//!
//! Every node runs a small HTTP/1.1 server of its own, and the client is a minimal one
//! over a plain `TcpStream`, which is all a LAN request/response with JSON bodies needs.
//! The server answers each connection on its own thread, gives it a few seconds to send
//! its request, and takes a request only up to a fixed size, so one slow or oversized
//! request (from a stranger on a forwarded port, say) cannot hold up everyone else's.

use std::collections::HashMap;
use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow};
use aw_proto::node::{BiteAsk, Blob, NodeAsk, NodeStatus, SoundPlay, ThumbAsk};
use aw_proto::{HostInfo, JoinRequest, JoinResponse, LeaveRequest, Refusal, RefusalReason};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// The port hosts try first, so links and firewall rules stay the same between sessions.
pub const DEFAULT_PORT: u16 = 47800;
/// Room for a sealed 256 KB piece of a file, in base64.
const MAX_BODY: u64 = 1024 * 1024;
/// Answers can carry a thumbnail or a sound bite, base64 in JSON.
const MAX_RESPONSE: u64 = 4 * 1024 * 1024;
/// The request line and headers together.
const MAX_HEAD: usize = 8 * 1024;
/// How long one read or write on a connection may wait for the other side.
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a connection has to send its whole request, however slowly it trickles.
const REQUEST_DEADLINE: Duration = Duration::from_secs(10);
/// Requests answered at the same time; any more are asked to try again shortly.
const MAX_IN_FLIGHT: usize = 32;
/// How many of those may be from one address: a quarter, so one address that opens
/// connections and says nothing cannot keep everyone else out.
const MAX_IN_FLIGHT_PER_ADDRESS: usize = 8;

pub enum SignalRequest {
    /// A channel's info. `code` is required from outside the LAN. `streamer` is set for
    /// a channel the node passes on. `channel` 0 is no channel: the node itself, which
    /// answers with its name alone (the LAN list asks so).
    Info {
        code: Option<String>,
        channel: u32,
        streamer: Option<String>,
    },
    Join(JoinRequest),
    Leave(LeaveRequest),
    Node(NodeAsk),
    Thumb(ThumbAsk),
    Sound(SoundPlay),
    Bite(BiteAsk),
    /// A sealed message from a friend or group member, for the app to open.
    Peer(serde_json::Value),
}

pub enum SignalReply {
    Info(HostInfo),
    Joined(JoinResponse),
    Refused(Refusal),
    Status(Box<NodeStatus>),
    Blob(Blob),
    /// Done, with nothing to say back (a leave, a sound played).
    Done,
    Peer(serde_json::Value),
}

/// What answers requests: called from several threads at once, so the server does not
/// serialize anything. Two joins for the same channel may run side by side; any limit
/// that must hold exactly (a channel's seats, say) belongs with whatever owns the state,
/// checked and applied in one step there, not in a look-then-act across two calls here.
type Handler = Arc<dyn Fn(SignalRequest, Option<IpAddr>) -> SignalReply + Send + Sync>;

pub struct SignalServer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// The IPv6 listener's thread, when the PC has IPv6 (same port).
    thread6: Option<JoinHandle<()>>,
    pub port: u16,
    /// Whether it listens on IPv6 as well.
    pub ipv6: bool,
}

impl SignalServer {
    /// Listens on all interfaces, on `preferred_port` if it is free and on any port
    /// otherwise. `handler` answers each request, with the address it came from; several
    /// requests may be answered at once, each on its own thread, so it must not count on
    /// seeing one request at a time (see [`Handler`]).
    pub fn start(
        preferred_port: u16,
        handler: impl Fn(SignalRequest, Option<IpAddr>) -> SignalReply + Send + Sync + 'static,
    ) -> Result<Self> {
        let listener = TcpListener::bind(("0.0.0.0", preferred_port))
            .or_else(|_| TcpListener::bind(("0.0.0.0", 0)))
            .map_err(|e| anyhow!("could not open the signaling port: {e}"))?;
        // The accept loop polls rather than blocks, so it notices `stop` by itself and
        // shutting down never waits on a connection arriving.
        listener
            .set_nonblocking(true)
            .map_err(|e| anyhow!("could not set up the signaling port: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| anyhow!("the signaling server has no IP address: {e}"))?
            .port();
        let stop = Arc::new(AtomicBool::new(false));
        let handler: Handler = Arc::new(handler);
        // IPv6 too, on the same port, when the PC has it: a PC with an IPv6 address on
        // the internet is reached there with no router in the way.
        let listener6 = TcpListener::bind(("::", port))
            .ok()
            .filter(|l| l.set_nonblocking(true).is_ok());
        let ipv6 = listener6.is_some();
        let thread = {
            let (stop, handler) = (stop.clone(), handler.clone());
            thread::Builder::new()
                .name("signaling".into())
                .spawn(move || serve(&listener, &stop, &handler))?
        };
        let thread6 = match listener6 {
            Some(listener6) => {
                let stop6 = stop.clone();
                match thread::Builder::new()
                    .name("signaling v6".into())
                    .spawn(move || serve(&listener6, &stop6, &handler))
                {
                    Ok(t) => Some(t),
                    Err(e) => {
                        // The IPv4 one is up; without a thread the IPv6 one is dropped.
                        stop.store(true, Ordering::Relaxed);
                        let _ = thread.join();
                        return Err(anyhow!("could not start the signaling server: {e}"));
                    }
                }
            }
            None => None,
        };
        Ok(Self {
            stop,
            thread: Some(thread),
            thread6,
            port,
            ipv6,
        })
    }
}

impl Drop for SignalServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // The server thread polls for connections: give it one, so it sees `stop` at
        // once. This is only a shortcut; if the connection does not land (loopback
        // blocked, say) the thread notices `stop` on its next poll, within about 50 ms,
        // so the join below is bounded either way.
        let _ = TcpStream::connect_timeout(
            &SocketAddr::from(([127, 0, 0, 1], self.port)),
            Duration::from_millis(500),
        );
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if let Some(t) = self.thread6.take() {
            let _ = t.join();
        }
    }
}

/// How often the accept loop looks for connections (and at `stop`) while none arrive.
const ACCEPT_POLL: Duration = Duration::from_millis(50);

/// Takes connections until `stop` is set, handing each to its own thread. The listener
/// is non-blocking, so with nothing waiting it sleeps a little and looks again.
fn serve(listener: &TcpListener, stop: &AtomicBool, handler: &Handler) {
    let in_flight = Arc::new(AtomicUsize::new(0));
    // The same count, by where the connections are from.
    let by_address: Arc<Mutex<HashMap<IpAddr, usize>>> = Arc::new(Mutex::new(HashMap::new()));
    while !stop.load(Ordering::Relaxed) {
        let (mut stream, peer) = match listener.accept() {
            Ok(connection) => connection,
            // `WouldBlock` is the idle case; any other error is waited out the same way.
            Err(_) => {
                thread::sleep(ACCEPT_POLL);
                continue;
            }
        };
        if stop.load(Ordering::Relaxed) {
            break;
        }
        // An accepted socket inherits the listener's non-blocking mode (on Windows at
        // least); the request threads read and write blocking, with timeouts.
        if stream.set_nonblocking(false).is_err() {
            continue;
        }
        let _ = stream.set_write_timeout(Some(CONNECTION_TIMEOUT));
        let from_here = by_address
            .lock()
            .unwrap()
            .get(&peer.ip())
            .copied()
            .unwrap_or(0);
        if in_flight.load(Ordering::Relaxed) >= MAX_IN_FLIGHT
            || from_here >= MAX_IN_FLIGHT_PER_ADDRESS
        {
            let (status, body) = refused(
                RefusalReason::Busy,
                "This PC is answering as many requests as it can; try again in a moment.",
            );
            let _ = write_response(&mut stream, status, &body);
            continue;
        }
        in_flight.fetch_add(1, Ordering::Relaxed);
        *by_address.lock().unwrap().entry(peer.ip()).or_insert(0) += 1;
        let done = {
            let (counter, by_address, ip) = (in_flight.clone(), by_address.clone(), peer.ip());
            move || {
                counter.fetch_sub(1, Ordering::Relaxed);
                let mut by_address = by_address.lock().unwrap();
                if let Some(n) = by_address.get_mut(&ip) {
                    *n -= 1;
                    if *n == 0 {
                        by_address.remove(&ip);
                    }
                }
            }
        };
        let handler = handler.clone();
        let (after, failed) = (done.clone(), done);
        let spawned = thread::Builder::new()
            .name("signaling request".into())
            .spawn(move || {
                serve_one(stream, peer.ip(), &handler);
                after();
            });
        if spawned.is_err() {
            failed();
        }
    }
}

/// Reads one request, answers it, and closes the connection.
fn serve_one(mut stream: TcpStream, from: IpAddr, handler: &Handler) {
    let _ = stream.set_nodelay(true);
    if stream.set_read_timeout(Some(CONNECTION_TIMEOUT)).is_err() {
        return;
    }
    let (status, body) = match read_request(&mut stream) {
        Ok((method, url, body)) => route(&method, &url, &body, Some(from), handler),
        Err((status, message)) => {
            let (_, body) = refused(RefusalReason::BadRequest, &message);
            (status, body)
        }
    };
    let _ = write_response(&mut stream, status, &body);
    let _ = stream.shutdown(Shutdown::Both);
}

/// The method, URL and body of the request on `stream`, or the HTTP status and reason it
/// is turned away with. The headers may be [`MAX_HEAD`] long and the body [`MAX_BODY`];
/// a body longer than that is refused before any of it is read.
fn read_request(stream: &mut TcpStream) -> Result<(String, String, Vec<u8>), (u16, String)> {
    let started = Instant::now();
    let mut reader = BufReader::new(stream);
    let mut head = Vec::new();
    loop {
        let room = (MAX_HEAD + 1).saturating_sub(head.len()) as u64;
        let mut line = Vec::new();
        let n = (&mut reader)
            .take(room)
            .read_until(b'\n', &mut line)
            .map_err(|e| (408, format!("the request did not arrive in time ({e})")))?;
        if n == 0 {
            return Err((400, "the request ended before its headers did".into()));
        }
        head.extend_from_slice(&line);
        if head.len() > MAX_HEAD {
            return Err((431, "the request's headers are too long".into()));
        }
        if line == b"\r\n" || line == b"\n" {
            break;
        }
        if started.elapsed() > REQUEST_DEADLINE {
            return Err((408, "the request did not arrive in time".into()));
        }
    }
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut words = request_line.split_whitespace();
    let (Some(method), Some(url)) = (words.next(), words.next()) else {
        return Err((400, "the request line made no sense".into()));
    };
    let mut length: u64 = 0;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            length = value
                .parse()
                .map_err(|_| (400, "the content length is not a number".into()))?;
        } else if name.eq_ignore_ascii_case("transfer-encoding")
            && !value.eq_ignore_ascii_case("identity")
        {
            return Err((
                400,
                "requests are sent with a content length, not in chunks".into(),
            ));
        }
    }
    if length > MAX_BODY {
        return Err((413, "the request is too large".into()));
    }
    // Read in small pieces, so a connection that trickles its body is still cut off at
    // the deadline.
    let mut body = Vec::with_capacity(length as usize);
    let mut piece = [0u8; 8192];
    while (body.len() as u64) < length {
        let want = ((length - body.len() as u64) as usize).min(piece.len());
        let n = reader
            .read(&mut piece[..want])
            .map_err(|e| (408, format!("the request did not arrive in time ({e})")))?;
        if n == 0 {
            return Err((400, "the request ended before its body did".into()));
        }
        body.extend_from_slice(&piece[..n]);
        if started.elapsed() > REQUEST_DEADLINE {
            return Err((408, "the request did not arrive in time".into()));
        }
    }
    Ok((method.to_string(), url.to_string(), body))
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    body: &serde_json::Value,
) -> std::io::Result<()> {
    let data = serde_json::to_vec(body).unwrap_or_default();
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reason(status),
        data.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&data)?;
    stream.flush()
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        410 => "Gone",
        413 => "Payload Too Large",
        426 => "Upgrade Required",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

fn route(
    method: &str,
    url: &str,
    body: &[u8],
    from: Option<IpAddr>,
    handler: &Handler,
) -> (u16, serde_json::Value) {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let param = |name: &str| {
        query
            .split('&')
            .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
            .map(str::to_string)
    };
    let code = param("code");
    let channel = param("channel").and_then(|c| c.parse().ok()).unwrap_or(0);
    let streamer = param("streamer").filter(|s| !s.is_empty());
    let parsed = match (method, path) {
        ("GET", "/v1/info") => Ok(SignalRequest::Info {
            code,
            channel,
            streamer,
        }),
        ("POST", "/v1/join") => serde_json::from_slice(body).map(SignalRequest::Join),
        ("POST", "/v1/leave") => serde_json::from_slice(body).map(SignalRequest::Leave),
        ("POST", "/v1/node") => serde_json::from_slice(body).map(SignalRequest::Node),
        ("POST", "/v1/thumb") => serde_json::from_slice(body).map(SignalRequest::Thumb),
        ("POST", "/v1/sound") => serde_json::from_slice(body).map(SignalRequest::Sound),
        ("POST", "/v1/bite") => serde_json::from_slice(body).map(SignalRequest::Bite),
        ("POST", "/v1/peer") => serde_json::from_slice(body).map(SignalRequest::Peer),
        _ => return (404, serde_json::json!({ "error": "not found" })),
    };
    let request = match parsed {
        Ok(r) => r,
        Err(e) => {
            return refused(
                RefusalReason::BadRequest,
                &format!("malformed request: {e}"),
            );
        }
    };
    reply_parts(handler(request, from))
}

/// A reply as an HTTP status and JSON body, as signaling sends it; the rendezvous
/// server passes the same on.
pub fn reply_parts(reply: SignalReply) -> (u16, serde_json::Value) {
    let (status, value) = match reply {
        SignalReply::Info(info) => (200, serde_json::to_value(info)),
        SignalReply::Joined(joined) => (200, serde_json::to_value(joined)),
        SignalReply::Done => (200, Ok(serde_json::json!({}))),
        SignalReply::Refused(r) => (status_of(r.reason), serde_json::to_value(r)),
        SignalReply::Status(s) => (200, serde_json::to_value(s)),
        SignalReply::Blob(b) => (200, serde_json::to_value(b)),
        SignalReply::Peer(v) => (200, Ok(v)),
    };
    (status, value.expect("serializable"))
}

/// A request that came through the rendezvous server, by its kind there: "info",
/// "join", "leave", "node", "thumb", "sound", "bite" or "peer". It reached this node by
/// its code, so an info request counts as carrying the code.
pub fn relayed(kind: &str, body: serde_json::Value, code: &str) -> Result<SignalRequest, String> {
    let malformed = |e: serde_json::Error| format!("malformed request: {e}");
    match kind {
        "info" => Ok(SignalRequest::Info {
            code: Some(code.to_string()),
            channel: body["channel"].as_u64().unwrap_or(0) as u32,
            streamer: body["streamer"].as_str().map(str::to_string),
        }),
        "node" => serde_json::from_value(body)
            .map(SignalRequest::Node)
            .map_err(malformed),
        "thumb" => serde_json::from_value(body)
            .map(SignalRequest::Thumb)
            .map_err(malformed),
        "sound" => serde_json::from_value(body)
            .map(SignalRequest::Sound)
            .map_err(malformed),
        "bite" => serde_json::from_value(body)
            .map(SignalRequest::Bite)
            .map_err(malformed),
        "join" => serde_json::from_value(body)
            .map(SignalRequest::Join)
            .map_err(malformed),
        "peer" => Ok(SignalRequest::Peer(body)),
        "leave" => serde_json::from_value(body)
            .map(SignalRequest::Leave)
            .map_err(malformed),
        other => Err(format!("unknown request '{other}'")),
    }
}

/// A signaling answer: the value for a 2xx status, else the host's refusal.
pub fn decode<T: DeserializeOwned>(status: u16, body: &[u8]) -> Result<T, SignalError> {
    if (200..300).contains(&status) {
        return serde_json::from_slice(body).map_err(|e| SignalError::Protocol(e.to_string()));
    }
    match serde_json::from_slice::<Refusal>(body) {
        Ok(r) => Err(SignalError::Refused(r)),
        Err(_) => Err(SignalError::Protocol(format!("HTTP status {status}"))),
    }
}

/// The host's clock against ours, from one info request sent at `sent`.
pub fn clock_sample(sent: SystemTime, received: SystemTime, host_time_ms: f64) -> ClockSample {
    let (t0, t2) = (epoch_ms(sent), epoch_ms(received));
    ClockSample {
        host_to_local_ms: (t0 + t2) / 2.0 - host_time_ms,
        round_trip_ms: t2 - t0,
    }
}

fn status_of(reason: RefusalReason) -> u16 {
    match reason {
        RefusalReason::WrongCode => 403,
        RefusalReason::Full | RefusalReason::Busy => 503,
        RefusalReason::Ended => 410,
        RefusalReason::TooOld => 426,
        RefusalReason::BadRequest => 400,
    }
}

fn refused(reason: RefusalReason, message: &str) -> (u16, serde_json::Value) {
    reply_parts(SignalReply::Refused(Refusal {
        reason,
        message: message.into(),
    }))
}

// ---------------------------------------------------------------------------------
// Client

#[derive(Debug)]
pub enum SignalError {
    /// Nothing answered at that address.
    Unreachable(String),
    /// The host answered and said no.
    Refused(Refusal),
    /// The host answered with something we did not understand.
    Protocol(String),
}

impl fmt::Display for SignalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SignalError::Unreachable(e) => write!(f, "could not reach the host ({e})"),
            SignalError::Refused(r) => f.write_str(&r.message),
            SignalError::Protocol(e) => write!(f, "the host sent an unexpected reply ({e})"),
        }
    }
}

impl std::error::Error for SignalError {}

/// The offset of the host's clock from ours, estimated from one request.
#[derive(Debug, Clone, Copy)]
pub struct ClockSample {
    /// Add this to a host timestamp to get our clock's time for the same moment.
    pub host_to_local_ms: f64,
    pub round_trip_ms: f64,
}

pub fn epoch_ms(t: SystemTime) -> f64 {
    t.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        * 1000.0
}

/// Fetches a channel's info a few times and keeps the clock sample with the shortest
/// round trip, whose error is at most half that round trip. The join code goes along:
/// hosts reachable from the internet answer only requests that carry it. `streamer`
/// names a channel the node passes on.
pub fn info(
    addr: SocketAddr,
    code: &str,
    channel: u32,
    streamer: Option<&str>,
    timeout: Duration,
) -> Result<(HostInfo, ClockSample), SignalError> {
    let path = format!(
        "/v1/info?code={code}&channel={channel}&streamer={}",
        streamer.unwrap_or("")
    );
    let mut best: Option<(HostInfo, ClockSample)> = None;
    for _ in 0..3 {
        let sent = SystemTime::now();
        let info: HostInfo = request(addr, "GET", &path, None::<&()>, timeout)?;
        let sample = clock_sample(sent, SystemTime::now(), info.host_time_ms);
        if best
            .as_ref()
            .is_none_or(|(_, b)| sample.round_trip_ms < b.round_trip_ms)
        {
            best = Some((info, sample));
        }
    }
    Ok(best.expect("three samples were taken"))
}

/// One quick info request for no channel (the node tells its name): for checking that
/// a node found on the LAN is still there.
pub fn probe(addr: SocketAddr, timeout: Duration) -> Result<HostInfo, SignalError> {
    request(addr, "GET", "/v1/info", None::<&()>, timeout)
}

pub fn join(
    addr: SocketAddr,
    request_body: &JoinRequest,
    timeout: Duration,
) -> Result<JoinResponse, SignalError> {
    request(addr, "POST", "/v1/join", Some(request_body), timeout)
}

/// One of the group's requests (`aw_proto::node`): `POST /v1/<kind>`.
pub fn call<T: DeserializeOwned>(
    addr: SocketAddr,
    kind: &str,
    body: &impl Serialize,
    timeout: Duration,
) -> Result<T, SignalError> {
    request(addr, "POST", &format!("/v1/{kind}"), Some(body), timeout)
}

pub fn leave(addr: SocketAddr, viewer_id: u64, session_token: &str) {
    let _: Result<serde_json::Value, _> = request(
        addr,
        "POST",
        "/v1/leave",
        Some(&LeaveRequest {
            viewer_id,
            session_token: session_token.into(),
        }),
        Duration::from_millis(500),
    );
}

fn request<T: DeserializeOwned>(
    addr: SocketAddr,
    method: &str,
    path: &str,
    body: Option<&impl Serialize>,
    timeout: Duration,
) -> Result<T, SignalError> {
    let body = body
        .map(|b| serde_json::to_vec(b).expect("serializable"))
        .unwrap_or_default();
    let (status, response) = http(addr, method, path, &body, timeout)?;
    decode(status, &response)
}

fn http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    body: &[u8],
    timeout: Duration,
) -> Result<(u16, Vec<u8>), SignalError> {
    let deadline = Instant::now() + timeout;
    let unreachable = |e: std::io::Error| SignalError::Unreachable(e.to_string());
    let mut stream = TcpStream::connect_timeout(&addr, timeout).map_err(unreachable)?;
    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(50));
    stream
        .set_read_timeout(Some(remaining))
        .map_err(unreachable)?;
    stream
        .set_write_timeout(Some(remaining))
        .map_err(unreachable)?;
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).map_err(unreachable)?;
    stream.write_all(body).map_err(unreachable)?;
    // Read against the deadline, not against a timeout that starts again with every
    // byte: a peer that sends a little now and then would otherwise hold the caller
    // (and with it the whole round of polls) for as long as it likes.
    let mut response = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    let limit = (MAX_RESPONSE + 4096) as usize;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(SignalError::Unreachable("it answered too slowly".into()));
        }
        stream.set_read_timeout(Some(left)).map_err(unreachable)?;
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let room = limit - response.len();
                response.extend_from_slice(&chunk[..n.min(room)]);
                if response.len() >= limit {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(unreachable(e)),
        }
    }
    parse_response(&response).map_err(SignalError::Protocol)
}

/// The status and body of a raw HTTP/1.1 response.
pub(crate) fn parse_response(response: &[u8]) -> Result<(u16, Vec<u8>), String> {
    let split = response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("no end of headers")?;
    let head = std::str::from_utf8(&response[..split]).map_err(|_| "headers are not text")?;
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or("no status line")?;
    let mut body = response[split + 4..].to_vec();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") && !value.eq_ignore_ascii_case("identity")
        {
            return Err(format!("unsupported transfer encoding '{value}'"));
        }
        if name.eq_ignore_ascii_case("content-length") {
            let len: usize = value.parse().map_err(|_| "bad content length")?;
            body.truncate(len);
        }
    }
    Ok((status, body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aw_proto::{PROTOCOL_VERSION, StreamState};

    fn state() -> StreamState {
        StreamState {
            name: "Chris".into(),
            tracks: vec![],
            video: None,
        }
    }

    #[test]
    fn info_join_and_refusal_round_trip() {
        let server = SignalServer::start(0, |request, from| match request {
            SignalRequest::Info { code, channel, .. } => {
                assert_eq!(code.as_deref(), Some("K7Q4MZ"));
                assert_eq!(channel, 2);
                assert!(from.is_some_and(|ip| ip.is_loopback()));
                SignalReply::Info(HostInfo {
                    version: PROTOCOL_VERSION,
                    state: state(),
                    host_time_ms: epoch_ms(SystemTime::now()) + 5000.0,
                })
            }
            SignalRequest::Join(j) if j.code == "K7Q4MZ" => SignalReply::Joined(JoinResponse {
                viewer_id: 7,
                answer: serde_json::json!({ "type": "answer" }),
                state: state(),
                session_token: "t".into(),
            }),
            SignalRequest::Join(_) => SignalReply::Refused(Refusal {
                reason: RefusalReason::WrongCode,
                message: "That code is not right.".into(),
            }),
            _ => SignalReply::Done,
        })
        .unwrap();
        let addr: SocketAddr = ([127, 0, 0, 1], server.port).into();
        let timeout = Duration::from_secs(2);

        let (info, clock) = info(addr, "K7Q4MZ", 2, None, timeout).unwrap();
        assert_eq!(info.state.name, "Chris");
        // The fake host clock runs 5 s ahead.
        assert!((clock.host_to_local_ms + 5000.0).abs() < 50.0, "{clock:?}");

        let mut request = JoinRequest {
            version: PROTOCOL_VERSION,
            code: "K7Q4MZ".into(),
            viewer_name: "Sam".into(),
            offer: serde_json::json!({}),
            session_token: None,
            channel: 2,
            streamer: None,
            dedicated: false,
            node: None,
            token: None,
        };
        assert_eq!(join(addr, &request, timeout).unwrap().viewer_id, 7);
        request.code = "AAAAAA".into();
        match join(addr, &request, timeout) {
            Err(SignalError::Refused(r)) => assert_eq!(r.reason, RefusalReason::WrongCode),
            other => panic!("expected a refusal, got {other:?}"),
        }
        leave(addr, 7, "t");
    }

    /// A stranger that sends a huge or never-finished request does not hold up anyone
    /// else: oversized bodies are refused before they are read, headers may only be so
    /// long, and a connection that stalls is cut off after a few seconds.
    #[test]
    fn slow_and_oversized_requests_do_not_hold_up_the_others() {
        use std::io::{Read, Write};
        let server = SignalServer::start(0, |_, _| {
            SignalReply::Info(HostInfo {
                version: PROTOCOL_VERSION,
                state: state(),
                host_time_ms: 0.0,
            })
        })
        .unwrap();
        let addr: SocketAddr = ([127, 0, 0, 1], server.port).into();
        let raw = |head: &str| {
            let mut s = TcpStream::connect(addr).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
            s.write_all(head.as_bytes()).unwrap();
            s
        };
        let status_of = |s: &mut TcpStream| {
            let mut answer = Vec::new();
            let _ = s.read_to_end(&mut answer);
            String::from_utf8_lossy(&answer)
                .split(' ')
                .nth(1)
                .and_then(|c| c.parse::<u16>().ok())
        };

        // Far too large: refused at once, without reading any of it.
        let mut huge = raw("POST /v1/node HTTP/1.1\r\nContent-Length: 50000000\r\n\r\n");
        let asked = Instant::now();
        assert_eq!(status_of(&mut huge), Some(413));
        assert!(asked.elapsed() < Duration::from_secs(2));

        // Headers that go on and on.
        let long = format!(
            "GET /v1/info HTTP/1.1\r\nX-Long: {}\r\n\r\n",
            "a".repeat(9000)
        );
        assert_eq!(status_of(&mut raw(&long)), Some(431));

        // A body that never comes: the others are still answered meanwhile, and the
        // stalled connection is cut off within the timeout.
        let mut stalled = raw("POST /v1/node HTTP/1.1\r\nContent-Length: 100\r\n\r\n");
        let asked = Instant::now();
        let (info, _) = info(addr, "K7Q4MZ", 0, None, Duration::from_secs(2)).unwrap();
        assert_eq!(info.state.name, "Chris");
        assert!(
            asked.elapsed() < Duration::from_secs(2),
            "{:?}",
            asked.elapsed()
        );
        let status = status_of(&mut stalled);
        assert!(
            asked.elapsed() < CONNECTION_TIMEOUT + Duration::from_secs(3),
            "{:?}",
            asked.elapsed()
        );
        assert!(status.is_none_or(|s| s == 408), "{status:?}");
    }

    /// Dropping the server does not wait on a connection: the accept loop is polling,
    /// so `stop` is seen within a poll even if the loopback nudge were to go astray.
    #[test]
    fn stopping_the_server_returns_promptly() {
        let server = SignalServer::start(0, |_, _| SignalReply::Done).unwrap();
        let addr: SocketAddr = ([127, 0, 0, 1], server.port).into();
        // It is up and answering first.
        let _ = probe(addr, Duration::from_secs(2));
        let asked = Instant::now();
        drop(server);
        assert!(
            asked.elapsed() < Duration::from_secs(2),
            "{:?}",
            asked.elapsed()
        );
        // And the port is free again once it has stopped.
        assert!(matches!(
            probe(addr, Duration::from_millis(500)),
            Err(SignalError::Unreachable(_))
        ));
    }

    #[test]
    fn nothing_listening_is_unreachable() {
        // Bind and drop to find a port that is very likely closed.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let addr: SocketAddr = ([127, 0, 0, 1], port).into();
        assert!(matches!(
            info(addr, "K7Q4MZ", 0, None, Duration::from_millis(500)),
            Err(SignalError::Unreachable(_))
        ));
    }
}
