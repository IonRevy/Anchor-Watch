//! Streams coming in from devices and other PCs, to become channels: a program on another PC or
//! a GoPro's live stream sending RTMP or SRT here, an IP camera's `http(s)://` link
//! (MJPEG or MPEG-TS), and a GoPro in webcam mode sending MPEG-TS over UDP.
//!
//! Every source has a [`Feed`]: what arrived (compressed H.264 access units or JPEG
//! pictures, AAC frames, with their presentation times), whether it is coming, and why
//! not. Receiving runs for as long as the source is added, so its status and thumbnail
//! work; decoding is the app's business (`aw-decode`) and only happens while someone needs
//! the pictures.
//!
//! - [`RtmpServer`] takes publishers (a streaming program, a GoPro's live stream) by stream key.
//! - [`SrtServer`] takes SRT callers carrying MPEG-TS by stream ID, optionally encrypted.
//! - [`HttpCamera`] reads an IP camera's link, reconnecting with a growing wait.
//! - [`UdpTsListener`] takes MPEG-TS datagrams (GoPro webcam mode) by sender.
//! - [`gopro`] finds GoPros on USB or the network and starts their webcam mode.
//!
//! Keys are random and long; anything presenting a key that is not known is refused.
//! Everything that arrives is data from the network: damaged or hostile input gives a
//! reason in words, never a crash.

mod demux;
mod flv;
pub mod gopro;
mod http;
mod rtmp;
mod srt;
mod udp;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr, TcpListener, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aw_proto::h264;

pub use self::http::{CameraUrl, HttpCamera};
pub use self::rtmp::RtmpServer;
pub use self::srt::SrtServer;
pub use self::udp::UdpTsListener;

/// The ports devices and senders expect; a free one is taken when another program has it.
pub const RTMP_PORT: u16 = 1935;
pub const SRT_PORT: u16 = 9000;
/// Where a GoPro in webcam mode sends its MPEG-TS unless told otherwise.
pub const GOPRO_UDP_PORT: u16 = 8554;

/// Nothing for this long: the source is not sending (any more).
pub const QUIET: Duration = Duration::from_secs(3);
/// How long sound counts as part of the source after the last of it.
const SOUND_GONE: Duration = Duration::from_secs(10);
/// What a subscriber may have waiting before it is cut off (it catches up by
/// subscribing again, from the latest keyframe).
const QUEUE: usize = 2048;
/// The pictures since the latest keyframe are kept, so a decoder that starts now shows
/// the current picture at once, up to this much.
const GOP_UNITS: usize = 600;
const GOP_BYTES: usize = 48 << 20;

/// One unit of compressed media, as it came.
#[derive(Debug, Clone, PartialEq)]
pub enum Media {
    /// One H.264 access unit in Annex B form. Keyframes carry the sequence and picture
    /// parameter sets first. `time_us` is when it is shown, so with B-frames units come
    /// in decode order and their times are not in order.
    H264 {
        data: Arc<[u8]>,
        time_us: i64,
        keyframe: bool,
    },
    /// One JPEG picture (an MJPEG camera).
    Jpeg { data: Arc<[u8]>, time_us: i64 },
    /// AAC: one raw frame (RTMP) or one or more ADTS frames (MPEG-TS).
    Aac {
        data: Arc<[u8]>,
        time_us: i64,
        config: AacConfig,
    },
}

impl Media {
    pub fn time_us(&self) -> i64 {
        match self {
            Media::H264 { time_us, .. }
            | Media::Jpeg { time_us, .. }
            | Media::Aac { time_us, .. } => *time_us,
        }
    }

    pub fn is_video(&self) -> bool {
        !matches!(self, Media::Aac { .. })
    }
}

/// How AAC frames are described.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AacConfig {
    /// Raw frames, described by this AudioSpecificConfig (RTMP's sequence header).
    Raw(Arc<[u8]>),
    /// Each frame has its own ADTS header.
    Adts,
}

/// Whether a source is coming in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FeedState {
    /// Nothing is arriving: no sender yet, or it stopped.
    Waiting,
    Receiving,
    /// It cannot work as it is; the reason says why (and what to change).
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct VideoSize {
    pub width: u32,
    pub height: u32,
    /// Measured from the pictures' times; 0 until known.
    pub fps: u32,
}

/// A source's status, for the Studio.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedStatus {
    pub state: FeedState,
    /// Why it failed, or what is wrong while it waits.
    pub error: Option<String>,
    /// Something worth knowing that does not stop it, e.g. sound that cannot be played.
    pub note: Option<String>,
    pub video: Option<VideoSize>,
    pub has_audio: bool,
    /// Where it comes from, while a sender is connected.
    pub from: Option<String>,
    pub video_units: u64,
    pub keyframes: u64,
    pub audio_units: u64,
    pub bytes: u64,
    /// Senders that connected so far.
    pub sessions: u64,
}

