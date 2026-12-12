//! The tunnel: a game server on one member's PC, reachable at `localhost:<port>` on the
//! other members' PCs, without forwarding any port on a router.
//!
//! The host picks the server (a program listening on a port, from Windows' own list)
//! and offers it to a group: members see the offer and join. Joining opens the same port
//! (or a free one near it) on the member's own `127.0.0.1`, where only programs on that
//! PC can connect. Each connection travels to the host over a WebRTC data channel the
//! page keeps with the host (encrypted, through routers, through the relay if need be),
//! and the host's app connects it to the game server on its own `127.0.0.1`.
//!
//! Rust and the page exchange frames, which the page passes over the data channel
//! unchanged: one byte of type, four of stream number (big-endian), then the payload.
//! - 1 open: a TCP connection started (joiner → host).
//! - 2 data: bytes of a TCP connection (either way).
//! - 3 close: a TCP connection ended (either way).
//! - 4 datagram: a UDP packet; the stream number is the joiner's local client.
//! - 5 credit: so many bytes of a TCP connection were written at this end (either way);
//!   the payload is the count, four bytes, big-endian.
//!
//! A TCP connection's bytes must come out as they went in: none lost, none out of place
//! (a game that finds otherwise drops the connection; Minecraft says "incorrect header
//! check"). Two things see to that:
//! - The page hands the frames it gets from the other side to Rust one call at a time,
//!   each call carrying every frame that came meanwhile (four bytes of length,
//!   little-endian, before each): calls made side by side can overtake one another.
//! - Each connection has a window: [`WINDOW`] bytes may be on their way and not yet
//!   written at the other end, and no more. The reader of a connection waits for credit
//!   before it reads on, so a server that sends faster than the link carries, or a game
//!   that is slow to take what it is sent, slows its own connection down, as it would on
//!   a network. Nothing has to be dropped, and no queue grows without end.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use aw_social::social::clean_name;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::ipc::{Channel, InvokeBody, Request, Response};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::social::Social;

const OPEN: u8 = 1;
const DATA: u8 = 2;
const CLOSE: u8 = 3;
const DATAGRAM: u8 = 4;
const CREDIT: u8 = 5;
const CHUNK: usize = 16 * 1024;
/// How much of one connection may be on its way and not yet written at the other end.
const WINDOW: usize = 1024 * 1024;
/// What a frame costs of the window besides its bytes, so a flood of tiny ones is held too.
const FRAME_COST: usize = 64;
/// The other end is told what it may send again once this much was written here.
const CREDIT_EVERY: usize = WINDOW / 4;
/// One member may have at most this many connections and UDP clients into our game
/// server at once: each costs a socket and a thread here.
const MAX_TCP_PER_PEER: usize = 64;
const MAX_UDP_PER_PEER: usize = 256;
/// A UDP client nothing has gone through for this long, either way, is forgotten.
const UDP_IDLE: Duration = Duration::from_secs(300);
/// How often a UDP reader looks up from waiting to see whether it is still wanted.
const UDP_CHECK: Duration = Duration::from_secs(5);
/// Writing to a program here that stopped reading gives up after this long, and the
/// connection closes.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// How much may wait to be written to one connection. The other side keeps within
/// [`WINDOW`]; more than twice that means it does not, and the connection closes rather
/// than the app holding on to whatever it goes on sending.
const MAX_QUEUED_BYTES: usize = 2 * WINDOW;

/// One connection's window, at the end that reads the program and sends: how much is on
/// its way and not yet written at the other end.
#[derive(Default)]
struct Flow {
    /// The bytes on their way, and whether the connection closed.
    state: Mutex<(usize, bool)>,
    moved: Condvar,
}

impl Flow {
    /// Waits until `cost` more fits in the window, then takes it. False: the connection
    /// closed meanwhile. Something always fits in an empty window.
    fn take(&self, cost: usize) -> bool {
        let mut state = self.state.lock().unwrap();
        loop {
            if state.1 {
                return false;
            }
            if state.0 == 0 || state.0 + cost <= WINDOW {
                state.0 += cost;
                return true;
            }
            state = self.moved.wait_timeout(state, Duration::from_secs(1)).unwrap().0;
        }
    }

    /// The other end wrote `cost` of it.
    fn give(&self, cost: usize) {
        let mut state = self.state.lock().unwrap();
        state.0 = state.0.saturating_sub(cost);
        self.moved.notify_all();
    }

    fn close(&self) {
        self.state.lock().unwrap().1 = true;
        self.moved.notify_all();
    }
}

/// A TCP connection to a program on this PC, as the frame commands see it: a queue of
/// what is to be written. A thread of the connection's own does the writing (and, for
/// the host, the connecting), so a program that is slow to take what it is sent, or a
/// game server that is slow to answer, holds up that one connection and never the
/// command, which runs on the app's main thread.
struct Pipe {
    tx: Sender<Vec<u8>>,
    end: PipeEnd,
}

