//! The WebRTC side of a node that streams: one str0m session per viewer, all on one UDP
//! socket.
//!
//! A reader thread feeds datagrams into the same channel as media and commands, so the
//! session thread reacts at once to both instead of polling the socket with a short
//! timeout.
//!
//! Every session watches one channel, a number the caller chooses: a node's own channels
//! go by their number, channels it passes on for others by numbers from
//! `aw_proto::node::RELAY_KEY_BASE`. Media, control messages, keyframe requests and
//! endings are per channel.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result};
use aw_proto::{CONTROL_CHANNEL, Control, Refusal, RefusalReason};
use serde::Serialize;
use str0m::change::{SdpAnswer, SdpOffer};
use str0m::channel::ChannelId;
use str0m::media::{Frequency, MediaKind, MediaTime, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::rtp::AbsCaptureTime;
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};

use std::cell::RefCell;

use crate::nat::stun;
use crate::relay::{FromRelay, RelayConfig, RelayLink};
use crate::rtc::{self, Datagram, H264_PROFILE_HIGH};
use crate::udpsig::UdpSignal;
use aw_turn::embedded;

/// How often the host asks the STUN server where the internet sees its media socket.
/// Also keeps the router's mapping for it alive.
const REFLEXIVE_EVERY: Duration = Duration::from_secs(20);

/// A connected viewer sends feedback many times a second; one silent this long is gone
/// (a crash or a pulled cable). Much sooner than ICE consent, which takes over 20 s.
const VIEWER_SILENCE_LIMIT: Duration = Duration::from_secs(6);
/// A viewer that has not connected this long after joining never will.
const CONNECT_LIMIT: Duration = Duration::from_secs(15);
/// How long a dropped viewer's seat is held for it to rejoin with its session token:
/// its id, name and place in the viewer count survive a network hiccup.
/// Only a viewer that once connected gets this: one that never did gives up its seat
/// the moment it is given up on, so join requests that never connect cannot fill the
/// stream for two minutes at a time.
const SEAT_GRACE: Duration = Duration::from_secs(120);

/// One encoded picture for every viewer.
#[derive(Clone)]
pub struct VideoFrame {
    /// H.264 or HEVC, Annex B.
    pub data: Vec<u8>,
    pub keyframe: bool,
    /// When the picture was captured. None for a repeat of an unchanged screen, so the
    /// viewer's delay figure is not skewed by old pictures.
    pub captured: Option<SystemTime>,
}

/// One Opus packet for one track.
#[derive(Clone)]
pub struct AudioFrame {
    pub data: Vec<u8>,
    /// 48 kHz RTP timestamp.
    pub rtp_time: u64,
    pub captured: Option<SystemTime>,
}

/// Who is joining, for [`RtcHost::offer`].
#[derive(Debug, Clone, Default)]
pub struct Joining {
    /// The channel it watches.
    pub channel: u32,
    pub viewer_name: String,
    /// Its seat's token when it rejoins.
    pub session_token: Option<String>,
    /// It asked for a dedicated stream.
    pub dedicated: bool,
    /// Its node ID, if it said.
    pub node: Option<String>,
    /// It is not on our network (or came through the rendezvous server or a friend):
    /// run full ICE.
    pub full_ice: bool,
    /// How many seats its channel has here, if limited. Checked when the seat is taken,
    /// on the session thread, where joins arrive one at a time: two that arrive together
    /// cannot both get the last seat.
    pub limit: Option<ChannelLimit>,
}

/// How many viewers one channel may have on this node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelLimit {
    /// The channel is this node's own: at most this many viewers get it straight from
    /// here without having asked for a dedicated stream (those are not counted).
    Direct(u32),
    /// This node passes the channel on: at most this many viewers in all.
    Relay(u32),
}

enum Command {
    Datagram(Datagram),
    Offer {
        offer: SdpOffer,
        joining: Joining,
        reply: Sender<Result<Admitted, Refusal>>,
    },
    /// A viewer leaving, with its session token.
    Leave(u64, String),
    /// The host sends a viewer away (telling it so with this control message) and
    /// gives up its seat.
    Evict(u64, String),
    Video(u32, VideoFrame, Instant),
    Audio(u32, usize, AudioFrame),
    /// JSON text for the control channel of every viewer of a channel; the latest one
    /// per channel also goes to viewers whose control channel opens later.
    Control(u32, String),
    /// Send a channel's viewers this (`{"type":"ended"}`), give it a moment to arrive,
    /// then close their sessions and give up their seats.
    EndChannel(u32, String),
    /// The same for every channel, then stop.
    End(String),
    /// Use this media socket from now on (this PC's address changed).
    Rebind(UdpSocket),
    /// Use this IPv6 media socket from now on (None: none any more).
    Rebind6(Option<UdpSocket>),
    /// For tests: drop all media traffic for a while, like a Wi-Fi dropout.
    #[cfg(test)]
    Outage(Duration),
}

/// A viewer let in.
pub struct Admitted {
    pub viewer_id: u64,
    /// The viewer sends this back when it rejoins after a dropped connection.
    pub session_token: String,
    pub answer: SdpAnswer,
}

/// A cheap handle the capture threads use to hand media to the session thread.
#[derive(Clone)]
pub struct MediaSender {
    tx: Sender<Command>,
}

impl MediaSender {
    /// For the viewers of `channel`.
    pub fn video(&self, channel: u32, frame: VideoFrame) {
        let _ = self.tx.send(Command::Video(channel, frame, Instant::now()));
    }

    pub fn audio(&self, channel: u32, track: usize, frame: AudioFrame) {
        let _ = self.tx.send(Command::Audio(channel, track, frame));
    }
}

/// Each channel's "a viewer needs a keyframe" flag, set by the session thread and cleared
/// by whatever makes the channel's pictures (an encoder, or a relay asking upstream).
pub type Keyframes = Arc<Mutex<HashMap<u32, Arc<AtomicBool>>>>;

