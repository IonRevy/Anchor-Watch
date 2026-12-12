//! External sources: streams coming in from devices or another PC that become channels.
//! A GoPro (its live stream over RTMP, or webcam mode found on USB or the network), an IP
//! camera by `http(s)://` link, or a streaming program on another PC sending RTMP or SRT here.
//!
//! Each source is received from the moment it is added until it is removed
//! (`aw_transport::ingest`), so the Studio can say whether it is coming and show its
//! thumbnail. A source that sends H.264 viewers can take as it is (Baseline, Main or
//! High profile, so 8-bit 4:2:0, and no B-frames) is passed through: its channel sends
//! the device's own pictures (`Passthrough`), with no decoding and no encoder session.
//! Anything else (MJPEG, 10-bit or 4:2:2, B-frames, or the host asking for it) is decoded
//! while its channel's picture runs (`ExternalPlayer` in the video pipeline, on the
//! pipeline's own GPU device) and encoded again. A thumbnail decodes its latest keyframe. Its
//! sound, if it has any, is decoded, encoded as Opus and sent as one extra track of its
//! channel only: "<name> sound", after the host's own tracks.
//!
//! The RTMP and SRT servers and the UDP port GoPros send to are opened while a source
//! needs them. The RTMP and SRT servers listen on this PC's LAN address only (the one the
//! Studio tells the sender to use), not on every interface, and nothing asks the router
//! to forward them, so only the LAN reaches them; the stream key or ID (and SRT's
//! passphrase, if set) is what tells senders apart. When this PC's address changes
//! (`aw_transport::netwatch`), each server moves to the new address and keeps its keys,
//! so the address the Studio shows stays one senders can reach; a sender that was
//! sending reconnects to it. The GoPro port listens on every interface, since a GoPro
//! on USB or its own Wi-Fi reaches this PC through another one; each GoPro source takes
//! datagrams from its camera's address.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, anyhow, bail};
use aw_capture::nv12::Nv12Converter;
use aw_decode::{AacDecoder, H264Decoder, jpeg_picture};
use aw_encode::mf::MediaFoundation;
use aw_encode::opus::{FRAME_SAMPLES, OpusTrackEncoder, RATE};
use aw_proto::TrackInfo;
use aw_transport::host::{AudioFrame, MediaSender, VideoFrame};
use aw_transport::ingest::{
    self, AacConfig, CameraUrl, Feed, FeedState, HttpCamera, Keys, Media, RtmpServer, SrtServer,
    Subscription, UdpTsListener, VideoSize, Want, gopro,
};
use serde::{Deserialize, Serialize};
use tauri::State;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};

use crate::host::{HostShared, HostState};
use crate::pipeline::video::{SnapshotSlot, VideoInfo};
use crate::settings::{EXTERNAL_SOURCES, Settings};

/// More would be more than a LAN's worth of cameras and senders.
const MAX_SOURCES: usize = 16;
const MAX_NAME_CHARS: usize = 40;
/// How long a starting channel waits for the source's first picture.
const FIRST_PICTURE: Duration = Duration::from_secs(5);
/// Opus at 128 kbit/s stereo, as the host's own tracks.
const OPUS_BITRATE: i32 = 128_000;
/// Sound that runs this far ahead of the live clock (a device clock running fast) is
/// left out until the clock catches up, so the delay does not grow.
const AHEAD_LIMIT: u64 = RATE as u64 / 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExternalKind {
    Rtmp,
    Srt,
    Http,
    Gopro,
}

/// A source as it is remembered.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalConfig {
    pub id: String,
    pub name: String,
    pub kind: ExternalKind,
    /// RTMP stream key or SRT stream ID.
    #[serde(default)]
    pub key: Option<String>,
    /// SRT: callers must encrypt with this.
    #[serde(default)]
    pub passphrase: Option<String>,
    /// An IP camera's link.
    #[serde(default)]
    pub url: Option<String>,
    /// A GoPro's control address (`ip:port`).
    #[serde(default)]
    pub address: Option<String>,
}

struct Source {
    config: ExternalConfig,
    feed: Arc<Feed>,
    /// The sender (its feed session count) that was seen sending B-frames.
    bframes: Option<u64>,
    /// What receives it, held until it is removed (dropping it stops receiving). RTMP and
    /// SRT sources are found by their key on the servers instead.
    _camera: Option<HttpCamera>,
    _gopro: Option<gopro::GoProSource>,
}

/// Every external source and the servers they need.
#[derive(Default)]
pub struct External {
    sources: Mutex<Vec<Source>>,
    rtmp_keys: Keys,
    srt_keys: Keys,
    /// Each with the address it listens on, so a change of address is seen.
    rtmp: Mutex<Option<(IpAddr, RtmpServer)>>,
    srt: Mutex<Option<(IpAddr, SrtServer)>>,
    udp: Mutex<Option<Arc<UdpTsListener>>>,
}

static EXTERNAL: OnceLock<External> = OnceLock::new();

pub fn get() -> &'static External {
    EXTERNAL.get_or_init(External::default)
}

/// Opens the sources saved last time and follows this PC's address from then on; called
/// once at launch.
pub fn start(settings: &Settings) {
    let external = get();
    for config in settings
        .get_sealed::<Vec<ExternalConfig>>(EXTERNAL_SOURCES)
        .unwrap_or_default()
    {
        let id = config.id.clone();
        if let Err(e) = external.open(config) {
            eprintln!("external: {id}: {e:#}");
        }
    }
    follow_network();
}

/// Moves the RTMP and SRT servers when this PC's address changes, or the network comes
/// back on another one, so the address the Studio shows is one senders reach.
fn follow_network() {
    let events = aw_transport::netwatch::NetWatch::global().subscribe();
    let _ = thread::Builder::new()
        .name("external network".into())
        .spawn(move || {
            use aw_transport::netwatch::NetEvent;
            for event in events {
                if let NetEvent::AddressChanged { to, .. } | NetEvent::Back(to) = event {
                    get().rebind(to);
                }
            }
        });
}

/// Every interface: for the GoPro port only (see the module notes).
const ANY: IpAddr = IpAddr::V4(Ipv4Addr::UNSPECIFIED);

impl External {
    /// Starts receiving `config`'s source.
    fn open(&self, config: ExternalConfig) -> Result<()> {
        let feed = Feed::new();
        let (mut camera, mut gopro) = (None, None);
        match config.kind {
            ExternalKind::Rtmp => {
                self.rtmp_on(ingest::lan_ip())?;
                // No key: any sender that reaches the server is taken.
                match config.key.as_deref() {
                    Some(key) => self.rtmp_keys.add(key, feed.clone(), None),
                    None => self.rtmp_keys.add_open(feed.clone(), None),
                }
            }
            ExternalKind::Srt => {
                self.srt_on(ingest::lan_ip())?;
                match config.key.as_deref() {
                    Some(key) => self.srt_keys.add(key, feed.clone(), config.passphrase.clone()),
                    None => self.srt_keys.add_open(feed.clone(), config.passphrase.clone()),
                }
            }
            ExternalKind::Http => {
                let url = config.url.as_deref().ok_or_else(|| anyhow!("no link"))?;
                camera = Some(HttpCamera::start(url, feed.clone())?);
            }
            ExternalKind::Gopro => {
                let address = config
                    .address
                    .as_deref()
                    .ok_or_else(|| anyhow!("no address"))?;
                let udp = {
                    let mut udp = self.udp.lock().unwrap();
                    match &*udp {
                        Some(u) => u.clone(),
                        None => {
                            let u = Arc::new(UdpTsListener::start(ANY, ingest::GOPRO_UDP_PORT)?);
                            *udp = Some(u.clone());
                            u
                        }
                    }
                };
                gopro = Some(gopro::GoProSource::start(address, udp, feed.clone())?);
            }
        }
        self.sources.lock().unwrap().push(Source {
            config,
            feed,
            bframes: None,
            _camera: camera,
            _gopro: gopro,
        });
        Ok(())
    }