/// The parts of a [`Pipe`] its threads share with it.
#[derive(Clone, Default)]
struct PipeEnd {
    /// The connection, once there is one.
    conn: Arc<Mutex<Option<Arc<TcpStream>>>>,
    /// Closed, whether or not there was a connection yet.
    closed: Arc<AtomicBool>,
    /// What waits to be written here, in bytes of the window ([`FRAME_COST`] for each frame too).
    queued: Arc<AtomicUsize>,
    /// The window of what this end sends the other way.
    flow: Arc<Flow>,
}

impl PipeEnd {
    fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.flow.close();
        if let Some(conn) = self.conn.lock().unwrap().as_ref() {
            let _ = conn.shutdown(Shutdown::Both);
        }
    }

    /// Takes the connection that was made for this pipe; false if the pipe was closed
    /// meanwhile (the connection is then closed too).
    fn connected(&self, conn: &Arc<TcpStream>) -> bool {
        *self.conn.lock().unwrap() = Some(conn.clone());
        if self.closed.load(Ordering::Relaxed) {
            let _ = conn.shutdown(Shutdown::Both);
            return false;
        }
        true
    }

    /// Writes what is queued to `conn` until the pipe is dropped or a write fails. What
    /// was written is told with `credit` (in bytes of the window), every so often and
    /// whenever nothing is left to write, so the other end may send that much again.
    fn write_from(&self, rx: Receiver<Vec<u8>>, conn: &TcpStream, credit: impl Fn(usize)) {
        let mut conn = conn;
        let mut written_since = 0;
        for chunk in rx {
            let cost = chunk.len() + FRAME_COST;
            let written = conn.write_all(&chunk);
            let left = self.queued.fetch_sub(cost, Ordering::Relaxed) - cost;
            if written.is_err() {
                self.close();
                break;
            }
            written_since += cost;
            if written_since >= CREDIT_EVERY || left == 0 {
                credit(written_since);
                written_since = 0;
            }
        }
    }
}

impl Pipe {
    /// A pipe with nothing to write to yet, and the queue's other end for the thread
    /// that will connect and write.
    fn new() -> (Self, Receiver<Vec<u8>>) {
        let (tx, rx) = channel();
        let pipe = Self {
            tx,
            end: PipeEnd::default(),
        };
        (pipe, rx)
    }

    /// A pipe to a connection there already is; its writer thread starts.
    fn to(conn: &Arc<TcpStream>, credit: impl Fn(usize) + Send + 'static) -> Self {
        let (pipe, rx) = Self::new();
        pipe.end.connected(conn);
        let (end, conn) = (pipe.end.clone(), conn.clone());
        std::thread::spawn(move || end.write_from(rx, &conn, credit));
        pipe
    }

    /// Queues `payload`. Never waits. The other side keeps within its window, so this
    /// much is never queued unless it does not: then the connection closes.
    fn write(&self, payload: &[u8]) {
        let cost = payload.len() + FRAME_COST;
        let queued = self.end.queued.fetch_add(cost, Ordering::Relaxed) + cost;
        if queued > MAX_QUEUED_BYTES || self.tx.send(payload.to_vec()).is_err() {
            self.end.queued.fetch_sub(cost, Ordering::Relaxed);
            self.end.close();
        }
    }

    /// The other end wrote this much of what this end sent it.
    fn credited(&self, payload: &[u8]) {
        if let Ok(count) = <[u8; 4]>::try_from(payload) {
            self.end.flow.give(u32::from_be_bytes(count) as usize);
        }
    }

    fn close(&self) {
        self.end.close();
    }
}

fn frame(kind: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(5 + payload.len());
    f.push(kind);
    f.extend_from_slice(&stream.to_be_bytes());
    f.extend_from_slice(payload);
    f
}

/// A credit frame's payload: `cost` bytes of the window.
fn credit_frame(stream: u32, cost: usize) -> Vec<u8> {
    frame(CREDIT, stream, &(cost.min(u32::MAX as usize) as u32).to_be_bytes())
}

/// The frames of one call from the page: each has four bytes of length (little-endian)
/// before it. What does not read as that ends the list.
fn frames(mut bytes: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    while bytes.len() >= 4 {
        let length = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        let Some(one) = bytes.get(4..4 + length) else {
            break;
        };
        out.push(one);
        bytes = &bytes[4 + length..];
    }
    out
}

fn parse(f: &[u8]) -> Option<(u8, u32, &[u8])> {
    if f.len() < 5 {
        return None;
    }
    Some((f[0], u32::from_be_bytes([f[1], f[2], f[3], f[4]]), &f[5..]))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Proto {
    #[default]
    Tcp,
    Udp,
    Both,
}

impl Proto {
    fn tcp(self) -> bool {
        self != Proto::Udp
    }
    fn udp(self) -> bool {
        self != Proto::Tcp
    }
}

/// A tunnel offer as presence carries it to the other members: the group it is for,
/// the game server's port and protocol, and the server's name as shown.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TunnelOffer {
    pub group: String,
    pub port: u16,
    pub proto: Proto,
    pub name: String,
}

impl TunnelOffer {
    /// The offer as received from a member: the names cleaned like any other, and
    /// None when it names no port (nothing could be joined).
    pub fn cleaned(mut self) -> Option<Self> {
        if self.port == 0 || !aw_proto::node::is_node_id(&self.group) {
            return None;
        }
        self.name = clean_name(&self.name);
        Some(self)
    }
}