fn keyframe_flag(keyframes: &Keyframes, channel: u32) -> Arc<AtomicBool> {
    keyframes
        .lock()
        .unwrap()
        .entry(channel)
        .or_default()
        .clone()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewerStatus {
    pub id: u64,
    pub name: String,
    /// Receiving the stream. False while connecting, and while reconnecting.
    pub connected: bool,
    /// The connection dropped and the seat is held for the viewer to come back.
    pub reconnecting: bool,
    /// Since the viewer first joined, across reconnections.
    pub seconds: u64,
    pub frames_sent: u64,
    pub keyframe_requests: u64,
    /// How long since anything arrived from this viewer.
    pub quiet_ms: u64,
    /// The stream goes through the relay rather than straight to the viewer.
    pub relayed: bool,
    /// The channel it watches.
    pub channel: u32,
    /// It asked for a dedicated stream.
    pub dedicated: bool,
    /// Its node ID, if it said.
    pub node: Option<String>,
}

pub struct RtcHost {
    tx: Sender<Command>,
    keyframes: Keyframes,
    viewers: Arc<Mutex<Vec<ViewerStatus>>>,
    stop: Arc<AtomicBool>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    /// Stops the thread reading the current media socket.
    reader_stop: Mutex<Arc<AtomicBool>>,
    /// Stops the thread reading the current IPv6 media socket.
    reader6_stop: Mutex<Arc<AtomicBool>>,
    local: Mutex<SocketAddr>,
    /// The IPv6 media socket's address, when the PC has IPv6 on the internet.
    local6: Mutex<Option<SocketAddr>>,
    /// The media socket's address on the internet, when the router forwards it.
    public: Arc<Mutex<Option<SocketAddr>>>,
    stun_server: Arc<Mutex<Option<SocketAddr>>>,
    reflexive: Arc<Mutex<Option<SocketAddr>>>,
    /// When a STUN server last answered: the internet was there then.
    stun_heard: Arc<Mutex<Option<Instant>>>,
    relay: Arc<Mutex<RelayState>>,
    /// Signaling carried on the media socket (`udpsig`).
    udp: Arc<UdpSignal>,
    /// The media socket, for a relay run for friends to answer on.
    control: Mutex<UdpSocket>,
    /// The relay run for friends on the media socket, while "Help friends connect" is
    /// on and the router forwards its ports (`aw_turn::embedded`).
    relay_server: Arc<Mutex<Option<Arc<embedded::Relay>>>>,
}

/// The relay the host takes a relayed address on for viewers from other networks: the
/// rendezvous server's, or a friend's.
#[derive(Default)]
struct RelayState {
    config: Option<RelayConfig>,
    /// Bumped when `config` changes, so the session thread starts over with it.
    generation: u64,
    /// The relayed address, once allocated.
    relayed: Option<SocketAddr>,
    /// Offer only the relayed address (for testing the relay).
    only: bool,
}

impl RtcHost {
    /// Opens the media socket on `ip`, on `preferred_port` if it is free (one port
    /// number to forward by hand) and on any port otherwise. At most `max_viewers`
    /// sessions, over all channels.
    pub fn start(ip: IpAddr, preferred_port: u16, max_viewers: usize) -> Result<Self> {
        Self::start_dual(ip, None, preferred_port, max_viewers)
    }

    /// As [`RtcHost::start`], with a second media socket on `ip6` (this PC's IPv6
    /// address on the internet, say), on the same port where possible: viewers with
    /// IPv6 reach it there with no router in the way, and so do the group's requests.
    pub fn start_dual(
        ip: IpAddr,
        ip6: Option<IpAddr>,
        preferred_port: u16,
        max_viewers: usize,
    ) -> Result<Self> {
        let keyframes = Keyframes::default();
        let socket = UdpSocket::bind((ip, preferred_port))
            .or_else(|_| UdpSocket::bind((ip, 0)))
            .context("could not open the media socket")?;
        let local = socket.local_addr()?;
        let socket6 = ip6.and_then(|ip6| {
            UdpSocket::bind((ip6, local.port()))
                .or_else(|_| UdpSocket::bind((ip6, 0)))
                .map_err(|e| eprintln!("media: no IPv6 socket on {ip6}: {e}"))
                .ok()
        });
        let local6 = socket6.as_ref().and_then(|s| s.local_addr().ok());
        let public = Arc::new(Mutex::new(None));
        let stun_server = Arc::new(Mutex::new(None));
        let reflexive = Arc::new(Mutex::new(None));
        let stun_heard = Arc::new(Mutex::new(None));
        let relay = Arc::new(Mutex::new(RelayState::default()));
        let (tx, rx) = mpsc::channel();
        let viewers = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let reader_stop = Arc::new(AtomicBool::new(false));
        let udp = UdpSignal::new(socket.try_clone()?);
        udp.set_socket6(socket6.as_ref().and_then(|s| s.try_clone().ok()));

        let reader = {
            let tx = tx.clone();
            rtc::spawn_reader(
                socket.try_clone()?,
                reader_stop.clone(),
                "rtc host reader",
                move |d| tx.send(Command::Datagram(d)).is_ok(),
            )?
        };
        let reader6_stop = Arc::new(AtomicBool::new(false));
        let reader6 = match &socket6 {
            Some(s6) => {
                let tx = tx.clone();
                Some(rtc::spawn_reader(
                    s6.try_clone()?,
                    reader6_stop.clone(),
                    "rtc host reader v6",
                    move |d| tx.send(Command::Datagram(d)).is_ok(),
                )?)
            }
            None => None,
        };
        let control = socket.try_clone()?;
        let relay_server = Arc::new(Mutex::new(None));
        let session = {
            let (viewers, stop, public) = (viewers.clone(), stop.clone(), public.clone());
            let keyframes = keyframes.clone();
            let (stun_server, reflexive, relay) =
                (stun_server.clone(), reflexive.clone(), relay.clone());
            let stun_heard = stun_heard.clone();
            let udp = udp.clone();
            let relay_server = relay_server.clone();
            thread::Builder::new()
                .name("rtc host".into())
                .spawn(move || {
                    let mut host = Sessions {
                        net: Net {
                            socket,
                            socket6,
                            local6,
                            #[cfg(test)]
                            outage_until: None,
                            relay: RefCell::new(None),
                        },
                        udp,
                        relay,
                        relay_server,
                        relay_generation: 0,
                        relay_retry_at: None,
                        relay_backoff: RELAY_RETRY_MIN,
                        local,
                        local6,
                        public,
                        stun_server,
                        reflexive,
                        stun_heard,
                        stun_pending: None,
                        next_stun: Instant::now(),
                        keyframes,
                        max_viewers,
                        started: Instant::now(),
                        viewers: Vec::new(),
                        seats: Vec::new(),
                        next_id: 1,
                        latest_control: HashMap::new(),
                        closing: Vec::new(),
                        status: viewers,
                        published: Instant::now(),
                    };
                    host.run(rx, &stop);
                })?
        };
        let mut threads = vec![session, reader];
        threads.extend(reader6);
        Ok(Self {
            tx,
            keyframes,
            viewers,
            stop,
            threads: Mutex::new(threads),
            reader_stop: Mutex::new(reader_stop),
            reader6_stop: Mutex::new(reader6_stop),
            local: Mutex::new(local),
            local6: Mutex::new(local6),
            public,
            stun_server,
            reflexive,
            stun_heard,
            relay,
            udp,
            control: Mutex::new(control),
            relay_server,
        })
    }

    /// Runs a relay for friends: its control messages come in on the media socket,
    /// and peers reach its allocations at `pool`'s addresses. Until stopped, or the
    /// media socket moves.
    pub fn start_relay_server(
        &self,
        config: embedded::Config,
        pool: Vec<embedded::PoolPort>,
    ) -> std::io::Result<()> {
        let control = self.control.lock().unwrap().try_clone()?;
        let relay = embedded::Relay::start(config, control, pool)?;
        *self.relay_server.lock().unwrap() = Some(Arc::new(relay));
        Ok(())
    }

    pub fn stop_relay_server(&self) {
        // Stopping joins the relay's reader threads: not under the lock the media
        // thread takes for every datagram.
        let relay = self.relay_server.lock().unwrap().take();
        drop(relay);
    }

    /// The relay run for friends, while one runs.
    pub fn relay_server(&self) -> Option<Arc<embedded::Relay>> {
        self.relay_server.lock().unwrap().clone()
    }

    /// The media socket's address.
    pub fn local(&self) -> SocketAddr {
        *self.local.lock().unwrap()
    }

    /// The IPv6 media socket's address, when there is one.
    pub fn local6(&self) -> Option<SocketAddr> {
        *self.local6.lock().unwrap()
    }

    /// Moves the IPv6 media socket to `ip6` (None: closes it), after this PC's IPv6
    /// address changed or went. Viewers on it drop and rejoin, as on [`RtcHost::rebind`].
    pub fn rebind6(&self, ip6: Option<IpAddr>) -> Result<Option<SocketAddr>> {
        if self.local6().map(|a| a.ip()) == ip6 {
            return Ok(self.local6());
        }
        let port = self.local().port();
        let socket6 = match ip6 {
            Some(ip6) => Some(
                UdpSocket::bind((ip6, port))
                    .or_else(|_| UdpSocket::bind((ip6, 0)))
                    .context("could not open the IPv6 media socket on the new address")?,
            ),
            None => None,
        };
        let local6 = socket6.as_ref().and_then(|s| s.local_addr().ok());
        let reader6_stop = Arc::new(AtomicBool::new(false));
        if let Some(s6) = &socket6 {
            let tx = self.tx.clone();
            let reader = rtc::spawn_reader(
                s6.try_clone()?,
                reader6_stop.clone(),
                "rtc host reader v6",
                move |d| tx.send(Command::Datagram(d)).is_ok(),
            )?;
            self.threads.lock().unwrap().push(reader);
        }
        let old = std::mem::replace(&mut *self.reader6_stop.lock().unwrap(), reader6_stop);
        old.store(true, Ordering::Relaxed);
        *self.local6.lock().unwrap() = local6;
        self.udp
            .set_socket6(socket6.as_ref().and_then(|s| s.try_clone().ok()));
        let _ = self.tx.send(Command::Rebind6(socket6));
        Ok(local6)
    }

    /// Signaling over the media socket: the node answers requests on it and sends its
    /// own through it.
    pub fn udp_signal(&self) -> Arc<UdpSignal> {
        self.udp.clone()
    }

    /// Moves the media socket to `ip`, after this PC's address changed (keeping the port
    /// when it is free there). Viewers' connections drop and they rejoin; their seats
    /// are kept for them. The relay allocation and the STUN mapping start over.
    pub fn rebind(&self, ip: IpAddr) -> Result<SocketAddr> {
        let port = self.local().port();
        let socket = UdpSocket::bind((ip, port))
            .or_else(|_| UdpSocket::bind((ip, 0)))
            .context("could not open the media socket on the new address")?;
        let local = socket.local_addr()?;
        let reader_stop = Arc::new(AtomicBool::new(false));
        let reader = {
            let tx = self.tx.clone();
            rtc::spawn_reader(
                socket.try_clone()?,
                reader_stop.clone(),
                "rtc host reader",
                move |d| tx.send(Command::Datagram(d)).is_ok(),
            )?
        };
        let old = std::mem::replace(&mut *self.reader_stop.lock().unwrap(), reader_stop);
        old.store(true, Ordering::Relaxed);
        self.threads.lock().unwrap().push(reader);
        *self.local.lock().unwrap() = local;
        {
            let mut relay = self.relay.lock().unwrap();
            relay.generation += 1;
            relay.relayed = None;
        }
        *self.reflexive.lock().unwrap() = None;
        self.udp.set_socket(socket.try_clone()?);
        // A relay for friends answered on the old socket: whoever runs it starts it
        // again once the new address is forwarded.
        *self.control.lock().unwrap() = socket.try_clone()?;
        *self.relay_server.lock().unwrap() = None;
        let _ = self.tx.send(Command::Rebind(socket));
        Ok(local)
    }

    /// Uses `relay` from now on for viewers from other networks (None: no relay). With
    /// `only`, those viewers are offered nothing but the relayed address, which tests the
    /// relay.
    pub fn set_relay(&self, relay: Option<RelayConfig>, only: bool) {
        let mut state = self.relay.lock().unwrap();
        if state.config != relay || state.only != only {
            state.config = relay;
            state.only = only;
            state.generation += 1;
            state.relayed = None;
        }
    }

    /// Asks `server` from now on where the internet sees the media socket (None: stop).
    pub fn set_stun_server(&self, server: Option<SocketAddr>) {
        *self.stun_server.lock().unwrap() = server;
        if server.is_none() {
            *self.reflexive.lock().unwrap() = None;
        }
    }

    /// When a STUN server last answered: the internet was there then.
    pub fn stun_heard(&self) -> Option<Instant> {
        *self.stun_heard.lock().unwrap()
    }

    /// Where the internet sees the media socket, once the STUN server has said.
    pub fn reflexive(&self) -> Option<SocketAddr> {
        *self.reflexive.lock().unwrap()
    }

    /// The media socket's address on the internet while the router forwards it (or where
    /// a forward made by hand would reach it), if known.
    pub fn public_media(&self) -> Option<SocketAddr> {
        *self.public.lock().unwrap()
    }

    /// Offers viewers who join from now on the media socket's public address too (None:
    /// only the LAN one).
    pub fn set_public_media(&self, address: Option<SocketAddr>) {
        *self.public.lock().unwrap() = address;
    }

    pub fn media(&self) -> MediaSender {
        MediaSender {
            tx: self.tx.clone(),
        }
    }

    /// Uses `flag` as `channel`'s keyframe flag from now on: set when a viewer of the
    /// channel needs a keyframe, cleared by whatever makes its pictures when it makes
    /// one (so it can be one that outlives encoder restarts).
    pub fn set_keyframe_flag(&self, channel: u32, flag: Arc<AtomicBool>) {
        self.keyframes.lock().unwrap().insert(channel, flag);
    }

    /// Lets go of `channel`'s keyframe flag: for a channel that is gone for good (a
    /// channel passed on has a number of its own each time, which would otherwise stay
    /// here for as long as the app runs).
    pub fn forget_keyframe_flag(&self, channel: u32) {
        self.keyframes.lock().unwrap().remove(&channel);
    }

    /// Accepts a viewer's SDP offer. With a known `session_token` the viewer gets its
    /// seat back. `full_ice` for viewers from other networks: both sides then check
    /// paths, which opens the routers between them. Blocks until the session thread
    /// answers.
    pub fn offer(
        &self,
        offer: SdpOffer,
        joining: Joining,
        timeout: Duration,
    ) -> Result<Admitted, Refusal> {
        let (reply, answer) = mpsc::channel();
        let busy = || Refusal {
            reason: RefusalReason::Busy,
            message: "The host did not answer in time. Try again.".into(),
        };
        self.tx
            .send(Command::Offer {
                offer,
                joining,
                reply,
            })
            .map_err(|_| busy())?;
        answer.recv_timeout(timeout).map_err(|_| busy())?
    }

    /// Lets a viewer go, if `session_token` is that viewer's. With another token nothing
    /// happens: viewer ids are small numbers anyone could send, and a viewer that wants
    /// to leave always has its token.
    pub fn leave(&self, viewer_id: u64, session_token: String) {
        let _ = self.tx.send(Command::Leave(viewer_id, session_token));
    }

    /// Sends a viewer away, by the host's own decision (it may no longer watch): it is
    /// sent `ended_json` (so it does not try to come back), its connection closes and its
    /// seat is given up, so its token gets it nothing.
    pub fn evict(&self, viewer_id: u64, ended_json: String) {
        let _ = self.tx.send(Command::Evict(viewer_id, ended_json));
    }

    /// For tests: drops every media packet in and out for `duration`.
    #[cfg(test)]
    pub fn simulate_outage(&self, duration: Duration) {
        let _ = self.tx.send(Command::Outage(duration));
    }

    /// Sends every viewer of `channel` this control message (and later ones too).
    pub fn broadcast(&self, channel: u32, control_json: String) {
        let _ = self.tx.send(Command::Control(channel, control_json));
    }

    /// Tells the viewers of `channel` it ended (`ended_json`), then closes their
    /// sessions and gives up their seats. Other channels carry on.
    pub fn end_channel(&self, channel: u32, ended_json: String) {
        let _ = self.tx.send(Command::EndChannel(channel, ended_json));
    }

    pub fn viewers(&self) -> Vec<ViewerStatus> {
        self.viewers.lock().unwrap().clone()
    }

    /// Tells every viewer the stream has ended, waits briefly for that to arrive, and
    /// closes every session.
    pub fn end(&self, ended_json: String) {
        let _ = self.tx.send(Command::End(ended_json));
        self.join();
    }

    fn join(&self) {
        let threads: Vec<_> = self.threads.lock().unwrap().drain(..).collect();
        let mut threads = threads.into_iter();
        // The session thread first: it exits on End, or on stop below.
        if let Some(session) = threads.next() {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !session.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            self.stop.store(true, Ordering::Relaxed);
            let _ = session.join();
        }
        self.stop.store(true, Ordering::Relaxed);
        // Both readers: the IPv6 one too, or with no datagram arriving it never ends and
        // the join below waits for it for good.
        for reader in [&self.reader_stop, &self.reader6_stop] {
            reader.lock().unwrap().store(true, Ordering::Relaxed);
        }
        for t in threads {
            let _ = t.join();
        }
    }
}

impl Drop for RtcHost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.join();
    }
}

