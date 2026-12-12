//! The WebRTC side of a viewer: joins a host, receives its video and audio tracks, and
//! hands complete frames to the app.
//!
//! The viewer makes the offer (one video section, one audio section per track, and the
//! control data channel), so the host learns the track layout from the SDP alone.
//!
//! [`WatchSession`] keeps a viewer watching: when the connection drops it rejoins with
//! its session token, backing off from 0.5 s to 10 s, until the viewer leaves or the
//! host says the stream is over.
//!
//! What is watched is one channel ([`ChannelTarget`]): a node's own, or one it passes on
//! for another node (a relay). Every rejoin first asks which node to get the channel
//! from ([`WatchConfig::reroute`]), so a viewer whose relay left moves to another.

use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use aw_proto::{
    CONTROL_CHANNEL, Control, JoinRequest, PROTOCOL_VERSION, Refusal, RefusalReason, StreamState,
};
use serde::Serialize;
use str0m::change::SdpAnswer;
use str0m::media::{Direction, Frequency, KeyframeRequestKind, MediaData, MediaKind, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};

use crate::code::JoinCode;
use crate::nat::stun;
use crate::relay::{FromRelay, RelayConfig, RelayLink};
use crate::route::Route;
use crate::rtc::{self, Datagram};
use crate::signal::{ClockSample, SignalError, epoch_ms};

/// How long to wait between keyframe requests while the picture is broken.
const KEYFRAME_RETRY: Duration = Duration::from_millis(500);
/// The host sends 60 pictures a second, unchanged screen or not, and audio every 20 ms.
/// Nothing for this long means the connection is gone. ICE alone takes over 20 s to
/// notice a host that vanished.
const MEDIA_SILENCE_LIMIT: Duration = Duration::from_secs(3);
/// While the host says its picture is restarting (quality or screen change).
const RESTART_SILENCE_LIMIT: Duration = Duration::from_secs(15);
/// Joining that has not connected by now will not.
const CONNECT_LIMIT: Duration = Duration::from_secs(10);
/// A stream that was joined this many times and never once connected has no way through:
/// both routers are in the way and nobody relays. Trying on would never end, and would
/// tell the viewer nothing.
const NO_PATH_TRIES: u32 = 2;
/// The longest wait after being told "no room here" (the node answered: only its places
/// are taken), for the first [`NO_ROOM_QUICK_TRIES`] such answers in a row. After those
/// the usual waits apply.
const NO_ROOM_WAIT: Duration = Duration::from_secs(1);
const NO_ROOM_QUICK_TRIES: u32 = 10;
/// Waits between reconnection attempts; the last one repeats until the viewer leaves.
const BACKOFF: [Duration; 5] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
];