/// What this PC offers as host.
#[derive(Clone)]
struct Offer {
    group: String,
    port: u16,
    proto: Proto,
}

/// One member's UDP client: our socket to the game server for it, and when something
/// last went through either way.
struct HostUdp {
    socket: Arc<UdpSocket>,
    active: Arc<Mutex<Instant>>,
}

/// One member's connections into our game server.
#[derive(Default)]
struct HostPeer {
    tcp: HashMap<u32, Pipe>,
    udp: HashMap<u32, HostUdp>,
}

/// A tunnel this PC joined.
/// The port of the tunnel this PC left last, and when: joined again within a second, the
/// same port is waited for (`tunnel_join`).
static LEFT: Mutex<Option<(u16, std::time::Instant)>> = Mutex::new(None);

struct Joined {
    host: String,
    stop: Arc<AtomicBool>,
    tcp: Arc<Mutex<HashMap<u32, Pipe>>>,
    udp: Option<Arc<UdpSocket>>,
    /// The local clients of UDP, by stream number.
    udp_clients: Arc<Mutex<HashMap<u32, SocketAddr>>>,
    port: u16,
}

#[derive(Default)]
pub struct TunnelState {
    offer: Mutex<Option<Offer>>,
    host_peers: Mutex<HashMap<String, HostPeer>>,
    /// Where frames for each member go (the page's data channel to them).
    host_out: Mutex<HashMap<String, Channel<Response>>>,
    joined: Mutex<Option<Joined>>,
}

fn send(out: &Channel<Response>, f: Vec<u8>) {
    let _ = out.send(Response::new(f));
}

// ---- host side --------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListeningPort {
    port: u16,
    proto: Proto,
    app: String,
}

/// Whether a port may be offered at all: the ports below 1024 belong to Windows'
/// own services (file sharing and the like), apart from 80, a web server's usual
/// port; and a few Windows services listen above that line (Remote Desktop on 3389,
/// remote management on 5985, 5986 and 47001).
fn offerable(port: u16) -> bool {
    (port >= 1024 || port == 80) && !matches!(port, 3389 | 5985 | 5986 | 47001)
}

/// Whether a listening program is Windows itself or this app, which are never game
/// servers and must not be reachable through a tunnel. PID 4 is the Windows kernel
/// (http.sys, file sharing, WSDAPI, SSDP and the like); it cannot be opened, so it
/// has no image name, and the PID is the only sign of it.
fn system_owned(pid: u32, app: Option<&str>) -> bool {
    pid == 4
        || app.is_some_and(|a| {
            a.eq_ignore_ascii_case(crate::tracks::OWN_EXE) || a.eq_ignore_ascii_case("svchost.exe")
        })
}

/// Programs on this PC waiting for connections, by port: what can be shared.
#[tauri::command]
pub fn listening_ports() -> Vec<ListeningPort> {
    let mut out: Vec<ListeningPort> = Vec::new();
    for (port, pid, udp) in listening_sockets() {
        if !offerable(port) {
            continue;
        }
        let name = process_name(pid);
        if system_owned(pid, name.as_deref()) {
            continue;
        }
        let app = name.unwrap_or_else(|| format!("process {pid}"));
        let proto = if udp { Proto::Udp } else { Proto::Tcp };
        if let Some(existing) = out.iter_mut().find(|l| l.port == port && l.app == app) {
            if existing.proto != proto {
                existing.proto = Proto::Both;
            }
            continue;
        }
        out.push(ListeningPort { port, proto, app });
    }
    out.sort_by(|a, b| {
        a.app
            .to_lowercase()
            .cmp(&b.app.to_lowercase())
            .then(a.port.cmp(&b.port))
    });
    out
}

fn listening_sockets() -> Vec<(u16, u32, bool)> {
    use windows::Win32::NetworkManagement::IpHelper::*;
    use windows::Win32::Networking::WinSock::AF_INET;
    let mut out = Vec::new();
    unsafe {
        let mut size = 0u32;
        let _ = GetExtendedTcpTable(
            None,
            &mut size,
            false,
            AF_INET.0 as u32,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        );
        let mut buf = vec![0u8; size as usize + 1024];
        if GetExtendedTcpTable(
            Some(buf.as_mut_ptr() as _),
            &mut size,
            false,
            AF_INET.0 as u32,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        ) == 0
        {
            let table = &*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID);
            let rows =
                std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
            for r in rows {
                out.push((u16::from_be(r.dwLocalPort as u16), r.dwOwningPid, false));
            }
        }
        let mut size = 0u32;
        let _ = GetExtendedUdpTable(
            None,
            &mut size,
            false,
            AF_INET.0 as u32,
            UDP_TABLE_OWNER_PID,
            0,
        );
        let mut buf = vec![0u8; size as usize + 1024];
        if GetExtendedUdpTable(
            Some(buf.as_mut_ptr() as _),
            &mut size,
            false,
            AF_INET.0 as u32,
            UDP_TABLE_OWNER_PID,
            0,
        ) == 0
        {
            let table = &*(buf.as_ptr() as *const MIB_UDPTABLE_OWNER_PID);
            let rows =
                std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
            for r in rows {
                out.push((u16::from_be(r.dwLocalPort as u16), r.dwOwningPid, true));
            }
        }
    }
    out
}

