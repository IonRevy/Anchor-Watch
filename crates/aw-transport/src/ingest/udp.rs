//! MPEG-TS in UDP datagrams, as a GoPro in webcam mode sends it (to port 8554 unless told
//! another). One port takes several senders: each source names the address it comes
//! from; a source given no address takes the first sender that arrives, and keeps to it
//! until that sender goes quiet. Nothing else on the network can put its own pictures
//! into a source.

use std::net::{IpAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Result;

use super::demux::TsDemux;
use super::{Feed, QUIET, bind_udp};

struct Route {
    id: u64,
    from: Option<IpAddr>,
    /// The sender a route without an address is taking at the moment.
    peer: Option<IpAddr>,
    feed: Arc<Feed>,
    demux: TsDemux,
    session: Option<u64>,
    last: Option<Instant>,
    reported: (bool, bool),
}

pub struct UdpTsListener {
    port: u16,
    routes: Arc<Mutex<Vec<Route>>>,
    next_id: AtomicU64,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl UdpTsListener {
    /// Listens on `ip` at `port`, or a free port if another program has it.
    pub fn start(ip: IpAddr, port: u16) -> Result<Self> {
        let socket = bind_udp(ip, port)?;
        socket.set_read_timeout(Some(Duration::from_millis(200)))?;
        let port = socket.local_addr()?.port();
        let routes: Arc<Mutex<Vec<Route>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (routes, stop) = (routes.clone(), stop.clone());
            thread::Builder::new()
                .name("udp ts ingest".into())
                .spawn(move || run(&socket, &routes, &stop))?
        };
        Ok(Self {
            port,
            routes,
            next_id: AtomicU64::new(1),
            stop,
            thread: Some(thread),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Datagrams from `from` go to `feed`; with no address, the first sender's do, until
    /// it goes quiet. Returns the route, for [`UdpTsListener::remove`].
    pub fn add(&self, from: Option<IpAddr>, feed: Arc<Feed>) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.routes.lock().unwrap().push(Route {
            id,
            from,
            peer: None,
            feed,
            demux: TsDemux::default(),
            session: None,
            last: None,
            reported: (false, false),
        });
        id
    }

    pub fn remove(&self, id: u64) {
        let mut routes = self.routes.lock().unwrap();
        if let Some(at) = routes.iter().position(|r| r.id == id) {
            let r = routes.remove(at);
            if let Some(s) = r.session {
                r.feed.end(s, None);
            }
        }
    }

    /// Whether no source is listened for: the tests check a removed one is gone.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.routes.lock().unwrap().is_empty()
    }
}

impl Drop for UdpTsListener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(socket: &UdpSocket, routes: &Mutex<Vec<Route>>, stop: &AtomicBool) {
    let mut buf = vec![0u8; 65_536];
    while !stop.load(Ordering::Relaxed) {
        let got = socket.recv_from(&mut buf);
        let mut routes = routes.lock().unwrap();
        if let Ok((n, from)) = got {
            let ip = from.ip();
            // A source with an address takes only its own sender's datagrams. One without
            // takes the first sender's, and nobody else's while that sender is going.
            let at = routes.iter().position(|r| r.from == Some(ip)).or_else(|| {
                routes
                    .iter()
                    .position(|r| r.from.is_none() && r.peer.is_none_or(|p| p == ip))
            });
            if let Some(route) = at.map(|i| &mut routes[i]) {
                if route.session.is_none() {
                    route.session = Some(route.feed.begin(&from.to_string()));
                    route.peer = Some(ip);
                    route.demux = TsDemux::default();
                    route.reported = (false, false);
                }
                route.last = Some(Instant::now());
                for media in route.demux.push(&buf[..n]) {
                    route.feed.push(media);
                }
                if let Some(p) = route.demux.problem.clone().filter(|_| !route.reported.0) {
                    route.reported.0 = true;
                    route.feed.fail(p);
                }
                if let Some(note) = route.demux.note.clone().filter(|_| !route.reported.1) {
                    route.reported.1 = true;
                    route.feed.set_note(Some(note));
                }
            }
        }
        // A sender gone quiet has ended its session.
        for r in routes.iter_mut() {
            if r.last.is_some_and(|t| t.elapsed() > QUIET)
                && let Some(s) = r.session.take()
            {
                r.peer = None;
                r.feed.end(s, None);
            }
        }
    }
    for r in routes.lock().unwrap().iter_mut() {
        if let Some(s) = r.session.take() {
            r.peer = None;
            r.feed.end(s, None);
        }
    }
}