pub enum WatchEvent {
    /// Media can flow now.
    Connected,
    Video {
        /// H.264 or HEVC, Annex B, starting with a keyframe after any loss.
        data: Vec<u8>,
        keyframe: bool,
        /// When the host captured it, on our clock (ms since the Unix epoch).
        captured_ms: Option<f64>,
    },
    Audio {
        track: usize,
        /// One Opus packet.
        data: Vec<u8>,
        captured_ms: Option<f64>,
        /// Its 48 kHz RTP timestamp, for passing it on unchanged.
        rtp_time: u64,
    },
    State(StreamState),
    /// The connection dropped; attempt `attempt` to rejoin starts after `retry_in`.
    /// [`WatchEvent::Connected`] follows when the stream is back.
    Reconnecting {
        attempt: u32,
        retry_in: Duration,
    },
    Ended(EndReason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndReason {
    /// The host ended the stream on purpose.
    HostEnded,
    /// The connection dropped. [`WatchSession`] handles this by reconnecting.
    Lost,
    /// Rejoining was refused for good: the channel ended, or the host runs another
    /// version of the app.
    Refused(String),
    /// The host moved to a new address. [`WatchSession`] rejoins at once; the app never
    /// sees this.
    Moved,
    /// Joining was answered, but no connection for the stream itself could be made, try
    /// after try: the two routers let nothing through to each other, and no friend relays.
    NoPath,
}

/// Which channel to watch, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelTarget {
    /// The channel's number at its streamer.
    pub channel: u32,
    /// The streamer's node ID when the node joined passes the channel on for it; None
    /// when it is the joined node's own channel.
    pub streamer: Option<String>,
    /// Straight from the streamer, even when its direct slots are taken.
    pub dedicated: bool,
    /// Our node ID, so the node knows who is downstream of whom.
    pub node: Option<String>,
    /// The token that node gave us, proving `node` is ours.
    pub token: Option<String>,
}

/// What the viewer learned while joining.
#[derive(Debug, Clone)]
pub struct Joined {
    pub viewer_id: u64,
    /// How signaling reached the host.
    pub route: Route,
    pub code: JoinCode,
    pub state: StreamState,
    /// The host runs on this PC, so playing its audio would feed back into its capture.
    pub same_machine: bool,
    pub clock: ClockSample,
    /// Sent back when rejoining, to get the same seat.
    pub session_token: String,
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchStats {
    pub video_frames: u64,
    pub keyframes: u64,
    /// Frames dropped while waiting for a keyframe after packet loss.
    pub frames_skipped: u64,
    pub keyframe_requests: u64,
    pub audio_packets: [u64; 4],
    /// Times the connection dropped and came back.
    pub reconnects: u64,
    /// The stream comes through the relay rather than straight from the host.
    pub relayed: bool,
    /// The connection was found through the rendezvous server.
    pub rendezvous: bool,
    /// The share of video packets the network lost on the way here, in percent, as of
    /// the last second (before they were asked for again).
    pub loss_percent: f32,
    /// Times the picture broke (packets lost) and waited for a keyframe.
    pub freezes: u64,
}

/// One connection to a node, for one channel.
struct Watcher {
    joined: Joined,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    /// Tell the host we left. Not when the connection dropped: that would give up the
    /// seat we are about to reclaim.
    leave_on_drop: bool,
}

impl Watcher {
    /// Joins the node behind `route` and `code` for the channel `target` names.
    /// `on_event` runs on the session thread; the connection ends with
    /// [`WatchEvent::Ended`] and is not retried here. A host on another network (or
    /// reached through a rendezvous server or a friend) gets full ICE: the viewer learns
    /// its address on the internet from one of `stun_servers` and takes a relayed
    /// address, on the rendezvous server's relay or on `friend_relay`. `relay_only`
    /// offers nothing but the relayed address (testing a relay).
    #[allow(clippy::too_many_arguments)]
    fn connect_with(
        route: &Route,
        code: &JoinCode,
        target: &ChannelTarget,
        viewer_name: &str,
        session_token: Option<&str>,
        stun_servers: &[String],
        relay_only: bool,
        friend_relay: Option<&RelayConfig>,
        stats: Arc<Mutex<WatchStats>>,
        keyframe_wanted: Arc<AtomicBool>,
        on_event: impl FnMut(WatchEvent) + Send + 'static,
    ) -> Result<Self, SignalError> {
        let signal_timeout = match route {
            Route::Direct(_) => Duration::from_secs(3),
            Route::Udp(..) => Duration::from_secs(4),
            Route::Rendezvous(_) => Duration::from_secs(12),
            // Two hops, each over whatever the friend has.
            Route::Via(_) => Duration::from_secs(8),
        };
        let (info, clock) = route.info(
            code,
            target.channel,
            target.streamer.as_deref(),
            signal_timeout,
        )?;
        if info.version != PROTOCOL_VERSION {
            return Err(SignalError::Refused(Refusal {
                reason: RefusalReason::TooOld,
                message: "This host runs a different version of Anchor Watch. Update both apps to the same version.".into(),
            }));
        }
        let fail = |e: &dyn std::fmt::Display| SignalError::Protocol(e.to_string());
        let local_ip = match route {
            Route::Direct(address) | Route::Udp(_, address) => rtc::route_to(*address)
                .ok_or_else(|| SignalError::Unreachable("no network route to the host".into()))?,
            Route::Rendezvous(_) | Route::Via(_) => rtc::host_ip(),
        };
        let socket = UdpSocket::bind((local_ip, 0)).map_err(|e| fail(&e))?;
        let local = socket.local_addr().map_err(|e| fail(&e))?;

        // Stats every second: the loss figure is what tells a viewer its relay is poor.
        let mut rtc = rtc::config()
            .set_stats_interval(Some(Duration::from_secs(1)))
            .build(Instant::now());
        // Through the rendezvous server: a relayed address too, for when no direct path
        // works, if the server has a relay.
        let relay = match route {
            Route::Rendezvous(r) => r
                .relay(code)
                .and_then(|c| RelayConfig::resolve(&c))
                .and_then(
                    |c| match RelayLink::allocate(&socket, &c, Duration::from_secs(3)) {
                        Ok(link) => Some(link),
                        Err(e) => {
                            eprintln!("watch: relay: {e:#}");
                            None
                        }
                    },
                ),
            // Straight to a host on another network, or through a friend: a friend's
            // relay, when the app holds credentials for one (`relay_only` takes it on the
            // LAN too, for testing).
            // Not when the relay is the host's own: a way to the host through the host
            // adds nothing, and takes one of its relay's places.
            Route::Direct(_) | Route::Udp(..) | Route::Via(_) => friend_relay
                .filter(|_| beyond_our_network(route) || relay_only)
                .filter(|c| relay_only || !leads_to(route, c.server.ip()))
                .and_then(
                    |c| match RelayLink::allocate(&socket, c, Duration::from_secs(3)) {
                        Ok(link) => Some(link),
                        Err(e) => {
                            eprintln!("watch: relay: {e:#}");
                            None
                        }
                    },
                ),
        };
        if let Some(relayed) = relay.as_ref().and_then(|l| l.relayed())
            && let Ok(c) = Candidate::relayed(relayed, local, "udp")
        {
            rtc.add_local_candidate(c);
        }
        let relay_only = relay_only && relay.is_some();
        if !relay_only {
            rtc.add_local_candidate(Candidate::host(local, "udp").map_err(|e| fail(&e))?);
        }
        // A host on another network may be behind its own router: offer our address on
        // the internet too, so the host's checks can reach us (and open our router to it).
        if beyond_our_network(route)
            && !relay_only
            && let Some(mapped) = reflexive(&socket, stun_servers)
            && mapped != local
            && let Ok(c) = Candidate::server_reflexive(mapped, local, "udp")
        {
            rtc.add_local_candidate(c);
        }
        let mut api = rtc.sdp_api();
        let video_mid = api.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        let audio_mids: Vec<Mid> = info
            .state
            .tracks
            .iter()
            .map(|_| api.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None))
            .collect();
        api.add_channel(CONTROL_CHANNEL.into());
        let (offer, pending) = api.apply().ok_or_else(|| fail(&"nothing to offer"))?;
        let offer_sdp = offer.to_sdp_string();