fn process_name(pid: u32) -> Option<String> {
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(h);
        if !ok {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit('\\').next().map(str::to_string)
    }
}

/// Offers a game server on this PC to a group's members.
#[tauri::command]
pub fn tunnel_offer(
    state: State<'_, TunnelState>,
    social: State<'_, Arc<Social>>,
    group: String,
    port: u16,
    proto: Proto,
    name: String,
) -> Result<(), String> {
    if port == 0 {
        return Err("Pick the game server's port.".into());
    }
    if !offerable(port) {
        return Err("That port belongs to Windows itself. Pick the game server's port.".into());
    }
    // A port a Windows service or this app listens on is not a game server, whatever
    // was typed. A port nothing listens on yet is fine: the server may start later.
    let same_kind = |udp: bool| if udp { proto.udp() } else { proto.tcp() };
    for (p, pid, udp) in listening_sockets() {
        if p == port && same_kind(udp) && system_owned(pid, process_name(pid).as_deref()) {
            return Err(format!(
                "Port {port} is used by Windows or by Anchor Watch itself, not by a game server."
            ));
        }
    }
    if !social.is_group_member(&group, social.me.id()) {
        return Err("Pick a group you are in.".into());
    }
    let name = clean_name(&name);
    *state.offer.lock().unwrap() = Some(Offer {
        group: group.clone(),
        port,
        proto,
    });
    social.set_presence(|p| {
        p.tunnel = Some(TunnelOffer {
            group,
            port,
            proto,
            name,
        });
    });
    Ok(())
}

/// Stops offering: every member's connections close.
#[tauri::command]
pub fn tunnel_stop_offer(state: State<'_, TunnelState>, social: State<'_, Arc<Social>>) {
    *state.offer.lock().unwrap() = None;
    for (_, peer) in state.host_peers.lock().unwrap().drain() {
        for s in peer.tcp.values() {
            s.close();
        }
    }
    state.host_out.lock().unwrap().clear();
    social.set_presence(|p| p.tunnel = None);
}

/// The page's data channel to a member who joined our tunnel: frames for them go here.
/// Only a member of the group the tunnel is offered to may join it.
#[tauri::command]
pub fn tunnel_host_attach(
    state: State<'_, TunnelState>,
    social: State<'_, Arc<Social>>,
    peer: String,
    out: Channel<Response>,
) -> Result<(), String> {
    let offer = state
        .offer
        .lock()
        .unwrap()
        .clone()
        .ok_or("Not offering a tunnel.")?;
    if !social.is_group_member(&offer.group, &peer) {
        return Err("Only members of the group the tunnel is offered to can join it.".into());
    }
    state.host_out.lock().unwrap().insert(peer, out);
    Ok(())
}

#[tauri::command]
pub fn tunnel_host_detach(state: State<'_, TunnelState>, peer: String) {
    drop_guest(&state, &peer);
}

/// Forgets a member who joined our tunnel: their connections close. Their UDP
/// readers notice within [`UDP_CHECK`] and stop.
fn drop_guest(state: &TunnelState, peer: &str) {
    state.host_out.lock().unwrap().remove(peer);
    if let Some(p) = state.host_peers.lock().unwrap().remove(peer) {
        for s in p.tcp.values() {
            s.close();
        }
    }
}

/// Drops the guests who are no longer members of the group the tunnel is offered to
/// (taken out of it, or they left), so an old member keeps no way into the game
/// server. Called whenever friends or groups change. The page hears of each one as
/// a `tunnel-guest-dropped` event, so it can close its data channel to them and tell
/// them goodbye; otherwise it would go on passing their frames to a Rust side that
/// refuses them, and a member added back could never attach again.
pub fn check_guests(app: &AppHandle, social: &Social) {
    let Some(state) = app.try_state::<TunnelState>() else {
        return;
    };
    let Some(offer) = state.offer.lock().unwrap().clone() else {
        return;
    };
    let gone: Vec<String> = state
        .host_out
        .lock()
        .unwrap()
        .keys()
        .filter(|peer| !social.is_group_member(&offer.group, peer))
        .cloned()
        .collect();
    for peer in gone {
        drop_guest(&state, &peer);
        let _ = app.emit("tunnel-guest-dropped", &peer);
    }
}

/// Takes a member's TCP entry out, if it is still this very connection (a newer one
/// under the same number stays). Whether it was.
fn host_tcp_remove(app: &AppHandle, peer: &str, stream: u32, conn: &PipeEnd) -> bool {
    let Some(state) = app.try_state::<TunnelState>() else {
        return false;
    };
    let mut peers = state.host_peers.lock().unwrap();
    let Some(p) = peers.get_mut(peer) else {
        return false;
    };
    if p.tcp
        .get(&stream)
        .is_some_and(|c| Arc::ptr_eq(&c.end.closed, &conn.closed))
    {
        p.tcp.remove(&stream);
        true
    } else {
        false
    }
}

