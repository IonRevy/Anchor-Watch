//! The relay server and client together, over real UDP sockets on this PC.

use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use crate::client::{Client, Event};
use crate::message::{self, Class, Message};
use crate::server::{PeerPolicy, RelayConfig, RelayServer};
use crate::{credentials, password_for};

const SECRET: &[u8] = b"a shared secret";

fn relay() -> RelayServer {
    RelayServer::start(RelayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        public_ip: "127.0.0.1".parse().unwrap(),
        realm: "anchorwatch".into(),
        secret: SECRET.to_vec(),
        max_allocations: 4,
        peers: PeerPolicy::Any,
    })
    .unwrap()
}

/// A client on a socket of its own.
struct Peer {
    socket: UdpSocket,
    client: Client,
}

impl Peer {
    fn new(server: SocketAddr, username: &str, password: &str) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        Self {
            client: Client::new(server, username, password, Instant::now()),
            socket,
        }
    }

    /// Sends what the client has for the relay and handles what comes back, for up to
    /// `wait`, until `done` says so.
    fn pump(&mut self, wait: Duration, mut done: impl FnMut(&Event) -> bool) -> Option<Event> {
        let until = Instant::now() + wait;
        let mut buf = [0u8; 2048];
        while Instant::now() < until {
            while let Some(out) = self.client.poll(Instant::now()) {
                self.socket.send_to(&out, self.client.server()).unwrap();
            }
            if let Ok((n, from)) = self.socket.recv_from(&mut buf)
                && from == self.client.server()
                && let Some(event) = self.client.handle(&buf[..n], Instant::now())
                && done(&event)
            {
                return Some(event);
            }
        }
        None
    }

    fn allocate(&mut self) -> SocketAddr {
        match self.pump(Duration::from_secs(3), |e| !matches!(e, Event::Data { .. })) {
            Some(Event::Allocated(relayed)) => relayed,
            other => panic!("no allocation: {other:?}"),
        }
    }
}

#[test]
fn data_goes_both_ways_through_a_relayed_address() {
    let server = relay();
    let creds = credentials(
        &server.address.to_string(),
        SECRET,
        "host",
        Duration::from_secs(3600),
    );
    let mut host = Peer::new(server.address, &creds.username, &creds.password);
    let relayed = host.allocate();
    assert_eq!(relayed.ip(), server.address.ip());
    assert_ne!(relayed.port(), server.address.port());
    assert_eq!(server.allocations(), 1);

    // The host sends to a peer: the first time, the permission for it goes out too.
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let mut buf = [0u8; 64];
    let arrived = (0..40).find_map(|_| {
        let send = host
            .client
            .send(peer.local_addr().unwrap(), b"hello", Instant::now())
            .unwrap();
        host.socket.send_to(&send, server.address).unwrap();
        host.pump(Duration::from_millis(30), |_| false);
        peer.recv_from(&mut buf).ok()
    });
    let (n, from) = arrived.expect("nothing arrived through the relay");
    assert_eq!((&buf[..n], from), (&b"hello"[..], relayed));

    // The peer answers to the relayed address; the host gets it as data from the peer.
    peer.send_to(b"back", relayed).unwrap();
    let event = host.pump(Duration::from_secs(2), |e| matches!(e, Event::Data { .. }));
    assert_eq!(
        event,
        Some(Event::Data {
            peer: peer.local_addr().unwrap(),
            data: b"back".to_vec()
        })
    );

    // Someone without a permission gets nothing through.
    let stranger = UdpSocket::bind("127.0.0.2:0").unwrap();
    stranger.send_to(b"let me in", relayed).unwrap();
    assert_eq!(
        host.pump(Duration::from_millis(300), |e| matches!(
            e,
            Event::Data { .. }
        )),
        None
    );

    // A refresh long after (signed with the nonce) keeps the allocation.
    let later = Instant::now() + Duration::from_secs(500);
    let refresh = host.client.poll(later).expect("a refresh is due");
    host.socket.send_to(&refresh, server.address).unwrap();
    host.pump(Duration::from_millis(300), |_| false);
    assert!(host.client.failed().is_none());
    assert_eq!(server.allocations(), 1);

    // Closing gives the allocation back.
    let close = host.client.close(Instant::now()).unwrap();
    host.socket.send_to(&close, server.address).unwrap();
    host.pump(Duration::from_millis(300), |_| false);
    assert_eq!(server.allocations(), 0);
}