/// What a subscriber wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    Video,
    Audio,
}

struct Subscriber {
    want: Want,
    tx: SyncSender<Media>,
}

#[derive(Default)]
struct Inner {
    /// A sender is connected (RTMP, SRT, an HTTP response), and which session it is.
    from: Option<String>,
    failure: Option<String>,
    note: Option<String>,
    last_media: Option<Instant>,
    last_audio: Option<Instant>,
    size: Option<(u32, u32)>,
    /// Recent pictures' times, for the frame rate.
    times: VecDeque<i64>,
    fps: u32,
    /// The pictures since the latest keyframe (or the latest JPEG).
    gop: Vec<Media>,
    gop_bytes: usize,
    gop_full: bool,
    subscribers: Vec<Subscriber>,
    video_units: u64,
    keyframes: u64,
    audio_units: u64,
    bytes: u64,
    sessions: u64,
}

/// One source's media and status, shared by its receiver and whoever uses it.
#[derive(Default)]
pub struct Feed {
    inner: Mutex<Inner>,
    /// Bumped by every new sender: an older one that is still connected stops.
    session: AtomicU64,
}

impl Feed {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// A sender connected from `from`. Returns its session; [`Feed::is_current`] says
    /// when a newer sender took over (one reconnecting before the old connection died).
    pub fn begin(&self, from: &str) -> u64 {
        let session = self.session.fetch_add(1, Ordering::SeqCst) + 1;
        let mut inner = self.inner.lock().unwrap();
        inner.from = Some(from.to_string());
        inner.failure = None;
        inner.note = None;
        inner.sessions += 1;
        // A new stream may not continue the old one's pictures.
        inner.gop.clear();
        inner.gop_bytes = 0;
        inner.gop_full = false;
        inner.times.clear();
        session
    }

    pub fn is_current(&self, session: u64) -> bool {
        self.session.load(Ordering::SeqCst) == session
    }

    /// Session `session`'s sender went away; `failure` says why if it was a problem.
    pub fn end(&self, session: u64, failure: Option<String>) {
        if !self.is_current(session) {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        inner.from = None;
        if failure.is_some() {
            inner.failure = failure;
        }
    }

    /// The source cannot work as it is (until a new sender or connection).
    pub fn fail(&self, reason: impl Into<String>) {
        self.inner.lock().unwrap().failure = Some(reason.into());
    }

    /// The failure is over (a connection was made again).
    pub fn clear_failure(&self) {
        self.inner.lock().unwrap().failure = None;
    }

    pub fn set_note(&self, note: Option<String>) {
        self.inner.lock().unwrap().note = note;
    }

    /// Takes one unit: counts it, keeps it if it starts or continues the current
    /// pictures, and hands it to every subscriber that wants it.
    pub fn push(&self, media: Media) {
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap();
        inner.last_media = Some(now);
        match &media {
            Media::H264 {
                data,
                time_us,
                keyframe,
            } => {
                inner.video_units += 1;
                inner.bytes += data.len() as u64;
                if *keyframe {
                    inner.keyframes += 1;
                    if let Some(size) = h264_size(data) {
                        inner.size = Some(size);
                    }
                    inner.gop.clear();
                    inner.gop_bytes = 0;
                    inner.gop_full = false;
                }
                inner.frame_time(*time_us);
                inner.keep(&media, *keyframe);
            }
            Media::Jpeg { data, time_us } => {
                inner.video_units += 1;
                inner.keyframes += 1;
                inner.bytes += data.len() as u64;
                if let Some(size) = jpeg_size(data) {
                    inner.size = Some(size);
                }
                inner.frame_time(*time_us);
                inner.gop.clear();
                inner.gop_bytes = 0;
                inner.keep(&media, true);
            }
            Media::Aac { data, .. } => {
                inner.audio_units += 1;
                inner.bytes += data.len() as u64;
                inner.last_audio = Some(now);
            }
        }
        let video = media.is_video();
        inner.subscribers.retain(|s| {
            if (s.want == Want::Video) != video {
                return true;
            }
            match s.tx.try_send(media.clone()) {
                Ok(()) => true,
                // Gone, or so far behind it is better off starting again.
                Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => false,
            }
        });
    }

    pub fn status(&self) -> FeedStatus {
        let inner = self.inner.lock().unwrap();
        let receiving = inner.last_media.is_some_and(|t| t.elapsed() < QUIET);
        let state = if inner.failure.is_some() {
            FeedState::Failed
        } else if receiving {
            FeedState::Receiving
        } else {
            FeedState::Waiting
        };
        FeedStatus {
            state,
            error: inner.failure.clone(),
            note: inner.note.clone(),
            video: inner.size.map(|(width, height)| VideoSize {
                width,
                height,
                fps: inner.fps,
            }),
            has_audio: inner.last_audio.is_some_and(|t| t.elapsed() < SOUND_GONE),
            from: inner.from.clone(),
            video_units: inner.video_units,
            keyframes: inner.keyframes,
            audio_units: inner.audio_units,
            bytes: inner.bytes,
            sessions: inner.sessions,
        }
    }

    /// Media arrived within [`QUIET`].
    pub fn receiving(&self) -> bool {
        self.inner
            .lock()
            .unwrap()
            .last_media
            .is_some_and(|t| t.elapsed() < QUIET)
    }

    /// The latest keyframe (H.264 with its parameter sets) or JPEG, for a thumbnail.
    pub fn keyframe(&self) -> Option<Media> {
        self.inner.lock().unwrap().gop.first().cloned()
    }

    /// Media from now on. Pictures start with those since the latest keyframe, so a
    /// decoder shows the current picture at once.
    pub fn subscribe(self: &Arc<Self>, want: Want) -> Subscription {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let mut inner = self.inner.lock().unwrap();
        if want == Want::Video {
            for m in &inner.gop {
                let _ = tx.try_send(m.clone());
            }
        }
        inner.subscribers.push(Subscriber { want, tx });
        Subscription {
            feed: self.clone(),
            want,
            rx,
        }
    }
}

impl Inner {
    fn keep(&mut self, media: &Media, starts: bool) {
        if self.gop_full || (self.gop.is_empty() && !starts) {
            return;
        }
        let len = match media {
            Media::H264 { data, .. } | Media::Jpeg { data, .. } => data.len(),
            Media::Aac { .. } => return,
        };
        if self.gop.len() >= GOP_UNITS || self.gop_bytes + len > GOP_BYTES {
            // A very long keyframe interval: later decoders wait for the next keyframe.
            self.gop_full = true;
            return;
        }
        self.gop_bytes += len;
        self.gop.push(media.clone());
    }