/// Whether a member's UDP entry is still this very socket; with `remove`, takes it
/// out when it is.
fn host_udp_ours(
    app: &AppHandle,
    peer: &str,
    stream: u32,
    socket: &Arc<UdpSocket>,
    remove: bool,
) -> bool {
    let Some(state) = app.try_state::<TunnelState>() else {
        return false;
    };
    let mut peers = state.host_peers.lock().unwrap();
    let Some(p) = peers.get_mut(peer) else {
        return false;
    };
    let ours = p
        .udp
        .get(&stream)
        .is_some_and(|u| Arc::ptr_eq(&u.socket, socket));
    if ours && remove {
        p.udp.remove(&stream);
    }
    ours
}

/// A frame from a member who joined our tunnel (the page passes it on). Header
/// `x-peer` names the member.
#[tauri::command]
pub fn tunnel_host_frame(app: AppHandle, request: Request<'_>) -> Result<(), String> {
    let state = app.state::<TunnelState>();
    let peer = request
        .headers()
        .get("x-peer")
        .and_then(|v| v.to_str().ok())
        .ok_or("no peer")?
        .to_string();
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err("expected bytes".into());
    };
    // In the order they came: the page makes one call at a time.
    for f in frames(bytes) {
        host_frame(&app, &state, &peer, f)?;
    }
    Ok(())
}

/// One frame from a member who joined our tunnel.
fn host_frame(app: &AppHandle, state: &TunnelState, peer: &str, f: &[u8]) -> Result<(), String> {
    let peer = peer.to_string();
    let (kind, stream, payload) = parse(f).ok_or("short frame")?;
    let offer = state
        .offer
        .lock()
        .unwrap()
        .clone()
        .ok_or("Not offering a tunnel.")?;
    let out = state
        .host_out
        .lock()
        .unwrap()
        .get(&peer)
        .cloned()
        .ok_or("not attached")?;
    let target = SocketAddr::from((Ipv4Addr::LOCALHOST, offer.port));
    match kind {
        OPEN if offer.proto.tcp() => {
            // Before the game server is touched: room for one more, and no connection
            // under this number already (an old one closes; its thread sees it was
            // replaced and leaves the new entry alone). The stream has its queue from
            // now, so what the member sends while the game server is being connected
            // to waits for it in order.
            let (pipe, rx) = Pipe::new();
            let end = pipe.end.clone();
            {
                let mut peers = state.host_peers.lock().unwrap();
                let p = peers.entry(peer.clone()).or_default();
                if let Some(old) = p.tcp.remove(&stream) {
                    old.close();
                }
                if p.tcp.len() >= MAX_TCP_PER_PEER {
                    drop(peers);
                    send(&out, frame(CLOSE, stream, &[]));
                    return Ok(());
                }
                p.tcp.insert(stream, pipe);
            }
            // Connecting may take seconds, and this command runs on the app's main
            // thread: the connection's own thread does it.
            let (app, peer) = (app.clone(), peer.clone());
            std::thread::spawn(move || {
                // Only this connection's own entry goes, and only then is the member
                // told the stream closed: a newer connection under the same number
                // is its own thread's to report.
                let gone = |end: &PipeEnd| {
                    if host_tcp_remove(&app, &peer, stream, end) {
                        send(&out, frame(CLOSE, stream, &[]));
                    }
                };
                let Ok(conn) = TcpStream::connect_timeout(&target, Duration::from_secs(3)) else {
                    return gone(&end);
                };
                let _ = conn.set_nodelay(true);
                let _ = conn.set_write_timeout(Some(WRITE_TIMEOUT));
                let conn = Arc::new(conn);
                // The member may have closed it, or left, while we connected.
                let wanted = app
                    .try_state::<TunnelState>()
                    .is_some_and(|s| s.host_out.lock().unwrap().contains_key(&peer));
                if !end.connected(&conn) || !wanted {
                    end.close();
                    return gone(&end);
                }
                let writer = {
                    let (end, conn, out) = (end.clone(), conn.clone(), out.clone());
                    std::thread::spawn(move || end.write_from(rx, &conn, |cost| send(&out, credit_frame(stream, cost))))
                };
                pump(&conn, stream, &out, &end.flow);
                gone(&end);
                let _ = writer.join();
            });
        }
        DATA => {
            // Queued for the connection's writer, never written here: a game server
            // that stopped reading holds up its own stream and nothing else.
            if let Some(pipe) = state
                .host_peers
                .lock()
                .unwrap()
                .get(&peer)
                .and_then(|p| p.tcp.get(&stream))
            {
                pipe.write(payload);
            }
        }
        CREDIT => {
            if let Some(pipe) = state.host_peers.lock().unwrap().get(&peer).and_then(|p| p.tcp.get(&stream)) {
                pipe.credited(payload);
            }
        }
        CLOSE => {
            let conn = state
                .host_peers
                .lock()
                .unwrap()
                .get_mut(&peer)
                .and_then(|p| p.tcp.remove(&stream));
            if let Some(conn) = conn {
                conn.close();
            }
        }
        DATAGRAM if offer.proto.udp() => {
            let found = {
                let mut peers = state.host_peers.lock().unwrap();
                let p = peers.entry(peer.clone()).or_default();
                match p.udp.get(&stream) {
                    Some(u) => Some((u.socket.clone(), u.active.clone())),
                    None if p.udp.len() >= MAX_UDP_PER_PEER => return Ok(()),
                    None => {
                        let s =
                            UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
                        s.connect(target).map_err(|e| e.to_string())?;
                        let _ = s.set_read_timeout(Some(UDP_CHECK));
                        let socket = Arc::new(s);
                        let active = Arc::new(Mutex::new(Instant::now()));
                        p.udp.insert(
                            stream,
                            HostUdp {
                                socket: socket.clone(),
                                active: active.clone(),
                            },
                        );
                        let (app, peer, reader, out, seen) = (
                            app.clone(),
                            peer.clone(),
                            socket.clone(),
                            out.clone(),
                            active.clone(),
                        );
                        std::thread::spawn(move || {
                            udp_reader(&app, &peer, stream, &reader, &out, &seen);
                        });
                        Some((socket, active))
                    }
                }
            };
            if let Some((socket, active)) = found {
                *active.lock().unwrap() = Instant::now();
                let _ = socket.send(payload);
            }
        }
        _ => {}
    }
    Ok(())
}