        let response = route.join(
            &JoinRequest {
                version: PROTOCOL_VERSION,
                code: code.compact(),
                viewer_name: viewer_name.into(),
                offer: serde_json::to_value(&offer).map_err(|e| fail(&e))?,
                session_token: session_token.map(str::to_string),
                channel: target.channel,
                streamer: target.streamer.clone(),
                dedicated: target.dedicated,
                node: target.node.clone(),
                token: target.token.clone(),
            },
            signal_timeout.max(Duration::from_secs(8)),
        )?;
        let answer: SdpAnswer = serde_json::from_value(response.answer).map_err(|e| fail(&e))?;
        let answer_sdp = answer.to_sdp_string();
        if beyond_our_network(route) {
            eprintln!(
                "watch: joining by {}: we offer {}; the host offers {}",
                route.describe(),
                crate::route::candidate_list(&offer_sdp),
                crate::route::candidate_list(&answer_sdp)
            );
        }
        let same_machine = answer_is_from_this_pc(&answer_sdp);
        // The host's checks may reach our relayed address first: let its addresses in.
        let mut relay = relay;
        if let Some(link) = relay.as_mut() {
            for ip in crate::route::candidate_ips(&answer_sdp) {
                link.permit(ip, Instant::now());
            }
        }
        rtc.sdp_api()
            .accept_answer(pending, answer)
            .map_err(|e| fail(&e))?;

        stats.lock().unwrap().rendezvous = matches!(route, Route::Rendezvous(_));
        let joined = Joined {
            viewer_id: response.viewer_id,
            route: route.clone(),
            code: *code,
            state: response.state,
            same_machine,
            clock,
            session_token: response.session_token,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel::<Datagram>();
        let reader = rtc::spawn_reader(
            socket.try_clone().map_err(|e| fail(&e))?,
            stop.clone(),
            "rtc viewer reader",
            move |d| tx.send(d).is_ok(),
        )
        .map_err(|e| fail(&e))?;
        let session = {
            let mut session = Session {
                rtc,
                socket,
                local,
                relay,
                video_mid,
                audio_mids,
                clock,
                waiting_for_keyframe: true,
                last_keyframe_request: None,
                keyframe_wanted,
                stats: stats.clone(),
                started: Instant::now(),
                connected_at: None,
                last_media: None,
                host_restarting: false,
                heard: Vec::new(),
            };
            let stop = stop.clone();
            let mut on_event = on_event;
            thread::Builder::new()
                .name("rtc viewer".into())
                .spawn(move || session.run(&rx, &stop, &mut on_event))
                .map_err(|e| fail(&e))?
        };
        Ok(Self {
            joined,
            stop,
            threads: vec![session, reader],
            leave_on_drop: true,
        })
    }