    /// Has the RTMP server listening on `ip`: starts it, or moves it there from the
    /// address it had. The keys are shared, so every source keeps its stream key; a
    /// sender on the old address is cut off and reconnects to the new one.
    fn rtmp_on(&self, ip: IpAddr) -> Result<()> {
        let mut rtmp = self.rtmp.lock().unwrap();
        if rtmp.as_ref().is_none_or(|(bound, _)| *bound != ip) {
            // The new listener first, so a failure leaves the old one.
            let server = RtmpServer::start(ip, ingest::RTMP_PORT, self.rtmp_keys.clone())?;
            *rtmp = Some((ip, server));
        }
        Ok(())
    }

    /// The same for the SRT server.
    fn srt_on(&self, ip: IpAddr) -> Result<()> {
        let mut srt = self.srt.lock().unwrap();
        if srt.as_ref().is_none_or(|(bound, _)| *bound != ip) {
            let server = SrtServer::start(ip, ingest::SRT_PORT, self.srt_keys.clone())?;
            *srt = Some((ip, server));
        }
        Ok(())
    }

    /// This PC's address is `ip` now: moves whichever servers are open to it.
    fn rebind(&self, ip: IpAddr) {
        let has_rtmp = self.rtmp.lock().unwrap().is_some();
        if has_rtmp && let Err(e) = self.rtmp_on(ip) {
            eprintln!("external: moving the RTMP server to {ip}: {e:#}");
        }
        let has_srt = self.srt.lock().unwrap().is_some();
        if has_srt && let Err(e) = self.srt_on(ip) {
            eprintln!("external: moving the SRT server to {ip}: {e:#}");
        }
    }

    /// Takes a source out; the caller drops it (that may wait for a camera to answer).
    fn take(&self, id: &str) -> Option<Source> {
        let mut sources = self.sources.lock().unwrap();
        let at = sources.iter().position(|s| s.config.id == id)?;
        let source = sources.remove(at);
        let left = |kind| sources.iter().any(|s| s.config.kind == kind);
        match (&source.config.kind, &source.config.key) {
            (ExternalKind::Rtmp, Some(key)) => self.rtmp_keys.remove(key),
            (ExternalKind::Rtmp, None) => self.rtmp_keys.remove_open(&source.feed),
            (ExternalKind::Srt, Some(key)) => self.srt_keys.remove(key),
            (ExternalKind::Srt, None) => self.srt_keys.remove_open(&source.feed),
            _ => {}
        }
        // Nothing listens for a kind no source has.
        if !left(ExternalKind::Rtmp) {
            self.rtmp.lock().unwrap().take();
        }
        if !left(ExternalKind::Srt) {
            self.srt.lock().unwrap().take();
        }
        if !left(ExternalKind::Gopro) {
            self.udp.lock().unwrap().take();
        }
        Some(source)
    }

    fn configs(&self) -> Vec<ExternalConfig> {
        self.sources
            .lock()
            .unwrap()
            .iter()
            .map(|s| s.config.clone())
            .collect()
    }

    fn views(&self) -> Vec<ExternalView> {
        let rtmp = self.rtmp.lock().unwrap().as_ref().map(|(_, s)| s.port());
        let srt = self.srt.lock().unwrap().as_ref().map(|(_, s)| s.port());
        let ip = ingest::lan_ip();
        self.sources
            .lock()
            .unwrap()
            .iter()
            .map(|s| {
                let mut v = view(&s.config, &s.feed, ip, rtmp, srt);
                v.set_mode(&mode_of(&s.feed, s.bframes));
                v
            })
            .collect()
    }
}

/// How a source's channel makes its pictures, from what the source sends now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// Its own H.264 goes to viewers as it is.
    Passthrough,
    /// It is decoded and encoded again, for this reason.
    Reencode(String),
    /// Nothing to tell from yet: no keyframe has come.
    Unknown,
}

fn mode_of(feed: &Feed, bframes: Option<u64>) -> Mode {
    if bframes.is_some_and(|session| session == feed.status().sessions) {
        return Mode::Reencode(
            "It sends B-frames, which viewers' low-latency players and clips cannot take as they are. In the sending program, set B-frames to 0 (or use the zerolatency tune) to pass it through.".into(),
        );
    }
    match feed.keyframe() {
        Some(Media::Jpeg { .. }) => Mode::Reencode(
            "It sends MJPEG pictures, which viewers' players cannot take as they are.".into(),
        ),
        Some(Media::H264 { data, .. }) => {
            match aw_proto::h264::parameter_sets(&data).and_then(|(sps, _)| sps.get(1).copied()) {
                // Baseline, Main and High: 8-bit 4:2:0, which every player decodes.
                Some(66 | 77 | 100) => Mode::Passthrough,
                Some(profile) => Mode::Reencode(format!(
                    "Its H.264 (profile {profile}: 10-bit, 4:2:2 or 4:4:4, or Extended) may not play in viewers' players."
                )),
                None => Mode::Unknown,
            }
        }
        _ => Mode::Unknown,
    }
}

/// How source `id`'s channel makes its pictures now.
pub fn mode(id: &str) -> Mode {
    let sources = get().sources.lock().unwrap();
    match sources.iter().find(|s| s.config.id == id) {
        Some(s) => mode_of(&s.feed, s.bframes),
        None => Mode::Unknown,
    }
}

/// The sender of source `id` sends B-frames: re-encode it until another sender comes.
fn mark_bframes(id: &str) {
    let mut sources = get().sources.lock().unwrap();
    if let Some(s) = sources.iter_mut().find(|s| s.config.id == id) {
        s.bframes = Some(s.feed.status().sessions);
    }
}

/// A source's feed and name, for its channel.
pub fn feed(id: &str) -> Option<ExternalInput> {
    get()
        .sources
        .lock()
        .unwrap()
        .iter()
        .find(|s| s.config.id == id)
        .map(|s| ExternalInput {
            feed: s.feed.clone(),
            name: s.config.name.clone(),
        })
}

pub fn exists(id: &str) -> bool {
    get()
        .sources
        .lock()
        .unwrap()
        .iter()
        .any(|s| s.config.id == id)
}

/// The extra track an external channel carries: its source's sound.
pub fn sound_track(id: &str, name: &str) -> TrackInfo {
    TrackInfo {
        name: format!("{name} sound"),
        sending: true,
        available: feed(id).is_some_and(|i| i.feed.status().has_audio),
        muted: false,
    }
}

// ---------------------------------------------------------------------------------
// Passing a source's own H.264 through

/// A source's own H.264, forwarded to its channel's viewers (and the Studio's preview and
/// an output) as it comes: no decoding, no encoder session. The device keeps its own
/// keyframe interval, so keyframe requests cannot be met: a viewer that joins or loses
/// packets waits for the device's next one. When the device goes quiet, its last keyframe
/// is sent again every second, so viewers keep the picture instead of dropping.
pub struct Passthrough {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub info: VideoInfo,
}