#[test]
fn wrong_or_expired_credentials_are_refused() {
    let server = relay();
    let creds = credentials("relay", SECRET, "host", Duration::from_secs(3600));
    let mut wrong = Peer::new(server.address, &creds.username, "not the password");
    assert_eq!(
        wrong.pump(Duration::from_secs(3), |_| true),
        Some(Event::Failed("the relay refused the credentials".into()))
    );
    let expired = "1000000000:host";
    let mut old = Peer::new(server.address, expired, &password_for(SECRET, expired));
    assert!(matches!(
        old.pump(Duration::from_secs(3), |_| true),
        Some(Event::Failed(_))
    ));
    assert_eq!(server.allocations(), 0);
}

#[test]
fn the_relay_answers_stun_binding_requests_too() {
    let server = relay();
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let request = Message::request(message::BINDING);
    socket
        .send_to(&request.encode(None, false), server.address)
        .unwrap();
    let mut buf = [0u8; 256];
    let (n, _) = socket.recv_from(&mut buf).unwrap();
    let answer = Message::decode(&buf[..n]).unwrap();
    assert_eq!(
        (answer.class, answer.transaction),
        (Class::Success, request.transaction)
    );
    assert_eq!(
        answer.address(message::XOR_MAPPED_ADDRESS),
        Some(socket.local_addr().unwrap())
    );
}

#[test]
fn a_relay_on_the_internet_refuses_peers_next_to_it() {
    // Listening here, but told to serve the internet only: that makes it an internet
    // relay, which must not send to this machine or its network for anyone.
    let server = RelayServer::start(RelayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        public_ip: "203.0.113.9".parse().unwrap(),
        realm: "anchorwatch".into(),
        secret: SECRET.to_vec(),
        max_allocations: 4,
        peers: PeerPolicy::InternetOnly,
    })
    .unwrap();
    let creds = credentials("relay", SECRET, "host", Duration::from_secs(3600));
    let mut host = Peer::new(server.address, &creds.username, &creds.password);
    let relayed = host.allocate();
    assert_eq!(relayed.ip(), "203.0.113.9".parse::<IpAddr>().unwrap());
    assert_eq!(server.allocations(), 1);

    // A peer on this machine: the permission is refused and nothing reaches it.
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let mut buf = [0u8; 64];
    for _ in 0..10 {
        let send = host
            .client
            .send(peer.local_addr().unwrap(), b"hello", Instant::now())
            .unwrap();
        host.socket.send_to(&send, server.address).unwrap();
        host.pump(Duration::from_millis(30), |_| false);
        assert!(
            peer.recv_from(&mut buf).is_err(),
            "the relay sent to a peer on its own machine"
        );
    }
    assert!(host.client.failed().is_none());
}

#[test]
fn requests_without_credentials_are_answered_only_so_often() {
    let server = relay();
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    let request = Message::request(message::ALLOCATE)
        .with(
            message::REQUESTED_TRANSPORT,
            vec![message::TRANSPORT_UDP, 0, 0, 0],
        )
        .encode(None, true);
    for _ in 0..80 {
        socket.send_to(&request, server.address).unwrap();
    }
    let mut buf = [0u8; 256];
    let mut answered = 0;
    while socket.recv_from(&mut buf).is_ok() {
        answered += 1;
    }
    // Sixty in ten seconds per address; the rest are dropped, not answered.
    assert!((50..=60).contains(&answered), "{answered} answers");
}