    /// Stops this connection without telling the host, which keeps the seat for us.
    fn abandon(mut self) {
        self.leave_on_drop = false;
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        // Lets the host drop us at once instead of waiting for the connection to time out.
        if self.leave_on_drop {
            self.joined.route.leave(
                &self.joined.code,
                self.joined.viewer_id,
                &self.joined.session_token,
            );
        }
    }
}

struct Session {
    rtc: Rtc,
    socket: UdpSocket,
    local: SocketAddr,
    /// The allocation on a relay (the rendezvous server's, or a friend's), if any.
    relay: Option<RelayLink>,
    video_mid: Mid,
    audio_mids: Vec<Mid>,
    clock: ClockSample,
    waiting_for_keyframe: bool,
    last_keyframe_request: Option<Instant>,
    /// Set by the app (`WatchSession::request_keyframe`), e.g. to jump back to live.
    keyframe_wanted: Arc<AtomicBool>,
    stats: Arc<Mutex<WatchStats>>,
    started: Instant,
    connected_at: Option<Instant>,
    last_media: Option<Instant>,
    /// The host said its video is restarting; allow a longer pause.
    host_restarting: bool,
    /// Where packets came from before the connection was made (a few), for the console
    /// line when it is not made.
    heard: Vec<SocketAddr>,
}

impl Drop for Session {
    /// Gives the relay allocation back, so the relay's seat is free at once rather
    /// than when the allocation runs out.
    fn drop(&mut self) {
        if let Some(link) = self.relay.as_mut()
            && let Some(close) = link.close(Instant::now())
        {
            let _ = self.socket.send_to(&close, link.server());
        }
    }
}

impl Session {
    fn run(
        &mut self,
        rx: &mpsc::Receiver<Datagram>,
        stop: &AtomicBool,
        on_event: &mut impl FnMut(WatchEvent),
    ) {
        while !stop.load(Ordering::Relaxed) {
            // Run str0m until it wants input.
            let timeout = loop {
                match self.rtc.poll_output() {
                    Ok(Output::Timeout(t)) => break t,
                    Ok(Output::Transmit(t)) => self.transmit(t.source, &t.contents, t.destination),
                    Ok(Output::Event(e)) => {
                        if let Some(reason) = self.on_event(e, on_event) {
                            on_event(WatchEvent::Ended(reason));
                            return;
                        }
                    }
                    Err(e) => {
                        eprintln!("watch: {e}");
                        on_event(WatchEvent::Ended(EndReason::Lost));
                        return;
                    }
                }
            };
            if !self.rtc.is_alive() || self.silent_too_long() {
                if self.connected_at.is_none() {
                    // Which side's packets got through says which router is in the way.
                    eprintln!(
                        "watch: no connection to the host after {} s; packets arrived from: {}",
                        self.started.elapsed().as_secs(),
                        if self.heard.is_empty() {
                            "nowhere".to_string()
                        } else {
                            self.heard
                                .iter()
                                .map(|a| a.to_string())
                                .collect::<Vec<_>>()
                                .join(", ")
                        }
                    );
                }
                on_event(WatchEvent::Ended(EndReason::Lost));
                return;
            }

            let wait = timeout
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(100));
            let received = match rx.recv_timeout(wait) {
                Ok(d) => Some(d),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => {
                    on_event(WatchEvent::Ended(EndReason::Lost));
                    return;
                }
            };
            self.poll_relay();
            // From the relay server: data the host sent to our relayed address.
            let received = match received {
                Some(d) if self.relay.as_ref().is_some_and(|r| r.server() == d.source) => {
                    let relay = self.relay.as_mut().expect("just checked");
                    let relayed = relay.relayed();
                    let mut direct = None;
                    match (relay.receive(&d.contents, d.at), relayed) {
                        (FromRelay::Data { peer, data }, Some(relayed)) => {
                            if let Ok(contents) = data.as_slice().try_into()
                                && let Err(e) = self.rtc.handle_input(Input::Receive(
                                    d.at,
                                    Receive {
                                        proto: Protocol::Udp,
                                        source: peer,
                                        destination: relayed,
                                        contents,
                                    },
                                ))
                            {
                                eprintln!("watch: {e}");
                            }
                        }
                        (FromRelay::Failed(why), _) => {
                            eprintln!("watch: relay: {why}");
                            self.relay = None;
                        }
                        // Not the relay client's. When the host is also our relay (a
                        // friend who helps friends connect, and streams), its relay and
                        // its stream share one address: this is the host itself
                        // answering, straight to us, and must not be dropped.
                        (FromRelay::Nothing, _) => direct = Some(d),
                        _ => {}
                    }
                    match direct.take() {
                        Some(d) => Some(d),
                        None => continue,
                    }
                }
                other => other,
            };
            if let Some(d) = &received
                && self.connected_at.is_none()
                && self.heard.len() < 6
                && !self.heard.contains(&d.source)
            {
                self.heard.push(d.source);
            }
            let result = match &received {
                Some(d) => match d.contents.as_slice().try_into() {
                    Ok(contents) => self.rtc.handle_input(Input::Receive(
                        d.at,
                        Receive {
                            proto: Protocol::Udp,
                            source: d.source,
                            destination: self.local,
                            contents,
                        },
                    )),
                    // Not STUN, DTLS or RTP: ignore it.
                    Err(_) => continue,
                },
                None => self.rtc.handle_input(Input::Timeout(Instant::now())),
            };
            if let Err(e) = result {
                eprintln!("watch: {e}");
            }
            if self.keyframe_wanted.load(Ordering::Relaxed) && self.request_keyframe() {
                self.keyframe_wanted.store(false, Ordering::Relaxed);
            }
        }
    }

    /// Sends what str0m wants sent from `source`: through the relay when that is our
    /// relayed address. Media (not checks) shows the path in use.
    fn transmit(&mut self, source: SocketAddr, contents: &[u8], destination: SocketAddr) {
        let via_relay = match self.relay.as_mut() {
            Some(relay) if relay.relayed() == Some(source) => {
                if let Some(wrapped) = relay.wrap(destination, contents, Instant::now()) {
                    let _ = self.socket.send_to(&wrapped, relay.server());
                }
                true
            }
            _ => {
                let _ = self.socket.send_to(contents, destination);
                false
            }
        };
        if !aw_turn::message::is_stun(contents) {
            self.stats.lock().unwrap().relayed = via_relay;
        }
    }

    /// Sends the relay what keeps the allocation and permissions alive. A link whose
    /// allocation was lost is dropped: this connection goes on without it (and ends if
    /// it depended on it), and the next join makes a fresh one.
    fn poll_relay(&mut self) {
        let Some(relay) = self.relay.as_mut() else {
            return;
        };
        while let Some(out) = relay.poll(Instant::now()) {
            let _ = self.socket.send_to(&out, relay.server());
        }
        if let Some(why) = relay.failed() {
            eprintln!("watch: relay: {why}");
            self.relay = None;
        }
    }

