//! Transport: WebRTC host and viewer sessions, signaling and join codes, LAN discovery,
//! session tokens with auto reconnect, and outputs to servers (WHIP, RTMP, SRT).
//!
//! This crate never touches capture or encoding: it takes encoded frames in and hands
//! encoded frames out.

pub mod amf;
pub mod code;
pub mod discovery;
pub mod signal;

#[cfg(any(windows, target_os = "macos"))]
pub mod host;
#[cfg(any(windows, target_os = "macos"))]
pub mod ingest;
#[cfg(any(windows, target_os = "macos"))]
pub mod nat;
#[cfg(any(windows, target_os = "macos"))]
pub mod netwatch;
#[cfg(any(windows, target_os = "macos"))]
pub mod node;
#[cfg(any(windows, target_os = "macos"))]
pub mod output;
#[cfg(any(windows, target_os = "macos"))]
pub mod relay;
#[cfg(any(windows, target_os = "macos"))]
pub mod route;
#[cfg(any(windows, target_os = "macos"))]
pub mod rtc;
#[cfg(any(windows, target_os = "macos"))]
pub mod rtmp;
#[cfg(all(any(windows, target_os = "macos"), feature = "test-sinks"))]
pub mod rtmp_sink;
#[cfg(any(windows, target_os = "macos"))]
pub mod srt;
#[cfg(all(any(windows, target_os = "macos"), feature = "test-sinks"))]
pub mod srt_sink;
#[cfg(any(windows, target_os = "macos"))]
pub mod tls;
pub mod ts;
#[cfg(any(windows, target_os = "macos"))]
pub mod udpsig;
#[cfg(any(windows, target_os = "macos"))]
pub mod viewer;
#[cfg(any(windows, target_os = "macos"))]
pub mod web;
/// A WebSocket client for the streaming services' event sockets.
#[cfg(any(windows, target_os = "macos"))]
pub mod ws;
#[cfg(any(windows, target_os = "macos"))]
pub mod whip;
#[cfg(all(any(windows, target_os = "macos"), feature = "test-sinks"))]
pub mod whip_sink;

#[cfg(all(test, any(windows, target_os = "macos")))]
mod fuzz_tests;