/// The media sockets (IPv4, and IPv6 when the PC has it), which a test's simulated outage
/// can silence, and the relay.
struct Net {
    socket: UdpSocket,
    socket6: Option<UdpSocket>,
    /// `socket6`'s address, kept here so sending need not ask the socket each time.
    local6: Option<SocketAddr>,
    #[cfg(test)]
    outage_until: Option<Instant>,
    relay: RefCell<Option<RelayLink>>,
}

impl Net {
    /// Whether a test's simulated outage is on.
    #[cfg(test)]
    fn out(&self) -> bool {
        self.outage_until.is_some_and(|t| Instant::now() < t)
    }

    #[cfg(not(test))]
    fn out(&self) -> bool {
        false
    }

    /// Sends on the socket of the destination's address family.
    fn send(&self, contents: &[u8], destination: SocketAddr) {
        if self.out() {
            return;
        }
        match (&self.socket6, destination.is_ipv6()) {
            (Some(s6), true) => {
                let _ = s6.send_to(contents, destination);
            }
            _ => {
                let _ = self.socket.send_to(contents, destination);
            }
        }
    }

    fn local6(&self) -> Option<SocketAddr> {
        self.local6
    }

    /// Sends what str0m wants sent from `source`: through the relay when that is the
    /// relayed address. True if it went through the relay.
    fn transmit(&self, source: SocketAddr, contents: &[u8], destination: SocketAddr) -> bool {
        let mut relay = self.relay.borrow_mut();
        if let Some(link) = relay.as_mut()
            && link.relayed() == Some(source)
        {
            let server = link.server();
            if let Some(wrapped) = link.wrap(destination, contents, Instant::now()) {
                drop(relay);
                self.send(&wrapped, server);
            }
            return true;
        }
        drop(relay);
        // From the IPv6 socket's address: that socket carries it.
        if self.local6() == Some(source) {
            self.send(contents, destination);
            return false;
        }
        // Not from the socket's own address: it was meant for a relayed address the link
        // no longer has (the allocation was lost). Nothing can carry it, so it is dropped
        // rather than sent straight from the socket, where the viewer would not expect it.
        if self.socket.local_addr().is_ok_and(|local| local != source) {
            return true;
        }
        self.send(contents, destination);
        false
    }
}