impl Passthrough {
    pub fn start(
        id: &str,
        channel: u32,
        shared: Arc<HostShared>,
        ended: Arc<AtomicBool>,
        keyframe: Arc<AtomicBool>,
    ) -> Result<Self> {
        let input = feed(id).ok_or_else(|| anyhow!("the source was removed"))?;
        let video = input
            .feed
            .status()
            .video
            .ok_or_else(|| anyhow!("{} has not sent a picture yet", input.name))?;
        let info = VideoInfo {
            width: video.width,
            height: video.height,
            capture_width: video.width,
            capture_height: video.height,
            fps: if video.fps > 0 { video.fps } else { 30 },
            encoder: "None: the device's own H.264, passed through".into(),
            gpu: "not used".into(),
            ..Default::default()
        };
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (stop, id) = (stop.clone(), id.to_string());
            thread::Builder::new()
                .name("passthrough".into())
                .spawn(move || {
                    let media = shared.node.media();
                    let out = |data: &[u8], key: bool, captured: SystemTime| {
                        forward(&shared, &media, channel, data, key, captured)
                    };
                    let quiet = || {
                        shared.send_ui(
                            serde_json::json!({ "type": "sourceLost", "channel": channel }),
                        )
                    };
                    if pass(&input.feed, &stop, &keyframe, out, quiet) == PassEnd::BFrames {
                        eprintln!("external: {}: B-frames; re-encoding it", input.name);
                        mark_bframes(&id);
                        shared.send_ui(serde_json::json!({ "type": "channels" }));
                    }
                    ended.store(true, Ordering::Relaxed);
                })?
        };
        Ok(Self {
            stop,
            thread: Some(thread),
            info,
        })
    }
}

impl Drop for Passthrough {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// How far back a picture's time may go in decode order before it is B-frames rather
/// than a sender that started over.
const REORDER_LIMIT_US: i64 = 1_000_000;

/// Why passing a stream through stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PassEnd {
    Stopped,
    /// It sends B-frames: re-encode it.
    BFrames,
    /// It sends MJPEG now: re-encode it.
    NotH264,
}

/// Forwards `feed`'s pictures to `out` (data, keyframe, the wall-clock time it stands for)
/// until `stop`; `quiet` hears once that the device went quiet.
fn pass(
    feed: &Arc<Feed>,
    stop: &AtomicBool,
    keyframe: &AtomicBool,
    mut out: impl FnMut(&[u8], bool, SystemTime),
    mut quiet: impl FnMut(),
) -> PassEnd {
    // The pictures since the latest keyframe come first, so a viewer starts at once.
    let mut sub = feed.subscribe(Want::Video);
    let mut last_time: Option<i64> = None;
    // A device time and the wall-clock time it was taken to be.
    let mut anchor: Option<(i64, SystemTime)> = None;
    let mut last_unit = Instant::now();
    let mut last_key: Option<Arc<[u8]>> = None;
    let mut told_quiet = false;
    while !stop.load(Ordering::Relaxed) {
        // The device sends keyframes when it does; asking cannot change that.
        keyframe.store(false, Ordering::Relaxed);
        match sub.next(Duration::from_millis(250)) {
            Some(Media::H264 {
                data,
                time_us,
                keyframe: key,
            }) => {
                if let Some(prev) = last_time
                    && (1_000..REORDER_LIMIT_US).contains(&(prev - time_us))
                {
                    // Times going back a little in decode order: B-frames.
                    return PassEnd::BFrames;
                }
                last_time = Some(time_us);
                let now = SystemTime::now();
                let mapped = anchor.map(|(t0, w0)| {
                    w0 + Duration::from_micros(time_us.saturating_sub(t0).max(0) as u64)
                });
                // The device's clock against ours: start over when it wanders by more
                // than two seconds (or the sender started over).
                let captured = match mapped {
                    Some(t) if distance(t, now) < Duration::from_secs(2) => t,
                    _ => {
                        anchor = Some((time_us, now));
                        now
                    }
                };
                if key {
                    last_key = Some(data.clone());
                }
                last_unit = Instant::now();
                told_quiet = false;
                out(&data, key, captured);
            }
            // MJPEG cannot go through; the Studio re-encodes it on the next look.
            Some(Media::Jpeg { .. }) => return PassEnd::NotH264,
            Some(_) => {}
            None => {
                if last_unit.elapsed() >= Duration::from_secs(1)
                    && let Some(key) = &last_key
                {
                    out(key, true, SystemTime::now());
                    last_unit = Instant::now();
                    if !told_quiet {
                        told_quiet = true;
                        quiet();
                    }
                }
            }
        }
    }
    PassEnd::Stopped
}

fn distance(a: SystemTime, b: SystemTime) -> Duration {
    a.duration_since(b)
        .or_else(|_| b.duration_since(a))
        .unwrap_or_default()
}

/// One picture of the device's own to every place the channel's pictures go.
fn forward(
    shared: &HostShared,
    media: &MediaSender,
    channel: u32,
    data: &[u8],
    keyframe: bool,
    captured: SystemTime,
) {
    let frame = || VideoFrame {
        data: data.to_vec(),
        keyframe,
        captured: Some(captured),
    };
    if shared.is_live_channel(channel) {
        media.video(channel, frame());
    }
    for output in shared.outlet.outputs_for(channel) {
        output.video(frame());
    }
    crate::studio::preview_frame(shared, channel, data, keyframe, false, captured, crate::studio::Shown::All);
}

// ---------------------------------------------------------------------------------
// Pictures, for the video pipeline

/// What the pipeline needs of a source.
#[derive(Clone)]
pub struct ExternalInput {
    pub feed: Arc<Feed>,
    pub name: String,
}

/// A source's pictures decoded on the pipeline's device: the newest one is loaded
/// whenever one comes; in between the pipeline repeats the last.
pub struct ExternalPlayer {
    input: ExternalInput,
    device: ID3D11Device,
    sub: Subscription,
    decoder: Option<H264Decoder>,
    /// The newest picture not loaded yet: texture, width, height.
    pending: Option<(ID3D11Texture2D, u32, u32)>,
    size: (u32, u32),
    errors: u64,
}