#[test]
fn a_client_whose_relay_never_answers_gives_up_and_falls_silent() {
    let start = Instant::now();
    let mut client = Client::new("203.0.113.9:3478".parse().unwrap(), "u", "p", start);
    let mut sent = 0;
    for second in 0..60 {
        let now = start + Duration::from_secs(second);
        while client.poll(now).is_some() {
            sent += 1;
        }
    }
    // The first try and five more, each after a longer wait, then nothing.
    assert_eq!(sent, 6);
    assert_eq!(client.failed(), Some("the relay did not answer"));
    assert_eq!(client.relayed(), None);
    let later = start + Duration::from_secs(61);
    assert!(
        client
            .send("198.51.100.7:5000".parse().unwrap(), b"x", later)
            .is_none()
    );
    assert!(client.poll(later).is_none());
}

#[test]
fn allocations_are_limited() {
    let server = relay();
    let creds = credentials("relay", SECRET, "host", Duration::from_secs(3600));
    let mut peers: Vec<Peer> = (0..4)
        .map(|_| Peer::new(server.address, &creds.username, &creds.password))
        .collect();
    for p in &mut peers {
        p.allocate();
    }
    let mut one_too_many = Peer::new(server.address, &creds.username, &creds.password);
    match one_too_many.pump(Duration::from_secs(3), |_| true) {
        Some(Event::Failed(m)) => assert!(m.contains("486"), "{m}"),
        other => panic!("{other:?}"),
    }
}