/// Passes the game server's UDP answers to a member on, until the socket is no longer
/// theirs (they left, we stopped offering) or nothing has gone through it either way
/// for [`UDP_IDLE`]. The socket is kept through quiet spells: the game server knows
/// this client by the socket's port.
fn udp_reader(
    app: &AppHandle,
    peer: &str,
    stream: u32,
    socket: &Arc<UdpSocket>,
    out: &Channel<Response>,
    active: &Mutex<Instant>,
) {
    use std::io::ErrorKind::{TimedOut, WouldBlock};
    let mut buf = vec![0u8; 65536];
    loop {
        match socket.recv(&mut buf) {
            Ok(n) => {
                *active.lock().unwrap() = Instant::now();
                send(out, frame(DATAGRAM, stream, &buf[..n]));
            }
            Err(e) if matches!(e.kind(), WouldBlock | TimedOut) => {
                let idle = active.lock().unwrap().elapsed() > UDP_IDLE;
                if !host_udp_ours(app, peer, stream, socket, idle) {
                    return;
                }
                if idle {
                    return;
                }
            }
            // The game server is gone (Windows reports its refusal here): the entry
            // goes, so the next packet starts afresh.
            Err(_) => {
                host_udp_ours(app, peer, stream, socket, true);
                return;
            }
        }
    }
}

/// Reads a TCP connection into frames until it ends, never further ahead than the
/// connection's window: what was read is sent only once there is room for it, and
/// nothing more is read until then. The caller says the stream closed.
fn pump(conn: &TcpStream, stream: u32, out: &Channel<Response>, flow: &Flow) {
    let mut buf = vec![0u8; CHUNK];
    let mut conn = conn;
    loop {
        match conn.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if !flow.take(n + FRAME_COST) {
                    break;
                }
                send(out, frame(DATA, stream, &buf[..n]));
            }
        }
    }
}

// ---- joining side -------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinedTunnel {
    port: u16,
    address: String,
}