    fn silent_too_long(&self) -> bool {
        let Some(connected) = self.connected_at else {
            return self.started.elapsed() > CONNECT_LIMIT;
        };
        let limit = if self.host_restarting {
            RESTART_SILENCE_LIMIT
        } else {
            MEDIA_SILENCE_LIMIT
        };
        self.last_media.unwrap_or(connected).elapsed() > limit
    }

    /// Returns why the session ended, if this event ends it.
    fn on_event(
        &mut self,
        event: Event,
        on_event: &mut impl FnMut(WatchEvent),
    ) -> Option<EndReason> {
        match event {
            Event::Connected => {
                if !self.heard.is_empty() {
                    eprintln!(
                        "watch: connected after {} ms",
                        self.started.elapsed().as_millis()
                    );
                }
                self.connected_at = Some(Instant::now());
                on_event(WatchEvent::Connected);
            }
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                return Some(EndReason::Lost);
            }
            Event::MediaData(data) => self.on_media(data, on_event),
            Event::MediaIngressStats(s) if s.mid == self.video_mid => {
                if let Some(loss) = s.loss {
                    self.stats.lock().unwrap().loss_percent = loss * 100.0;
                }
            }
            Event::ChannelData(c) => match serde_json::from_slice::<Control>(&c.data) {
                Ok(Control::State { state }) => {
                    self.host_restarting = state.video.is_none();
                    on_event(WatchEvent::State(state));
                }
                Ok(Control::Ended) => return Some(EndReason::HostEnded),
                Ok(Control::Moved) => return Some(EndReason::Moved),
                Err(e) => eprintln!("watch: unreadable control message: {e}"),
            },
            _ => {}
        }
        None
    }

    fn on_media(&mut self, data: MediaData, on_event: &mut impl FnMut(WatchEvent)) {
        self.last_media = Some(Instant::now());
        let captured_ms = data
            .ext_vals
            .abs_capture_time
            .as_ref()
            .map(|t| epoch_ms(t.capture_time) + self.clock.host_to_local_ms);
        if data.mid == self.video_mid {
            let keyframe = data.is_keyframe();
            if !data.contiguous && !self.waiting_for_keyframe {
                self.waiting_for_keyframe = true;
                self.stats.lock().unwrap().freezes += 1;
            }
            if self.waiting_for_keyframe && !keyframe {
                self.stats.lock().unwrap().frames_skipped += 1;
                self.request_keyframe();
                return;
            }
            self.waiting_for_keyframe = false;
            {
                let mut s = self.stats.lock().unwrap();
                s.video_frames += 1;
                s.keyframes += keyframe as u64;
            }
            on_event(WatchEvent::Video {
                data: data.data.to_vec(),
                keyframe,
                captured_ms,
            });
        } else if let Some(track) = self.audio_mids.iter().position(|m| *m == data.mid) {
            if let Some(count) = self.stats.lock().unwrap().audio_packets.get_mut(track) {
                *count += 1;
            }
            on_event(WatchEvent::Audio {
                track,
                data: data.data.to_vec(),
                captured_ms,
                rtp_time: data.time.rebase(Frequency::FORTY_EIGHT_KHZ).numer(),
            });
        }
    }

    /// Asks the host for a keyframe, at most once per `KEYFRAME_RETRY`. True if asked.
    fn request_keyframe(&mut self) -> bool {
        if self
            .last_keyframe_request
            .is_some_and(|t| t.elapsed() < KEYFRAME_RETRY)
        {
            return false;
        }
        let Some(mut writer) = self.rtc.writer(self.video_mid) else {
            return false;
        };
        if writer
            .request_keyframe(None, KeyframeRequestKind::Pli)
            .is_err()
        {
            return false;
        }
        self.last_keyframe_request = Some(Instant::now());
        self.stats.lock().unwrap().keyframe_requests += 1;
        true
    }
}

/// Where and how to (re)join.
pub struct WatchConfig {
    pub route: Route,
    pub code: JoinCode,
    pub viewer_name: String,
    /// For a host on another network: where to learn our address on the internet.
    pub stun_servers: Vec<String>,
    /// Offer only a relayed address, when a relay gives one (for testing a relay).
    pub relay_only: bool,
    /// A friend's relay to take a relayed address on, for a host on another network
    /// (or reached through a friend), when the app holds credentials for one.
    pub relay: Option<RelayConfig>,
    /// Which channel, and how.
    pub target: ChannelTarget,
    /// Asked before every rejoin which node to get the channel from now (its route and
    /// code): a relay that left or got poor is not asked again. None from it keeps the
    /// route, code and target of the last try.
    pub reroute: Reroute,
}

/// See [`WatchConfig::reroute`]. Gets the route and code last used; gives the next
/// route, code and target (a relay is asked for its streamer's channel, say).
pub type Reroute =
    Box<dyn FnMut(&Route, &JoinCode) -> Option<(Route, JoinCode, ChannelTarget)> + Send>;

type Sink = Arc<Mutex<Box<dyn FnMut(WatchEvent) + Send>>>;