    /// The frame rate from the pictures' own times (in any order, as B-frames come).
    fn frame_time(&mut self, time_us: i64) {
        if let Some(&last) = self.times.back()
            && (time_us - last).abs() > 2_000_000
        {
            // A jump: a new stream, or a clock that started again.
            self.times.clear();
        }
        self.times.push_back(time_us);
        while self.times.len() > 64 {
            self.times.pop_front();
        }
        if self.times.len() >= 8 {
            let (min, max) = self
                .times
                .iter()
                .fold((i64::MAX, i64::MIN), |(lo, hi), &t| (lo.min(t), hi.max(t)));
            if max > min {
                let fps = (self.times.len() - 1) as f64 * 1e6 / (max - min) as f64;
                self.fps = fps.round().clamp(1.0, 240.0) as u32;
            }
        }
    }
}

/// Media for one user of a feed.
pub struct Subscription {
    feed: Arc<Feed>,
    want: Want,
    rx: Receiver<Media>,
}

impl Subscription {
    /// Everything waiting now. A subscriber that fell too far behind starts again from
    /// the latest keyframe.
    pub fn drain(&mut self) -> Vec<Media> {
        let mut out = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(m) => out.push(m),
                Err(TryRecvError::Empty) => return out,
                Err(TryRecvError::Disconnected) => {
                    *self = self.feed.subscribe(self.want);
                    return out;
                }
            }
        }
    }

    /// The next unit, waiting up to `timeout`.
    pub fn next(&mut self, timeout: Duration) -> Option<Media> {
        match self.rx.recv_timeout(timeout) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => {
                *self = self.feed.subscribe(self.want);
                None
            }
        }
    }
}

/// The picture size from the sequence parameter set in an access unit.
pub fn h264_size(annex_b: &[u8]) -> Option<(u32, u32)> {
    let units = h264::nal_units(annex_b);
    let sps = units.iter().find(|u| h264::nal_type(u) == h264::NAL_SPS)?;
    h264::picture_size(sps).ok()
}

/// A JPEG's size from its frame header.
pub fn jpeg_size(jpeg: &[u8]) -> Option<(u32, u32)> {
    if jpeg.get(..2) != Some(&[0xff, 0xd8]) {
        return None;
    }
    let mut at = 2;
    while at + 4 <= jpeg.len() {
        if jpeg[at] != 0xff {
            return None;
        }
        let marker = jpeg[at + 1];
        if marker == 0xff {
            at += 1;
            continue;
        }
        let len = u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]]) as usize;
        // Start of frame (baseline, extended, progressive, lossless...), not DHT/JPG/DAC.
        if matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            let h = jpeg.get(at + 5..at + 9)?;
            let height = u16::from_be_bytes([h[0], h[1]]) as u32;
            let width = u16::from_be_bytes([h[2], h[3]]) as u32;
            return (width > 0 && height > 0).then_some((width, height));
        }
        if marker == 0xda || len < 2 {
            return None;
        }
        at += 2 + len;
    }
    None
}