impl ExternalPlayer {
    /// Waits for the source's first picture (it gives the picture size). Needs COM and
    /// Media Foundation on the thread, as the pipeline's has.
    pub fn open(input: &ExternalInput, device: &ID3D11Device) -> Result<Self> {
        let status = input.feed.status();
        if status.state == FeedState::Failed {
            bail!(
                "{}: {}",
                input.name,
                status.error.unwrap_or_else(|| "it cannot be shown".into())
            );
        }
        let mut player = Self {
            input: input.clone(),
            device: device.clone(),
            sub: input.feed.subscribe(Want::Video),
            decoder: None,
            pending: None,
            size: (0, 0),
            errors: 0,
        };
        let deadline = Instant::now() + FIRST_PICTURE;
        while player.pending.is_none() && Instant::now() < deadline {
            let mut batch = Vec::new();
            if let Some(first) = player.sub.next(Duration::from_millis(100)) {
                batch.push(first);
                batch.extend(player.sub.drain());
            }
            player.decode(batch);
        }
        let Some((_, w, h)) = &player.pending else {
            bail!("{} is not sending a picture", input.name);
        };
        player.size = (*w, *h);
        Ok(player)
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Nothing has come for a while: the sender stopped or went away.
    pub fn lost(&self) -> bool {
        !self.input.feed.receiving()
    }

    /// Decodes what came and gives the newest picture not handed out yet (its texture,
    /// width and height), if there is one. For the Studio's scene, which copies it itself.
    pub fn newest_picture(&mut self) -> Option<(ID3D11Texture2D, u32, u32)> {
        let batch = self.sub.drain();
        self.decode(batch);
        self.pending.take()
    }

    /// Decodes what came and loads the newest picture. True if there was a new one.
    pub fn poll(&mut self, converter: &mut Nv12Converter, snapshot: &SnapshotSlot) -> Result<bool> {
        let batch = self.sub.drain();
        self.decode(batch);
        let Some((texture, w, h)) = self.pending.take() else {
            return Ok(false);
        };
        if let Some(tx) = snapshot.lock().unwrap().take() {
            let (tw, th) = aw_capture::snapshot::THUMBNAIL;
            let jpeg = aw_capture::snapshot::jpeg(&self.device, &texture, tw, th);
            let _ = tx.send(jpeg.map_err(|e| format!("{e:#}")));
        }
        converter.load_slice(&texture, 0, w, h)?;
        Ok(true)
    }

    fn decode(&mut self, batch: Vec<Media>) {
        // Of several JPEG pictures only the newest is worth decoding; every H.264 unit
        // is (later pictures refer to earlier ones).
        let newest_jpeg = batch.iter().rposition(|m| matches!(m, Media::Jpeg { .. }));
        for (i, media) in batch.into_iter().enumerate() {
            let picture = match media {
                Media::H264 { data, time_us, .. } => {
                    if self.decoder.is_none() {
                        match H264Decoder::new(&self.device) {
                            Ok(d) => self.decoder = Some(d),
                            Err(e) => {
                                self.error(&e);
                                continue;
                            }
                        }
                    }
                    let Some(decoder) = self.decoder.as_mut() else {
                        continue;
                    };
                    let decoded = decoder.decode(&data, time_us);
                    match decoded {
                        Ok(pictures) => pictures.into_iter().last(),
                        Err(e) => {
                            self.error(&e);
                            None
                        }
                    }
                }
                Media::Jpeg { data, time_us } if Some(i) == newest_jpeg => {
                    match jpeg_picture(&self.device, &data, time_us) {
                        Ok(p) => Some(p),
                        Err(e) => {
                            self.error(&e);
                            None
                        }
                    }
                }
                _ => None,
            };
            if let Some(p) = picture {
                self.pending = Some((p.texture, p.width, p.height));
            }
        }
    }

    fn error(&mut self, e: &anyhow::Error) {
        // Damaged data now and then is normal on a network; say so once in a while.
        if self.errors.is_multiple_of(100) {
            eprintln!("external: {}: {e:#}", self.input.name);
        }
        self.errors += 1;
    }
}

/// A thumbnail of the source's latest keyframe (or JPEG), at most 1280x720, decoded on a
/// device of its own.
pub fn snapshot(id: &str) -> Result<Vec<u8>> {
    let input = feed(id).ok_or_else(|| anyhow!("the source was removed"))?;
    let key = input
        .feed
        .keyframe()
        .ok_or_else(|| anyhow!("{} has not sent a picture yet", input.name))?;
    let _mf = MediaFoundation::start()?;
    let gpu = aw_capture::gpu::Gpu::new(aw_capture::gpu::GpuPriority::Off)?;
    let (w, h) = aw_capture::snapshot::THUMBNAIL;
    match key {
        Media::H264 { data, time_us, .. } => {
            let mut decoder = H264Decoder::new(&gpu.device)?;
            let mut pictures = decoder.decode(&data, time_us)?;
            if pictures.is_empty() {
                pictures = decoder.flush()?;
            }
            let picture = pictures
                .pop()
                .ok_or_else(|| anyhow!("{}'s picture could not be decoded", input.name))?;
            let jpeg = aw_capture::snapshot::jpeg(&gpu.device, &picture.texture, w, h);
            drop(picture);
            drop(decoder);
            jpeg
        }
        Media::Jpeg { data, time_us } => {
            let picture = jpeg_picture(&gpu.device, &data, time_us)?;
            aw_capture::snapshot::jpeg(&gpu.device, &picture.texture, w, h)
        }
        Media::Aac { .. } => bail!("no picture"),
    }
}

// ---------------------------------------------------------------------------------
// Sound, for the channel's extra track

/// The source's sound, as its channel's own track, while the channel runs.
pub struct Sound {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Sound {
    pub fn start(input: &ExternalInput, channel: u32, shared: Arc<HostShared>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = stop.clone();
            let input = input.clone();
            thread::Builder::new()
                .name("external sound".into())
                .spawn(move || {
                    if let Err(e) = run_sound(&input, channel, &shared, &stop) {
                        eprintln!("external: {}'s sound: {e:#}", input.name);
                    }
                })
                .ok()
        };
        Self { stop, thread }
    }
}

impl Drop for Sound {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run_sound(
    input: &ExternalInput,
    channel: u32,
    shared: &HostShared,
    stop: &AtomicBool,
) -> Result<()> {
    let _mf = MediaFoundation::start()?;
    let mut sub = input.feed.subscribe(Want::Audio);
    let mut decoder: Option<(AacConfig, AacDecoder)> = None;
    // The live session it was made for, and the encoder.
    let mut encoder: Option<(u64, OpusTrackEncoder)> = None;
    let mut errors = 0u64;
    while !stop.load(Ordering::Relaxed) {
        let Some(Media::Aac { data, config, .. }) = sub.next(Duration::from_millis(100)) else {
            continue;
        };
        // Sound goes out only while the channel is offered; nothing to decode otherwise.
        let Some(live) = shared
            .outlet
            .get()
            .filter(|_| shared.is_live_channel(channel))
        else {
            encoder = None;
            continue;
        };
        if decoder.as_ref().is_none_or(|(c, _)| *c != config) {
            let made = match &config {
                AacConfig::Raw(asc) => AacDecoder::new(asc),
                AacConfig::Adts => AacDecoder::adts(),
            };
            match made {
                Ok(d) => decoder = Some((config.clone(), d)),
                Err(e) => {
                    if errors == 0 {
                        eprintln!("external: {}'s sound: {e:#}", input.name);
                    }
                    errors += 1;
                    continue;
                }
            }
        }
        let Some((_, aac)) = decoder.as_mut() else {
            continue;
        };
        let samples = match aac.decode(&data) {
            Ok(s) if !s.is_empty() => s,
            Ok(_) => continue,
            Err(e) => {
                if errors.is_multiple_of(100) {
                    eprintln!("external: {}'s sound: {e:#}", input.name);
                }
                errors += 1;
                continue;
            }
        };
        if encoder.as_ref().is_none_or(|(g, _)| *g != live.generation) {
            encoder = Some((live.generation, OpusTrackEncoder::new(OPUS_BITRATE)?));
        }
        let Some((_, opus)) = encoder.as_mut() else {
            continue;
        };
        // RTP time follows the live session's 48 kHz clock, as the host's tracks do: a
        // late start or a gap catches up, a fast device clock waits.
        let due = (live.started.elapsed().as_secs_f64() * RATE as f64) as u64;
        let next = opus.next_sample_index();
        let frame = FRAME_SAMPLES as u64;
        if due > next + 2 * frame {
            opus.skip(((due - next) / frame * frame) as usize * 2);
        } else if next > due + AHEAD_LIMIT {
            continue;
        }
        let track = shared.tracks.lock().unwrap().len();
        for p in opus.push(&samples)? {
            live.media.audio(
                channel,
                track,
                AudioFrame {
                    data: p.data,
                    rtp_time: p.rtp_time,
                    captured: Some(SystemTime::now()),
                },
            );
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------
// Commands

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalView {
    id: String,
    name: String,
    kind: ExternalKind,
    /// What to point the device or the sending program at, or the camera's link.
    address: String,
    /// RTMP stream key or SRT stream ID.
    key: Option<String>,
    state: FeedState,
    error: Option<String>,
    video: Option<VideoSize>,
    has_audio: bool,
    /// "passthrough", "reencode" or "unknown" (nothing has come yet).
    mode: &'static str,
    /// Why it is re-encoded.
    mode_reason: Option<String>,
}

impl ExternalView {
    fn set_mode(&mut self, mode: &Mode) {
        let (name, reason) = match mode {
            Mode::Passthrough => ("passthrough", None),
            Mode::Reencode(why) => ("reencode", Some(why.clone())),
            Mode::Unknown => ("unknown", None),
        };
        self.mode = name;
        self.mode_reason = reason;
    }
}

fn view(
    config: &ExternalConfig,
    feed: &Feed,
    ip: IpAddr,
    rtmp: Option<u16>,
    srt: Option<u16>,
) -> ExternalView {
    let host = match ip {
        IpAddr::V6(v6) => format!("[{v6}]"),
        v4 => v4.to_string(),
    };
    let address = match config.kind {
        ExternalKind::Rtmp => format!("rtmp://{host}:{}/live", rtmp.unwrap_or(ingest::RTMP_PORT)),
        ExternalKind::Srt => format!("srt://{host}:{}", srt.unwrap_or(ingest::SRT_PORT)),
        ExternalKind::Http => {
            let url = config.url.clone().unwrap_or_default();
            CameraUrl::parse(&url).map(|u| u.display()).unwrap_or(url)
        }
        ExternalKind::Gopro => format!("http://{}", config.address.clone().unwrap_or_default()),
    };
    let status = feed.status();
    ExternalView {
        id: config.id.clone(),
        name: config.name.clone(),
        kind: config.kind,
        address,
        key: config.key.clone(),
        state: status.state,
        // Sound that cannot be played is worth fixing too.
        error: status.error.or(status.note).map(sentence),
        video: status.video,
        has_audio: status.has_audio,
        mode: "unknown",
        mode_reason: None,
    }
}

/// A reason as the screen shows it: a capital first letter and a full stop.
fn sentence(text: String) -> String {
    let text = text.trim().trim_end_matches('.').to_string();
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => text,
    }
}

fn save(settings: &Settings) {
    settings.set_sealed(EXTERNAL_SOURCES, &get().configs());
}

#[tauri::command]
pub fn list_external() -> Vec<ExternalView> {
    get().views()
}

#[derive(Debug, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum AddExternal {
    Rtmp {
        name: String,
    },
    Srt {
        name: String,
        #[serde(default)]
        passphrase: Option<String>,
    },
    Http {
        name: String,
        url: String,
    },
    Gopro {
        name: String,
        address: String,
    },
}

fn clean(name: &str) -> String {
    crate::settings::clean_name(name)
        .chars()
        .take(MAX_NAME_CHARS)
        .collect()
}

/// The source to add, checked, with its name (a GoPro's from the camera if none given).
fn prepare(request: AddExternal) -> Result<ExternalConfig, String> {
    let id = format!("ext-{}", &ingest::new_key()[..12]);
    let mut config = ExternalConfig {
        id,
        name: String::new(),
        kind: ExternalKind::Rtmp,
        key: None,
        passphrase: None,
        url: None,
        address: None,
    };
    match request {
        AddExternal::Rtmp { name } => {
            config.name = Some(clean(&name))
                .filter(|n| !n.is_empty())
                .unwrap_or("RTMP stream".into());
        }
        AddExternal::Srt { name, passphrase } => {
            let passphrase = passphrase.filter(|p| !p.is_empty());
            if passphrase
                .as_ref()
                .is_some_and(|p| !(10..=79).contains(&p.chars().count()))
            {
                return Err("An SRT passphrase is 10 to 79 characters long.".into());
            }
            config.kind = ExternalKind::Srt;
            config.name = Some(clean(&name))
                .filter(|n| !n.is_empty())
                .unwrap_or("SRT stream".into());
            config.passphrase = passphrase;
        }
        AddExternal::Http { name, url } => {
            let parsed = CameraUrl::parse(&url).map_err(|e| sentence(format!("{e:#}")))?;
            config.kind = ExternalKind::Http;
            config.name = Some(clean(&name))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| clean(&parsed.host));
            config.url = Some(url.trim().to_string());
        }
        AddExternal::Gopro { name, address } => {
            let camera = gopro::GoPro::new(&address).map_err(|e| sentence(format!("{e:#}")))?;
            config.kind = ExternalKind::Gopro;
            config.name = match Some(clean(&name)).filter(|n| !n.is_empty()) {
                Some(name) => name,
                None => camera
                    .model_name()
                    .map(|n| clean(&n))
                    .unwrap_or_else(|_| "GoPro".into()),
            };
            config.address = Some(camera.address());
        }
    }
    Ok(config)
}

/// Adds a source and starts receiving it. It is not a channel until `add_channel` makes
/// it one.
#[tauri::command]
pub async fn add_external(
    settings: State<'_, Settings>,
    request: AddExternal,
) -> Result<ExternalView, String> {
    if get().sources.lock().unwrap().len() >= MAX_SOURCES {
        return Err(format!(
            "You can have up to {MAX_SOURCES} external sources."
        ));
    }
    // A GoPro is asked its name, which may take a moment.
    let config = tauri::async_runtime::spawn_blocking(move || prepare(request))
        .await
        .map_err(|e| e.to_string())??;
    let external = get();
    {
        let sources = external.sources.lock().unwrap();
        let same = |s: &&Source| {
            (config.url.is_some() && s.config.url == config.url)
                || (config.address.is_some() && s.config.address == config.address)
        };
        if sources.iter().any(|s| same(&s)) {
            return Err("That camera is already a source.".into());
        }
    }
    let id = config.id.clone();
    external
        .open(config)
        .map_err(|e| sentence(format!("could not start receiving: {e:#}")))?;
    save(&settings);
    external
        .views()
        .into_iter()
        .find(|v| v.id == id)
        .ok_or_else(|| "The source went away.".into())
}

/// Gives an RTMP or SRT source a stream key: from now on only a sender with the key is
/// taken for it. A source starts with none, so anything that reaches the server can send.
#[tauri::command]
pub fn add_external_key(settings: State<'_, Settings>, id: String) -> Result<ExternalView, String> {
    let external = get();
    {
        let mut sources = external.sources.lock().unwrap();
        let source = sources.iter_mut().find(|s| s.config.id == id).ok_or("There is no such source.")?;
        let keys = match source.config.kind {
            ExternalKind::Rtmp => &external.rtmp_keys,
            ExternalKind::Srt => &external.srt_keys,
            _ => return Err("Only an RTMP or SRT source has a key.".into()),
        };
        if source.config.key.is_none() {
            let key = ingest::new_key();
            keys.remove_open(&source.feed);
            keys.add(&key, source.feed.clone(), source.config.passphrase.clone());
            source.config.key = Some(key);
        }
    }
    save(&settings);
    external.views().into_iter().find(|v| v.id == id).ok_or_else(|| "The source went away.".into())
}

/// Removes a source, and its channel if it has one.
#[tauri::command]
pub async fn remove_external(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    id: String,
) -> Result<(), String> {
    let source = get().take(&id).ok_or("There is no such source.")?;
    save(&settings);
    let channels = crate::studio::remove_external_channels(&state.shared, &settings, &id);
    // Stopping a camera or a channel's picture can take a moment.
    tauri::async_runtime::spawn_blocking(move || {
        drop(channels);
        drop(source);
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;

    /// A keyframe with a real SPS of this profile, or a delta picture.
    fn unit(profile: u32, key: bool, n: u8) -> Arc<[u8]> {
        let mut f = vec![0, 0, 0, 1];
        if key {
            f.extend(aw_proto::h264::testing::sps(profile, 1280, 720));
            f.extend([0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80, 0, 0, 0, 1, 0x65, n]);
        } else {
            f.extend([0x41, 0x9a, n]);
        }
        f.into()
    }

    fn h264(profile: u32, key: bool, n: u8, time_us: i64) -> Media {
        Media::H264 {
            data: unit(profile, key, n),
            time_us,
            keyframe: key,
        }
    }

    #[test]
    fn h264_viewers_can_take_is_passed_through_and_the_rest_re_encoded() {
        let feed = Feed::new();
        assert_eq!(mode_of(&feed, None), Mode::Unknown);
        feed.begin("192.168.1.40");
        feed.push(h264(100, true, 0, 0));
        assert_eq!(mode_of(&feed, None), Mode::Passthrough);
        // B-frames from this sender: re-encoded.
        let sessions = feed.status().sessions;
        assert!(matches!(mode_of(&feed, Some(sessions)), Mode::Reencode(_)));
        // A new sender (one set to no B-frames, say) is tried again.
        feed.begin("192.168.1.40");
        feed.push(h264(77, true, 1, 0));
        assert_eq!(mode_of(&feed, Some(sessions)), Mode::Passthrough);
        // 4:2:2 (High 4:2:2, 122) and MJPEG are not.
        feed.push(h264(122, true, 2, 40_000));
        assert!(matches!(mode_of(&feed, None), Mode::Reencode(_)));
        let jpeg = Feed::new();
        jpeg.push(Media::Jpeg {
            data: vec![0xff, 0xd8, 0xff, 0xd9].into(),
            time_us: 0,
        });
        assert!(matches!(mode_of(&jpeg, None), Mode::Reencode(_)));
    }

    /// A forwarded picture: its bytes, keyframe flag and wall-clock time.
    type Forwarded = (Vec<u8>, bool, SystemTime);

    /// Runs `pass` on its own thread; what it forwarded, how often it said the device
    /// went quiet, and how it ended.
    fn run_pass(
        feed: &Arc<Feed>,
        feed_it: impl FnOnce(&Arc<Feed>),
        for_ms: u64,
    ) -> (Vec<Forwarded>, usize, PassEnd) {
        let stop = Arc::new(AtomicBool::new(false));
        let got = Arc::new(StdMutex::new(Vec::new()));
        let quiet = Arc::new(StdMutex::new(0usize));
        let thread = {
            let (feed, stop, got, quiet) = (feed.clone(), stop.clone(), got.clone(), quiet.clone());
            thread::spawn(move || {
                let keyframe = AtomicBool::new(true);
                pass(
                    &feed,
                    &stop,
                    &keyframe,
                    |d, k, t| got.lock().unwrap().push((d.to_vec(), k, t)),
                    || *quiet.lock().unwrap() += 1,
                )
            })
        };
        thread::sleep(Duration::from_millis(100));
        feed_it(feed);
        let deadline = Instant::now() + Duration::from_millis(for_ms);
        while Instant::now() < deadline && !thread.is_finished() {
            thread::sleep(Duration::from_millis(20));
        }
        stop.store(true, Ordering::Relaxed);
        let end = thread.join().unwrap();
        let got = got.lock().unwrap().clone();
        let quiet = *quiet.lock().unwrap();
        (got, quiet, end)
    }

    #[test]
    fn the_devices_own_pictures_go_out_unchanged_in_order() {
        let feed = Feed::new();
        feed.begin("192.168.1.40");
        // A keyframe before passing starts: it comes first, so a viewer starts at once.
        feed.push(h264(100, true, 0, 0));
        let (got, quiet, end) = run_pass(
            &feed,
            |feed| {
                for n in 1..30u8 {
                    feed.push(h264(100, n % 10 == 0, n, n as i64 * 33_333));
                }
            },
            600,
        );
        assert_eq!(end, PassEnd::Stopped);
        assert_eq!(got.len(), 30, "every picture, the waiting keyframe first");
        assert!(got[0].1, "a keyframe first");
        for (n, (data, key, _)) in got.iter().enumerate() {
            assert_eq!(
                **data,
                *unit(100, n % 10 == 0, n as u8),
                "picture {n} as it came"
            );
            assert_eq!(*key, n % 10 == 0);
        }
        // Wall-clock times follow the device's: 33 ms apart, never back.
        let span = got[29].2.duration_since(got[1].2).unwrap();
        assert!(
            (Duration::from_millis(900)..Duration::from_millis(1000)).contains(&span),
            "{span:?}"
        );
        assert!(got.windows(2).all(|w| w[1].2 >= w[0].2));
        assert_eq!(quiet, 0);
    }

    #[test]
    fn b_frames_end_passing_through() {
        let feed = Feed::new();
        feed.begin("192.168.1.40");
        // I P B B: presentation times go back in decode order.
        let (got, _, end) = run_pass(
            &feed,
            |feed| {
                feed.push(h264(100, true, 0, 0));
                feed.push(h264(100, false, 1, 100_000));
                feed.push(h264(100, false, 2, 33_333));
                feed.push(h264(100, false, 3, 66_666));
            },
            1000,
        );
        assert_eq!(end, PassEnd::BFrames);
        assert_eq!(got.len(), 2, "nothing after the first B-frame");
    }

    #[test]
    fn a_quiet_device_keeps_its_last_keyframe_on_screen() {
        let feed = Feed::new();
        feed.begin("192.168.1.40");
        let (got, quiet, end) = run_pass(
            &feed,
            |feed| {
                feed.push(h264(100, true, 7, 0));
                feed.push(h264(100, false, 8, 33_333));
            },
            2600,
        );
        assert_eq!(end, PassEnd::Stopped);
        assert_eq!(quiet, 1, "told once");
        // The two pictures, then the keyframe again about every second.
        assert!((3..=5).contains(&got.len()), "{}", got.len());
        assert!(
            got[2..]
                .iter()
                .all(|(d, k, _)| *k && **d == *unit(100, true, 7))
        );
    }

    use super::*;

    #[test]
    fn the_servers_follow_this_pcs_address() {
        // Two loopback addresses stand in for the home network and a hotspot (Windows
        // binds any 127.x.x.x address).
        let (home, hotspot): (IpAddr, IpAddr) =
            ("127.0.0.1".parse().unwrap(), "127.0.0.2".parse().unwrap());
        let external = External::default();
        let feed = Feed::new();
        external.rtmp_keys.add("k3y", feed.clone(), None);
        external
            .srt_keys
            .add("1d", feed, Some("ten-letters".into()));
        // Nothing listens until a source needs it, so a change of address does nothing.
        external.rebind(hotspot);
        assert!(external.rtmp.lock().unwrap().is_none());
        assert!(external.srt.lock().unwrap().is_none());
        external.rtmp_on(home).unwrap();
        external.srt_on(home).unwrap();
        let bound = |e: &External| {
            (
                e.rtmp.lock().unwrap().as_ref().map(|(ip, _)| *ip),
                e.srt.lock().unwrap().as_ref().map(|(ip, _)| *ip),
            )
        };
        assert_eq!(bound(&external), (Some(home), Some(home)));
        // The same address again: the servers stay as they are.
        external.rtmp_on(home).unwrap();
        external.rebind(home);
        assert_eq!(bound(&external), (Some(home), Some(home)));
        // A new address: both move there.
        external.rebind(hotspot);
        assert_eq!(bound(&external), (Some(hotspot), Some(hotspot)));
        // A source added on the new address finds the server there already.
        external.srt_on(hotspot).unwrap();
        assert_eq!(bound(&external), (Some(hotspot), Some(hotspot)));
    }

    #[test]
    fn views_say_where_to_send_and_how_it_goes() {
        let config = ExternalConfig {
            id: "ext-abc".into(),
            name: "Encoder on the gaming PC".into(),
            kind: ExternalKind::Rtmp,
            key: Some("k3y".into()),
            passphrase: None,
            url: None,
            address: None,
        };
        let feed = Feed::new();
        let ip: IpAddr = "192.168.1.20".parse().unwrap();
        let json = serde_json::to_value(view(&config, &feed, ip, Some(1935), None)).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "id": "ext-abc",
                "name": "Encoder on the gaming PC",
                "kind": "rtmp",
                "address": "rtmp://192.168.1.20:1935/live",
                "key": "k3y",
                "state": "waiting",
                "error": null,
                "video": null,
                "hasAudio": false,
                "mode": "unknown",
                "modeReason": null,
            })
        );
        feed.fail("the picture is HEVC (H.265), which Anchor Watch cannot take");
        let srt = ExternalConfig {
            kind: ExternalKind::Srt,
            ..config.clone()
        };
        let json = serde_json::to_value(view(&srt, &feed, ip, None, Some(9001))).unwrap();
        assert_eq!(json["address"], "srt://192.168.1.20:9001");
        assert_eq!(json["state"], "failed");
        assert_eq!(
            json["error"],
            "The picture is HEVC (H.265), which Anchor Watch cannot take."
        );
        let camera = ExternalConfig {
            kind: ExternalKind::Http,
            key: None,
            url: Some("http://admin:secret@192.168.1.30/video.mjpg".into()),
            ..config.clone()
        };
        let json = serde_json::to_value(view(&camera, &Feed::new(), ip, None, None)).unwrap();
        assert_eq!(json["address"], "http://admin:•••@192.168.1.30/video.mjpg");
        assert_eq!(json["key"], serde_json::Value::Null);
    }