/// Watching one stream, reconnecting whenever the connection drops.
pub struct WatchSession {
    /// From the first connection.
    pub joined: Joined,
    stop: Arc<AtomicBool>,
    supervisor: Option<JoinHandle<()>>,
    stats: Arc<Mutex<WatchStats>>,
    keyframe_wanted: Arc<AtomicBool>,
    /// For [`Self::mover`]: the supervisor's own word that a connection ended, and the
    /// mark that says this one is left on purpose.
    ended_tx: mpsc::Sender<EndReason>,
    leaving: Arc<AtomicBool>,
}

impl WatchSession {
    /// Something to call to leave the node the stream comes from now and join again at
    /// once, wherever [`WatchConfig::reroute`] says: for moving to a nearer node while
    /// nothing is wrong with this one. The node left is told, so its seat is free.
    pub fn mover(&self) -> impl Fn() + Send + Sync + 'static {
        let (ended, leaving) = (Mutex::new(self.ended_tx.clone()), self.leaving.clone());
        move || {
            leaving.store(true, Ordering::Relaxed);
            let _ = ended.lock().unwrap().send(EndReason::Moved);
        }
    }

    /// Joins once and returns why if that fails (wrong code, host unreachable), so the
    /// viewer hears at once. After that, drops are retried in the background until the
    /// session is dropped. `on_event` gets every event from every connection, plus
    /// [`WatchEvent::Reconnecting`]; [`WatchEvent::Ended`] comes only for good.
    pub fn start(
        config: WatchConfig,
        on_event: impl FnMut(WatchEvent) + Send + 'static,
    ) -> Result<Self, SignalError> {
        let sink: Sink = Arc::new(Mutex::new(Box::new(on_event)));
        let stats = Arc::new(Mutex::new(WatchStats::default()));
        let (ended_tx, ended_rx) = mpsc::channel();
        let media_up = Arc::new(AtomicBool::new(false));
        let keyframe_wanted = Arc::new(AtomicBool::new(false));
        let first = Watcher::connect_with(
            &config.route,
            &config.code,
            &config.target,
            &config.viewer_name,
            None,
            &config.stun_servers,
            config.relay_only,
            config.relay.as_ref(),
            stats.clone(),
            keyframe_wanted.clone(),
            forward(&sink, &ended_tx, &media_up),
        )?;
        let joined = first.joined.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let leaving = Arc::new(AtomicBool::new(false));
        let mover = ended_tx.clone();
        let supervisor = {
            let mut supervisor = Supervisor {
                config,
                sink,
                leaving: leaving.clone(),
                ended_tx,
                ended_rx,
                media_up,
                stats: stats.clone(),
                stop: stop.clone(),
                token: joined.session_token.clone(),
                keyframe_wanted: keyframe_wanted.clone(),
            };
            thread::Builder::new()
                .name("watch supervisor".into())
                .spawn(move || supervisor.run(first))
                .map_err(|e| SignalError::Protocol(e.to_string()))?
        };
        Ok(Self {
            joined,
            stop,
            supervisor: Some(supervisor),
            stats,
            keyframe_wanted,
            ended_tx: mover,
            leaving,
        })
    }

    pub fn stats(&self) -> WatchStats {
        *self.stats.lock().unwrap()
    }

    /// Asks the host for a keyframe as soon as the connection allows, so playback can
    /// start afresh from the next picture (jumping back to live after a rewind).
    pub fn request_keyframe(&self) {
        self.keyframe_wanted.store(true, Ordering::Relaxed);
    }

    /// Does what [`Self::request_keyframe`] does, for code that cannot hold the session.
    pub fn keyframe_requester(&self) -> impl Fn() + Send + Sync + 'static {
        let wanted = self.keyframe_wanted.clone();
        move || wanted.store(true, Ordering::Relaxed)
    }

    /// The flag behind [`Self::request_keyframe`]: setting it asks upstream for a
    /// keyframe. A relay hands it to its own viewers' sessions.
    pub fn keyframe_flag(&self) -> Arc<AtomicBool> {
        self.keyframe_wanted.clone()
    }
}

impl Drop for WatchSession {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.supervisor.take() {
            let _ = t.join();
        }
    }
}

/// Passes a connection's events on, except its end, which goes to the supervisor.
fn forward(
    sink: &Sink,
    ended: &mpsc::Sender<EndReason>,
    media_up: &Arc<AtomicBool>,
) -> impl FnMut(WatchEvent) + Send + 'static {
    let (sink, ended, media_up) = (sink.clone(), ended.clone(), media_up.clone());
    move |event| match event {
        WatchEvent::Ended(reason) => {
            let _ = ended.send(reason);
        }
        event => {
            // Media, not the connection: a host that connects but sends nothing is not
            // back, and rejoining it over and over should slow down like any other
            // failed attempt.
            if matches!(event, WatchEvent::Video { .. } | WatchEvent::Audio { .. }) {
                media_up.store(true, Ordering::Relaxed);
            }
            (sink.lock().unwrap())(event);
        }
    }
}