/// How long to wait before allocating on the relay again after it failed, at first;
/// each failure in a row doubles it, up to [`RELAY_RETRY_MAX`].
const RELAY_RETRY_MIN: Duration = Duration::from_secs(5);
const RELAY_RETRY_MAX: Duration = Duration::from_secs(60);

/// A viewer identity: survives the viewer's connection dropping, for [`SEAT_GRACE`].
struct Seat {
    token: String,
    viewer_id: u64,
    name: String,
    joined: Instant,
    /// When its connection dropped; None while it has one.
    dropped: Option<Instant>,
    /// Its viewer got as far as receiving media at least once. Only then is the seat
    /// held for [`SEAT_GRACE`] after a drop.
    connected_once: bool,
    channel: u32,
    dedicated: bool,
    node: Option<String>,
}

/// What becomes of the seat of viewer `viewer_id`, whose connection is gone: held for
/// [`SEAT_GRACE`] if the viewer had connected, so it can come back with its token;
/// given up at once if it never did.
fn retire_seat(seats: &mut Vec<Seat>, viewer_id: u64, now: Instant) {
    let Some(i) = seats.iter().position(|s| s.viewer_id == viewer_id) else {
        return;
    };
    if seats[i].connected_once {
        seats[i].dropped.get_or_insert(now);
    } else {
        seats.remove(i);
    }
}

struct Sessions {
    net: Net,
    /// Signaling carried on the media socket: gets its datagrams, is ticked.
    udp: Arc<UdpSignal>,
    relay: Arc<Mutex<RelayState>>,
    /// The relay run for friends: gets what no viewer's session claims.
    relay_server: Arc<Mutex<Option<Arc<embedded::Relay>>>>,
    relay_generation: u64,
    /// When to allocate on the relay again after the link failed; None when there is a
    /// link (or no relay).
    relay_retry_at: Option<Instant>,
    /// The wait before the next try: doubles with each failure in a row, back to the
    /// shortest once an allocation succeeds.
    relay_backoff: Duration,
    local: SocketAddr,
    /// The IPv6 media socket's address, offered to viewers as a host candidate.
    local6: Option<SocketAddr>,
    public: Arc<Mutex<Option<SocketAddr>>>,
    stun_server: Arc<Mutex<Option<SocketAddr>>>,
    reflexive: Arc<Mutex<Option<SocketAddr>>>,
    /// When a STUN server last answered: the internet was there then.
    stun_heard: Arc<Mutex<Option<Instant>>>,
    /// The transaction of the STUN request in flight.
    stun_pending: Option<[u8; 12]>,
    next_stun: Instant,
    keyframes: Keyframes,
    max_viewers: usize,
    started: Instant,
    viewers: Vec<Viewer>,
    seats: Vec<Seat>,
    next_id: u64,
    /// Each channel's latest control message.
    latest_control: HashMap<u32, String>,
    /// Channels that ended, and when to close their sessions.
    closing: Vec<(u32, Instant)>,
    status: Arc<Mutex<Vec<ViewerStatus>>>,
    published: Instant,
}