#[cfg(all(test, any(windows, target_os = "macos")))]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant, SystemTime};

    use aw_proto::node::ChannelKind;
    use aw_proto::{RefusalReason, StreamState, TrackInfo, VideoDesc};

    use crate::code::JoinCode;
    use crate::host::{AudioFrame, MediaSender, VideoFrame};
    use crate::node::{
        ChannelWatch, Node, NodeConfig, NodeEvent, OwnChannel, WatchRequest, new_node_id,
    };
    use crate::route::{Rendezvous, RendezvousStatus, Route};
    use crate::signal::{SignalError, epoch_ms};
    use crate::viewer::{EndReason, WatchEvent};

    /// SPS, PPS and an IDR slice big enough to need many packets.
    fn keyframe() -> Vec<u8> {
        let mut f = vec![0, 0, 0, 1, 0x67, 0x64, 0x00, 0x2a, 0xac, 0x2b, 0x40];
        f.extend_from_slice(&[0, 0, 0, 1, 0x68, 0xee, 0x3c, 0x80]);
        f.extend_from_slice(&[0, 0, 0, 1, 0x65]);
        f.extend((0..40_000).map(|i| (i % 200 + 16) as u8));
        f
    }

    fn delta(n: u32) -> Vec<u8> {
        let mut f = vec![0, 0, 0, 1, 0x41];
        f.extend((0..3_000).map(|i| ((i + n) % 200 + 16) as u8));
        f
    }

    fn state(name: &str) -> StreamState {
        let track = |name: &str| TrackInfo {
            name: name.into(),
            sending: true,
            available: true,
            muted: false,
        };
        StreamState {
            name: name.into(),
            tracks: vec![track("Desktop"), track("Microphone")],
            // The channel's picture is running; None would mean "restarting", for which
            // viewers wait longer before calling the connection lost.
            video: Some(VideoDesc {
                width: 1920,
                height: 1080,
                fps: 60,
            }),
        }
    }

    enum Seen {
        Connected,
        Video {
            data: Vec<u8>,
            keyframe: bool,
            captured_ms: Option<f64>,
        },
        Audio(usize),
        Name(String),
        Reconnecting(u32),
        Ended(EndReason),
    }

    /// Turns viewer events into [`Seen`] values on a channel the test reads.
    fn recorder(tx: mpsc::Sender<Seen>) -> impl FnMut(WatchEvent) + Send + 'static {
        move |event| {
            let seen = match event {
                WatchEvent::Connected => Seen::Connected,
                WatchEvent::Video {
                    data,
                    keyframe,
                    captured_ms,
                } => Seen::Video {
                    data,
                    keyframe,
                    captured_ms,
                },
                WatchEvent::Audio { track, .. } => Seen::Audio(track),
                WatchEvent::State(s) => Seen::Name(s.name),
                WatchEvent::Reconnecting { attempt, .. } => Seen::Reconnecting(attempt),
                WatchEvent::Ended(r) => Seen::Ended(r),
            };
            let _ = tx.send(seen);
        }
    }

    /// Feeds a channel like the capture pipelines would: 60 fps video (a keyframe
    /// whenever one is wanted) and two 20 ms audio tracks, until dropped.
    struct Feeder {
        feeding: Arc<AtomicBool>,
        thread: Option<thread::JoinHandle<()>>,
    }

    impl Feeder {
        fn feed(media: MediaSender, channel: u32, keyframe_wanted: Arc<AtomicBool>) -> Self {
            let feeding = Arc::new(AtomicBool::new(true));
            let thread = {
                let feeding = feeding.clone();
                thread::spawn(move || {
                    let mut n = 0u32;
                    while feeding.load(Ordering::Relaxed) {
                        let key = keyframe_wanted.swap(false, Ordering::Relaxed);
                        media.video(
                            channel,
                            VideoFrame {
                                data: if key { keyframe() } else { delta(n) },
                                keyframe: key,
                                captured: Some(SystemTime::now()),
                            },
                        );
                        for track in 0..2 {
                            media.audio(
                                channel,
                                track,
                                AudioFrame {
                                    data: vec![0xf8, 0xff, 0xfe, track as u8],
                                    rtp_time: n as u64 * 960,
                                    captured: Some(SystemTime::now()),
                                },
                            );
                        }
                        n += 1;
                        thread::sleep(Duration::from_millis(16));
                    }
                })
            };
            Self {
                feeding,
                thread: Some(thread),
            }
        }
    }

    impl Drop for Feeder {
        fn drop(&mut self) {
            self.feeding.store(false, Ordering::Relaxed);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    /// A node's settings as the tests run one: on this PC alone, announcing nothing,
    /// with a new ID and code.
    fn config(name: &str) -> NodeConfig {
        NodeConfig {
            id: new_node_id(),
            name: name.into(),
            code: JoinCode::random(),
            preferred_port: 0,
            max_viewers: 4,
            advertise: false,
            internet: false,
            forward_ports: false,
            rendezvous: None,
            relay_only: false,
            stun_servers: Vec::new(),
            relay_slots: 2,
            ipv6: false,
        }
    }

    fn start(config: NodeConfig) -> Node {
        Node::start(config, |_| {}).unwrap()
    }

    fn node(name: &str, events: Option<mpsc::Sender<NodeEvent>>) -> Node {
        Node::start(config(name), move |e| {
            if let Some(tx) = &events {
                let _ = tx.send(e);
            }
        })
        .unwrap()
    }

    /// Links two nodes as the app does once the sealed messages of two friends have
    /// crossed: each takes the other's card, with the token the other made up for it.
    fn link(a: &Node, b: &Node) {
        a.link_peer_reached(b.card(), Some(b.token_for(a.id())), None);
        b.link_peer_reached(a.card(), Some(a.token_for(b.id())), None);
    }

    /// Links two nodes with `viewer` knowing no address of `streamer`: only the
    /// rendezvous server both use leads to it.
    fn link_by_rendezvous(viewer: &Node, streamer: &Node) {
        let mut card = streamer.card();
        card.addresses.clear();
        card.media.clear();
        viewer.link_peer_reached(card, Some(streamer.token_for(viewer.id())), None);
        streamer.link_peer_reached(viewer.card(), Some(viewer.token_for(streamer.id())), None);
    }

    /// Makes channel 1 of `node` available to every member, straight to `direct_slots`
    /// of them, and feeds it until the feeder is dropped.
    fn stream(node: &Node, direct_slots: u32) -> Feeder {
        let keyframe_wanted = Arc::new(AtomicBool::new(false));
        node.set_keyframe_flag(1, keyframe_wanted.clone());
        node.set_channels(vec![OwnChannel {
            id: 1,
            name: "Monitor 1".into(),
            kind: ChannelKind::Display,
            state: state(&node.name()),
            direct_slots,
            scope: None,
        }]);
        Feeder::feed(node.media(), 1, keyframe_wanted)
    }

    fn online(n: &Node, id: &str) -> bool {
        n.members().iter().any(|m| m.card.id == id && m.online)
    }

    /// Whether `viewer` has heard that `streamer` has its channel 1.
    fn sees_channel(viewer: &Node, streamer: &Node) -> bool {
        viewer.members().iter().any(|m| {
            m.card.id == streamer.id()
                && m.status
                    .as_ref()
                    .is_some_and(|s| s.channels.iter().any(|c| c.id == 1))
        })
    }

    fn request(streamer: &Node) -> WatchRequest {
        WatchRequest {
            streamer: streamer.id().into(),
            channel: 1,
            dedicated: false,
        }
    }

    /// Watches channel 1 of `streamer` from `viewer`, once `viewer` has heard of it.
    fn watch(viewer: &Node, streamer: &Node, tx: mpsc::Sender<Seen>) -> ChannelWatch {
        assert!(
            until(Duration::from_secs(8), || sees_channel(viewer, streamer)).is_some(),
            "{:?}",
            viewer.members()
        );
        viewer.watch(request(streamer), recorder(tx)).unwrap()
    }

    /// A code that is not `code`.
    fn another_code(code: &JoinCode) -> JoinCode {
        if code.compact() == "222222" {
            "333333"
        } else {
            "222222"
        }
        .parse()
        .unwrap()
    }

    /// A stranger's join of channel 1 at `node` that shows `code` (and offers nothing, so
    /// with the right code it is refused for its offer).
    fn join_by_code(node: &Node, code: &JoinCode) -> Result<aw_proto::JoinResponse, SignalError> {
        Route::Direct(node.address()).join(
            &aw_proto::JoinRequest {
                version: aw_proto::PROTOCOL_VERSION,
                code: code.compact(),
                viewer_name: "Mallory".into(),
                offer: serde_json::json!({}),
                session_token: None,
                channel: 1,
                streamer: None,
                dedicated: false,
                node: None,
                token: None,
            },
            Duration::from_secs(3),
        )
    }

    /// A streamer and a viewer in one process over the real network stack: two linked
    /// nodes, one watching the other's channel. It receives video that starts on a
    /// keyframe, both audio tracks, state changes, and the streamer ending.
    #[test]
    fn host_and_viewer_end_to_end() {
        let chris = node("Chris", None);
        let sam = node("Sam", None);
        let feeder = stream(&chris, 4);
        link(&chris, &sam);

        // A join with a wrong code is refused.
        match join_by_code(&chris, &another_code(&chris.code)) {
            Err(SignalError::Refused(r)) => assert_eq!(r.reason, RefusalReason::WrongCode),
            other => panic!("a wrong code must be refused, got {:?}", other.err()),
        }

        assert!(until(Duration::from_secs(8), || sees_channel(&sam, &chris)).is_some());
        let (tx, rx) = mpsc::channel();
        let joining = Instant::now();
        let watching = watch(&sam, &chris, tx);
        let signaled = joining.elapsed();
        assert_eq!(watching.joined().state.name, "Chris");
        assert!(watching.joined().same_machine);
        assert!(watching.direct());

        let mut connected = false;
        let mut frames = 0;
        let mut first_was_key = None;
        let mut audio = [0u32; 2];
        let mut delays = Vec::new();
        let mut names = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && (frames < 60 || audio.iter().any(|&a| a < 20)) {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Seen::Connected) => {
                    connected = true;
                    println!(
                        "signaling {signaled:?}, connected after {:?}",
                        joining.elapsed()
                    );
                }
                Ok(Seen::Video {
                    data,
                    keyframe,
                    captured_ms,
                }) => {
                    if first_was_key.is_none() {
                        println!("first picture after {:?}", joining.elapsed());
                        first_was_key = Some(keyframe);
                        assert_eq!(data, self::keyframe(), "the keyframe must arrive intact");
                    }
                    frames += 1;
                    if let Some(c) = captured_ms {
                        delays.push(epoch_ms(SystemTime::now()) - c);
                    }
                }
                Ok(Seen::Audio(track)) => audio[track] += 1,
                Ok(Seen::Name(n)) => names.push(n),
                Ok(Seen::Ended(r)) => panic!("ended early: {r:?}"),
                Ok(Seen::Reconnecting(_)) => panic!("a connection that holds never reconnects"),
                Err(_) => {}
            }
        }
        assert!(connected, "never connected");
        assert_eq!(first_was_key, Some(true), "video must start on a keyframe");
        assert!(frames >= 60, "only {frames} video frames");
        assert!(
            audio.iter().all(|&a| a >= 20),
            "audio packets per track: {audio:?}"
        );
        assert!(
            names.contains(&"Chris".to_string()),
            "no state on the control channel"
        );
        delays.sort_by(f64::total_cmp);
        let median = delays[delays.len() / 2];
        assert!(
            (0.0..100.0).contains(&median),
            "capture to arrival median {median} ms"
        );

        let viewers = chris.viewers();
        assert_eq!(viewers.len(), 1);
        assert!(viewers[0].connected);
        assert_eq!(viewers[0].name, "Sam");
        assert_eq!(viewers[0].node.as_deref(), Some(sam.id()));

        chris.rename("Chris B");
        let renamed = wait_for(&rx, |s| matches!(s, Seen::Name(n) if n == "Chris B"));
        assert!(renamed, "the new name did not reach the viewer");

        drop(feeder);
        chris.stop();
        let ended = wait_for(&rx, |s| matches!(s, Seen::Ended(EndReason::HostEnded)));
        assert!(ended, "the viewer was not told the stream ended");
        drop(watching);
    }

    /// A fake STUN server on this PC that tells every asker the address it came from. On
    /// the LAN address, not loopback: Windows will not send from a socket bound to the
    /// LAN address to 127.0.0.1, and the media sockets are bound to the LAN address.
    fn fake_stun() -> String {
        fake_stun_shifted(0)
    }

    /// Like [`fake_stun`], but reporting a port `shift` above the asker's: as a router
    /// would, so both sides learn an address on the internet that is not their own and
    /// offer it too. Same PC, so all traffic stays here.
    fn fake_stun_shifted(shift: u16) -> String {
        let server = std::net::UdpSocket::bind((crate::rtc::host_ip(), 0)).unwrap();
        let address = server.local_addr().unwrap();
        thread::spawn(move || {
            let mut buf = [0u8; 64];
            while let Ok((n, from)) = server.recv_from(&mut buf) {
                let std::net::SocketAddr::V4(v4) = from else {
                    continue;
                };
                if n < 20 {
                    continue;
                }
                let mut reply = vec![0x01, 0x01, 0, 12];
                reply.extend_from_slice(&buf[4..20]);
                reply.extend_from_slice(&[0x00, 0x01, 0, 8, 0, 1]);
                reply.extend_from_slice(&v4.port().wrapping_add(shift).to_be_bytes());
                reply.extend_from_slice(&v4.ip().octets());
                let _ = server.send_to(&reply, from);
            }
        });
        address.to_string()
    }

    /// Waits until `node`'s code is registered on its rendezvous server.
    fn registered(node: &Node) -> bool {
        until(Duration::from_secs(5), || {
            node.rendezvous().map(|(_, s)| s) == Some(RendezvousStatus::Registered)
        })
        .is_some()
    }

    /// A member with no address the viewer can use, through a rendezvous server: the
    /// streamer registers its code there, the viewer's polls and its join reach it
    /// through the server, and media flows with full ICE.
    #[test]
    fn a_member_is_watched_through_a_rendezvous_server() {
        let server =
            aw_rendezvous::Server::start("127.0.0.1:0".parse().unwrap(), Default::default())
                .unwrap();
        let url = format!("http://{}", server.address);
        let stun = vec![fake_stun()];
        let chris = start(NodeConfig {
            internet: true,
            rendezvous: Some(url.clone()),
            stun_servers: stun.clone(),
            ..config("Chris")
        });
        let sam = start(NodeConfig {
            rendezvous: Some(url.clone()),
            stun_servers: stun.clone(),
            ..config("Sam")
        });
        assert!(registered(&chris), "{:?}", chris.rendezvous());
        let feeder = stream(&chris, 4);

        // A code nobody has is refused by the server.
        let route = Route::Rendezvous(Rendezvous::new(&url).unwrap());
        match route.info(&another_code(&chris.code), 1, None, Duration::from_secs(3)) {
            Err(SignalError::Refused(r)) => assert_eq!(r.reason, RefusalReason::WrongCode),
            other => panic!("an unknown code must be refused, got {:?}", other.err()),
        }

        link_by_rendezvous(&sam, &chris);
        assert!(until(Duration::from_secs(8), || sees_channel(&sam, &chris)).is_some());
        let (tx, rx) = mpsc::channel();
        let joining = Instant::now();
        let watching = watch(&sam, &chris, tx);
        let signaled = joining.elapsed();
        assert!(
            watching.stats().rendezvous,
            "joined by {:?}",
            watching.joined().route
        );
        assert_eq!(watching.joined().state.name, "Chris");
        assert!(
            watching.joined().same_machine,
            "the answer offers this PC's address"
        );
        let mut connected_after = None;
        let mut frames = 0;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && frames < 60 {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Seen::Connected) => connected_after = Some(joining.elapsed()),
                Ok(Seen::Video { .. }) => frames += 1,
                Ok(Seen::Ended(r)) => panic!("ended early: {r:?}"),
                _ => {}
            }
        }
        println!(
            "through the rendezvous server: signaling {signaled:?}, connected after {connected_after:?}"
        );
        assert!(connected_after.is_some(), "never connected");
        assert!(frames >= 60, "only {frames} video frames");
        // The streamer heard from the STUN server where the internet sees its media socket.
        assert!(chris.internet_heard().is_some());
        assert_eq!(chris.viewers().len(), 1);

        // Leaving goes through the server too, and frees the seat.
        drop(watching);
        assert!(
            until(Duration::from_secs(3), || chris.viewers().is_empty()).is_some(),
            "the viewer's leave did not arrive"
        );

        // Turning members on the internet off takes the code off the server.
        chris.set_internet(false);
        let gone = until(Duration::from_secs(3), || {
            matches!(
                Rendezvous::new(&url)
                    .unwrap()
                    .health(Duration::from_secs(2)),
                Ok(0)
            )
        });
        assert!(gone.is_some(), "the code stayed registered");
        drop(feeder);
        chris.stop();
    }

    /// Behind a router, each side learns an address on the internet that is not its
    /// own and offers it as well. The stream still connects (here over the host
    /// addresses), and the viewer still knows the streamer is on this PC: that comes
    /// from the streamer's media socket being open here, not from the addresses offered.
    #[test]
    fn both_sides_offer_the_address_the_stun_server_reports() {
        let server =
            aw_rendezvous::Server::start("127.0.0.1:0".parse().unwrap(), Default::default())
                .unwrap();
        let url = format!("http://{}", server.address);
        let stun = vec![fake_stun_shifted(1)];
        let chris = start(NodeConfig {
            internet: true,
            rendezvous: Some(url.clone()),
            stun_servers: stun.clone(),
            ..config("Chris")
        });
        let sam = start(NodeConfig {
            rendezvous: Some(url.clone()),
            stun_servers: stun.clone(),
            ..config("Sam")
        });
        // The streamer believes the STUN server: its address on the internet, which its
        // card tells, is one port up.
        let believed = || {
            chris
                .card()
                .media
                .iter()
                .filter_map(|a| a.parse::<std::net::SocketAddr>().ok())
                .any(|a| a.port() == chris.media_port() + 1)
        };
        assert!(registered(&chris), "{:?}", chris.rendezvous());
        assert!(
            until(Duration::from_secs(5), believed).is_some(),
            "{:?}",
            chris.card().media
        );
        let feeder = stream(&chris, 4);

        link_by_rendezvous(&sam, &chris);
        let (tx, rx) = mpsc::channel();
        let watching = watch(&sam, &chris, tx);
        assert!(watching.stats().rendezvous);
        assert!(
            watching.joined().same_machine,
            "the streamer's media socket is open on this PC"
        );
        let mut connected = false;
        let mut frames = 0;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && frames < 30 {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Seen::Connected) => connected = true,
                Ok(Seen::Video { .. }) => frames += 1,
                Ok(Seen::Ended(r)) => panic!("ended early: {r:?}"),
                _ => {}
            }
        }
        assert!(connected, "never connected");
        assert!(frames >= 30, "only {frames} video frames");
        drop(watching);
        drop(feeder);
        chris.stop();
    }

    /// With both sides offering nothing but relayed addresses, the stream can only go
    /// through the relay: as when both are behind routers that defeat hole punching.
    #[test]
    fn the_stream_goes_through_the_relay_when_nothing_else_works() {
        let lan = crate::rtc::host_ip();
        let secret = b"relay test secret".to_vec();
        let relay = aw_turn::server::RelayServer::start(aw_turn::server::RelayConfig {
            listen: std::net::SocketAddr::new(lan, 0),
            public_ip: lan,
            realm: "anchorwatch".into(),
            secret: secret.clone(),
            max_allocations: 8,
            peers: aw_turn::server::PeerPolicy::Any,
        })
        .unwrap();
        let server = aw_rendezvous::Server::start(
            "127.0.0.1:0".parse().unwrap(),
            aw_rendezvous::Options {
                relay: Some(aw_rendezvous::RelayOffer {
                    server: relay.address.to_string(),
                    secret,
                }),
                ..Default::default()
            },
        )
        .unwrap();
        let url = format!("http://{}", server.address);
        let stun = vec![fake_stun()];
        let chris = start(NodeConfig {
            internet: true,
            rendezvous: Some(url.clone()),
            relay_only: true,
            stun_servers: stun.clone(),
            ..config("Chris")
        });
        let sam = start(NodeConfig {
            rendezvous: Some(url.clone()),
            relay_only: true,
            stun_servers: stun.clone(),
            ..config("Sam")
        });
        // The streamer takes a relayed address on the server's relay once registered.
        assert!(
            until(Duration::from_secs(5), || relay.allocations() == 1).is_some(),
            "the streamer got no relayed address"
        );
        let feeder = stream(&chris, 4);

        link_by_rendezvous(&sam, &chris);
        let (tx, rx) = mpsc::channel();
        assert!(until(Duration::from_secs(8), || sees_channel(&sam, &chris)).is_some());
        let joining = Instant::now();
        let watching = watch(&sam, &chris, tx);
        let mut connected_after = None;
        let mut frames = 0;
        let mut audio = 0;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && (frames < 60 || audio < 20) {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Seen::Connected) => connected_after = Some(joining.elapsed()),
                Ok(Seen::Video { .. }) => frames += 1,
                Ok(Seen::Audio(_)) => audio += 1,
                Ok(Seen::Ended(r)) => panic!("ended early: {r:?}"),
                _ => {}
            }
        }
        println!("through the relay: connected after {connected_after:?}, {frames} pictures");
        assert!(connected_after.is_some(), "never connected");
        assert!(
            frames >= 60 && audio >= 20,
            "{frames} pictures, {audio} audio packets"
        );
        assert_eq!(relay.allocations(), 2, "one allocation each");
        assert!(
            watching.stats().relayed,
            "the viewer says the stream came through the relay"
        );
        let viewers = chris.viewers();
        assert!(
            viewers[0].relayed,
            "the streamer says it sends through the relay"
        );
        drop(watching);
        drop(feeder);
        chris.stop();
    }

    /// Needs a network that carries multicast, so it is opt-in: `cargo test -- --ignored`.
    #[test]
    #[ignore = "needs a network interface with multicast"]
    fn lan_discovery_finds_a_node() {
        let announced = start(NodeConfig {
            advertise: true,
            max_viewers: 1,
            ..config("Discovery test")
        });
        assert_eq!(announced.advertise_error, None);
        let browser = crate::discovery::LanBrowser::start().unwrap();
        let listed = || {
            browser
                .hosts()
                .into_iter()
                .find(|h| h.node.as_deref() == Some(announced.id()))
        };
        let started = Instant::now();
        assert!(
            until(Duration::from_secs(10), || listed().is_some()).is_some(),
            "the node was not found on the LAN"
        );
        let found = listed().expect("just listed");
        println!(
            "found {} at {} after {:?}",
            found.name,
            found.address,
            started.elapsed()
        );
        assert_eq!(found.address, announced.address());
        assert_eq!(found.code, announced.code);
        assert_eq!(found.name, "Discovery test");

        announced.stop();
        // After the goodbye, the next check fails and the node leaves the list.
        assert!(
            until(Duration::from_secs(8), || listed().is_none()).is_some(),
            "a node that stopped stayed on the list"
        );
    }

    /// Counts video frames until `count` arrived or `timeout` passed.
    fn frames(rx: &mpsc::Receiver<Seen>, count: usize, timeout: Duration) -> usize {
        let deadline = Instant::now() + timeout;
        let mut n = 0;
        while n < count && Instant::now() < deadline {
            if let Ok(Seen::Video { .. }) = rx.recv_timeout(Duration::from_millis(100)) {
                n += 1;
            }
        }
        n
    }

    /// Media stops for 4 s, like a Wi-Fi dropout. The viewer notices, rejoins with its
    /// session token, gets the same seat back, and the picture resumes on a keyframe.
    #[test]
    fn viewer_reconnects_after_a_network_outage() {
        let chris = node("Chris", None);
        let sam = node("Sam", None);
        let _feeder = stream(&chris, 4);
        link(&chris, &sam);

        let (tx, rx) = mpsc::channel();
        let watching = watch(&sam, &chris, tx);
        assert_eq!(
            frames(&rx, 30, Duration::from_secs(5)),
            30,
            "no picture before the outage"
        );
        let seat = chris.viewers();
        assert_eq!(seat.len(), 1);

        let outage = Instant::now();
        chris.simulate_outage(Duration::from_secs(4));
        let mut attempts = 0;
        let mut back = None;
        let mut first_picture_after = None;
        let deadline = Instant::now() + Duration::from_secs(20);
        while first_picture_after.is_none() && Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Seen::Reconnecting(a)) => attempts = a,
                Ok(Seen::Connected) => back = Some(outage.elapsed()),
                Ok(Seen::Video { keyframe, .. }) if back.is_some() => {
                    assert!(keyframe, "the picture must resume on a keyframe");
                    first_picture_after = Some(outage.elapsed());
                }
                Ok(Seen::Ended(r)) => panic!("gave up: {r:?}"),
                _ => {}
            }
        }
        println!(
            "outage of 4 s: {attempts} attempt(s), connected again after {back:?}, picture after {first_picture_after:?}"
        );
        assert!(attempts >= 1, "the viewer never tried to reconnect");
        assert!(
            first_picture_after.is_some(),
            "the picture did not come back"
        );
        assert_eq!(
            frames(&rx, 30, Duration::from_secs(3)),
            30,
            "the picture stalled again"
        );

        let after = chris.viewers();
        assert_eq!(after.len(), 1, "a rejoin must not count as a second viewer");
        assert_eq!(after[0].id, seat[0].id, "the viewer must get its seat back");
        assert!(after[0].connected && !after[0].reconnecting);
        assert_eq!(watching.stats().reconnects, 1);

        chris.stop();
        assert!(wait_for(&rx, |s| matches!(
            s,
            Seen::Ended(EndReason::HostEnded)
        )));
    }

    /// The streamer crashes: the viewer keeps trying, backing off. The app starts again
    /// on the same port with a new code, and the code the viewer has opens nothing
    /// there; once the two are linked again (the app's sealed messages cross again, with
    /// the new card), the viewer has the picture back.
    #[test]
    fn a_watch_comes_back_when_the_streamer_restarts_with_a_new_code() {
        let id = new_node_id();
        let chris = start(NodeConfig {
            id: id.clone(),
            ..config("Chris")
        });
        let (port, old_code) = (chris.address().port(), chris.code);
        let sam = node("Sam", None);
        let feeder = stream(&chris, 4);
        link(&chris, &sam);

        let (tx, rx) = mpsc::channel();
        let _watching = watch(&sam, &chris, tx);
        assert!(frames(&rx, 10, Duration::from_secs(5)) == 10);

        // A crash: no "ended" message, and nothing answers any more. Dropping the node
        // closes its signaling port; its media socket is silenced first, since in one
        // process it would go on answering requests after the node is gone.
        chris.simulate_outage(Duration::from_secs(3600));
        drop(feeder);
        drop(chris);
        let mut attempts = 0;
        let deadline = Instant::now() + Duration::from_secs(10);
        while attempts < 2 && Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Seen::Reconnecting(a)) => attempts = a,
                Ok(Seen::Ended(r)) => panic!("gave up: {r:?}"),
                _ => {}
            }
        }
        assert!(
            attempts >= 2,
            "the viewer should keep trying an unreachable streamer"
        );

        // The same node (its ID is kept across restarts) with a new code.
        let restarted = start(NodeConfig {
            id,
            preferred_port: port,
            ..config("Chris")
        });
        assert_eq!(
            restarted.address().port(),
            port,
            "the test needs the same port again"
        );
        let _feeder = stream(&restarted, 4);
        // The code the viewer has is the old one, which gets no seat there.
        match join_by_code(&restarted, &old_code) {
            Err(SignalError::Refused(r)) => assert_eq!(r.reason, RefusalReason::WrongCode),
            other => panic!("the old code must be refused, got {:?}", other.err()),
        }
        assert!(restarted.viewers().is_empty());

        link(&restarted, &sam);
        let linked = Instant::now();
        let (_, connected, picture) = back_again(&rx, linked, Duration::from_secs(25));
        println!(
            "restarted with a new code: connected {connected:?} after linking again, picture after {picture:?}"
        );
        assert!(picture.is_some(), "the picture did not come back");
        assert_eq!(restarted.viewers().len(), 1);
    }

    /// Until the picture is back after a reconnection: when it reconnected, and when
    /// the first picture (a keyframe) came.
    fn back_again(
        rx: &mpsc::Receiver<Seen>,
        since: Instant,
        limit: Duration,
    ) -> (u32, Option<Duration>, Option<Duration>) {
        let (mut attempts, mut connected, mut picture) = (0, None, None);
        let deadline = Instant::now() + limit;
        while picture.is_none() && Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Seen::Reconnecting(a)) => attempts = a,
                Ok(Seen::Connected) => connected = Some(since.elapsed()),
                Ok(Seen::Video { keyframe, .. }) if connected.is_some() => {
                    assert!(keyframe, "the picture must resume on a keyframe");
                    picture = Some(since.elapsed());
                }
                Ok(Seen::Ended(r)) => panic!("gave up: {r:?}"),
                _ => {}
            }
        }
        (attempts, connected, picture)
    }

    /// The streamer moves its media to a new socket, as after its address changed:
    /// viewers drop, rejoin, and get their seats back.
    #[test]
    fn the_host_moves_and_viewers_keep_their_seats() {
        let chris = node("Chris", None);
        let sam = node("Sam", None);
        let _feeder = stream(&chris, 4);
        link(&chris, &sam);
        let (tx, rx) = mpsc::channel();
        let watching = watch(&sam, &chris, tx);
        assert_eq!(frames(&rx, 30, Duration::from_secs(5)), 30);
        let seat = chris.viewers()[0].id;
        let before = chris.media_port();

        let moved = Instant::now();
        chris.rebind(crate::rtc::host_ip()).unwrap();
        // The old socket is still open, so the port is a new one.
        assert_ne!(chris.media_port(), before);
        assert!(chris.moved_ago().is_some());
        let (attempts, connected, picture) = back_again(&rx, moved, Duration::from_secs(10));
        println!(
            "streamer moved: {attempts} attempt(s), connected after {connected:?}, picture after {picture:?}"
        );
        assert!(picture.is_some(), "the picture did not come back");
        assert_eq!(
            frames(&rx, 30, Duration::from_secs(3)),
            30,
            "the picture stalled again"
        );
        let after = chris.viewers();
        assert_eq!(
            (after.len(), after[0].id),
            (1, seat),
            "back in the same seat"
        );
        assert!(after[0].connected);
        assert_eq!(watching.stats().reconnects, 1);
        chris.stop();
    }

    /// Feeds an output like the pipelines would, until dropped: 50 pictures a second, and
    /// a 20 ms audio packet with each.
    struct OutputFeeder {
        feeding: Arc<AtomicBool>,
        thread: Option<thread::JoinHandle<()>>,
    }

    impl OutputFeeder {
        fn start(output: Arc<crate::output::Output>, keyframe_wanted: Arc<AtomicBool>) -> Self {
            Self::start_with(output, keyframe_wanted, |key, n| {
                if key { keyframe() } else { delta(n) }
            })
        }

        /// With pictures from `frames` (keyframe?, number).
        fn start_with(
            output: Arc<crate::output::Output>,
            keyframe_wanted: Arc<AtomicBool>,
            frames: fn(bool, u32) -> Vec<u8>,
        ) -> Self {
            let feeding = Arc::new(AtomicBool::new(true));
            let thread = {
                let feeding = feeding.clone();
                thread::spawn(move || {
                    let mut n = 0u32;
                    while feeding.load(Ordering::Relaxed) {
                        let key = keyframe_wanted.swap(false, Ordering::Relaxed);
                        output.video(VideoFrame {
                            data: frames(key, n),
                            keyframe: key,
                            captured: Some(SystemTime::now()),
                        });
                        output.audio(AudioFrame {
                            data: vec![0xf8, 0xff, 0xfe],
                            rtp_time: n as u64 * 960,
                            captured: Some(SystemTime::now()),
                        });
                        n += 1;
                        thread::sleep(Duration::from_millis(20));
                    }
                })
            };
            Self {
                feeding,
                thread: Some(thread),
            }
        }
    }

    impl Drop for OutputFeeder {
        fn drop(&mut self) {
            self.feeding.store(false, Ordering::Relaxed);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    fn until(limit: Duration, test: impl Fn() -> bool) -> Option<Duration> {
        let started = Instant::now();
        while started.elapsed() < limit {
            if test() {
                return Some(started.elapsed());
            }
            thread::sleep(Duration::from_millis(20));
        }
        None
    }

    /// The stream goes to a WHIP server: the offer with the stream key, the answer, media
    /// both kinds, a keyframe when the server asks, and DELETE at the end.
    #[test]
    fn the_stream_goes_to_a_whip_server() {
        let sink =
            crate::whip_sink::WhipSink::start("127.0.0.1:0".parse().unwrap(), Some("key".into()))
                .unwrap();
        let keyframe_wanted = Arc::new(AtomicBool::new(false));
        let started = Instant::now();
        let output = Arc::new(
            crate::output::Output::start(
                crate::output::OutputConfig::Whip(crate::whip::WhipConfig {
                    url: sink.url(),
                    token: Some("key".into()),
                }),
                keyframe_wanted.clone(),
            )
            .unwrap(),
        );
        let feeder = OutputFeeder::start(output.clone(), keyframe_wanted);
        let flowing = until(Duration::from_secs(8), || {
            let s = sink.stats();
            s.video_frames >= 60
                && s.audio_packets >= 50
                && s.keyframe_requests == 1
                && s.keyframes >= 2
        });
        let stats = sink.stats();
        println!(
            "whip: flowing after {flowing:?} (started {:?} ago): {stats:?}, {:?}",
            started.elapsed(),
            output.status()
        );
        assert!(flowing.is_some(), "{stats:?}");
        assert_eq!((stats.sessions, stats.connected, stats.refused), (1, 1, 0));
        assert_eq!(
            stats.last_keyframe_bytes,
            keyframe().len(),
            "the keyframe arrived whole"
        );
        let status = output.status();
        assert!(
            matches!(status.state, crate::output::OutputState::Sending),
            "{status:?}"
        );
        assert!(
            status.keyframe_requests >= 1 && status.kbps > 0,
            "{status:?}"
        );
        drop(feeder);
        drop(output);
        assert!(
            until(Duration::from_secs(2), || sink.stats().deleted == 1).is_some(),
            "no DELETE"
        );
        // Its session has stopped by now, and for the DELETE: it was never given up on.
        thread::sleep(Duration::from_millis(100));
        assert_eq!(sink.stats().lost, 0, "{:?}", sink.stats());
    }

    #[test]
    fn a_wrong_stream_key_is_refused_once() {
        let sink =
            crate::whip_sink::WhipSink::start("127.0.0.1:0".parse().unwrap(), Some("key".into()))
                .unwrap();
        let output = crate::output::Output::start(
            crate::output::OutputConfig::Whip(crate::whip::WhipConfig {
                url: sink.url(),
                token: Some("not the key".into()),
            }),
            Arc::default(),
        )
        .unwrap();
        let failed = until(Duration::from_secs(5), || {
            matches!(
                output.status().state,
                crate::output::OutputState::Failed { .. }
            )
        });
        assert!(failed.is_some(), "{:?}", output.status());
        thread::sleep(Duration::from_secs(2));
        assert_eq!(sink.stats().refused, 1, "not asked again");
        match output.status().state {
            crate::output::OutputState::Failed { reason } => {
                assert!(reason.contains("stream key"), "{reason}")
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_whip_output_keeps_trying_until_the_server_is_there() {
        // A port with nothing on it yet.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let keyframe_wanted = Arc::new(AtomicBool::new(false));
        let output = Arc::new(
            crate::output::Output::start(
                crate::output::OutputConfig::Whip(crate::whip::WhipConfig {
                    url: format!("http://127.0.0.1:{port}/whip/live"),
                    token: None,
                }),
                keyframe_wanted.clone(),
            )
            .unwrap(),
        );
        let _feeder = OutputFeeder::start(output.clone(), keyframe_wanted);
        let retrying = until(Duration::from_secs(6), || {
            matches!(
                output.status().state,
                crate::output::OutputState::Retrying { .. }
            )
        });
        assert!(retrying.is_some(), "{:?}", output.status());
        let sink =
            crate::whip_sink::WhipSink::start(format!("127.0.0.1:{port}").parse().unwrap(), None)
                .unwrap();
        let back = until(Duration::from_secs(15), || sink.stats().video_frames >= 30);
        println!(
            "whip: sending {back:?} after the server appeared; {:?}",
            output.status()
        );
        assert!(back.is_some(), "{:?} {:?}", sink.stats(), output.status());
    }

    fn rtmp_output(
        url: String,
        key: &str,
        keyframe_wanted: Arc<AtomicBool>,
    ) -> crate::output::Output {
        crate::output::Output::start(
            crate::output::OutputConfig::Rtmp(crate::rtmp::RtmpConfig {
                url,
                key: key.into(),
            }),
            keyframe_wanted,
        )
        .unwrap()
    }

    /// The stream goes to an RTMP server: connect, createStream, publish with the key,
    /// the sequence headers, pictures and sound in order, a ping answered, and the stream
    /// unpublished at the end.
    #[test]
    fn the_stream_goes_to_an_rtmp_server() {
        let sink = crate::rtmp_sink::RtmpSink::start(
            "127.0.0.1:0".parse().unwrap(),
            Some("key".into()),
            false,
        )
        .unwrap();
        let keyframe_wanted = Arc::new(AtomicBool::new(false));
        let output = Arc::new(rtmp_output(sink.url(), "key", keyframe_wanted.clone()));
        let feeder = OutputFeeder::start(output.clone(), keyframe_wanted);
        let flowing = until(Duration::from_secs(8), || {
            let s = sink.stats();
            s.video_frames >= 60 && s.audio_frames >= 50 && s.pings_answered >= 1
        });
        let stats = sink.stats();
        println!(
            "rtmp: flowing after {flowing:?}: {stats:?}, {:?}",
            output.status()
        );
        assert!(flowing.is_some(), "{stats:?}");
        assert_eq!(
            (stats.sessions, stats.refused, stats.app.as_str()),
            (1, 0, "live")
        );
        assert_eq!((stats.video_headers, stats.audio_headers), (1, 1));
        assert!(
            stats.keyframes >= 1 && stats.timestamps_in_order,
            "{stats:?}"
        );
        // FLV's 5 bytes, then the IDR slice after its length; SPS and PPS went ahead.
        assert_eq!(stats.last_keyframe_bytes, 5 + 4 + 40_001);
        let status = output.status();
        assert!(
            matches!(status.state, crate::output::OutputState::Sending) && status.kbps > 0,
            "{status:?}"
        );
        drop(feeder);
        drop(output);
        assert!(
            until(Duration::from_secs(2), || sink.stats().ended_cleanly == 1).is_some(),
            "not unpublished"
        );
    }

    #[test]
    fn a_wrong_rtmp_stream_key_is_refused_once() {
        let sink = crate::rtmp_sink::RtmpSink::start(
            "127.0.0.1:0".parse().unwrap(),
            Some("key".into()),
            false,
        )
        .unwrap();
        let output = rtmp_output(sink.url(), "not the key", Arc::default());
        let failed = until(Duration::from_secs(5), || {
            matches!(
                output.status().state,
                crate::output::OutputState::Failed { .. }
            )
        });
        assert!(failed.is_some(), "{:?}", output.status());
        thread::sleep(Duration::from_secs(2));
        assert_eq!(sink.stats().refused, 1, "not asked again");
        match output.status().state {
            crate::output::OutputState::Failed { reason } => {
                assert!(reason.contains("stream key"), "{reason}")
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_rtmp_output_keeps_trying_until_the_server_is_there() {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let keyframe_wanted = Arc::new(AtomicBool::new(false));
        let output = Arc::new(rtmp_output(
            format!("rtmp://127.0.0.1:{port}/live"),
            "key",
            keyframe_wanted.clone(),
        ));
        let _feeder = OutputFeeder::start(output.clone(), keyframe_wanted);
        let retrying = until(Duration::from_secs(6), || {
            matches!(
                output.status().state,
                crate::output::OutputState::Retrying { .. }
            )
        });
        assert!(retrying.is_some(), "{:?}", output.status());
        let sink = crate::rtmp_sink::RtmpSink::start(
            format!("127.0.0.1:{port}").parse().unwrap(),
            None,
            false,
        )
        .unwrap();
        let back = until(Duration::from_secs(15), || sink.stats().video_frames >= 30);
        println!(
            "rtmp: sending {back:?} after the server appeared; {:?}",
            output.status()
        );
        assert!(back.is_some(), "{:?} {:?}", sink.stats(), output.status());
    }

    fn srt_output(
        url: String,
        stream_id: &str,
        passphrase: &str,
        keyframe_wanted: Arc<AtomicBool>,
    ) -> crate::output::Output {
        crate::output::Output::start(
            crate::output::OutputConfig::Srt(crate::srt::SrtConfig {
                url,
                stream_id: Some(stream_id.into()),
                passphrase: Some(passphrase.into()),
            }),
            keyframe_wanted,
        )
        .unwrap()
    }

    fn srt_sink(options: crate::srt_sink::SrtSinkOptions) -> crate::srt_sink::SrtSink {
        crate::srt_sink::SrtSink::start("127.0.0.1:0".parse().unwrap(), options).unwrap()
    }

    /// The stream goes to an SRT listener: the stream ID, encrypted with the passphrase,
    /// a transport stream that reads back whole, and SHUTDOWN at the end.
    #[test]
    fn the_stream_goes_to_an_srt_server() {
        let sink = srt_sink(crate::srt_sink::SrtSinkOptions {
            stream_id: Some("publish:live".into()),
            passphrase: Some("a good passphrase".into()),
            ..Default::default()
        });
        let keyframe_wanted = Arc::new(AtomicBool::new(false));
        let output = Arc::new(srt_output(
            sink.url(),
            "publish:live",
            "a good passphrase",
            keyframe_wanted.clone(),
        ));
        let feeder = OutputFeeder::start(output.clone(), keyframe_wanted);
        let flowing = until(Duration::from_secs(8), || {
            let s = sink.stats();
            s.video_frames >= 60 && s.audio_frames >= 50
        });
        let stats = sink.stats();
        println!(
            "srt: flowing after {flowing:?}: {stats:?}, {:?}",
            output.status()
        );
        assert!(flowing.is_some(), "{stats:?}");
        assert_eq!((stats.sessions, stats.refused), (1, 0));
        assert_eq!(
            (stats.stream_id.as_str(), stats.encrypted),
            ("publish:live", true)
        );
        assert!(stats.keyframes >= 1 && stats.tables >= 2, "{stats:?}");
        assert_eq!(
            (stats.continuity_errors, stats.bad_tables, stats.lost),
            (0, 0, 0)
        );
        // An access unit delimiter goes in front of each picture.
        assert_eq!(stats.last_keyframe_bytes, 6 + keyframe().len());
        let status = output.status();
        assert!(
            matches!(status.state, crate::output::OutputState::Sending) && status.kbps > 0,
            "{status:?}"
        );
        drop(feeder);
        drop(output);
        assert!(
            until(Duration::from_secs(2), || sink.stats().ended_cleanly == 1).is_some(),
            "no SHUTDOWN"
        );
    }

    /// One packet in 7 lost on the way: the listener asks again and the stream still
    /// reads back whole.
    #[test]
    fn lost_srt_packets_are_sent_again() {
        let sink = srt_sink(crate::srt_sink::SrtSinkOptions {
            drop_every: Some(7),
            ..Default::default()
        });
        let keyframe_wanted = Arc::new(AtomicBool::new(false));
        let output = Arc::new(srt_output(sink.url(), "", "", keyframe_wanted.clone()));
        let _feeder = OutputFeeder::start(output.clone(), keyframe_wanted);
        let flowing = until(Duration::from_secs(8), || sink.stats().video_frames >= 60);
        let stats = sink.stats();
        println!("srt with loss: {stats:?}");
        assert!(flowing.is_some(), "{stats:?}");
        assert!(stats.retransmits > 10, "{stats:?}");
        assert_eq!((stats.continuity_errors, stats.lost), (0, 0), "{stats:?}");
    }

    #[test]
    fn srt_refusals_are_not_tried_again() {
        let sink = srt_sink(crate::srt_sink::SrtSinkOptions {
            stream_id: Some("publish:live".into()),
            passphrase: Some("a good passphrase".into()),
            ..Default::default()
        });
        let failed = |output: &crate::output::Output| {
            until(Duration::from_secs(5), || {
                matches!(
                    output.status().state,
                    crate::output::OutputState::Failed { .. }
                )
            })
            .map(|_| match output.status().state {
                crate::output::OutputState::Failed { reason } => reason,
                _ => unreachable!(),
            })
        };
        let wrong_id = srt_output(
            sink.url(),
            "publish:other",
            "a good passphrase",
            Arc::default(),
        );
        let reason = failed(&wrong_id).expect("refused");
        assert!(reason.contains("stream ID"), "{reason}");
        let wrong_key = srt_output(
            sink.url(),
            "publish:live",
            "a bad passphrase",
            Arc::default(),
        );
        let reason = failed(&wrong_key).expect("refused");
        assert!(reason.contains("passphrase"), "{reason}");
        let no_key = srt_output(sink.url(), "publish:live", "", Arc::default());
        let reason = failed(&no_key).expect("refused");
        assert!(reason.contains("passphrase"), "{reason}");
        thread::sleep(Duration::from_secs(1));
        assert_eq!(
            (sink.stats().refused, sink.stats().sessions),
            (1, 0),
            "asked once"
        );
    }

    #[test]
    fn an_srt_output_keeps_trying_until_the_server_is_there() {
        let port = std::net::UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let keyframe_wanted = Arc::new(AtomicBool::new(false));
        let output = Arc::new(srt_output(
            format!("srt://127.0.0.1:{port}"),
            "",
            "",
            keyframe_wanted.clone(),
        ));
        let _feeder = OutputFeeder::start(output.clone(), keyframe_wanted);
        let retrying = until(Duration::from_secs(6), || {
            matches!(
                output.status().state,
                crate::output::OutputState::Retrying { .. }
            )
        });
        assert!(retrying.is_some(), "{:?}", output.status());
        println!("srt with no server: {:?}", output.status());
        let sink = crate::srt_sink::SrtSink::start(
            format!("127.0.0.1:{port}").parse().unwrap(),
            Default::default(),
        )
        .unwrap();
        let back = until(Duration::from_secs(15), || sink.stats().video_frames >= 30);
        println!(
            "srt: sending {back:?} after the server appeared; {:?}",
            output.status()
        );
        assert!(back.is_some(), "{:?} {:?}", sink.stats(), output.status());
    }

    /// With `mode=listener` the output waits for a receiver, sends to it, and waits for
    /// the next when it goes.
    #[test]
    fn an_srt_output_can_wait_for_receivers() {
        let port = std::net::UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let keyframe_wanted = Arc::new(AtomicBool::new(false));
        let output = Arc::new(srt_output(
            format!("srt://127.0.0.1:{port}?mode=listener"),
            "",
            "a good passphrase",
            keyframe_wanted.clone(),
        ));
        let _feeder = OutputFeeder::start(output.clone(), keyframe_wanted);
        let listening = until(Duration::from_secs(2), || {
            matches!(
                output.status().state,
                crate::output::OutputState::Listening { .. }
            )
        });
        assert!(listening.is_some(), "{:?}", output.status());
        for round in 0..2 {
            let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            socket
                .set_read_timeout(Some(Duration::from_millis(50)))
                .unwrap();
            let options = crate::srt::conn::Options {
                passphrase: Some("a good passphrase".into()),
                key_len: 16,
                latency_ms: 120,
                stream_id: None,
            };
            let peer = format!("127.0.0.1:{port}").parse().unwrap();
            let Ok(connected) =
                crate::srt::conn::call(socket, peer, &options, &AtomicBool::new(false))
            else {
                panic!("round {round}: could not connect");
            };
            let mut receiver = crate::srt::conn::Receiver::new(connected).unwrap();
            let mut reader = crate::ts::TsReader::default();
            let mut pictures = 0;
            let started = Instant::now();
            while pictures < 30 && started.elapsed() < Duration::from_secs(5) {
                let mut deliver = |p: &[u8]| {
                    pictures += reader
                        .push(p)
                        .iter()
                        .filter(|p| p.pid == crate::ts::VIDEO_PID)
                        .count();
                };
                assert!(receiver.pump(&mut deliver).unwrap());
                thread::sleep(Duration::from_millis(2));
            }
            assert!(pictures >= 30, "round {round}: {pictures} pictures");
            assert_eq!(reader.continuity_errors, 0);
            // Leaving: the output goes back to waiting.
            let shutdown = crate::srt::packet::Packet::Control(crate::srt::packet::Control {
                kind: crate::srt::packet::SHUTDOWN,
                subtype: 0,
                info: 0,
                timestamp: 0,
                dest: receiver.c.peer_id,
                cif: vec![0; 4],
            });
            receiver
                .c
                .socket
                .send_to(&shutdown.encode(), receiver.c.peer)
                .unwrap();
            let back = until(Duration::from_secs(3), || {
                matches!(
                    output.status().state,
                    crate::output::OutputState::Listening { .. }
                )
            });
            assert!(back.is_some(), "round {round}: {:?}", output.status());
        }
    }

    /// libsrt (inside VLC) connects to the output that waits for receivers, decrypts
    /// with the passphrase and records the transport stream. A relay in between shows
    /// what libsrt sends: its handshake, ACKs, NAKs. Needs VLC 3 at its usual place:
    /// `cargo test -p aw-transport libsrt -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn libsrt_in_vlc_takes_the_srt_output() {
        use crate::srt::packet::{Handshake, Packet, read_stream_id};
        let vlc = std::path::Path::new(r"C:\Program Files\VideoLAN\VLC\vlc.exe");
        assert!(vlc.exists(), "VLC is not installed");
        let free = || {
            std::net::UdpSocket::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port()
        };
        let port = free();
        let keyframe_wanted = Arc::new(AtomicBool::new(false));
        let output = Arc::new(srt_output(
            format!("srt://127.0.0.1:{port}?mode=listener"),
            "",
            "agoodpassphrase",
            keyframe_wanted.clone(),
        ));
        let _feeder = OutputFeeder::start(output.clone(), keyframe_wanted);

        // The relay: VLC talks to `front`, the output to `back`; a thread each way.
        let front = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let back = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let relay_port = front.local_addr().unwrap().port();
        front
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        back.set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let log = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let counts = Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::<
            String,
            u64,
        >::new()));
        let relaying = Arc::new(AtomicBool::new(true));
        let vlc_at = Arc::new(std::sync::Mutex::new(None::<std::net::SocketAddr>));
        let output_at: std::net::SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
        let note = {
            let (log, counts) = (log.clone(), counts.clone());
            move |from: &str, bytes: &[u8]| {
                let what = match Packet::decode(bytes) {
                    Some(Packet::Control(c)) => {
                        if c.kind == 0
                            && let Some(hs) = Handshake::decode(&c.cif)
                        {
                            let blocks: Vec<String> = hs
                                .extensions
                                .iter()
                                .map(|(k, v)| {
                                    if *k == 5 {
                                        format!("SID {:?}", read_stream_id(v))
                                    } else {
                                        format!("{k}:{}B {:02x?}", v.len(), &v[..v.len().min(16)])
                                    }
                                })
                                .collect();
                            log.lock().unwrap().push(format!(
                                "{from}: version {} encryption {} extension {:#06x} type {:#x} isn {} socket {} cookie {:#x} dest {} peer_ip {:02x?} {blocks:?}",
                                hs.version, hs.encryption, hs.extension, hs.kind, hs.isn, hs.socket_id, hs.cookie, c.dest, &hs.peer_ip[..4]
                            ));
                        }
                        format!("{from} control {}", c.kind)
                    }
                    Some(Packet::Data(d)) => {
                        format!("{from} data{}", if d.retransmitted { " again" } else { "" })
                    }
                    None => return,
                };
                *counts.lock().unwrap().entry(what).or_default() += 1;
            }
        };
        let relays = [
            {
                let (front, back) = (front.try_clone().unwrap(), back.try_clone().unwrap());
                let (relaying, vlc_at, note) = (relaying.clone(), vlc_at.clone(), note.clone());
                thread::spawn(move || {
                    let mut buf = [0u8; 2048];
                    while relaying.load(Ordering::Relaxed) {
                        if let Ok((n, from)) = front.recv_from(&mut buf) {
                            *vlc_at.lock().unwrap() = Some(from);
                            note("libsrt", &buf[..n]);
                            let _ = back.send_to(&buf[..n], output_at);
                        }
                    }
                })
            },
            {
                let (relaying, vlc_at) = (relaying.clone(), vlc_at.clone());
                thread::spawn(move || {
                    let mut buf = [0u8; 2048];
                    while relaying.load(Ordering::Relaxed) {
                        if let Ok((n, _)) = back.recv_from(&mut buf) {
                            note("output", &buf[..n]);
                            if let Some(v) = *vlc_at.lock().unwrap() {
                                let _ = front.send_to(&buf[..n], v);
                            }
                        }
                    }
                })
            },
        ];

        let dump = std::env::temp_dir().join("aw-libsrt-dump.ts");
        let _ = std::fs::remove_file(&dump);
        let mut child = std::process::Command::new(vlc)
            .args([
                "-I",
                "dummy",
                "--dummy-quiet",
                "--no-one-instance",
                &format!(
                    "srt://127.0.0.1:{relay_port}?passphrase=agoodpassphrase&streamid=play:test&latency=200"
                ),
                "--demux=dump",
                &format!("--demuxdump-file={}", dump.display()),
                "--run-time=4",
                "--play-and-exit",
            ])
            .spawn()
            .unwrap();
        let started = Instant::now();
        while child.try_wait().unwrap().is_none() && started.elapsed() < Duration::from_secs(7) {
            thread::sleep(Duration::from_millis(100));
        }
        let _ = child.kill();
        relaying.store(false, Ordering::Relaxed);
        for relay in relays {
            relay.join().unwrap();
        }
        for line in log.lock().unwrap().iter() {
            println!("{line}");
        }
        println!("{:?}", counts.lock().unwrap());
        println!("output: {:?}", output.status());

        let bytes = std::fs::read(&dump).unwrap_or_default();
        let mut reader = crate::ts::TsReader::default();
        let mut pes = reader.push(&bytes);
        pes.extend(reader.finish());
        let video: Vec<_> = pes
            .iter()
            .filter(|p| p.pid == crate::ts::VIDEO_PID)
            .collect();
        let audio = pes.iter().filter(|p| p.pid == crate::ts::AUDIO_PID).count();
        println!(
            "libsrt recorded {} bytes: {} pictures ({} keyframes), {audio} audio packets, {} tables, {} continuity errors",
            bytes.len(),
            video.len(),
            video.iter().filter(|p| p.random_access).count(),
            reader.tables,
            reader.continuity_errors
        );
        assert!(video.len() >= 100, "pictures through libsrt");
        assert!(audio >= 100, "sound through libsrt");
        assert_eq!((reader.continuity_errors, reader.bad_tables), (0, 0));
        let mut whole = vec![0, 0, 0, 1, 0x09, 0xf0];
        whole.extend(keyframe());
        assert!(
            video.iter().any(|p| p.random_access && p.payload == whole),
            "a keyframe whole, decrypted"
        );
    }

    /// The output as the caller, to libsrt (inside VLC) as the listener: libsrt checks
    /// the handshake, the stream ID and the key material, and records what it gets.
    /// Needs VLC 3.0.20 or later (listener mode): `cargo test -p aw-transport libsrt --
    /// --ignored --nocapture`.
    #[test]
    #[ignore]
    fn libsrt_in_vlc_listens_for_the_srt_output() {
        let vlc = std::path::Path::new(r"C:\Program Files\VideoLAN\VLC\vlc.exe");
        assert!(vlc.exists(), "VLC is not installed");
        let port = std::net::UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let dump = std::env::temp_dir().join("aw-libsrt-listen.ts");
        let _ = std::fs::remove_file(&dump);
        let mut child = std::process::Command::new(vlc)
            .args([
                "-I",
                "dummy",
                "--dummy-quiet",
                "--no-one-instance",
                &format!("srt://@:{port}?mode=listener&passphrase=agoodpassphrase&latency=200"),
                "--demux=dump",
                &format!("--demuxdump-file={}", dump.display()),
                "--play-and-exit",
            ])
            .spawn()
            .unwrap();
        thread::sleep(Duration::from_millis(1500));
        let keyframe_wanted = Arc::new(AtomicBool::new(false));
        let output = Arc::new(srt_output(
            format!("srt://127.0.0.1:{port}"),
            "publish:live",
            "agoodpassphrase",
            keyframe_wanted.clone(),
        ));
        let feeder = OutputFeeder::start(output.clone(), keyframe_wanted);
        let sending = until(Duration::from_secs(5), || {
            matches!(output.status().state, crate::output::OutputState::Sending)
        });
        thread::sleep(Duration::from_secs(4));
        let status = output.status();
        drop(feeder);
        drop(output);
        thread::sleep(Duration::from_millis(500));
        let _ = child.kill();
        let _ = child.wait();
        println!("output: {status:?}");
        assert!(sending.is_some(), "{status:?}");

        let bytes = std::fs::read(&dump).unwrap_or_default();
        let mut reader = crate::ts::TsReader::default();
        let mut pes = reader.push(&bytes);
        pes.extend(reader.finish());
        let video: Vec<_> = pes
            .iter()
            .filter(|p| p.pid == crate::ts::VIDEO_PID)
            .collect();
        let audio = pes.iter().filter(|p| p.pid == crate::ts::AUDIO_PID).count();
        println!(
            "libsrt recorded {} bytes: {} pictures, {audio} audio packets, {} tables, {} continuity errors",
            bytes.len(),
            video.len(),
            reader.tables,
            reader.continuity_errors
        );
        assert!(video.len() >= 100 && audio >= 100, "through libsrt");
        assert_eq!((reader.continuity_errors, reader.bad_tables), (0, 0));
        let mut whole = vec![0, 0, 0, 1, 0x09, 0xf0];
        whole.extend(keyframe());
        assert!(
            video.iter().any(|p| p.random_access && p.payload == whole),
            "a keyframe whole, decrypted"
        );
    }

    /// Pictures a real server can read the parameters of: a valid SPS (1280x720), a PPS,
    /// and slices it never decodes.
    fn readable_frame(key: bool, n: u32) -> Vec<u8> {
        let mut f = vec![0, 0, 0, 1];
        if key {
            f.extend(aw_proto::h264::testing::sps(100, 1280, 720));
            f.extend([0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80, 0, 0, 0, 1, 0x65]);
            f.extend((0..20_000).map(|i| (i % 200 + 16) as u8));
        } else {
            f.extend([0x41, 0x9a]);
            f.extend((0..500 + n % 7).map(|i| (i % 200 + 16) as u8));
        }
        f
    }

    /// MediaMTX's view of a path, from its API.
    fn mediamtx_path(path: &str) -> serde_json::Value {
        use std::io::{Read, Write};
        let Ok(mut s) = std::net::TcpStream::connect("127.0.0.1:9997") else {
            return serde_json::Value::Null;
        };
        let _ = write!(
            s,
            "GET /v3/paths/get/{path} HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n"
        );
        let mut text = String::new();
        let _ = s.read_to_string(&mut text);
        let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
        serde_json::from_str(body).unwrap_or(serde_json::Value::Null)
    }

    /// MediaMTX, another RTMP and SRT implementation (its SRT is gosrt), takes the
    /// outputs: RTMP with the server alone and the path as the stream key, as OBS is told
    /// to use MediaMTX, and SRT encrypted with a passphrase. Needs MediaMTX on this PC, on
    /// its usual ports, with a path `live/secret` that has `srtPublishPassphrase:
    /// agoodpassphrase`: `cargo test -p aw-transport mediamtx -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn mediamtx_takes_rtmp_and_srt() {
        let takes = |path: &str,
                     output: crate::output::Output,
                     keyframe_wanted: Arc<AtomicBool>| {
            let output = Arc::new(output);
            let _feeder = OutputFeeder::start_with(output.clone(), keyframe_wanted, readable_frame);
            let ready = until(Duration::from_secs(10), || {
                mediamtx_path(path)["ready"].as_bool() == Some(true)
            });
            thread::sleep(Duration::from_secs(1));
            let info = mediamtx_path(path);
            println!(
                "{path}: ready after {ready:?}: tracks {}, {} bytes in; {:?}",
                info["tracks"],
                info["bytesReceived"],
                output.status()
            );
            assert!(ready.is_some(), "{path}: {info}");
            let tracks = info["tracks"].to_string();
            assert!(
                tracks.contains("H264") && tracks.contains("MPEG-4 Audio"),
                "{tracks}"
            );
        };
        let keyframe_wanted = Arc::new(AtomicBool::new(false));
        takes(
            "aw-obs-style",
            rtmp_output(
                "rtmp://127.0.0.1:1935".into(),
                "aw-obs-style",
                keyframe_wanted.clone(),
            ),
            keyframe_wanted,
        );
        let keyframe_wanted = Arc::new(AtomicBool::new(false));
        takes(
            "live/secret",
            srt_output(
                "srt://127.0.0.1:8890".into(),
                "publish:live/secret",
                "agoodpassphrase",
                keyframe_wanted.clone(),
            ),
            keyframe_wanted,
        );
        for passphrase in ["a wrong passphrase", ""] {
            let output = srt_output(
                "srt://127.0.0.1:8890".into(),
                "publish:live/secret",
                passphrase,
                Arc::default(),
            );
            let failed = until(Duration::from_secs(5), || {
                matches!(
                    output.status().state,
                    crate::output::OutputState::Failed { .. }
                )
            });
            println!("passphrase {passphrase:?}: {:?}", output.status().state);
            assert!(failed.is_some(), "{:?}", output.status());
            let state = format!("{:?}", output.status().state);
            assert!(state.contains("passphrase"), "{state}");
        }
    }

    fn drain(rx: &mpsc::Receiver<Seen>) {
        while rx.try_recv().is_ok() {}
    }

    /// Three nodes in one process, each linked to the other two: Chris streams a channel;
    /// Ana gets it straight from him (his one direct slot), Kai through Ana, because
    /// Chris has no slot left. Thumbnails and sounds go member to member. When Ana stops
    /// watching, Kai moves to Chris and the picture comes back.
    #[test]
    fn a_channel_goes_down_the_relay_tree_and_moves_when_a_relay_leaves() {
        use aw_proto::node::SoundCard;

        let chris = node("Chris", None);
        let ana = node("Ana", None);
        let (kai_events_tx, kai_events) = mpsc::channel();
        let kai = node("Kai", Some(kai_events_tx));
        let _feeder = stream(&chris, 1);
        chris.set_thumbnail(1, b"jpeg bytes".to_vec());
        chris.set_sounds(vec![(
            SoundCard {
                id: "Chris_000".into(),
                age: 42,
                name: "Horn".into(),
                icon: "\u{1F4EF}".into(),
                gain: 1.0,
                duration_ms: 500,
            },
            b"ogg".to_vec(),
        )]);

        link(&chris, &ana);
        link(&chris, &kai);
        link(&ana, &kai);
        assert!(
            until(Duration::from_secs(8), || {
                online(&ana, chris.id())
                    && online(&chris, ana.id())
                    && online(&kai, chris.id())
                    && online(&chris, kai.id())
                    && online(&kai, ana.id())
            })
            .is_some(),
            "{:?}",
            kai.members()
        );

        let (tx, ana_rx) = mpsc::channel();
        let ana_watch = watch(&ana, &chris, tx);
        assert!(ana_watch.direct());
        assert_eq!(frames(&ana_rx, 20, Duration::from_secs(5)), 20);

        // Kai waits until his view shows Chris's slot taken and Ana passing it on.
        let sees_relay = || {
            let members = kai.members();
            let ana_relays = members.iter().any(|m| {
                m.card.id == ana.id()
                    && m.status
                        .as_ref()
                        .is_some_and(|s| s.relays.iter().any(|r| r.channel == 1 && r.free > 0))
            });
            let chris_full = members.iter().any(|m| {
                m.card.id == chris.id()
                    && m.status
                        .as_ref()
                        .is_some_and(|s| s.channels.iter().any(|c| c.id == 1 && c.direct >= 1))
            });
            ana_relays && chris_full
        };
        assert!(until(Duration::from_secs(6), sees_relay).is_some());
        let (tx, kai_rx) = mpsc::channel();
        let kai_watch = watch(&kai, &chris, tx);
        assert_eq!(kai_watch.parent(), ana.id());
        assert_eq!(
            frames(&kai_rx, 20, Duration::from_secs(5)),
            20,
            "nothing came through Ana"
        );
        // Chris sends the channel once; Ana passes it on.
        let from_chris = chris.viewers().iter().filter(|v| v.channel == 1).count();
        assert_eq!(from_chris, 1);
        assert_eq!(ana_watch.children(), 1);
        let latency = kai_watch.latency_ms();
        println!("Kai's picture, through Ana: {latency:?} ms after capture");
        assert!(latency.is_some());

        assert_eq!(kai.fetch_thumbnail(chris.id(), 1).unwrap(), b"jpeg bytes");
        assert_eq!(
            kai.fetch_bite(chris.id(), "Chris_000", false).unwrap(),
            b"ogg"
        );
        // A copy to keep is given once every ten seconds; the bite still plays meanwhile.
        assert_eq!(
            kai.fetch_bite(chris.id(), "Chris_000", true).unwrap(),
            b"ogg"
        );
        match kai.fetch_bite(chris.id(), "Chris_000", true) {
            Err(SignalError::Refused(r)) => {
                assert!(aw_proto::limit::wait_from(&r.message).is_some())
            }
            other => panic!("a second copy within the wait: {other:?}"),
        }
        assert!(kai.fetch_bite(chris.id(), "Chris_000", false).is_ok());
        chris.play_sound("Chris_000", 42);
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut heard = None;
        while heard.is_none() && Instant::now() < deadline {
            if let Ok(NodeEvent::Sound { from, id, age }) =
                kai_events.recv_timeout(Duration::from_millis(100))
            {
                heard = Some((from, id, age));
            }
        }
        assert_eq!(
            heard,
            Some((chris.id().to_string(), "Chris_000".into(), 42))
        );

        // Ana stops: Kai moves to Chris.
        let stopped = Instant::now();
        drop(ana_watch);
        assert!(
            until(Duration::from_secs(8), || kai_watch.parent() == chris.id()).is_some(),
            "Kai still gets it from {}",
            kai_watch.parent()
        );
        drain(&kai_rx);
        assert_eq!(
            frames(&kai_rx, 20, Duration::from_secs(8)),
            20,
            "no picture after moving"
        );
        println!(
            "Kai back from Chris {:?} after Ana stopped",
            stopped.elapsed()
        );
        // Into the slot Ana gave back, not as a dedicated stream.
        let seats: Vec<_> = chris
            .viewers()
            .into_iter()
            .filter(|v| v.channel == 1)
            .collect();
        assert_eq!(seats.len(), 1, "{seats:?}");
        assert!(!seats[0].dedicated, "{seats:?}");
    }

    /// Chris knows nothing of Ana but her media socket, as when her router forwards
    /// nothing and a TCP connection to her signaling port would never arrive. He links
    /// to her over it, sealed messages get through, and he watches her channel with the
    /// join carried the same way.
    #[test]
    fn friends_link_and_watch_over_the_media_socket_alone() {
        use crate::node::PeerFrom;

        let chris = node("Chris", None);
        let ana = node("Ana", None);
        let _feeder = stream(&ana, 1);
        // Ana answers sealed messages (here plain JSON, echoed with where it came from).
        ana.set_peer_handler(Arc::new(|body: serde_json::Value, from: PeerFrom| {
            Ok(serde_json::json!({
                "echo": body,
                "fromIp": from.ip.map(|ip| ip.to_string()),
                "rendezvous": from.rendezvous,
            }))
        }));
        // What Chris knows of Ana: her media socket, nothing else.
        let mut card = ana.card();
        card.addresses.clear();
        assert!(!card.media.is_empty(), "the card names no media socket");
        let media: std::net::SocketAddr = card.media[0].parse().unwrap();
        chris.link_peer_reached(card, Some(ana.token_for(chris.id())), None);
        ana.link_peer_reached(chris.card(), Some(chris.token_for(ana.id())), None);

        let started = Instant::now();
        assert!(
            until(Duration::from_secs(6), || online(&chris, ana.id())).is_some(),
            "{:?}",
            chris.members()
        );
        let route = chris
            .members()
            .into_iter()
            .find(|m| m.card.id == ana.id())
            .and_then(|m| m.route)
            .expect("a route");
        assert!(route.ends_with("(udp)"), "{route}");
        println!("linked over the media socket in {:?}", started.elapsed());

        // A sealed message over the media socket, answered.
        let reply = chris
            .peer_call_udp(
                media,
                &serde_json::json!({ "t": "hi" }),
                Duration::from_secs(3),
            )
            .unwrap();
        assert_eq!(reply["echo"]["t"], "hi");
        assert_eq!(reply["rendezvous"], false);
        // From this PC's own address (the media socket is on the LAN address).
        assert_eq!(reply["fromIp"], media.ip().to_string());

        // The channel: its join goes the same way.
        let (tx, rx) = mpsc::channel();
        let watching = watch(&chris, &ana, tx);
        assert!(watching.direct());
        assert!(
            matches!(watching.joined().route, Route::Udp(..)),
            "joined by {:?}",
            watching.joined().route
        );
        assert_eq!(
            frames(&rx, 20, Duration::from_secs(6)),
            20,
            "no picture over UDP"
        );
        assert_eq!(chris.direct_route(ana.id()), Some((media, true)));
        drop(watching);
    }

    /// A node as the app runs one, offering viewers nothing but a relayed address
    /// (`relay_only`, the switch for testing the relay), which also lets its own relay serve
    /// peers on this PC.
    fn node_relay_only(name: &str) -> Node {
        start(NodeConfig {
            relay_only: true,
            ..config(name)
        })
    }

    /// Kai runs the relay for friends ("Help friends connect"); Ana, who offers nothing
    /// but a relayed address (as `AW_FORCE_RELAY` makes the app do), watches Chris's
    /// channel through it with credentials Kai made for her. Kai sees her using it.
    #[test]
    fn a_friend_watches_through_another_friends_relay() {
        let chris = node("Chris", None);
        let ana = node_relay_only("Ana");
        let kai = node_relay_only("Kai");
        let relay_at = kai
            .start_relay_unforwarded()
            .expect("Kai's relay did not start");
        assert_eq!(relay_at, kai.card().media[0].parse().unwrap());
        let status = kai.relay_status();
        assert!(status.eligible && status.users.is_empty(), "{status:?}");
        let credentials = kai.relay_credentials_for(ana.id()).expect("credentials");
        assert_eq!(credentials.server, relay_at.to_string());
        assert!(
            credentials.username.ends_with(&format!(":{}", ana.id())),
            "{}",
            credentials.username
        );
        ana.set_friend_relay(Some(&credentials));

        let _feeder = stream(&chris, 2);
        link(&ana, &chris);

        let (tx, rx) = mpsc::channel();
        assert!(until(Duration::from_secs(8), || sees_channel(&ana, &chris)).is_some());
        let joining = Instant::now();
        let watching = watch(&ana, &chris, tx);
        assert_eq!(
            frames(&rx, 30, Duration::from_secs(8)),
            30,
            "no picture through the relay"
        );
        println!(
            "through Kai's relay: pictures after {:?}",
            joining.elapsed()
        );
        // Ana's viewer took an allocation, and her own host side one too (it offers a
        // relayed address to viewers of hers): both hers, the stream through the first.
        let users = kai.relay_status().users;
        assert!(
            !users.is_empty() && users.iter().all(|u| u.tag == ana.id()),
            "{users:?}"
        );
        assert!(
            users.iter().map(|u| u.bytes).sum::<u64>() > 10_000,
            "{users:?}"
        );
        // (Chris's side sends straight to Ana's relayed address from his own socket,
        // so his viewer status does not call the stream relayed; the relay's count of
        // bytes above is what shows the path.)
        drop(watching);
        kai.set_relay_cap(10);
        assert!(kai.relay_credentials_for("x").is_some());
    }

    /// Chris cannot reach Ana at any address; Kai reaches both and passes Chris's
    /// requests on (`Route::Via`, as the app's `fwd` messages do). Chris polls Ana
    /// through Kai and watches her channel through him too.
    #[test]
    fn a_friend_passes_requests_on_for_two_who_cannot_reach_each_other() {
        use crate::node::Reached;
        use crate::route::Forward;

        let chris = node("Chris", None);
        let ana = Arc::new(node("Ana", None));
        let _feeder = stream(&ana, 1);
        // Kai, who hands Ana what Chris sends and brings her answer back: here a
        // direct call into her node, where the app would seal and send it to Kai.
        struct Kai(Arc<Node>);
        impl Forward for Kai {
            fn call(
                &self,
                kind: &str,
                body: &serde_json::Value,
                _timeout: Duration,
            ) -> Result<(u16, Vec<u8>), SignalError> {
                let (status, body) = self.0.carried_in(kind, body.clone());
                Ok((status, serde_json::to_vec(&body).unwrap()))
            }
            fn describe(&self) -> String {
                "kai".into()
            }
        }
        // Ana's card as Chris has it: addresses that lead nowhere.
        let mut card = ana.card();
        card.addresses = vec!["203.0.113.9:1".into()];
        card.media.clear();
        chris.link_peer_reached(
            card,
            Some(ana.token_for(chris.id())),
            Some(Reached::Via(Arc::new(Kai(ana.clone())))),
        );

        let member = |id: &str| chris.members().into_iter().find(|m| m.card.id == id);
        assert!(
            until(Duration::from_secs(6), || member(ana.id())
                .is_some_and(|m| m.online))
            .is_some(),
            "{:?}",
            chris.members()
        );
        assert_eq!(member(ana.id()).unwrap().route.as_deref(), Some("via kai"));

        let (tx, rx) = mpsc::channel();
        let watching = watch(&chris, &ana, tx);
        assert_eq!(
            frames(&rx, 20, Duration::from_secs(6)),
            20,
            "no picture through Kai"
        );
        drop(watching);
    }

    /// Kai links to Chris and Ana and asks for the channel at once, before he has heard
    /// that Ana passes it on, while Chris's one direct slot is Ana's. Chris refuses; Kai
    /// asks again with fresher word and gets it through Ana, not as a dedicated stream.
    #[test]
    fn a_viewer_who_asks_too_soon_still_finds_the_relay() {
        let chris = node("Chris", None);
        let ana = node("Ana", None);
        let kai = node("Kai", None);
        let _feeder = stream(&chris, 1);
        link(&ana, &chris);
        let (tx, ana_rx) = mpsc::channel();
        let _ana_watch = watch(&ana, &chris, tx);
        assert_eq!(frames(&ana_rx, 10, Duration::from_secs(5)), 10);

        link(&kai, &chris);
        link(&kai, &ana);
        assert!(until(Duration::from_secs(5), || online(&kai, chris.id())).is_some());
        let asked = Instant::now();
        let (tx, kai_rx) = mpsc::channel();
        let kai_watch = watch(&kai, &chris, tx);
        println!(
            "Kai got the channel from {} in {:?}",
            if kai_watch.parent() == ana.id() {
                "Ana"
            } else {
                "Chris"
            },
            asked.elapsed()
        );
        assert_eq!(kai_watch.parent(), ana.id());
        assert!(!kai_watch.request.dedicated);
        assert_eq!(frames(&kai_rx, 10, Duration::from_secs(5)), 10);
        assert_eq!(chris.viewers().iter().filter(|v| v.channel == 1).count(), 1);
    }

    fn wait_for(rx: &mpsc::Receiver<Seen>, want: impl Fn(&Seen) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(s) = rx.recv_timeout(Duration::from_millis(100))
                && want(&s)
            {
                return true;
            }
        }
        false
    }

    /// Friends and groups as the app runs them: a code alone links no one; a peer message
    /// the app answers links two nodes; a channel shared with a group is seen and joinable
    /// by its members only, and members never learn of each other through a third node.
    #[test]
    fn peers_link_by_peer_message_and_scoped_channels_stay_in_their_group() {
        use aw_proto::node::{NodeAsk, NodeCard, NodeStatus};

        let (chris, eric, toby) = (
            Arc::new(node("Chris", None)),
            Arc::new(node("Eric", None)),
            Arc::new(node("Toby", None)),
        );
        // Each answers a peer message with its card and the token the sender must show
        // from now on, and links back with the sender's token (the app checks who it is
        // first, and seals all this; here everyone is trusted).
        for n in [&chris, &eric, &toby] {
            let me = Arc::downgrade(n);
            n.set_peer_handler(Arc::new(move |body, _| {
                let me = me.upgrade().unwrap();
                let card: NodeCard = serde_json::from_value(body["card"].clone()).unwrap();
                let token = me.token_for(&card.id);
                let theirs = body["nodeToken"].as_str().map(str::to_string);
                me.link_peer_reached(card, theirs, None);
                Ok(serde_json::json!({ "card": me.card(), "nodeToken": token }))
            }));
        }
        let meet = |a: &Arc<Node>, b: &Arc<Node>| {
            let reply = a
                .peer_call(
                    b.address(),
                    &serde_json::json!({ "card": a.card(), "nodeToken": a.token_for(b.id()) }),
                    Duration::from_secs(3),
                )
                .unwrap();
            a.link_peer_reached(
                serde_json::from_value(reply["card"].clone()).unwrap(),
                reply["nodeToken"].as_str().map(str::to_string),
                None,
            );
        };

        // A code alone gets a stranger's answer, and links no one.
        let _: NodeStatus = Route::Direct(chris.address())
            .call(
                &chris.code,
                "node",
                &NodeAsk {
                    code: chris.code.compact(),
                    from: Some(toby.id().to_string()),
                    token: None,
                },
                Duration::from_secs(3),
            )
            .unwrap();
        assert!(chris.members().is_empty(), "{:?}", chris.members());

        meet(&chris, &eric);
        meet(&chris, &toby);
        chris.set_scopes(std::collections::HashMap::from([(
            "group-1".to_string(),
            [eric.id().to_string()].into_iter().collect(),
        )]));
        chris.set_channels(vec![OwnChannel {
            id: 1,
            name: "Monitor 1".into(),
            kind: ChannelKind::Display,
            state: state("Chris"),
            direct_slots: 1,
            scope: Some("group-1".into()),
        }]);
        chris.set_thumbnail(1, b"jpeg bytes".to_vec());

        let deadline = Instant::now() + Duration::from_secs(10);
        let sees = |viewer: &Node| {
            viewer
                .members()
                .into_iter()
                .find(|m| m.card.id == chris.id())
                .and_then(|m| m.status)
                .map(|s| s.channels.len())
        };
        while Instant::now() < deadline && (sees(&eric) != Some(1) || sees(&toby).is_none()) {
            thread::sleep(Duration::from_millis(200));
        }
        assert!(eric.online(chris.id()) && toby.online(chris.id()));
        assert_eq!(sees(&eric), Some(1), "a member sees the group's channel");
        assert_eq!(sees(&toby), Some(0), "someone outside the group does not");
        // Eric and Toby both know Chris, but not each other.
        assert!(!eric.members().iter().any(|m| m.card.id == toby.id()));
        assert!(!toby.members().iter().any(|m| m.card.id == eric.id()));
        // The channel's picture goes to the group too, and no further.
        assert_eq!(eric.fetch_thumbnail(chris.id(), 1).unwrap(), b"jpeg bytes");
        assert!(matches!(
            toby.fetch_thumbnail(chris.id(), 1),
            Err(SignalError::Refused(_))
        ));

        // A friend the app linked whose address does not answer (behind a router, say)
        // still counts as online once a sealed message from them arrives.
        let closed = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().to_string()
        };
        let dana = NodeCard {
            id: new_node_id(),
            name: "Dana".into(),
            code: JoinCode::random().compact(),
            addresses: vec![closed],
            rendezvous: None,
            media: Vec::new(),
        };
        chris.link_peer_reached(dana.clone(), Some(chris.token_for(&dana.id)), None);
        assert!(!chris.online(&dana.id));
        chris.heard_from(&dana.id);
        assert!(chris.online(&dana.id));
        chris.heard_from("nobody we know");
    }
}
