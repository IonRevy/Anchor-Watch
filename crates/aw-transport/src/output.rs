//! Sending the stream to a server as well as to viewers: WHIP (WebRTC), RTMP and SRT.
//!
//! Every output takes the same H.264 the viewers get and one audio track: the app mixes
//! the tracks that are sent and encodes the mix as the protocol wants it, Opus for WHIP
//! and AAC for RTMP and SRT ([`Protocol::audio`]). What the protocols share lives here:
//! the connection made again with the viewers' backoff when it drops, a refusal (a wrong
//! key, an unknown stream) not asked again, frames left out while the connection cannot
//! keep up, and how it goes, for the Studio.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::host::{AudioFrame, VideoFrame};
use crate::rtmp::{self, RtmpConfig};
use crate::srt::{self, SrtConfig};
use crate::web::{Server, Web};
use crate::whip::{self, WhipConfig};

pub const BACKOFF: [Duration; 5] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
];
/// A frame that waited this long to be sent is left out, and so is the video after it up
/// to the next keyframe: a slow connection skips ahead rather than falling behind.
pub(crate) const LATE: Duration = Duration::from_millis(1500);

/// The pacer's floor (8 Mbit/s, in bytes) and the most it sends at once.
const PACE_FLOOR: f64 = 8_000_000.0 / 8.0;
const PACE_BURST: f64 = 16.0 * 1024.0;

/// AAC-LC, 48 kHz, stereo, as an AudioSpecificConfig: what the app's AAC encoder makes
/// (`aw_encode::aac::audio_specific_config`), for RTMP's sequence header and SRT's ADTS.
pub const AAC_CONFIG: [u8; 2] = [0x11, 0x90];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Whip,
    Rtmp,
    Srt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodec {
    /// 20 ms packets, RTP time at 48 kHz.
    Opus,
    /// Raw AAC-LC frames of 1024 samples ([`AAC_CONFIG`]), RTP time at 48 kHz.
    Aac,
}

impl Protocol {
    /// What the output's audio track carries.
    pub fn audio(self) -> AudioCodec {
        match self {
            Protocol::Whip => AudioCodec::Opus,
            Protocol::Rtmp | Protocol::Srt => AudioCodec::Aac,
        }
    }
}

#[derive(Debug, Clone)]
pub enum OutputConfig {
    Whip(WhipConfig),
    Rtmp(RtmpConfig),
    Srt(SrtConfig),
}

impl OutputConfig {
    pub fn protocol(&self) -> Protocol {
        match self {
            OutputConfig::Whip(_) => Protocol::Whip,
            OutputConfig::Rtmp(_) => Protocol::Rtmp,
            OutputConfig::Srt(_) => Protocol::Srt,
        }
    }
}