impl Sessions {
    fn run(&mut self, rx: Receiver<Command>, stop: &AtomicBool) {
        let mut ending: Option<Instant> = None;
        while !stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            let next = self
                .viewers
                .iter()
                .map(|v| v.timeout)
                .min()
                .unwrap_or(now + Duration::from_millis(100));
            let wait = next
                .saturating_duration_since(now)
                .min(Duration::from_millis(100));
            match rx.recv_timeout(wait) {
                Ok(command) => {
                    if let Some(deadline) = self.handle(command) {
                        ending.get_or_insert(deadline);
                    }
                    while let Ok(command) = rx.try_recv() {
                        if let Some(deadline) = self.handle(command) {
                            ending.get_or_insert(deadline);
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }

            self.refresh_reflexive();
            self.refresh_relay();
            let now = Instant::now();
            self.udp.tick(now);
            self.closing.retain(|&(channel, at)| {
                if now < at {
                    return true;
                }
                for v in self.viewers.iter_mut().filter(|v| v.channel == channel) {
                    v.rtc.disconnect();
                    v.alive = false;
                }
                self.seats.retain(|s| s.channel != channel);
                false
            });
            for v in &mut self.viewers {
                let gone = if v.connected {
                    now.saturating_duration_since(v.last_heard) > VIEWER_SILENCE_LIMIT
                } else {
                    now.saturating_duration_since(v.joined) > CONNECT_LIMIT
                };
                if gone {
                    if v.connected {
                        eprintln!("viewer {} ({}): nothing heard, dropping", v.id, v.name);
                    } else {
                        // Which side's packets got through says which router is in the way.
                        eprintln!(
                            "viewer {} ({}): never connected, dropping; packets of theirs that arrived: {}",
                            v.id, v.name, v.heard
                        );
                    }
                    v.rtc.disconnect();
                    v.alive = false;
                    continue;
                }
                if v.timeout <= now {
                    if let Err(e) = v.rtc.handle_input(Input::Timeout(now)) {
                        eprintln!("viewer {}: {e}", v.id);
                        v.alive = false;
                    }
                    v.poll(&self.net, &self.latest_control);
                }
            }
            let before = (self.viewers.len(), self.seats.len());
            for v in self.viewers.iter().filter(|v| v.connected) {
                if let Some(seat) = self.seats.iter_mut().find(|s| s.viewer_id == v.id) {
                    seat.connected_once = true;
                }
            }
            for v in self.viewers.iter().filter(|v| !v.alive) {
                retire_seat(&mut self.seats, v.id, now);
            }
            self.viewers.retain(|v| v.alive);
            // Forget viewers that did not come back in time.
            self.seats.retain(|s| {
                s.dropped
                    .is_none_or(|t| now.saturating_duration_since(t) < SEAT_GRACE)
            });
            self.publish(before != (self.viewers.len(), self.seats.len()));

            if ending.is_some_and(|deadline| Instant::now() >= deadline) {
                break;
            }
        }
        for v in &mut self.viewers {
            v.rtc.disconnect();
        }
        self.viewers.clear();
        self.publish(true);
    }

    /// Asks the STUN server where the internet sees the media socket, every
    /// `REFLEXIVE_EVERY` (every 2 s until it first answers).
    fn refresh_reflexive(&mut self) {
        let Some(server) = *self.stun_server.lock().unwrap() else {
            self.stun_pending = None;
            return;
        };
        if Instant::now() < self.next_stun {
            return;
        }
        let mut transaction = [0u8; 12];
        if getrandom::fill(&mut transaction).is_err() {
            return;
        }
        self.net.send(&stun::encode_request(&transaction), server);
        self.stun_pending = Some(transaction);
        let known = self.reflexive.lock().unwrap().is_some();
        self.next_stun = Instant::now()
            + if known {
                REFLEXIVE_EVERY
            } else {
                Duration::from_secs(2)
            };
    }

    /// Starts over with a new relay when it changed, and sends the relay what it needs
    /// (requests, refreshes, permissions). A link whose allocation was lost is dropped,
    /// and a new one made after a wait that grows with each failure in a row.
    fn refresh_relay(&mut self) {
        let now = Instant::now();
        let (generation, config) = {
            let state = self.relay.lock().unwrap();
            (state.generation, state.config.clone())
        };
        if generation != self.relay_generation {
            self.relay_generation = generation;
            let old = self.net.relay.borrow_mut().take();
            if let Some(mut old) = old
                && let Some(close) = old.close(now)
            {
                self.net.send(&close, old.server());
            }
            *self.net.relay.borrow_mut() = config.as_ref().map(|c| RelayLink::new(c, now));
            self.relay_retry_at = None;
            self.relay_backoff = RELAY_RETRY_MIN;
        }
        if let Some(at) = self.relay_retry_at
            && now >= at
        {
            self.relay_retry_at = None;
            if let Some(c) = config.as_ref() {
                *self.net.relay.borrow_mut() = Some(RelayLink::new(c, now));
            }
        }
        loop {
            let next = {
                let mut relay = self.net.relay.borrow_mut();
                relay
                    .as_mut()
                    .and_then(|link| link.poll(now).map(|out| (out, link.server())))
            };
            let Some((out, server)) = next else { break };
            self.net.send(&out, server);
        }
        // The relay client notices a relay that stopped answering while polling, with no
        // message to hand back: ask it afterwards.
        let failed = self
            .net
            .relay
            .borrow()
            .as_ref()
            .and_then(|link| link.failed().map(str::to_string));
        if let Some(why) = failed {
            self.relay_failed(&why, now);
        }
    }

    /// The relay allocation is gone: stop offering its address, drop the link, and try
    /// again after the current wait, which doubles for next time.
    fn relay_failed(&mut self, why: &str, now: Instant) {
        eprintln!(
            "relay: {why}; trying again in {} s",
            self.relay_backoff.as_secs()
        );
        self.relay.lock().unwrap().relayed = None;
        *self.net.relay.borrow_mut() = None;
        self.relay_retry_at = Some(now + self.relay_backoff);
        self.relay_backoff = (self.relay_backoff * 2).min(RELAY_RETRY_MAX);
    }

    /// What the relay server sent, if `d` came from it: data from a viewer becomes input
    /// to the relayed address. Returns the datagram if it was not the relay's.
    fn through_relay(&mut self, d: Datagram) -> Option<Datagram> {
        let outcome = {
            let mut relay = self.net.relay.borrow_mut();
            match relay.as_mut().filter(|l| l.server() == d.source) {
                Some(link) => (link.receive(&d.contents, d.at), link.relayed()),
                None => return Some(d),
            }
        };
        match outcome {
            (FromRelay::Data { peer, data }, Some(relayed)) => {
                if let Ok(contents) = data.as_slice().try_into() {
                    let input = Input::Receive(
                        d.at,
                        Receive {
                            proto: Protocol::Udp,
                            source: peer,
                            destination: relayed,
                            contents,
                        },
                    );
                    self.deliver(input, d.at);
                }
                None
            }
            (FromRelay::Allocated(relayed), _) => {
                self.relay.lock().unwrap().relayed = Some(relayed);
                self.relay_backoff = RELAY_RETRY_MIN;
                None
            }
            (FromRelay::Failed(why), _) => {
                self.relay_failed(&why, d.at);
                None
            }
            // Not the relay client's: maybe the STUN answer, if the relay is the STUN server.
            (FromRelay::Nothing, _) => Some(d),
            (FromRelay::Data { .. }, None) => None,
        }
    }

    /// Hands input to the viewer it belongs to.
    fn deliver(&mut self, input: Input, at: Instant) {
        if let Some(v) = self.viewers.iter_mut().find(|v| v.rtc.accepts(&input)) {
            v.last_heard = at;
            v.heard = v.heard.saturating_add(1);
            if let Err(e) = v.rtc.handle_input(input) {
                eprintln!("viewer {}: {e}", v.id);
                v.alive = false;
            }
            v.poll(&self.net, &self.latest_control);
        }
    }

    /// Handles one command. Returns a deadline when the stream is ending.
    fn handle(&mut self, command: Command) -> Option<Instant> {
        match command {
            Command::Datagram(d) => {
                if self.net.out() {
                    return None;
                }
                let d = self.through_relay(d)?;
                // Signaling rides this socket too (first byte 64 to 79, which no media
                // uses); the relay's own messages were taken out above.
                if self.udp.receive(&d) {
                    return None;
                }
                if let Some(transaction) = self.stun_pending
                    && Some(d.source) == *self.stun_server.lock().unwrap()
                {
                    if let Some(mapped) = stun::parse_response(&d.contents, &transaction) {
                        *self.reflexive.lock().unwrap() = Some(mapped);
                        *self.stun_heard.lock().unwrap() = Some(Instant::now());
                        self.stun_pending = None;
                    }
                    return None;
                }
                // A friend using the relay run for them: its control messages are STUN
                // of kinds no viewer's session sends, so the relay looks first (a viewer
                // of ours may use the relay too, and its session would otherwise take
                // whatever comes from its address). The relay takes only what is its own.
                if d.local == self.local && aw_turn::message::is_stun(&d.contents) {
                    let relay = self.relay_server.lock().unwrap().clone();
                    if let Some(relay) = relay
                        && relay.handle(d.source, &d.contents)
                    {
                        return None;
                    }
                }
                let Ok(contents) = d.contents.as_slice().try_into() else {
                    return None;
                };
                let input = Input::Receive(
                    d.at,
                    Receive {
                        proto: Protocol::Udp,
                        source: d.source,
                        // The socket it came in on (IPv4 or IPv6).
                        destination: d.local,
                        contents,
                    },
                );
                self.deliver(input, d.at);
            }
            Command::Offer {
                offer,
                joining,
                reply,
            } => {
                let outcome = self.admit(offer, joining);
                let admitted = outcome
                    .as_ref()
                    .ok()
                    .map(|(a, new_seat)| (a.viewer_id, *new_seat));
                if reply.send(outcome.map(|(a, _)| a)).is_err()
                    && let Some((id, new_seat)) = admitted
                {
                    // The caller stopped waiting for the answer, so nobody will use
                    // this connection: undo it, or it would count as a viewer until
                    // it times out.
                    eprintln!("viewer {id}: nobody waited for the answer, dropping");
                    for v in self.viewers.iter_mut().filter(|v| v.id == id) {
                        v.rtc.disconnect();
                    }
                    self.viewers.retain(|v| v.id != id);
                    if new_seat {
                        self.seats.retain(|s| s.viewer_id != id);
                    } else {
                        // A returning viewer keeps its seat for a while, as on any drop.
                        retire_seat(&mut self.seats, id, Instant::now());
                    }
                    self.publish(true);
                }
            }
            Command::Leave(id, token) => {
                // Only the viewer's own token lets it go; without that, anyone who can
                // reach the host could send every viewer away by trying ids.
                if !self
                    .seats
                    .iter()
                    .any(|s| s.viewer_id == id && s.token == token)
                {
                    return None;
                }
                // Leaving on purpose gives up the seat.
                self.seats.retain(|s| s.viewer_id != id);
                if let Some(v) = self.viewers.iter_mut().find(|v| v.id == id) {
                    v.rtc.disconnect();
                    v.alive = false;
                }
                self.publish(true);
            }
            Command::Evict(id, json) => {
                self.seats.retain(|s| s.viewer_id != id);
                if let Some(v) = self.viewers.iter_mut().find(|v| v.id == id) {
                    // Told first, so it stops for good instead of trying to come back.
                    v.send_control(&json);
                    v.poll(&self.net, &self.latest_control);
                    v.rtc.disconnect();
                    v.alive = false;
                }
                self.publish(true);
            }
            Command::Video(channel, frame, at) => {
                // 90 kHz from when the frame left the encoder: distinct and increasing
                // across encoder restarts, which capture times are not (repeats).
                let rtp =
                    (at.saturating_duration_since(self.started).as_nanos() * 9 / 100_000) as u64;
                for v in self.viewers.iter_mut().filter(|v| v.channel == channel) {
                    v.send_video(&frame, at, rtp);
                    v.poll(&self.net, &self.latest_control);
                }
            }
            Command::Audio(channel, track, frame) => {
                for v in self.viewers.iter_mut().filter(|v| v.channel == channel) {
                    v.send_audio(track, &frame);
                    v.poll(&self.net, &self.latest_control);
                }
            }
            Command::Control(channel, json) => {
                for v in self.viewers.iter_mut().filter(|v| v.channel == channel) {
                    v.send_control(&json);
                    v.poll(&self.net, &self.latest_control);
                }
                self.latest_control.insert(channel, json);
            }
            Command::EndChannel(channel, json) => {
                for v in self.viewers.iter_mut().filter(|v| v.channel == channel) {
                    v.send_control(&json);
                    v.poll(&self.net, &self.latest_control);
                }
                self.latest_control.remove(&channel);
                // Long enough for the message to cross a LAN and be acknowledged.
                self.closing
                    .push((channel, Instant::now() + Duration::from_millis(300)));
            }
            Command::End(json) => {
                for v in &mut self.viewers {
                    v.send_control(&json);
                    v.poll(&self.net, &self.latest_control);
                }
                // Long enough for the message to cross a LAN and be acknowledged.
                return Some(Instant::now() + Duration::from_millis(300));
            }
            Command::Rebind(socket) => {
                let Ok(local) = socket.local_addr() else {
                    return None;
                };
                eprintln!("media moves to {local}");
                // Tell viewers first, through the old socket while it may still work, so
                // they rejoin now instead of after seconds of silence.
                let moved = serde_json::to_string(&Control::Moved).expect("serializable");
                for v in &mut self.viewers {
                    v.send_control(&moved);
                    v.poll(&self.net, &self.latest_control);
                }
                self.net.socket = socket;
                self.local = local;
                // The relay allocation and the STUN mapping were the old socket's.
                *self.net.relay.borrow_mut() = None;
                self.relay_generation = u64::MAX;
                self.stun_pending = None;
                self.next_stun = Instant::now();
                // Their connections were to the old address: they rejoin into their seats.
                for v in &mut self.viewers {
                    v.rtc.disconnect();
                    v.alive = false;
                }
            }
            Command::Rebind6(socket6) => {
                let local6 = socket6.as_ref().and_then(|s| s.local_addr().ok());
                eprintln!("IPv6 media moves to {local6:?}");
                // Viewers that came in over IPv6 lose their path and rejoin by
                // themselves at the new address (the card carries it); the IPv4 ones
                // are not touched, since IPv6 addresses change daily on Windows.
                self.net.socket6 = socket6;
                self.net.local6 = local6;
                self.local6 = local6;
            }
            #[cfg(test)]
            Command::Outage(duration) => {
                eprintln!("simulating a network outage for {duration:?}");
                self.net.outage_until = Some(Instant::now() + duration);
            }
        }
        None
    }

    /// Lets a viewer in: back into its seat with a known token, or into a new seat. The
    /// flag says which (true for a new seat).
    fn admit(&mut self, offer: SdpOffer, joining: Joining) -> Result<(Admitted, bool), Refusal> {
        let Joining {
            channel,
            viewer_name,
            session_token,
            dedicated,
            node,
            full_ice,
            limit,
        } = joining;
        let name = clean_name(&viewer_name);
        // A seat is for one channel: a token from another channel's seat starts a new one.
        let returning = session_token.as_deref().and_then(|t| {
            self.seats
                .iter()
                .position(|s| s.token == t && s.channel == channel)
        });
        let (viewer_id, token, new_seat) = match returning {
            Some(i) => {
                let seat = &mut self.seats[i];
                seat.dropped = None;
                seat.name = name.clone();
                seat.dedicated = dedicated;
                seat.node = node.clone();
                (seat.viewer_id, seat.token.clone(), false)
            }
            None => {
                // Held seats count: a returning viewer always gets back in.
                if self.seats.len() >= self.max_viewers {
                    return Err(Refusal {
                        reason: RefusalReason::Full,
                        message: format!(
                            "This stream is full ({} viewers). Try again later.",
                            self.max_viewers
                        ),
                    });
                }
                // The channel's own limit, not counting the joiner's old seat on a rejoin.
                let on_channel = || {
                    self.seats
                        .iter()
                        .filter(|s| s.channel == channel)
                        .filter(|s| node.is_none() || s.node != node)
                };
                let full = match limit {
                    Some(ChannelLimit::Direct(slots)) if !dedicated => {
                        (on_channel().filter(|s| !s.dedicated).count() as u32 >= slots).then_some(
                            "This channel already goes straight to as many viewers as it may; get it from one of them.",
                        )
                    }
                    Some(ChannelLimit::Relay(slots)) => (on_channel().count() as u32 >= slots)
                        .then_some("This member passes the channel on to as many as it can."),
                    _ => None,
                };
                if let Some(message) = full {
                    return Err(Refusal {
                        reason: RefusalReason::Full,
                        message: message.into(),
                    });
                }
                let seat = Seat {
                    token: new_token(),
                    viewer_id: self.next_id,
                    name: name.clone(),
                    joined: Instant::now(),
                    dropped: None,
                    connected_once: false,
                    channel,
                    dedicated,
                    node: node.clone(),
                };
                self.next_id += 1;
                let ids = (seat.viewer_id, seat.token.clone());
                self.seats.push(seat);
                (ids.0, ids.1, true)
            }
        };
        // The old connection may not have timed out here yet: replace it.
        for v in self.viewers.iter_mut().filter(|v| v.id == viewer_id) {
            v.rtc.disconnect();
        }
        self.viewers.retain(|v| v.id != viewer_id);

        let public = *self.public.lock().unwrap();
        // The viewer's checks may reach our relayed address before we send to the viewer:
        // let its addresses in at once.
        if full_ice && let Some(link) = self.net.relay.borrow_mut().as_mut() {
            for ip in crate::route::candidate_ips(&offer.to_sdp_string()) {
                link.permit(ip, Instant::now());
            }
        }
        let ice = if full_ice {
            let relay = self.relay.lock().unwrap();
            Ice::Full {
                reflexive: *self.reflexive.lock().unwrap(),
                public,
                relayed: relay.relayed,
                relay_only: relay.only,
            }
        } else {
            Ice::Lite { public }
        };
        let keyframe = keyframe_flag(&self.keyframes, channel);
        let theirs = full_ice.then(|| crate::route::candidate_list(&offer.to_sdp_string()));
        match Viewer::new(
            viewer_id,
            name,
            offer,
            self.local,
            self.local6,
            ice,
            channel,
            keyframe,
        ) {
            Ok((mut viewer, answer)) => {
                if let Some(theirs) = theirs {
                    eprintln!(
                        "viewer {viewer_id} ({}) joins from another network: they offer {theirs}; we offer {}",
                        viewer.name,
                        crate::route::candidate_list(&answer.to_sdp_string())
                    );
                }
                viewer.poll(&self.net, &self.latest_control);
                self.viewers.push(viewer);
                self.publish(true);
                Ok((
                    Admitted {
                        viewer_id,
                        session_token: token,
                        answer,
                    },
                    new_seat,
                ))
            }
            Err(e) => {
                if new_seat {
                    self.seats.retain(|s| s.viewer_id != viewer_id);
                }
                Err(Refusal {
                    reason: RefusalReason::BadRequest,
                    message: format!("could not set up the connection: {e:#}"),
                })
            }
        }
    }

    /// Shares the viewer list, at most four times a second unless something changed.
    fn publish(&mut self, changed: bool) {
        if !changed && self.published.elapsed() < Duration::from_millis(250) {
            return;
        }
        self.published = Instant::now();
        let status = self
            .seats
            .iter()
            .map(|seat| {
                let viewer = self.viewers.iter().find(|v| v.id == seat.viewer_id);
                ViewerStatus {
                    id: seat.viewer_id,
                    name: seat.name.clone(),
                    connected: viewer.is_some_and(|v| v.connected),
                    reconnecting: viewer.is_none(),
                    seconds: seat.joined.elapsed().as_secs(),
                    frames_sent: viewer.map_or(0, |v| v.frames_sent),
                    keyframe_requests: viewer.map_or(0, |v| v.keyframe_requests),
                    quiet_ms: viewer
                        .map(|v| v.last_heard)
                        .or(seat.dropped)
                        .map_or(0, |t| t.elapsed().as_millis() as u64),
                    relayed: viewer.is_some_and(|v| v.relayed),
                    channel: seat.channel,
                    dedicated: seat.dedicated,
                    node: seat.node.clone(),
                }
            })
            .collect();
        *self.status.lock().unwrap() = status;
    }
}

fn new_token() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the OS random number generator failed");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A viewer's name as shown: trimmed, 40 characters at most, without the characters
/// that show nothing but change how what is around them reads (control characters, and
/// the invisible ones that flip text direction, join or split words, or hide).
fn clean_name(name: &str) -> String {
    let name = name
        .chars()
        .filter(|c| !is_invisible(*c))
        .collect::<String>()
        .trim()
        .chars()
        .take(40)
        .collect::<String>();
    if name.is_empty() {
        "Viewer".into()
    } else {
        name
    }
}

/// The same list as aw-social's `is_invisible`.
fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200C}'
                | '\u{200E}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

struct Viewer {
    id: u64,
    name: String,
    rtc: Rtc,
    channel: u32,
    /// Its channel's keyframe flag.
    keyframe: Arc<AtomicBool>,
    joined: Instant,
    last_heard: Instant,
    /// Packets of the viewer's that arrived, for the console line when it never connects.
    heard: u32,
    alive: bool,
    connected: bool,
    timeout: Instant,
    video_mid: Option<Mid>,
    audio_mids: Vec<Mid>,
    video_pt: Option<Pt>,
    /// The pictures being sent are HEVC, as the last keyframe said.
    video_hevc: bool,
    opus_pt: Option<Pt>,
    control: Option<ChannelId>,
    /// The latest control message has to go out once the channel opens.
    control_due: bool,
    keyframe_sent: bool,
    frames_sent: u64,
    keyframe_requests: u64,
    /// The stream goes through the relay.
    relayed: bool,
}

/// How the host takes part in ICE with one viewer.
#[derive(Debug, Clone, Copy)]
enum Ice {
    /// ICE-lite, as media servers do: the host answers connectivity checks and takes the
    /// viewer's nominated path at once, instead of running its own checks first. For
    /// viewers on the host's own network. Without
    /// it the viewer's first DTLS packet could arrive before the host's ICE finished, be
    /// dropped, and cost a 1 s retransmit (measured: 0.8-1.2 s to connect).
    Lite { public: Option<SocketAddr> },
    /// Full ICE, for viewers from other networks (and those that came through the
    /// rendezvous server or a friend): the host checks paths too, from its address on
    /// the internet, which opens its router to the viewer, and offers its relayed
    /// address for when no direct path works.
    Full {
        reflexive: Option<SocketAddr>,
        public: Option<SocketAddr>,
        relayed: Option<SocketAddr>,
        /// Offer nothing but the relayed address (testing the relay).
        relay_only: bool,
    },
}

impl Viewer {
    #[allow(clippy::too_many_arguments)]
    fn new(
        id: u64,
        name: String,
        offer: SdpOffer,
        local: SocketAddr,
        local6: Option<SocketAddr>,
        ice: Ice,
        channel: u32,
        keyframe: Arc<AtomicBool>,
    ) -> Result<(Self, SdpAnswer)> {
        let mut rtc = match ice {
            Ice::Lite { .. } => rtc::config().set_ice_lite(true).build(Instant::now()),
            Ice::Full { .. } => rtc::config().build(Instant::now()),
        };
        if !matches!(
            ice,
            Ice::Full {
                relay_only: true,
                ..
            }
        ) {
            rtc.add_local_candidate(Candidate::host(local, "udp")?);
            // The IPv6 socket too: a viewer with IPv6 reaches it with no router between.
            if let Some(local6) = local6 {
                rtc.add_local_candidate(Candidate::host(local6, "udp")?);
            }
        }
        match ice {
            // The forwarded public address as a second host candidate, since ICE-lite
            // takes only host candidates. Packets sent to it arrive on `local`, which
            // is what str0m matches them by.
            Ice::Lite { public: Some(p) } => {
                rtc.add_local_candidate(Candidate::host(p, "udp")?);
            }
            Ice::Lite { public: None } => {}
            Ice::Full {
                reflexive,
                public,
                relayed,
                relay_only,
            } => {
                let direct = [reflexive, public].into_iter().flatten();
                for address in direct.filter(|_| !relay_only) {
                    if address != local
                        && let Ok(c) = Candidate::server_reflexive(address, local, "udp")
                    {
                        rtc.add_local_candidate(c);
                    }
                }
                if let Some(relayed) = relayed
                    && let Ok(c) = Candidate::relayed(relayed, local, "udp")
                {
                    rtc.add_local_candidate(c);
                }
            }
        }
        let answer = rtc
            .sdp_api()
            .accept_offer(offer)
            .context("could not accept the viewer's offer")?;
        Ok((
            Self {
                id,
                name,
                rtc,
                channel,
                keyframe,
                joined: Instant::now(),
                last_heard: Instant::now(),
                heard: 0,
                alive: true,
                connected: false,
                timeout: Instant::now(),
                video_mid: None,
                audio_mids: Vec::new(),
                video_pt: None,
                video_hevc: false,
                opus_pt: None,
                control: None,
                control_due: false,
                keyframe_sent: false,
                frames_sent: 0,
                keyframe_requests: 0,
                relayed: false,
            },
            answer,
        ))
    }