    #[test]
    fn requests_are_read_as_the_studio_sends_them() {
        let read = |v: serde_json::Value| serde_json::from_value::<AddExternal>(v).unwrap();
        let rtmp = prepare(read(
            serde_json::json!({ "kind": "rtmp", "name": "  Encoder  " }),
        ))
        .unwrap();
        assert_eq!((rtmp.kind, rtmp.name.as_str()), (ExternalKind::Rtmp, "Encoder"));
        // No key to start with: one is added when asked for (`add_external_key`).
        assert_eq!(rtmp.key, None);
        assert!(rtmp.id.starts_with("ext-"));
        let srt = prepare(read(serde_json::json!({ "kind": "srt", "name": "" }))).unwrap();
        assert_eq!(
            (srt.name.as_str(), srt.passphrase.clone()),
            ("SRT stream", None)
        );
        assert_eq!(srt.key, None);
        let short = read(serde_json::json!({ "kind": "srt", "name": "x", "passphrase": "short" }));
        assert!(prepare(short).unwrap_err().contains("10 to 79"));
        let http = prepare(read(serde_json::json!({
            "kind": "http", "name": "", "url": "http://192.168.1.30:8080/video"
        })))
        .unwrap();
        assert_eq!(http.name, "192.168.1.30");
        let bad =
            read(serde_json::json!({ "kind": "http", "name": "Cam", "url": "rtsp://cam/live" }));
        assert!(
            prepare(bad)
                .unwrap_err()
                .starts_with("RTSP links are not supported")
        );
        let gopro = prepare(read(serde_json::json!({
            "kind": "gopro", "name": "HERO13 Black", "address": "172.25.190.51:8080"
        })))
        .unwrap();
        assert_eq!(
            (gopro.name.as_str(), gopro.address.as_deref()),
            ("HERO13 Black", Some("172.25.190.51:8080"))
        );
        // Saved and read back.
        let saved = serde_json::to_string(&vec![gopro.clone()]).unwrap();
        let back: Vec<ExternalConfig> = serde_json::from_str(&saved).unwrap();
        assert_eq!(back, [gopro]);
    }