struct Supervisor {
    config: WatchConfig,
    sink: Sink,
    ended_tx: mpsc::Sender<EndReason>,
    ended_rx: mpsc::Receiver<EndReason>,
    /// Set once a connection got as far as media; a drop after that starts the backoff
    /// from the beginning again.
    media_up: Arc<AtomicBool>,
    stats: Arc<Mutex<WatchStats>>,
    stop: Arc<AtomicBool>,
    token: String,
    keyframe_wanted: Arc<AtomicBool>,
    /// The connection is being left on purpose ([`WatchSession::mover`]).
    leaving: Arc<AtomicBool>,
}

impl Supervisor {
    fn emit(&self, event: WatchEvent) {
        (self.sink.lock().unwrap())(event);
    }

    fn run(&mut self, first: Watcher) {
        let mut current = Some(first);
        let mut attempt = 0u32;
        // Connections that were joined and never carried anything, while none ever has.
        let mut ever_up = false;
        let mut never = 0u32;
        loop {
            let reason = loop {
                if self.stop.load(Ordering::Relaxed) {
                    // Dropping the connection tells the host we left.
                    return;
                }
                match self.ended_rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(reason) => break reason,
                    Err(_) => continue,
                }
            };
            // The host said it is moving: it is at its new address by now.
            let at_once = reason == EndReason::Moved;
            if !matches!(reason, EndReason::Lost | EndReason::Moved) {
                drop(current.take());
                self.emit(WatchEvent::Ended(reason));
                return;
            }
            let leaving = self.leaving.swap(false, Ordering::Relaxed);
            if let Some(dropped) = current.take() {
                // Left for a nearer node: the one left is told, and its seat is free.
                // Otherwise it is not, and keeps the seat for when we are back.
                if leaving {
                    drop(dropped);
                } else {
                    dropped.abandon();
                }
            }
            let was_up = self.media_up.swap(false, Ordering::Relaxed);
            ever_up |= was_up;
            if !ever_up && reason == EndReason::Lost {
                never += 1;
                if never >= NO_PATH_TRIES {
                    eprintln!("watch: joined {never} times and never connected; giving up");
                    self.emit(WatchEvent::Ended(EndReason::NoPath));
                    return;
                }
            }
            if was_up || at_once {
                attempt = 0;
            }
            match self.rejoin(&mut attempt, at_once) {
                Some(next) => {
                    self.token = next.joined.session_token.clone();
                    self.stats.lock().unwrap().reconnects += 1;
                    // The connection given up on may have said it ended on its way out.
                    while self.ended_rx.try_recv().is_ok() {}
                    current = Some(next);
                }
                None => return,
            }
        }
    }

    /// Tries until a new connection is made, the viewer leaves (None), or the host
    /// refuses for good (None, after telling the app why). `at_once` skips the first
    /// wait (the host moved: no point waiting).
    fn rejoin(&mut self, attempt: &mut u32, at_once: bool) -> Option<Watcher> {
        let mut now = at_once;
        // Answers of "no room here" in a row. Someone answered, so the group is there and
        // only the places are taken: when the node that passed the channel on has just
        // gone, the streamer's place stays taken for a few seconds until it notices, and
        // a long wait then is seconds without a picture for nothing.
        let mut no_room = 0u32;
        loop {
            *attempt += 1;
            let wait = if std::mem::take(&mut now) {
                Duration::ZERO
            } else {
                let usual = BACKOFF[(*attempt as usize - 1).min(BACKOFF.len() - 1)];
                if (1..=NO_ROOM_QUICK_TRIES).contains(&no_room) { usual.min(NO_ROOM_WAIT) } else { usual }
            };
            self.emit(WatchEvent::Reconnecting {
                attempt: *attempt,
                retry_in: wait,
            });
            let until = Instant::now() + wait;
            while Instant::now() < until {
                if self.stop.load(Ordering::Relaxed) {
                    return None;
                }
                thread::sleep(Duration::from_millis(50));
            }
            if let Some((route, code, target)) =
                (self.config.reroute)(&self.config.route, &self.config.code)
            {
                self.config.route = route;
                self.config.code = code;
                self.config.target = target;
            }
            let result = Watcher::connect_with(
                &self.config.route,
                &self.config.code,
                &self.config.target,
                &self.config.viewer_name,
                Some(&self.token),
                &self.config.stun_servers,
                self.config.relay_only,
                self.config.relay.as_ref(),
                self.stats.clone(),
                self.keyframe_wanted.clone(),
                forward(&self.sink, &self.ended_tx, &self.media_up),
            );
            match result {
                Ok(watcher) => return Some(watcher),
                // The channel is over, or the two copies of the app cannot talk: for good.
                Err(SignalError::Refused(r))
                    if matches!(r.reason, RefusalReason::Ended | RefusalReason::TooOld) =>
                {
                    let message = match r.reason {
                        RefusalReason::Ended => "The host ended the stream.".to_string(),
                        _ => r.message,
                    };
                    self.emit(WatchEvent::Ended(EndReason::Refused(message)));
                    return None;
                }
                // Another node may have the channel: choose again next time.
                Err(SignalError::Refused(r)) => {
                    eprintln!("watch: refused ({}); choosing again", r.message);
                    if r.reason == RefusalReason::Full {
                        no_room += 1;
                        continue;
                    }
                }
                // Nothing answers there now: the next try may find it back, or another way.
                Err(SignalError::Unreachable(_)) => {}
                Err(SignalError::Protocol(e)) => eprintln!("watch: rejoining failed: {e}"),
            }
            no_room = 0;
        }
    }
}