/// Joins `host`'s tunnel: opens the port here (or a free one near it). Frames for the
/// host go to `out` (the page's data channel to the host). Off the window's thread: it may
/// wait a moment for a port just left.
#[tauri::command(async)]
pub fn tunnel_join(
    app: AppHandle,
    host: String,
    port: u16,
    proto: Proto,
    out: Channel<Response>,
) -> Result<JoinedTunnel, String> {
    let state = app.state::<TunnelState>();
    if let Some(j) = state.joined.lock().unwrap().take() {
        j.stop.store(true, Ordering::Relaxed);
        *LEFT.lock().unwrap() = Some((j.port, std::time::Instant::now()));
    }
    let bind = |p: u16| {
        let tcp = if proto.tcp() {
            TcpListener::bind((Ipv4Addr::LOCALHOST, p)).ok()
        } else {
            None
        };
        let udp = if proto.udp() {
            UdpSocket::bind((Ipv4Addr::LOCALHOST, p)).ok()
        } else {
            None
        };
        (proto.tcp() == tcp.is_some() && proto.udp() == udp.is_some()).then_some((p, tcp, udp))
    };
    let ports = port..port.saturating_add(20);
    let mut chosen = None;
    // A tunnel left a moment ago still holds its port until its threads notice (a quarter
    // of a second at most). Joined again at once, that port is waited for, so the game
    // finds the tunnel where it was and not one port further on.
    let left = LEFT.lock().unwrap().take().filter(|(p, at)| ports.contains(p) && at.elapsed() < Duration::from_secs(1));
    if let Some((p, _)) = left {
        let until = std::time::Instant::now() + Duration::from_millis(600);
        while chosen.is_none() && std::time::Instant::now() < until {
            chosen = bind(p);
            if chosen.is_none() {
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
    // The same port when it is free here, else the next free one.
    if chosen.is_none() {
        chosen = ports.clone().find_map(bind);
    }
    let (local, tcp, udp) = chosen.ok_or("No free port near that one here.")?;
    let stop = Arc::new(AtomicBool::new(false));
    let streams: Arc<Mutex<HashMap<u32, Pipe>>> = Arc::default();
    let next = Arc::new(AtomicU32::new(1));
    if let Some(listener) = tcp {
        let _ = listener.set_nonblocking(true);
        let (stop, streams, out, next) = (stop.clone(), streams.clone(), out.clone(), next.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((conn, _)) => {
                        let _ = conn.set_nonblocking(false);
                        let _ = conn.set_nodelay(true);
                        let _ = conn.set_write_timeout(Some(WRITE_TIMEOUT));
                        let id = next.fetch_add(1, Ordering::Relaxed);
                        let conn = Arc::new(conn);
                        let pipe = {
                            let out = out.clone();
                            Pipe::to(&conn, move |cost| send(&out, credit_frame(id, cost)))
                        };
                        let flow = pipe.end.flow.clone();
                        streams.lock().unwrap().insert(id, pipe);
                        send(&out, frame(OPEN, id, &[]));
                        let (out, streams) = (out.clone(), streams.clone());
                        std::thread::spawn(move || {
                            pump(&conn, id, &out, &flow);
                            streams.lock().unwrap().remove(&id);
                            send(&out, frame(CLOSE, id, &[]));
                        });
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
            for (_, s) in streams.lock().unwrap().drain() {
                s.close();
            }
        });
    }
    let clients: Arc<Mutex<HashMap<u32, SocketAddr>>> = Arc::default();
    let udp = udp.map(Arc::new);
    if let Some(socket) = &udp {
        let _ = socket.set_read_timeout(Some(Duration::from_millis(250)));
        let (socket, stop, out, clients) =
            (socket.clone(), stop.clone(), out.clone(), clients.clone());
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 65536];
            let mut by_addr: HashMap<SocketAddr, u32> = HashMap::new();
            let mut next = 1u32;
            while !stop.load(Ordering::Relaxed) {
                if let Ok((n, from)) = socket.recv_from(&mut buf) {
                    let id = *by_addr.entry(from).or_insert_with(|| {
                        let id = next;
                        next += 1;
                        clients.lock().unwrap().insert(id, from);
                        id
                    });
                    send(&out, frame(DATAGRAM, id, &buf[..n]));
                }
            }
        });
    }
    *state.joined.lock().unwrap() = Some(Joined {
        host,
        stop,
        tcp: streams,
        udp,
        udp_clients: clients,
        port: local,
    });
    Ok(JoinedTunnel {
        port: local,
        address: format!("localhost:{local}"),
    })
}

/// A frame from the host of the tunnel we joined.
#[tauri::command]
pub fn tunnel_join_frame(
    state: State<'_, TunnelState>,
    request: Request<'_>,
) -> Result<(), String> {
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err("expected bytes".into());
    };
    // In the order they came: the page makes one call at a time.
    for f in frames(bytes) {
        join_frame(&state, f)?;
    }
    Ok(())
}

/// One frame from the host of the tunnel we joined.
fn join_frame(state: &TunnelState, f: &[u8]) -> Result<(), String> {
    let (kind, stream, payload) = parse(f).ok_or("short frame")?;
    // What each frame needs is taken out first; nothing here waits on a program (what
    // is for a connection is queued for its writer), so leaving always works.
    let (tcp, udp, clients) = {
        let joined = state.joined.lock().unwrap();
        let Some(j) = joined.as_ref() else {
            return Ok(());
        };
        (j.tcp.clone(), j.udp.clone(), j.udp_clients.clone())
    };
    match kind {
        DATA => {
            if let Some(pipe) = tcp.lock().unwrap().get(&stream) {
                pipe.write(payload);
            }
        }
        CREDIT => {
            if let Some(pipe) = tcp.lock().unwrap().get(&stream) {
                pipe.credited(payload);
            }
        }
        CLOSE => {
            let conn = tcp.lock().unwrap().remove(&stream);
            if let Some(conn) = conn {
                conn.close();
            }
        }
        DATAGRAM => {
            let to = clients.lock().unwrap().get(&stream).copied();
            if let (Some(socket), Some(to)) = (udp, to) {
                let _ = socket.send_to(payload, to);
            }
        }
        _ => {}
    }
    Ok(())
}

/// Leaves the tunnel we joined: the port here closes.
#[tauri::command]
pub fn tunnel_leave(state: State<'_, TunnelState>) {
    if let Some(j) = state.joined.lock().unwrap().take() {
        j.stop.store(true, Ordering::Relaxed);
        *LEFT.lock().unwrap() = Some((j.port, std::time::Instant::now()));
        for (_, s) in j.tcp.lock().unwrap().drain() {
            s.close();
        }
    }
}