/// The embedded relay: control traffic on a socket read by someone else, relayed
/// addresses from a pool of sockets bound beforehand.
mod embedded {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};

    use super::*;
    use crate::embedded::{Config, PoolPort, Relay};

    /// A relay over `pool` loopback sockets, with the control socket left in the test's
    /// hands (what the app would own), and the pool's relayed addresses.
    fn relay_with(pool: usize, cap: Option<u64>) -> (Relay, UdpSocket, Vec<SocketAddr>) {
        let control = UdpSocket::bind("127.0.0.1:0").unwrap();
        control
            .set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        let ports: Vec<PoolPort> = (0..pool)
            .map(|_| {
                let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
                let reached_at = socket.local_addr().unwrap();
                PoolPort { socket, reached_at }
            })
            .collect();
        let relayed = ports.iter().map(|p| p.reached_at).collect();
        let config = Config {
            secret: SECRET.to_vec(),
            realm: "anchorwatch".into(),
            control: control.local_addr().unwrap(),
            peers: PeerPolicy::Any,
            cap_bytes_per_second: cap,
        };
        let relay = Relay::start(config, control.try_clone().unwrap(), ports).unwrap();
        (relay, control, relayed)
    }

    /// An embedded relay whose control socket is read by a thread standing in for the
    /// app: it hands the relay what it reads and keeps what was not the relay's.
    struct Embedded {
        relay: Arc<Relay>,
        control: SocketAddr,
        relayed: Vec<SocketAddr>,
        not_ours: Arc<Mutex<Vec<Vec<u8>>>>,
        stop: Arc<AtomicBool>,
        reader: Option<JoinHandle<()>>,
    }

    impl Embedded {
        fn start(pool: usize, cap: Option<u64>) -> Self {
            let (relay, control, relayed) = relay_with(pool, cap);
            let relay = Arc::new(relay);
            let address = control.local_addr().unwrap();
            let not_ours = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let reader = {
                let (relay, not_ours, stop) = (relay.clone(), not_ours.clone(), stop.clone());
                thread::spawn(move || {
                    let mut buf = [0u8; 2048];
                    while !stop.load(Ordering::Relaxed) {
                        let Ok((n, from)) = control.recv_from(&mut buf) else {
                            continue;
                        };
                        if !relay.handle(from, &buf[..n]) {
                            not_ours.lock().unwrap().push(buf[..n].to_vec());
                        }
                    }
                })
            };
            Self {
                relay,
                control: address,
                relayed,
                not_ours,
                stop,
                reader: Some(reader),
            }
        }

        /// A client with credentials for `tag`, aimed at the control socket.
        fn client(&self, tag: &str) -> Peer {
            let creds = credentials(
                &self.control.to_string(),
                SECRET,
                tag,
                Duration::from_secs(3600),
            );
            Peer::new(self.control, &creds.username, &creds.password)
        }
    }

    impl Drop for Embedded {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(t) = self.reader.take() {
                let _ = t.join();
            }
        }
    }

    /// A peer socket on this PC that gives up reading after a short wait.
    fn peer_socket() -> UdpSocket {
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        peer.set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        peer
    }

    /// Sends `data` from `host` to `peer` through the relay until it arrives there (the
    /// first try also asks for the permission): what arrived, and from where.
    fn send_until_arrives(host: &mut Peer, peer: &UdpSocket, data: &[u8]) -> (Vec<u8>, SocketAddr) {
        let mut buf = [0u8; 2048];
        let arrived = (0..40).find_map(|_| {
            let send = host
                .client
                .send(peer.local_addr().unwrap(), data, Instant::now())
                .unwrap();
            host.socket.send_to(&send, host.client.server()).unwrap();
            host.pump(Duration::from_millis(30), |_| false);
            peer.recv_from(&mut buf).ok()
        });
        let (n, from) = arrived.expect("nothing arrived through the relay");
        (buf[..n].to_vec(), from)
    }

    #[test]
    fn an_embedded_relay_passes_data_both_ways_through_its_pool() {
        let relay = Embedded::start(2, None);
        let mut host = relay.client("host");
        let mut viewer = relay.client("viewer");
        let host_relayed = host.allocate();
        let viewer_relayed = viewer.allocate();
        assert!(relay.relayed.contains(&host_relayed));
        assert!(relay.relayed.contains(&viewer_relayed));
        assert_ne!(host_relayed, viewer_relayed);
        assert_eq!(relay.relay.allocations(), 2);

        // A Send indication leaves from the host's pool port, once the peer is permitted.
        let peer = peer_socket();
        let (data, from) = send_until_arrives(&mut host, &peer, b"hello");
        assert_eq!((data.as_slice(), from), (&b"hello"[..], host_relayed));

        // The peer answers to the relayed address; the host gets it as data from the peer.
        peer.send_to(b"back", host_relayed).unwrap();
        let event = host.pump(Duration::from_secs(2), |e| matches!(e, Event::Data { .. }));
        assert_eq!(
            event,
            Some(Event::Data {
                peer: peer.local_addr().unwrap(),
                data: b"back".to_vec()
            })
        );

        // Someone without a permission gets nothing through.
        let stranger = UdpSocket::bind("127.0.0.2:0").unwrap();
        stranger.send_to(b"let me in", host_relayed).unwrap();
        assert_eq!(
            host.pump(Duration::from_millis(300), |e| matches!(
                e,
                Event::Data { .. }
            )),
            None
        );
        assert!(relay.not_ours.lock().unwrap().is_empty());
    }

    #[test]
    fn the_control_sockets_owner_is_told_what_is_not_the_relays() {
        let (relay, control, _) = relay_with(1, None);
        let other = UdpSocket::bind("127.0.0.1:0").unwrap();
        other
            .set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        let from = other.local_addr().unwrap();

        // An ICE check (a binding request with a USERNAME), RTP and junk are all the
        // business of the socket's other users.
        let ice = Message::request(message::BINDING)
            .with(message::USERNAME, "theirs:ours")
            .encode(None, true);
        assert!(!relay.handle(from, &ice));
        let mut rtp = vec![0x80, 0x60, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1];
        rtp.extend_from_slice(&[7; 100]);
        assert!(!relay.handle(from, &rtp));
        let junk: Vec<u8> = (0x7fu8..0x9f).collect();
        assert!(!relay.handle(from, &junk));
        assert!(!relay.handle(from, &[]));
        let mut buf = [0u8; 256];
        assert!(other.recv_from(&mut buf).is_err(), "those get no answer");
        drop(control);

        // A plain binding request and an Allocate are the relay's, and answered.
        let binding = Message::request(message::BINDING);
        assert!(relay.handle(from, &binding.encode(None, true)));
        let (n, _) = other.recv_from(&mut buf).unwrap();
        let answer = Message::decode(&buf[..n]).unwrap();
        assert_eq!(
            (answer.class, answer.address(message::XOR_MAPPED_ADDRESS)),
            (Class::Success, Some(from))
        );
        let allocate = Message::request(message::ALLOCATE)
            .with(
                message::REQUESTED_TRANSPORT,
                vec![message::TRANSPORT_UDP, 0, 0, 0],
            )
            .encode(None, true);
        assert!(relay.handle(from, &allocate));
        let (n, _) = other.recv_from(&mut buf).unwrap();
        let answer = Message::decode(&buf[..n]).unwrap();
        assert_eq!(answer.error().map(|(code, _)| code), Some(401));
        assert!(answer.get(message::NONCE).is_some());
    }

    #[test]
    fn a_client_beyond_the_pool_is_refused() {
        let relay = Embedded::start(1, None);
        let mut first = relay.client("host");
        first.allocate();
        let mut one_too_many = relay.client("viewer");
        match one_too_many.pump(Duration::from_secs(3), |_| true) {
            Some(Event::Failed(m)) => assert!(m.contains("486"), "{m}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(relay.relay.allocations(), 1);
    }

    #[test]
    fn the_cap_drops_what_it_cannot_cover() {
        let relay = Embedded::start(1, Some(2000));
        let mut host = relay.client("host");
        let relayed = host.allocate();
        let peer = peer_socket();
        host.client
            .permit(peer.local_addr().unwrap().ip(), Instant::now());
        host.pump(Duration::from_millis(300), |_| false);

        // Ten datagrams of half a second's worth each, at once: about two get through.
        for _ in 0..10 {
            peer.send_to(&[9; 1000], relayed).unwrap();
        }
        let mut arrived = 0;
        let until = Instant::now() + Duration::from_secs(1);
        while Instant::now() < until {
            if host
                .pump(Duration::from_millis(100), |e| {
                    matches!(e, Event::Data { .. })
                })
                .is_some()
            {
                arrived += 1;
            }
        }
        let dropped = relay.relay.dropped();
        assert!(dropped >= 6, "{dropped} dropped, {arrived} arrived");
        assert!((1..=4).contains(&arrived), "{arrived} arrived");

        // Lifting the cap lets everything through again.
        relay.relay.set_cap(None);
        peer.send_to(&[9; 1000], relayed).unwrap();
        assert!(
            host.pump(Duration::from_secs(1), |e| matches!(e, Event::Data { .. }))
                .is_some()
        );
        assert_eq!(relay.relay.dropped(), dropped);
    }

    #[test]
    fn users_reports_each_allocation_with_its_tag_and_bytes() {
        let relay = Embedded::start(2, None);
        let mut host = relay.client("host");
        let relayed = host.allocate();
        let peer = peer_socket();
        send_until_arrives(&mut host, &peer, b"hello");
        peer.send_to(b"and back", relayed).unwrap();
        host.pump(Duration::from_secs(2), |e| matches!(e, Event::Data { .. }))
            .expect("the answer comes back");

        let users = relay.relay.users();
        assert_eq!(users.len(), 1);
        let usage = &users[0];
        assert_eq!(usage.tag, "host");
        assert_eq!(usage.client, host.socket.local_addr().unwrap());
        assert_eq!(usage.relayed, relayed);
        assert_eq!(usage.bytes, 5 + 8);
        // Thirteen bytes over a five second window.
        assert!(usage.rate > 0.0 && usage.rate <= 2.6, "{}", usage.rate);
        assert!(usage.expires_in > Duration::from_secs(500));
        assert!(usage.expires_in <= Duration::from_secs(600));
    }

    #[test]
    fn closing_an_allocation_frees_its_pool_port() {
        let relay = Embedded::start(1, None);
        let mut first = relay.client("host");
        let relayed = first.allocate();
        assert_eq!(relay.relay.allocations(), 1);
        let close = first.client.close(Instant::now()).unwrap();
        first.socket.send_to(&close, relay.control).unwrap();
        first.pump(Duration::from_millis(300), |_| false);
        assert_eq!(relay.relay.allocations(), 0);

        // The port is free again for the next client.
        let mut next = relay.client("viewer");
        assert_eq!(next.allocate(), relayed);
        assert_eq!(relay.relay.users()[0].tag, "viewer");
    }
}