/// Whether the host runs on this PC: its answer offers its media socket's own address
/// (a "host" candidate), and a socket here is bound to exactly that address and port.
/// A host elsewhere whose home network happens to use the same private address as ours
/// (192.168.1.10 is common) does not pass: nothing here holds its port.
pub(crate) fn answer_is_from_this_pc(answer_sdp: &str) -> bool {
    answer_sdp
        .lines()
        .filter(|l| l.starts_with("a=candidate:") && l.contains(" typ host"))
        .filter_map(|l| {
            let mut fields = l.split_whitespace().skip(4);
            let ip: IpAddr = fields.next()?.parse().ok()?;
            let port: u16 = fields.next()?.parse().ok()?;
            Some(SocketAddr::new(ip, port))
        })
        .any(is_bound_here)
}

/// Whether the host is reached across the internet, where both sides are likely behind
/// routers: through the rendezvous server, or at an address that is not on our network.
fn beyond_our_network(route: &Route) -> bool {
    match route {
        Route::Rendezvous(_) | Route::Via(_) => true,
        Route::Direct(a) | Route::Udp(_, a) => !crate::nat::is_local_network(a.ip()),
    }
}

/// Whether `route` goes straight to a host at `ip`.
fn leads_to(route: &Route, ip: std::net::IpAddr) -> bool {
    matches!(route, Route::Direct(a) | Route::Udp(_, a) if a.ip() == ip)
}

/// True when a socket on this PC holds `address`: trying to open another on it fails
/// with "in use". Loopback addresses can only ever be this PC's.
fn is_bound_here(address: SocketAddr) -> bool {
    address.ip().is_loopback()
        || matches!(UdpSocket::bind(address), Err(e) if e.kind() == std::io::ErrorKind::AddrInUse)
}

/// Our socket's address on the internet, from the first STUN server that answers.
fn reflexive(socket: &UdpSocket, servers: &[String]) -> Option<SocketAddr> {
    use std::net::ToSocketAddrs;
    let local = socket.local_addr().ok()?;
    let found = servers.iter().find_map(|server| {
        let address = server
            .to_socket_addrs()
            .ok()?
            .find(|a| a.is_ipv4() == local.is_ipv4())?;
        stun::binding(socket, address, Duration::from_millis(800)).ok()
    });
    // The session's reader takes over the socket: no timeout left behind.
    let _ = socket.set_read_timeout(None);
    found
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    fn answer_offering(address: &str) -> String {
        format!(
            "v=0\r\na=candidate:1 1 udp 2130706431 {} {} typ host\r\n",
            address.rsplit_once(':').unwrap().0,
            address.rsplit_once(':').unwrap().1
        )
    }

    #[test]
    fn the_host_is_on_this_pc_only_when_its_media_socket_is_open_here() {
        let lan = rtc::host_ip();
        let ours = UdpSocket::bind((lan, 0)).unwrap();
        let held = ours.local_addr().unwrap();
        assert!(answer_is_from_this_pc(&answer_offering(&held.to_string())));

        // Our address with a port nothing here holds: a host elsewhere whose home
        // network uses the same private address as ours.
        let free = UdpSocket::bind((lan, 0)).unwrap().local_addr().unwrap();
        assert!(!answer_is_from_this_pc(&answer_offering(&free.to_string())));
        // An address that is not ours at all.
        assert!(!answer_is_from_this_pc(&answer_offering(
            "203.0.113.9:50000"
        )));
        // Loopback is always this PC.
        assert!(answer_is_from_this_pc(&answer_offering("127.0.0.1:50000")));
        // Only "host" candidates count; a relayed one with our address does not.
        let relayed = format!(
            "a=candidate:1 1 udp 1 {} {} typ relay raddr 0.0.0.0 rport 0\r\n",
            held.ip(),
            held.port()
        );
        assert!(!answer_is_from_this_pc(&relayed));
        assert!(!answer_is_from_this_pc(""));
    }

    #[test]
    fn only_media_counts_as_the_stream_being_back() {
        let sink: Sink = Arc::new(Mutex::new(Box::new(|_| {})));
        let (ended_tx, ended_rx) = mpsc::channel();
        let media_up = Arc::new(AtomicBool::new(false));
        let mut forward = forward(&sink, &ended_tx, &media_up);

        forward(WatchEvent::Connected);
        assert!(
            !media_up.load(Ordering::Relaxed),
            "a host that connects but sends nothing is not back"
        );
        forward(WatchEvent::Audio {
            track: 0,
            data: vec![0xf8],
            captured_ms: None,
            rtp_time: 0,
        });
        assert!(media_up.load(Ordering::Relaxed));

        media_up.store(false, Ordering::Relaxed);
        forward(WatchEvent::Video {
            data: vec![0, 0, 0, 1],
            keyframe: true,
            captured_ms: None,
        });
        assert!(media_up.load(Ordering::Relaxed));

        // The end goes to the supervisor, not the app.
        forward(WatchEvent::Ended(EndReason::Lost));
        assert_eq!(ended_rx.try_recv().ok(), Some(EndReason::Lost));
    }
}