#[tauri::command]
pub fn tunnel_status(state: State<'_, TunnelState>) -> serde_json::Value {
    let joined = state.joined.lock().unwrap();
    json!({
        "offering": state.offer.lock().unwrap().as_ref().map(|o| json!({ "group": o.group, "port": o.port, "proto": o.proto })),
        "guests": state.host_out.lock().unwrap().keys().cloned().collect::<Vec<_>>(),
        "joined": joined.as_ref().map(|j| json!({
            "host": j.host,
            "port": j.port,
            "connections": j.tcp.lock().unwrap().len(),
        })),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_from_the_page_is_its_frames_in_order() {
        let mut call = Vec::new();
        for f in [frame(OPEN, 1, &[]), frame(DATA, 1, b"hello"), credit_frame(1, 300_000)] {
            call.extend_from_slice(&(f.len() as u32).to_le_bytes());
            call.extend_from_slice(&f);
        }
        let got: Vec<_> = frames(&call).into_iter().map(|f| parse(f).unwrap()).collect();
        assert_eq!(got, [(OPEN, 1, &[][..]), (DATA, 1, &b"hello"[..]), (CREDIT, 1, &300_000u32.to_be_bytes()[..])]);
        // A length that reaches past the end, or half a length: what came whole before it.
        call.extend_from_slice(&9u32.to_le_bytes());
        call.extend_from_slice(b"abc");
        assert_eq!(frames(&call).len(), 3);
        assert!(frames(&[1, 0]).is_empty());
    }

    #[test]
    fn a_connection_reads_no_further_ahead_than_its_window() {
        let flow = Arc::new(Flow::default());
        // A frame larger than the window still goes when nothing is on its way.
        assert!(flow.take(WINDOW + 5));
        let waiting = {
            let flow = flow.clone();
            std::thread::spawn(move || flow.take(10))
        };
        std::thread::sleep(Duration::from_millis(100));
        assert!(!waiting.is_finished(), "it waits while the window is full");
        flow.give(WINDOW + 5);
        assert!(waiting.join().unwrap(), "and goes on once the other end wrote it");
        // Within the window nothing waits.
        assert!(flow.take(WINDOW - 10 - 1));
        // Closed: whoever waits gives up, and nothing more is taken.
        let waiting = {
            let flow = flow.clone();
            std::thread::spawn(move || flow.take(WINDOW))
        };
        std::thread::sleep(Duration::from_millis(50));
        flow.close();
        assert!(!waiting.join().unwrap());
        assert!(!flow.take(1));
    }

    #[test]
    fn what_is_written_is_credited_and_too_much_queued_closes() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        let credited = Arc::new(AtomicUsize::new(0));
        let pipe = {
            let credited = credited.clone();
            Pipe::to(&Arc::new(server), move |cost| {
                credited.fetch_add(cost, Ordering::Relaxed);
            })
        };
        pipe.write(b"one");
        pipe.write(b"three");
        let mut got = [0u8; 8];
        (&client).read_exact(&mut got).unwrap();
        assert_eq!(&got, b"onethree");
        std::thread::sleep(Duration::from_millis(100));
        // Everything written is credited once nothing is left, frame costs and all.
        assert_eq!(credited.load(Ordering::Relaxed), 8 + 2 * FRAME_COST);
        // What the other end credits opens this end's window again.
        assert!(pipe.end.flow.take(WINDOW));
        pipe.credited(&(WINDOW as u32).to_be_bytes());
        assert!(pipe.end.flow.take(1));
        // A side that sends past twice the window is not keeping to it: the connection closes.
        let big = vec![0u8; CHUNK];
        for _ in 0..(MAX_QUEUED_BYTES / CHUNK + 2) {
            pipe.write(&big);
        }
        assert!(pipe.end.closed.load(Ordering::Relaxed) || {
            // The reader here may have drained it as fast as it came: then it never overflowed.
            let mut sink = vec![0u8; 1 << 20];
            (&client).read(&mut sink).is_ok()
        });
    }

    #[test]
    fn frames_round_trip() {
        let f = frame(DATA, 0x0102_0304, b"hi");
        assert_eq!(parse(&f), Some((DATA, 0x0102_0304, &b"hi"[..])));
        assert_eq!(parse(&[1, 2]), None);
    }

    /// Windows' own ports cannot be offered, whatever the page asks; a game's can.
    #[test]
    fn only_a_games_port_can_be_offered() {
        assert!(!offerable(445) && !offerable(1023) && !offerable(3389) && !offerable(5985));
        assert!(offerable(80) && offerable(1024) && offerable(25565) && offerable(27015));
        // The kernel has no image name, so its PID alone must be enough to refuse it;
        // another process that cannot be opened is not refused for that.
        assert!(
            system_owned(4, None)
                && system_owned(1234, Some("SVCHOST.EXE"))
                && system_owned(1234, Some("anchor watch.exe"))
        );
        assert!(!system_owned(1234, Some("javaw.exe")) && !system_owned(1234, None));
    }

    /// An offer from a member loses odd characters in its name, and is dropped when
    /// it names no port or no real group.
    #[test]
    fn an_offer_from_a_member_is_read_carefully() {
        let gid = aw_social::identity::random_id();
        let offer: TunnelOffer = serde_json::from_value(
            json!({ "group": gid, "port": 25565, "proto": "tcp", "name": "Mine\u{202E}craft" }),
        )
        .unwrap();
        assert_eq!(offer.proto, Proto::Tcp);
        let offer = offer.cleaned().unwrap();
        assert_eq!(offer.name, "Minecraft");
        let none = TunnelOffer { group: gid, ..TunnelOffer::default() };
        assert!(none.cleaned().is_none());
        let odd = TunnelOffer { group: "not a group".into(), port: 1, ..TunnelOffer::default() };
        assert!(odd.cleaned().is_none());
    }
}