    /// A BGRA picture's middle pixel, read back from the GPU.
    fn middle_pixel(gpu: &aw_capture::gpu::Gpu, texture: &ID3D11Texture2D) -> [u8; 4] {
        use windows::Win32::Graphics::Direct3D11::*;
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            desc.MipLevels = 1;
            desc.ArraySize = 1;
            let mut staging = None;
            gpu.device
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .unwrap();
            let staging = staging.unwrap();
            gpu.context.CopyResource(&staging, texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            gpu.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .unwrap();
            let at = (desc.Height / 2) as usize * mapped.RowPitch as usize
                + (desc.Width / 2) as usize * 4;
            let p = std::slice::from_raw_parts(mapped.pData.cast::<u8>().add(at), 4);
            let pixel = [p[0], p[1], p[2], p[3]];
            gpu.context.Unmap(&staging, 0);
            pixel
        }
    }

    /// The whole way in: H.264 from the hardware encoder and AAC from Windows' encoder,
    /// published over RTMP by the app's own RTMP output (as a streaming program would), received by the
    /// ingest, decoded by the channel's player into pictures of the right size and color,
    /// and sound that is not silent.
    #[test]
    #[ignore = "needs the GPU's hardware encoder; run with --ignored"]
    fn an_rtmp_stream_becomes_pictures_and_sound() {
        use aw_capture::gpu::{Gpu, GpuPriority};
        use aw_encode::aac::AacEncoder;
        use aw_encode::h264::{EncoderConfig, EncoderDevice, EncoderEvent, H264Profile, HwEncoder};
        use aw_transport::host::VideoFrame;
        use aw_transport::output::{Output, OutputConfig};
        use aw_transport::rtmp::RtmpConfig;

        let _mf = MediaFoundation::start().unwrap();
        let gpu = Gpu::new(GpuPriority::Off).unwrap();
        let (w, h) = (640u32, 360u32);
        // Two seconds of orange, a keyframe each second.
        let mut stream: Vec<(Vec<u8>, bool)> = Vec::new();
        {
            let mut converter = Nv12Converter::new(&gpu, w, h, w, h, 30).unwrap();
            let pixels = [0x20u8, 0x80, 0xf0, 0xff].repeat((w * h) as usize);
            let texture = {
                use windows::Win32::Graphics::Direct3D11::*;
                use windows::Win32::Graphics::Dxgi::Common::*;
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                let data = D3D11_SUBRESOURCE_DATA {
                    pSysMem: pixels.as_ptr().cast(),
                    SysMemPitch: w * 4,
                    SysMemSlicePitch: 0,
                };
                let mut t = None;
                unsafe {
                    gpu.device
                        .CreateTexture2D(&desc, Some(&data), Some(&mut t))
                        .unwrap()
                };
                t.unwrap()
            };
            let device = EncoderDevice {
                device: &gpu.device,
                adapter_luid: gpu.adapter_luid,
                adapter_name: &gpu.adapter_name,
            };
            let mut encoder = HwEncoder::new(
                &device,
                &EncoderConfig {
                    width: w,
                    height: h,
                    fps: 30,
                    bitrate_kbps: 1_500,
                    profile: H264Profile::High,
                    keyframe_interval_s: 1,
                    tuning: Default::default(),
                },
                0,
            )
            .unwrap();
            let ticks = 10_000_000 / 30;
            let mut next = 0i64;
            let mut draining = false;
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                assert!(Instant::now() < deadline, "the encoder stalled");
                match encoder.poll().unwrap() {
                    Some(EncoderEvent::Output(frame)) => stream.push((frame.data, frame.keyframe)),
                    Some(EncoderEvent::DrainComplete) => break,
                    Some(_) => {}
                    None if encoder.wants_input() && next < 60 => {
                        if next % 30 == 0 {
                            encoder.force_keyframe();
                        }
                        converter.load(&texture);
                        let nv12 = converter.convert().unwrap();
                        encoder.submit(&nv12, next * ticks, ticks).unwrap();
                        next += 1;
                    }
                    None if next == 60 && !draining => {
                        encoder.begin_drain().unwrap();
                        draining = true;
                    }
                    None => thread::sleep(Duration::from_millis(1)),
                }
            }
            gpu.wait_idle(Duration::from_millis(500));
            drop(converter);
            drop(encoder);
        }
        assert!(
            stream.iter().filter(|(_, k)| *k).count() >= 2,
            "two keyframes"
        );
        // A second of a 440 Hz tone.
        let mut aac = AacEncoder::new(128_000).unwrap();
        let pcm: Vec<i16> = (0..48_000)
            .flat_map(|i| {
                let s =
                    ((i as f64 / 48_000.0 * 440.0 * std::f64::consts::TAU).sin() * 8000.0) as i16;
                [s, s]
            })
            .collect();
        let sound = aac.push(&pcm).unwrap();
        assert!(sound.len() > 30);