/// Stream keys (RTMP) or stream IDs (SRT) the server takes, each for one source, and the
/// sources that ask for no key: a sender whose key is not one of these goes to the first
/// of those that is not receiving yet.
#[derive(Clone, Default)]
pub struct Keys(Arc<Mutex<Known>>);

#[derive(Default)]
struct Known {
    by_key: HashMap<String, KeyEntry>,
    open: Vec<KeyEntry>,
}

#[derive(Clone)]
struct KeyEntry {
    feed: Arc<Feed>,
    /// SRT: the passphrase callers must encrypt with (none: unencrypted).
    passphrase: Option<String>,
}

impl Keys {
    pub fn add(&self, key: &str, feed: Arc<Feed>, passphrase: Option<String>) {
        self.0
            .lock()
            .unwrap()
            .by_key
            .insert(key.to_string(), KeyEntry { feed, passphrase });
    }

    pub fn remove(&self, key: &str) {
        self.0.lock().unwrap().by_key.remove(key);
    }

    /// A source that asks for no key.
    pub fn add_open(&self, feed: Arc<Feed>, passphrase: Option<String>) {
        self.0.lock().unwrap().open.push(KeyEntry { feed, passphrase });
    }

    pub fn remove_open(&self, feed: &Arc<Feed>) {
        self.0.lock().unwrap().open.retain(|e| !Arc::ptr_eq(&e.feed, feed));
    }

    /// The source for a sender with no key of ours: the first that asks for none and is
    /// not receiving (so two senders get two sources), else the first of them (a sender
    /// that comes back takes its place again).
    fn open(&self) -> Option<KeyEntry> {
        let open = self.0.lock().unwrap().open.clone();
        open.iter()
            .find(|e| e.feed.status().state != FeedState::Receiving)
            .or(open.first())
            .cloned()
    }

    /// The source for what a sender presented: by its key, else one that asks for none.
    fn find(&self, presented: &str) -> Option<KeyEntry> {
        self.keyed(presented).or_else(|| self.open())
    }

    /// The source a presented key or stream ID is for. Senders wrap it in different
    /// ways ("KEY?x=1", "live/KEY", "publish:KEY", "#!::r=KEY,m=publish"): any part of
    /// it that is a whole key counts.
    fn keyed(&self, presented: &str) -> Option<KeyEntry> {
        let known = self.0.lock().unwrap();
        let keys = &known.by_key;
        if let Some(e) = keys.get(presented) {
            return Some(e.clone());
        }
        presented
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
            .filter(|part| part.len() >= 8)
            .find_map(|part| keys.get(part).cloned())
    }
}

/// A new stream key: 20 letters and digits (about 100 bits), none easily confused.
pub fn new_key() -> String {
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut bytes = [0u8; 20];
    let _ = getrandom::fill(&mut bytes);
    bytes
        .iter()
        .map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char)
        .collect()
}

/// A TCP listener on `port`, or on any free port if another program has it.
pub(crate) fn bind_tcp(ip: IpAddr, port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind(SocketAddr::new(ip, port))
        .or_else(|_| TcpListener::bind(SocketAddr::new(ip, 0)))
}

pub(crate) fn bind_udp(ip: IpAddr, port: u16) -> std::io::Result<UdpSocket> {
    let socket = UdpSocket::bind(SocketAddr::new(ip, port))
        .or_else(|_| UdpSocket::bind(SocketAddr::new(ip, 0)))?;
    grow_receive_buffer(&socket);
    Ok(socket)
}

/// A keyframe arrives as hundreds of datagrams at once, more than Windows' default 64 KB
/// receive buffer holds; 4 MB holds a couple of seconds of a camera's stream.
fn grow_receive_buffer(socket: &UdpSocket) {
    use std::os::windows::io::AsRawSocket;
    use windows::Win32::Networking::WinSock::{SO_RCVBUF, SOCKET, SOL_SOCKET, setsockopt};
    let size: i32 = 4 << 20;
    // Best effort: the default still works, with more loss in bursts.
    unsafe {
        setsockopt(
            SOCKET(socket.as_raw_socket() as usize),
            SOL_SOCKET,
            SO_RCVBUF,
            Some(&size.to_ne_bytes()),
        );
    }
}

/// This PC's address on the LAN, for what devices are told to send to.
pub fn lan_ip() -> IpAddr {
    crate::rtc::host_ip()
}

/// Microseconds since `start`.
pub(crate) fn since_us(start: Instant) -> i64 {
    start.elapsed().as_micros() as i64
}