    /// Runs str0m until it wants input: sends what it wants sent, handles its events.
    fn poll(&mut self, net: &Net, latest_control: &HashMap<u32, String>) {
        while self.alive {
            match self.rtc.poll_output() {
                Ok(Output::Timeout(t)) => {
                    self.timeout = t;
                    break;
                }
                Ok(Output::Transmit(t)) => {
                    let via_relay = net.transmit(t.source, &t.contents, t.destination);
                    // Connectivity checks go every way; media shows the path in use.
                    if !aw_turn::message::is_stun(&t.contents) {
                        self.relayed = via_relay;
                    }
                }
                Ok(Output::Event(e)) => self.on_event(e),
                Err(e) => {
                    eprintln!("viewer {}: {e}", self.id);
                    self.alive = false;
                }
            }
            if self.control_due {
                self.control_due = false;
                if let Some(json) = latest_control.get(&self.channel) {
                    self.send_control(json);
                }
            }
        }
        if !self.rtc.is_alive() {
            self.alive = false;
        }
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::Connected => {
                self.connected = true;
                self.keyframe.store(true, Ordering::Relaxed);
            }
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                self.alive = false;
            }
            Event::MediaAdded(m) => match m.kind {
                MediaKind::Video => self.video_mid = Some(m.mid),
                MediaKind::Audio => self.audio_mids.push(m.mid),
            },
            Event::ChannelOpen(id, label) if label == CONTROL_CHANNEL => {
                self.control = Some(id);
                self.control_due = true;
            }
            Event::ChannelClose(id) if self.control == Some(id) => self.control = None,
            Event::KeyframeRequest(_) => {
                self.keyframe.store(true, Ordering::Relaxed);
                self.keyframe_requests += 1;
            }
            _ => {}
        }
    }

    fn send_video(&mut self, frame: &VideoFrame, at: Instant, rtp: u64) {
        let Some(mid) = self.video_mid.filter(|_| self.connected) else {
            return;
        };
        // A decoder can only start on a keyframe.
        if !self.keyframe_sent && !frame.keyframe {
            self.keyframe.store(true, Ordering::Relaxed);
            return;
        }
        let Some(writer) = self.rtc.writer(mid) else {
            return;
        };
        // What the pictures are is read off each keyframe's parameter sets: the stream
        // can change from H.264 to HEVC and back, and each goes by its own payload type.
        if frame.keyframe {
            let hevc = aw_proto::hevc::parameter_sets(&frame.data).is_some();
            if hevc != self.video_hevc {
                self.video_hevc = hevc;
                self.video_pt = None;
            }
        }
        let pt = match self.video_pt {
            Some(pt) => pt,
            None => {
                let chosen = if self.video_hevc { rtc::choose_h265(writer.payload_params()) } else { rtc::choose_h264(writer.payload_params(), H264_PROFILE_HIGH) };
                match chosen {
                    Some(pt) => *self.video_pt.insert(pt),
                    None => {
                        eprintln!("viewer {}: no {} to send in", self.id, if self.video_hevc { "HEVC" } else { "H.264 with packetization-mode 1" });
                        self.alive = false;
                        return;
                    }
                }
            }
        };
        let writer = match frame.captured {
            Some(capture_time) => writer.abs_capture_time(AbsCaptureTime {
                capture_time,
                clock_offset: None,
            }),
            None => writer,
        };
        match writer.write(
            pt,
            at,
            MediaTime::new(rtp, Frequency::NINETY_KHZ),
            frame.data.clone(),
        ) {
            Ok(()) => {
                self.frames_sent += 1;
                self.keyframe_sent |= frame.keyframe;
            }
            Err(e) => eprintln!("viewer {}: video write failed: {e}", self.id),
        }
    }

    fn send_audio(&mut self, track: usize, frame: &AudioFrame) {
        if !self.connected {
            return;
        }
        let Some(&mid) = self.audio_mids.get(track) else {
            return;
        };
        let Some(writer) = self.rtc.writer(mid) else {
            return;
        };
        let pt = match self.opus_pt {
            Some(pt) => pt,
            None => match rtc::opus_pt(writer.payload_params()) {
                Some(pt) => *self.opus_pt.insert(pt),
                None => return,
            },
        };
        let writer = match frame.captured {
            Some(capture_time) => writer.abs_capture_time(AbsCaptureTime {
                capture_time,
                clock_offset: None,
            }),
            None => writer,
        };
        let time = MediaTime::new(frame.rtp_time, Frequency::FORTY_EIGHT_KHZ);
        let _ = writer.write(pt, Instant::now(), time, frame.data.clone());
    }

    fn send_control(&mut self, json: &str) {
        let Some(id) = self.control else {
            return;
        };
        if let Some(mut channel) = self.rtc.channel(id) {
            let _ = channel.write(false, json.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use str0m::media::Direction;

    use super::*;

    /// A viewer's offer, as the viewer app makes it.
    fn offer() -> SdpOffer {
        let mut viewer = rtc::config().build(Instant::now());
        viewer.add_local_candidate(
            Candidate::host("127.0.0.1:50000".parse().unwrap(), "udp").unwrap(),
        );
        let mut api = viewer.sdp_api();
        api.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        api.apply().unwrap().0
    }

    #[test]
    fn viewers_are_offered_the_public_address_while_the_router_forwards_it() {
        let host = RtcHost::start("127.0.0.1".parse().unwrap(), 0, 4).unwrap();
        let timeout = Duration::from_secs(2);
        let joining = |name: &str| Joining {
            viewer_name: name.into(),
            ..Joining::default()
        };
        let lan_only = host.offer(offer(), joining("Sam"), timeout).unwrap();
        assert!(!lan_only.answer.to_sdp_string().contains("203.0.113.7"));

        host.set_public_media(Some("203.0.113.7:47800".parse().unwrap()));
        let both = host.offer(offer(), joining("Ana"), timeout).unwrap();
        let sdp = both.answer.to_sdp_string();
        assert!(sdp.contains("203.0.113.7 47800 typ host"), "{sdp}");
        assert!(
            sdp.contains(&format!("127.0.0.1 {} typ host", host.local().port())),
            "{sdp}"
        );

        host.set_public_media(None);
        let again = host.offer(offer(), joining("Kai"), timeout).unwrap();
        assert!(!again.answer.to_sdp_string().contains("203.0.113.7"));
    }

    /// Waits for the viewer list to settle on `want` (the session thread publishes it
    /// a moment after each change).
    fn viewer_ids(host: &RtcHost, want: &[u64]) -> Vec<u64> {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let ids: Vec<u64> = host.viewers().iter().map(|v| v.id).collect();
            if ids == want || Instant::now() > deadline {
                return ids;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn only_a_viewers_own_token_lets_it_go() {
        let host = RtcHost::start("127.0.0.1".parse().unwrap(), 0, 4).unwrap();
        let timeout = Duration::from_secs(2);
        let sam = host
            .offer(
                offer(),
                Joining {
                    viewer_name: "Sam".into(),
                    ..Joining::default()
                },
                timeout,
            )
            .unwrap();
        assert_eq!(viewer_ids(&host, &[sam.viewer_id]), [sam.viewer_id]);

        // With a token that is not its own, the viewer stays.
        host.leave(sam.viewer_id, String::new());
        host.leave(sam.viewer_id, "not the token".into());
        thread::sleep(Duration::from_millis(100));
        assert_eq!(viewer_ids(&host, &[sam.viewer_id]), [sam.viewer_id]);

        host.leave(sam.viewer_id, sam.session_token.clone());
        assert_eq!(viewer_ids(&host, &[]), Vec::<u64>::new());
    }

    #[test]
    fn a_viewer_sent_away_loses_its_seat() {
        let host = RtcHost::start("127.0.0.1".parse().unwrap(), 0, 4).unwrap();
        let timeout = Duration::from_secs(2);
        let joining = |name: &str, token: Option<String>| Joining {
            viewer_name: name.into(),
            session_token: token,
            ..Joining::default()
        };
        let sam = host.offer(offer(), joining("Sam", None), timeout).unwrap();
        let tom = host.offer(offer(), joining("Tom", None), timeout).unwrap();
        host.evict(sam.viewer_id, "{}".into());
        assert_eq!(viewer_ids(&host, &[tom.viewer_id]), [tom.viewer_id]);
        // Its token is worth nothing now: coming back takes a new seat.
        let again = host
            .offer(
                offer(),
                joining("Sam", Some(sam.session_token.clone())),
                timeout,
            )
            .unwrap();
        assert_ne!(again.viewer_id, sam.viewer_id);
    }

    #[test]
    fn an_answer_nobody_waited_for_takes_no_seat() {
        let host = RtcHost::start("127.0.0.1".parse().unwrap(), 0, 4).unwrap();
        // The caller gave up before the session thread answered.
        let (reply, answer) = mpsc::channel();
        drop(answer);
        host.tx
            .send(Command::Offer {
                offer: offer(),
                joining: Joining {
                    viewer_name: "Gone".into(),
                    ..Joining::default()
                },
                reply,
            })
            .unwrap();
        // Commands are handled in order, so this one returning means the orphaned one
        // was handled too.
        let ana = host
            .offer(
                offer(),
                Joining {
                    viewer_name: "Ana".into(),
                    ..Joining::default()
                },
                Duration::from_secs(2),
            )
            .unwrap();
        let seats = host.viewers();
        assert_eq!(
            seats.iter().map(|s| s.id).collect::<Vec<_>>(),
            [ana.viewer_id],
            "{seats:?}"
        );
    }

    #[test]
    fn a_channels_seat_limit_holds_for_joins_that_arrive_together() {
        let host = RtcHost::start("127.0.0.1".parse().unwrap(), 0, 4).unwrap();
        let timeout = Duration::from_secs(2);
        let joining = |name: &str| Joining {
            channel: 1,
            viewer_name: name.into(),
            limit: Some(ChannelLimit::Direct(1)),
            ..Joining::default()
        };
        // Two joins for the one seat, one right after the other: only the first gets it.
        host.offer(offer(), joining("Sam"), timeout).unwrap();
        let Err(refused) = host.offer(offer(), joining("Ana"), timeout) else {
            panic!("the second viewer got in past the limit");
        };
        assert_eq!(refused.reason, RefusalReason::Full);
        // A viewer that asks for a dedicated stream takes none of the shared slots, and
        // another channel has slots of its own.
        host.offer(
            offer(),
            Joining {
                dedicated: true,
                ..joining("Kai")
            },
            timeout,
        )
        .unwrap();
        host.offer(
            offer(),
            Joining {
                channel: 2,
                ..joining("Lee")
            },
            timeout,
        )
        .unwrap();
    }

    fn seat(viewer_id: u64, connected_once: bool) -> Seat {
        Seat {
            token: new_token(),
            viewer_id,
            name: "Sam".into(),
            joined: Instant::now(),
            dropped: None,
            connected_once,
            channel: 1,
            dedicated: false,
            node: None,
        }
    }

    #[test]
    fn only_a_viewer_that_connected_keeps_its_seat_after_a_drop() {
        let now = Instant::now();
        let mut seats = vec![seat(1, true), seat(2, false)];
        retire_seat(&mut seats, 1, now);
        retire_seat(&mut seats, 2, now);
        // Unknown ids are nothing to do.
        retire_seat(&mut seats, 3, now);
        assert_eq!(
            seats.len(),
            1,
            "the viewer that never connected is forgotten"
        );
        assert_eq!(seats[0].viewer_id, 1);
        assert_eq!(seats[0].dropped, Some(now));
        // A second drop notice keeps the first time, so the grace period is not extended.
        retire_seat(&mut seats, 1, now + Duration::from_secs(5));
        assert_eq!(seats[0].dropped, Some(now));
    }

    /// The host's answer for a viewer from another network (full ICE), with the
    /// addresses it offers.
    fn full_ice_answer(ice: Ice) -> String {
        let local: SocketAddr = "127.0.0.1:50002".parse().unwrap();
        let keyframe = Arc::new(AtomicBool::new(false));
        let (_, answer) =
            Viewer::new(1, "Sam".into(), offer(), local, None, ice, 1, keyframe).unwrap();
        answer.to_sdp_string()
    }

    #[test]
    fn full_ice_offers_the_address_the_internet_sees() {
        let local: SocketAddr = "127.0.0.1:50002".parse().unwrap();
        let elsewhere: SocketAddr = "127.0.0.1:50001".parse().unwrap();
        let sdp = full_ice_answer(Ice::Full {
            reflexive: Some(elsewhere),
            public: None,
            relayed: None,
            relay_only: false,
        });
        assert!(sdp.contains("127.0.0.1 50001 typ srflx"), "{sdp}");
        assert!(sdp.contains("127.0.0.1 50002 typ host"), "{sdp}");

        // When the internet sees the socket at its own address (no router), there is
        // nothing to add.
        let sdp = full_ice_answer(Ice::Full {
            reflexive: Some(local),
            public: None,
            relayed: None,
            relay_only: false,
        });
        assert!(!sdp.contains("typ srflx"), "{sdp}");
        assert!(sdp.contains("127.0.0.1 50002 typ host"), "{sdp}");

        // Testing the relay: nothing but the relayed address.
        let sdp = full_ice_answer(Ice::Full {
            reflexive: Some(elsewhere),
            public: None,
            relayed: Some("127.0.0.1:50003".parse().unwrap()),
            relay_only: true,
        });
        assert!(!sdp.contains("typ srflx"), "{sdp}");
        assert!(!sdp.contains("typ host"), "{sdp}");
        assert!(sdp.contains("127.0.0.1 50003 typ relay"), "{sdp}");
    }
}