        let keys = Keys::default();
        let key = ingest::new_key();
        let source = Feed::new();
        keys.add(&key, source.clone(), None);
        let server = RtmpServer::start(IpAddr::V4(Ipv4Addr::LOCALHOST), 0, keys).unwrap();
        let wanted = Arc::new(AtomicBool::new(false));
        let output = Arc::new(
            Output::start(
                OutputConfig::Rtmp(RtmpConfig {
                    url: format!("rtmp://127.0.0.1:{}/live", server.port()),
                    key,
                }),
                wanted,
            )
            .unwrap(),
        );
        let sending = Arc::new(AtomicBool::new(true));
        let sender = {
            let (output, sending) = (output.clone(), sending.clone());
            thread::spawn(move || {
                let mut n = 0usize;
                while sending.load(Ordering::Relaxed) {
                    let (data, keyframe) = &stream[n % stream.len()];
                    output.video(VideoFrame {
                        data: data.clone(),
                        keyframe: *keyframe,
                        captured: Some(SystemTime::now()),
                    });
                    // 1024-sample AAC frames: about one and a half for each picture.
                    for a in [n * 3 / 2, n * 3 / 2 + 1].into_iter().take(1 + n % 2) {
                        output.audio(AudioFrame {
                            data: sound[a % sound.len()].clone(),
                            rtp_time: a as u64 * 1024,
                            captured: Some(SystemTime::now()),
                        });
                    }
                    n += 1;
                    thread::sleep(Duration::from_millis(33));
                }
            })
        };
        let input = ExternalInput {
            feed: source.clone(),
            name: "Test sender".into(),
        };
        let mut audio = source.subscribe(Want::Audio);
        let mut player = ExternalPlayer::open(&input, &gpu.device).unwrap();
        assert_eq!(player.size(), (w, h));
        let (texture, _, _) = player.pending.clone().unwrap();
        let [b, g, r, _] = middle_pixel(&gpu, &texture);
        println!(
            "decoded middle pixel: r {r} g {g} b {b}; feed {:?}",
            source.status()
        );
        assert!(
            r.abs_diff(0xf0) < 24 && g.abs_diff(0x80) < 24 && b.abs_diff(0x20) < 24,
            "orange, not ({r}, {g}, {b})"
        );
        // More pictures keep coming through the converter the pipeline uses.
        let mut converter = Nv12Converter::new(&gpu, w, h, w, h, 30).unwrap();
        let snapshot: SnapshotSlot = Arc::default();
        let (tx, rx) = std::sync::mpsc::channel();
        *snapshot.lock().unwrap() = Some(tx);
        let mut loaded = 0;
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until && loaded < 20 {
            if player.poll(&mut converter, &snapshot).unwrap() {
                loaded += 1;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(loaded >= 20, "{loaded} pictures");
        assert!(!player.lost());
        let jpeg = rx.recv_timeout(Duration::from_secs(1)).unwrap().unwrap();
        assert_eq!(ingest::jpeg_size(&jpeg), Some((w, h)));
        // The sound decodes to a tone.
        let mut decoder: Option<AacDecoder> = None;
        let mut samples = Vec::new();
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until && samples.len() < 48_000 {
            if let Some(Media::Aac { data, config, .. }) = audio.next(Duration::from_millis(100)) {
                let AacConfig::Raw(asc) = config else {
                    panic!("RTMP sound has its configuration")
                };
                let d = decoder.get_or_insert_with(|| AacDecoder::new(&asc).unwrap());
                samples.extend(d.decode(&data).unwrap());
            }
        }
        let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt();
        println!("sound: {} samples, rms {rms:.3}", samples.len());
        assert!(samples.len() >= 48_000 && rms > 0.05, "rms {rms}");
        // A thumbnail from the latest keyframe, as the Studio takes one while the
        // channel does not run.
        let thumb = {
            let key = source.keyframe().unwrap();
            let Media::H264 { data, time_us, .. } = key else {
                panic!("an H.264 keyframe")
            };
            let mut d = H264Decoder::new(&gpu.device).unwrap();
            let mut pictures = d.decode(&data, time_us).unwrap();
            if pictures.is_empty() {
                pictures = d.flush().unwrap();
            }
            aw_capture::snapshot::jpeg(&gpu.device, &pictures[0].texture, 1280, 720).unwrap()
        };
        assert_eq!(ingest::jpeg_size(&thumb), Some((w, h)));

        sending.store(false, Ordering::Relaxed);
        sender.join().unwrap();
        drop(output);
        drop(player);
        drop(converter);
        gpu.wait_idle(Duration::from_millis(500));
    }
}