/// How sending is going, for the Studio.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum OutputState {
    Connecting,
    /// Waiting for a receiver to connect (SRT's listener mode).
    Listening {
        port: u16,
    },
    Sending,
    /// The connection dropped or could not be made; trying again in `in_ms`.
    Retrying {
        attempt: u32,
        in_ms: u64,
        reason: String,
    },
    /// The server refused for good (the key, the path): not tried again.
    Failed {
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputStatus {
    #[serde(flatten)]
    pub state: OutputState,
    pub protocol: Protocol,
    /// The server's name, for people.
    pub server: String,
    /// In the current session.
    pub frames_sent: u64,
    /// In the current session: frames left out because the connection could not keep up.
    pub frames_dropped: u64,
    pub keyframe_requests: u64,
    /// Video and audio, over the last few seconds.
    pub kbps: u64,
    /// Video frames sent a second, over the last few seconds.
    pub fps: f32,
}

pub(crate) enum Media {
    Video(VideoFrame, Instant),
    Audio(AudioFrame, Instant),
}

/// Why a session could not be made.
pub(crate) enum Failure {
    /// Worth trying again.
    Retry(String),
    /// The server said no for good.
    Refused(String),
}

/// What the output's thread and its sessions share with the handle.
pub(crate) struct Shared {
    status: Mutex<OutputStatus>,
    keyframe: Arc<AtomicBool>,
}

impl Shared {
    pub(crate) fn set_state(&self, state: OutputState) {
        self.status.lock().unwrap().state = state;
    }

    /// A session is up: counting starts again.
    pub(crate) fn sending(&self) {
        let mut s = self.status.lock().unwrap();
        s.state = OutputState::Sending;
        s.frames_sent = 0;
        s.frames_dropped = 0;
    }

    pub(crate) fn want_keyframe(&self) {
        self.keyframe.store(true, Ordering::Relaxed);
    }

    /// The server asked for a keyframe.
    pub(crate) fn keyframe_requested(&self) {
        self.want_keyframe();
        self.status.lock().unwrap().keyframe_requests += 1;
    }
}

/// One connection to the server, made by a protocol's `open`.
pub(crate) trait Link {
    /// Sends until stopped or until the media stops coming (None), or until the
    /// connection is lost (why).
    fn run(&mut self, rx: &Receiver<Media>, stop: &AtomicBool, shared: &Shared) -> Option<String>;
    /// Ends the session on the server, as far as it can.
    fn close(&mut self);
    /// Media went out in this session (the backoff starts over).
    fn sent_media(&self) -> bool;
    /// After this session, make the next at once (a listener waiting for the next
    /// receiver) rather than after the backoff.
    fn reopen_at_once(&self) -> bool {
        false
    }
}

/// Sends the stream to one server until dropped.
pub struct Output {
    protocol: Protocol,
    tx: Sender<Media>,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Output {
    /// Starts sending. `keyframe_wanted` is set when the output needs a keyframe: at the
    /// start of every session, after frames were left out, and when the server asks.
    /// An address that cannot be used is an error here; a server that cannot be reached
    /// is tried again and again.
    pub fn start(config: OutputConfig, keyframe_wanted: Arc<AtomicBool>) -> Result<Self> {
        let protocol = config.protocol();
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let shared_with = |server: String| {
            Arc::new(Shared {
                status: Mutex::new(OutputStatus {
                    state: OutputState::Connecting,
                    protocol,
                    server,
                    frames_sent: 0,
                    frames_dropped: 0,
                    keyframe_requests: 0,
                    kbps: 0,
                    fps: 0.0,
                }),
                keyframe: keyframe_wanted,
            })
        };
        let (shared, thread) = match config {
            OutputConfig::Whip(config) => {
                let server = Server::parse(&config.url)?;
                let web = Web::new()?;
                let shared = shared_with(server.display());
                let thread = spawn("whip", rx, &stop, &shared, move |rx, stop, s| {
                    supervise(
                        |_, _, _| whip::Session::open(&config, &server, &web),
                        rx,
                        stop,
                        s,
                    )
                })?;
                (shared, thread)
            }
            OutputConfig::Rtmp(config) => {
                let target = rtmp::Target::parse(&config)?;
                let shared = shared_with(target.display());
                let thread = spawn("rtmp", rx, &stop, &shared, move |rx, stop, s| {
                    supervise(|_, stop, _| rtmp::Session::open(&target, stop), rx, stop, s)
                })?;
                (shared, thread)
            }
            OutputConfig::Srt(config) => {
                let target = srt::Target::parse(&config)?;
                let shared = shared_with(target.display());
                let thread = spawn("srt", rx, &stop, &shared, move |rx, stop, s| {
                    supervise(
                        |rx, stop, s| srt::Session::open(&target, rx, stop, s),
                        rx,
                        stop,
                        s,
                    )
                })?;
                (shared, thread)
            }
        };
        Ok(Self {
            protocol,
            tx,
            shared,
            stop,
            thread: Some(thread),
        })
    }

    pub fn protocol(&self) -> Protocol {
        self.protocol
    }

    pub fn video(&self, frame: VideoFrame) {
        let _ = self.tx.send(Media::Video(frame, Instant::now()));
    }

    /// Audio as [`Protocol::audio`] says.
    pub fn audio(&self, frame: AudioFrame) {
        let _ = self.tx.send(Media::Audio(frame, Instant::now()));
    }

    pub fn status(&self) -> OutputStatus {
        self.shared.status.lock().unwrap().clone()
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The output's thread, which owns the media coming in.
fn spawn(
    name: &str,
    rx: Receiver<Media>,
    stop: &Arc<AtomicBool>,
    shared: &Arc<Shared>,
    body: impl FnOnce(&Receiver<Media>, &AtomicBool, &Shared) + Send + 'static,
) -> Result<JoinHandle<()>> {
    let (stop, shared) = (stop.clone(), shared.clone());
    Ok(thread::Builder::new()
        .name(name.into())
        .spawn(move || body(&rx, &stop, &shared))?)
}

/// Makes sessions with `open` until stopped: again with the backoff when one drops or
/// cannot be made, never again once the server refuses.
fn supervise<L: Link>(
    mut open: impl FnMut(&Receiver<Media>, &AtomicBool, &Shared) -> Result<L, Failure>,
    rx: &Receiver<Media>,
    stop: &AtomicBool,
    shared: &Shared,
) {
    let mut attempt = 0u32;
    while !stop.load(Ordering::Relaxed) {
        shared.set_state(OutputState::Connecting);
        let reason = match open(rx, stop, shared) {
            Ok(mut link) => {
                let reason = link.run(rx, stop, shared);
                link.close();
                if link.sent_media() {
                    attempt = 0;
                }
                match reason {
                    None => return,
                    Some(_) if link.reopen_at_once() => continue,
                    Some(r) => r,
                }
            }
            Err(Failure::Refused(reason)) => {
                shared.set_state(OutputState::Failed { reason });
                // Wait to be stopped; what comes in meanwhile goes nowhere.
                while !stop.load(Ordering::Relaxed) {
                    let _ = rx.recv_timeout(Duration::from_millis(100));
                }
                return;
            }
            Err(Failure::Retry(reason)) => reason,
        };
        if stop.load(Ordering::Relaxed) {
            return;
        }
        attempt += 1;
        let wait = BACKOFF[(attempt as usize - 1).min(BACKOFF.len() - 1)];
        let protocol = shared.status.lock().unwrap().protocol;
        eprintln!("{protocol:?} output: {reason}; again in {wait:?}");
        shared.set_state(OutputState::Retrying {
            attempt,
            in_ms: wait.as_millis() as u64,
            reason,
        });
        let until = Instant::now() + wait;
        while Instant::now() < until && !stop.load(Ordering::Relaxed) {
            let _ = rx.recv_timeout(Duration::from_millis(50));
        }
    }
}

/// The next media to send: waits for it up to 5 ms, or only a millisecond while packets
/// wait for the pacer (a short sleep, which Windows keeps to about that; a wait on the
/// channel can take the system timer's 15 ms).
pub(crate) fn next_media(rx: &Receiver<Media>, pacing: bool) -> Result<Media, RecvTimeoutError> {
    if !pacing {
        return rx.recv_timeout(Duration::from_millis(5));
    }
    thread::sleep(Duration::from_millis(1));
    rx.try_recv().map_err(|e| match e {
        TryRecvError::Empty => RecvTimeoutError::Timeout,
        TryRecvError::Disconnected => RecvTimeoutError::Disconnected,
    })
}

/// Spreads bursts out. A keyframe is dozens of packets at once, more than a receiver's
/// socket may take in one go (MediaMTX lost some on this PC): packets go at twice the
/// rate media came in over the last second, at least 8 Mbit/s, at most 16 KB at once.
pub(crate) struct Pacer {
    tokens: f64,
    refilled: Instant,
    input: VecDeque<(Instant, usize)>,
    input_bytes: usize,
}

impl Default for Pacer {
    fn default() -> Self {
        Self {
            tokens: PACE_BURST,
            refilled: Instant::now(),
            input: VecDeque::new(),
            input_bytes: 0,
        }
    }
}

impl Pacer {
    /// Media handed over to be sent: what the rate follows.
    pub(crate) fn media(&mut self, bytes: usize) {
        self.input.push_back((Instant::now(), bytes));
        self.input_bytes += bytes;
    }

    /// Whether a packet may go now.
    pub(crate) fn ready(&mut self) -> bool {
        let now = Instant::now();
        let cutoff = now - Duration::from_secs(1);
        while let Some(&(t, b)) = self.input.front()
            && t < cutoff
        {
            self.input.pop_front();
            self.input_bytes -= b;
        }
        let rate = (2.0 * self.input_bytes as f64).max(PACE_FLOOR);
        let elapsed = now.duration_since(self.refilled).as_secs_f64();
        self.tokens = (self.tokens + elapsed * rate).min(PACE_BURST);
        self.refilled = now;
        self.tokens > 0.0
    }

    pub(crate) fn sent(&mut self, bytes: usize) {
        self.tokens -= bytes as f64;
    }
}

/// Throws away media that came while there was no session to send it on.
pub(crate) fn discard(rx: &Receiver<Media>) {
    while rx.try_recv().is_ok() {}
}

/// What a session has sent, for the status: frames, and bytes for the bit rate.
#[derive(Default)]
pub(crate) struct Meter {
    recent: VecDeque<(Instant, usize)>,
    /// When each of the last few seconds' video frames went out.
    video: VecDeque<Instant>,
    frames: u64,
    dropped: u64,
    published: Option<Instant>,
    pub(crate) sent_media: bool,
}

impl Meter {
    pub(crate) fn bytes(&mut self, bytes: usize) {
        self.recent.push_back((Instant::now(), bytes));
        self.sent_media = true;
    }

    pub(crate) fn frame(&mut self, bytes: usize) {
        self.frames += 1;
        self.video.push_back(Instant::now());
        self.bytes(bytes);
    }

    pub(crate) fn dropped(&mut self) {
        self.dropped += 1;
    }

    /// Video and audio over the last 3 s.
    pub(crate) fn kbps(&mut self) -> u64 {
        let cutoff = Instant::now() - Duration::from_secs(3);
        while self.recent.front().is_some_and(|(t, _)| *t < cutoff) {
            self.recent.pop_front();
        }
        let bytes: usize = self.recent.iter().map(|(_, b)| b).sum();
        (bytes * 8 / 3 / 1000) as u64
    }

    /// Video frames a second over the last 3 s.
    pub(crate) fn fps(&mut self) -> f32 {
        let cutoff = Instant::now() - Duration::from_secs(3);
        while self.video.front().is_some_and(|t| *t < cutoff) {
            self.video.pop_front();
        }
        self.video.len() as f32 / 3.0
    }

    /// Puts the figures in the status, twice a second.
    pub(crate) fn publish(&mut self, shared: &Shared) {
        if self
            .published
            .is_some_and(|t| t.elapsed() < Duration::from_millis(500))
        {
            return;
        }
        self.published = Some(Instant::now());
        let (kbps, fps) = (self.kbps(), self.fps());
        let mut s = shared.status.lock().unwrap();
        s.kbps = kbps;
        s.fps = fps;
        s.frames_sent = self.frames;
        s.frames_dropped = self.dropped;
    }
}

/// Which frames to send: a session starts with a keyframe, and frames that waited too
/// long ([`LATE`]) are left out, the video up to the next keyframe that is on time.
#[derive(Default)]
pub(crate) struct Gate {
    keyframe_sent: bool,
}

impl Gate {
    pub(crate) fn video(
        &mut self,
        frame: &VideoFrame,
        at: Instant,
        shared: &Shared,
        meter: &mut Meter,
    ) -> bool {
        if at.elapsed() > LATE {
            // Asking for a keyframe now would only add to the backlog; that waits until
            // frames are on time again.
            self.keyframe_sent = false;
            meter.dropped();
            return false;
        }
        if !self.keyframe_sent && !frame.keyframe {
            shared.want_keyframe();
            return false;
        }
        self.keyframe_sent = true;
        true
    }

    /// Audio goes out once the picture has started, unless it is late.
    pub(crate) fn audio(&self, at: Instant) -> bool {
        self.keyframe_sent && at.elapsed() <= LATE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared() -> Shared {
        Shared {
            status: Mutex::new(OutputStatus {
                state: OutputState::Connecting,
                protocol: Protocol::Rtmp,
                server: String::new(),
                frames_sent: 0,
                frames_dropped: 0,
                keyframe_requests: 0,
                kbps: 0,
                fps: 0.0,
            }),
            keyframe: Arc::default(),
        }
    }

    fn frame(keyframe: bool) -> VideoFrame {
        VideoFrame {
            data: vec![0; 10],
            keyframe,
            captured: None,
        }
    }

    #[test]
    fn the_pacer_spreads_a_burst_out() {
        let mut pacer = Pacer::default();
        let mut sent = 0;
        while pacer.ready() && sent < 100_000 {
            pacer.sent(1200);
            sent += 1200;
        }
        assert!(
            (16 * 1024..16 * 1024 + 1200).contains(&sent),
            "{sent} at once"
        );
        // 8 Mbit/s with no media yet: about 10 KB in 10 ms.
        std::thread::sleep(Duration::from_millis(10));
        let mut later = 0;
        while pacer.ready() {
            pacer.sent(1200);
            later += 1200;
        }
        assert!((8_000..30_000).contains(&later), "{later} after 10 ms");
        // Media at 2 MB/s doubles that.
        for _ in 0..2000 {
            pacer.media(1000);
        }
        assert!(pacer.input_bytes == 2_000_000);
    }

    #[test]
    fn sessions_start_with_a_keyframe_and_late_frames_skip_to_the_next() {
        let (shared, mut meter, mut gate) = (shared(), Meter::default(), Gate::default());
        let now = Instant::now();
        assert!(!gate.video(&frame(false), now, &shared, &mut meter));
        assert!(
            shared.keyframe.swap(false, Ordering::Relaxed),
            "one asked for"
        );
        assert!(!gate.audio(now), "no sound before the picture");
        assert!(gate.video(&frame(true), now, &shared, &mut meter));
        assert!(gate.video(&frame(false), now, &shared, &mut meter));
        assert!(gate.audio(now));

        // Behind: left out, and no keyframe asked for while behind.
        let late = now - LATE - Duration::from_millis(1);
        assert!(!gate.video(&frame(false), late, &shared, &mut meter));
        assert!(!gate.video(&frame(true), late, &shared, &mut meter));
        assert!(!gate.audio(late));
        assert!(!shared.keyframe.load(Ordering::Relaxed));
        assert_eq!(meter.dropped, 2);
        // On time again: waits for a keyframe, and asks for one.
        assert!(!gate.video(&frame(false), now, &shared, &mut meter));
        assert!(shared.keyframe.load(Ordering::Relaxed));
        assert!(gate.video(&frame(true), now, &shared, &mut meter));
    }
}
