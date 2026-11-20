//! What a watched channel's player shows: the live stream, or the rewind cache.
//!
//! Every frame the viewer receives is recorded in the cache (`aw-cache`); while live it
//! also goes straight to the page. Pausing or seeking hands the page over to a playback
//! thread, which reads the cache and sends frames at the pace they first arrived. That
//! thread hands back to live when it catches up with the recording, or at once when the
//! viewer asks for live: the host is asked for a keyframe, and the live stream takes
//! over from it, so going live never waits for the host's next scheduled keyframe.
//!
//! The page's decoders see one stream either way. Two flags (`pipeline::frame`) tell
//! them what changed: preroll pictures, decoded only to reach a seek's target from the
//! keyframe before it, and the jump at the start of each seek and each return to live.

use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aw_cache::{Cache, Gap, Position, Reader, Record, STREAM_VIDEO, Timeline};
use serde::Serialize;
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};

use crate::pipeline::frame::{self, FLAG_JUMP, FLAG_KEYFRAME, FLAG_PREROLL};

/// Records further apart than this sit either side of a gap (the connection was down).
/// Playback skips the gap instead of holding a still picture.
const GAP_SKIP_MS: f64 = 1000.0;
/// How often to ask the host again for a keyframe while waiting to go live.
const KEYFRAME_RETRY: Duration = Duration::from_secs(1);
/// A seek this close to the newest record goes live instead.
const LIVE_EDGE_MS: f64 = 500.0;
/// How far short of a recording's end a playback with no live stream stops seeking.
const NEWEST_SHOWN_MS: f64 = 100.0;
/// Preroll pictures go to the page in batches of about this size.
const BATCH_BYTES: usize = 512 << 10;

pub struct Playback {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    /// The session is this playback's own recording, ended when it goes. False when it
    /// plays what something else records ([`Playback::of`]).
    records: bool,
}

struct Shared {
    /// The cache and the session being recorded in it. None when the cache could not be
    /// used, which leaves the player live only.
    cache: Option<(Arc<Cache>, i64)>,
    state: Mutex<State>,
    changed: Condvar,
    request_keyframe: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

struct State {
    page: Page,
    mode: Mode,
    /// There is a live stream to go back to. False for a playback of what something
    /// else records ([`Playback::of`]): where another would go live, it pauses.
    live: bool,
    /// When the last picture or sound sent to the page arrived from the host.
    position_ms: Option<f64>,
    /// Where the record after the last one sent starts: playback carries on from here
    /// after a pause, without starting the decoder again.
    resume_at: Option<Position>,
    /// Bumped whenever the plan changes, so the playback thread drops what it was doing.
    generation: u64,
    asked_keyframe: Option<Instant>,
    error: Option<String>,
    stop: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    Live,
    /// Waiting for the keyframe asked for to go live; the picture holds still meanwhile.
    JoiningLive,
    Playing,
    Paused,
    /// Decoding from the keyframe before `target_ms` up to it, then playing or holding.
    Seeking {
        target_ms: f64,
        then_play: bool,
    },
}

/// The player's state, for the transport bar under a watched stream.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackView {
    /// False when the cache could not be used: the player can only show live.
    can_rewind: bool,
    /// "live", "joiningLive", "playing", "paused" or "seeking".
    mode: &'static str,
    /// Pictures move, or will once a seek or the return to live is done.
    playing: bool,
    position_ms: Option<f64>,
    /// The oldest moment that can be played, and the newest recorded.
    start_ms: Option<f64>,
    end_ms: Option<f64>,
    gaps: Vec<Gap>,
    /// What the whole cache takes on disk.
    bytes: u64,
    error: Option<String>,
}

impl Playback {
    /// Starts live, sending messages for the page (`pipeline::frame`) to `media`. `cache`
    /// is where to record, and the session id.
    pub fn start(
        cache: Option<(Arc<Cache>, i64)>,
        media: impl FnMut(Vec<u8>) + Send + 'static,
    ) -> Self {
        Self::new(cache, media, true)
    }

    /// Plays back a session that something else records and goes on recording (the
    /// Studio's recording, in its clip studio). Nothing arrives live here, so it shows
    /// only what it is paused on, sought to or playing; the session is not ended with it.
    pub fn of(
        cache: Arc<Cache>,
        session: i64,
        media: impl FnMut(Vec<u8>) + Send + 'static,
    ) -> Self {
        Self::new(Some((cache, session)), media, false)
    }

    fn new(
        cache: Option<(Arc<Cache>, i64)>,
        media: impl FnMut(Vec<u8>) + Send + 'static,
        records: bool,
    ) -> Self {
        let shared = Arc::new(Shared {
            cache,
            state: Mutex::new(State {
                page: Page {
                    media: Box::new(media),
                    video_seq: 0,
                    audio_seq: [0; 8],
                    audio_jump: [false; 8],
                    batch: Vec::new(),
                },
                mode: if records { Mode::Live } else { Mode::Paused },
                live: records,
                position_ms: None,
                resume_at: None,
                generation: 0,
                asked_keyframe: None,
                error: None,
                stop: false,
            }),
            changed: Condvar::new(),
            request_keyframe: OnceLock::new(),
        });
        let thread = shared.cache.is_some().then(|| {
            let shared = shared.clone();
            thread::Builder::new()
                .name("watch playback".into())
                .spawn(move || run(&shared))
        });
        let thread = match thread {
            Some(Ok(t)) => Some(t),
            Some(Err(e)) => {
                eprintln!("playback: no thread: {e}");
                None
            }
            None => None,
        };
        Self {
            shared,
            thread,
            records,
        }
    }

    /// The cache and the session being recorded in it, if recording.
    pub fn recording(&self) -> Option<(Arc<Cache>, i64)> {
        self.shared.cache.clone()
    }

    /// How to ask the host for a keyframe (`WatchSession::keyframe_requester`).
    pub fn set_keyframe_requester(&self, request: impl Fn() + Send + Sync + 'static) {
        let _ = self.shared.request_keyframe.set(Box::new(request));
    }

    /// A frame from the host: recorded, and shown at once while live.
    pub fn on_media(&self, record: Record) {
        let shared = &self.shared;
        let mut st = shared.state.lock().unwrap();
        let at = match &shared.cache {
            Some((cache, session)) => match cache.append_to(*session, &record) {
                Ok(at) => Some(at),
                Err(e) => {
                    if st.error.is_none() {
                        eprintln!("rewind cache: {e:#}");
                        st.error = Some(format!("Rewind stopped recording: {e:#}."));
                    }
                    None
                }
            },
            None => None,
        };
        let flags = match st.mode {
            Mode::Live => 0,
            // The keyframe asked for: live takes over from it.
            Mode::JoiningLive if record.is_keyframe() => {
                st.mode = Mode::Live;
                st.generation += 1;
                shared.changed.notify_all();
                FLAG_JUMP
            }
            _ => return,
        };
        st.page.send(&record, flags, record.captured_ms);
        st.position_ms = Some(record.time_ms);
        st.resume_at = at.map(|at| at.after(&record));
    }

    /// The connection dropped: the cache marks a gap, which the next frame closes. While
    /// live, the first sound after the reconnect restarts its timing, whichever reaches
    /// the page first, that sound or the `connected` event.
    pub fn on_disconnected(&self) {
        {
            let mut st = self.shared.state.lock().unwrap();
            if matches!(st.mode, Mode::Live | Mode::JoiningLive) {
                st.page.audio_jump = [true; 8];
            }
        }
        if let Some((cache, session)) = &self.shared.cache
            && let Err(e) = cache.gap_started_in(*session)
        {
            eprintln!("rewind cache: {e:#}");
        }
    }

    pub fn pause(&self) -> PlaybackView {
        self.command(|st, _| {
            st.mode = match st.mode {
                Mode::Seeking { target_ms, .. } => Mode::Seeking {
                    target_ms,
                    then_play: false,
                },
                _ => Mode::Paused,
            };
        })
    }

    pub fn play(&self) -> PlaybackView {
        self.command(|st, _| {
            st.mode = match st.mode {
                Mode::Paused => Mode::Playing,
                Mode::Seeking { target_ms, .. } => Mode::Seeking {
                    target_ms,
                    then_play: true,
                },
                other => other,
            };
        })
    }

    /// Plays from `target_ms` (arrival time). Past the newest record: live.
    pub fn seek(&self, target_ms: f64) -> PlaybackView {
        self.command(|st, timeline| seek(st, timeline, target_ms))
    }

    /// Seeks `by_ms` from where playback is now; negative goes back.
    pub fn skip(&self, by_ms: f64) -> PlaybackView {
        self.command(|st, timeline| {
            let from = match st.mode {
                Mode::Seeking { target_ms, .. } => Some(target_ms),
                _ => st.position_ms,
            };
            if let Some(from) = from {
                seek(st, timeline, from + by_ms);
            }
        })
    }

    pub fn go_live(&self) -> PlaybackView {
        self.command(|st, _| go_live(st))
    }

    pub fn view(&self) -> PlaybackView {
        let timeline = self.timeline();
        let st = self.shared.state.lock().unwrap();
        let (mode, playing) = match st.mode {
            Mode::Live => ("live", true),
            Mode::JoiningLive => ("joiningLive", true),
            Mode::Playing => ("playing", true),
            Mode::Paused => ("paused", false),
            Mode::Seeking { then_play, .. } => ("seeking", then_play),
        };
        let position_ms = match st.mode {
            Mode::Seeking { target_ms, .. } => Some(target_ms),
            _ => st.position_ms,
        };
        PlaybackView {
            can_rewind: self.shared.cache.is_some(),
            mode,
            playing,
            position_ms,
            start_ms: timeline.start_ms,
            end_ms: timeline.end_ms,
            gaps: timeline.gaps,
            bytes: timeline.bytes,
            error: st.error.clone(),
        }
    }

    fn timeline(&self) -> Timeline {
        let empty = || Timeline {
            start_ms: None,
            end_ms: None,
            gaps: Vec::new(),
            bytes: 0,
        };
        match &self.shared.cache {
            Some((cache, session)) => cache.timeline(*session).unwrap_or_else(|e| {
                eprintln!("rewind cache: {e:#}");
                empty()
            }),
            None => empty(),
        }
    }

    /// Applies a change from the viewer and tells the playback thread.
    fn command(&self, change: impl FnOnce(&mut State, &Timeline)) -> PlaybackView {
        if self.shared.cache.is_some() {
            let timeline = self.timeline();
            let mut st = self.shared.state.lock().unwrap();
            let before = st.mode;
            change(&mut st, &timeline);
            if st.mode != before {
                st.generation += 1;
                self.shared.changed.notify_all();
            }
        }
        self.view()
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.shared.state.lock().unwrap().stop = true;
        self.shared.changed.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if self.records
            && let Some((cache, session)) = &self.shared.cache
            && let Err(e) = cache.end(*session)
        {
            eprintln!("rewind cache: {e:#}");
        }
    }
}

fn seek(st: &mut State, timeline: &Timeline, target_ms: f64) {
    let (Some(start), Some(end)) = (timeline.start_ms, timeline.end_ms) else {
        return;
    };
    if st.live && target_ms >= end - LIVE_EDGE_MS {
        go_live(st);
        return;
    }
    let then_play = match st.mode {
        Mode::Paused => false,
        Mode::Seeking { then_play, .. } => then_play,
        _ => true,
    };
    // With no live stream to hand over to, the newest moment that can be shown is the
    // last picture recorded: the target stays a little short of the end, so there is one
    // at or after it.
    let last = if st.live {
        f64::INFINITY
    } else {
        (end - NEWEST_SHOWN_MS).max(start)
    };
    st.mode = Mode::Seeking {
        target_ms: target_ms.max(start).min(last),
        then_play,
    };
}

fn go_live(st: &mut State) {
    if !st.live {
        st.mode = Mode::Paused;
    } else if !matches!(st.mode, Mode::Live | Mode::JoiningLive) {
        st.mode = Mode::JoiningLive;
        st.asked_keyframe = None;
    }
}

/// Where playback goes when there is nothing more to play: live, from the next record
/// (`joined`: it carries on from exactly here) or from a keyframe asked for; paused when
/// there is no live stream.
fn rest(st: &State, joined: bool) -> Mode {
    match (st.live, joined) {
        (false, _) => Mode::Paused,
        (true, true) => Mode::Live,
        (true, false) => Mode::JoiningLive,
    }
}

/// The page's media channel, with the sequence numbers its decoders count by.
struct Page {
    media: Box<dyn FnMut(Vec<u8>) + Send>,
    video_seq: u32,
    audio_seq: [u32; 8],
    /// Audio tracks whose next packet carries the last jump on to them.
    audio_jump: [bool; 8],
    /// Preroll pictures waiting to go as one message.
    batch: Vec<u8>,
}

impl Page {
    fn send(&mut self, record: &Record, flags: u8, captured_ms: f64) {
        self.flush();
        if let Some(message) = self.message(record, flags, captured_ms) {
            (self.media)(message);
        }
    }

    /// Queues a preroll picture. They go out in batches: a seek can need hundreds at once.
    /// Anything sent after them goes after the batch.
    fn queue(&mut self, record: &Record, flags: u8) {
        let Some(message) = self.message(record, flags, f64::NAN) else {
            return;
        };
        if self.batch.is_empty() {
            self.batch = frame::encode(0, 0, frame::STREAM_BATCH, f64::NAN, now_ms(), &[]);
        }
        self.batch
            .extend_from_slice(&(message.len() as u32).to_le_bytes());
        self.batch.extend_from_slice(&message);
        if self.batch.len() >= BATCH_BYTES {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if !self.batch.is_empty() {
            let batch = std::mem::take(&mut self.batch);
            (self.media)(batch);
        }
    }

    /// The message for `record`, numbered for its stream. None for a track the page
    /// does not play.
    fn message(&mut self, record: &Record, flags: u8, captured_ms: f64) -> Option<Vec<u8>> {
        let mut flags = flags
            | if record.is_keyframe() {
                FLAG_KEYFRAME
            } else {
                0
            };
        let seq = if record.stream == STREAM_VIDEO {
            if flags & FLAG_JUMP != 0 {
                self.audio_jump = [true; 8];
            }
            &mut self.video_seq
        } else {
            let track = record.stream as usize - 1;
            match (
                self.audio_seq.get_mut(track),
                self.audio_jump.get_mut(track),
            ) {
                (Some(seq), Some(jump)) => {
                    if std::mem::take(jump) {
                        flags |= FLAG_JUMP;
                    }
                    seq
                }
                _ => return None,
            }
        };
        let message = frame::encode(
            *seq,
            flags,
            record.stream,
            captured_ms,
            now_ms(),
            &record.data,
        );
        *seq = seq.wrapping_add(1);
        Some(message)
    }
}

/// One run through the cache, from a seek or a resume, until something replaces it.
struct Plan {
    generation: u64,
    reader: Reader,
    /// A moment on the wall clock and the arrival time that plays at it.
    anchor: Option<(Instant, f64)>,
    last_ms: Option<f64>,
    /// The next picture sent starts afresh (after a seek).
    jump: bool,
}

impl Plan {
    fn flags_for(&mut self, record: &Record) -> u8 {
        if record.stream == STREAM_VIDEO && std::mem::take(&mut self.jump) {
            FLAG_JUMP
        } else {
            0
        }
    }
}

/// Asks Windows to wake waiting threads to the millisecond, for as long as it lives. The
/// default 15.6 ms tick would deliver 20 ms audio packets late enough to run the page's
/// audio buffer dry now and then.
struct FineTimer;

impl FineTimer {
    fn new() -> Self {
        unsafe { timeBeginPeriod(1) };
        Self
    }
}

impl Drop for FineTimer {
    fn drop(&mut self) {
        unsafe { timeEndPeriod(1) };
    }
}

/// The playback thread: plays the cache while the viewer is rewound.
fn run(shared: &Shared) {
    let Some((cache, session)) = shared.cache.clone() else {
        return;
    };
    let mut plan: Option<Plan> = None;
    // Only while playing: idle, the thread leaves the system timer alone.
    let mut timer: Option<FineTimer> = None;
    let mut st = shared.state.lock().unwrap();
    loop {
        if st.stop {
            return;
        }
        match st.mode {
            Mode::Live | Mode::Paused => {
                plan = None;
                timer = None;
                st = shared.changed.wait(st).unwrap();
                continue;
            }
            Mode::JoiningLive => {
                plan = None;
                timer = None;
                if st
                    .asked_keyframe
                    .is_none_or(|t| t.elapsed() >= KEYFRAME_RETRY)
                {
                    st.asked_keyframe = Some(Instant::now());
                    if let Some(request) = shared.request_keyframe.get() {
                        request();
                    }
                }
                st = shared
                    .changed
                    .wait_timeout(st, KEYFRAME_RETRY / 4)
                    .unwrap()
                    .0;
                continue;
            }
            Mode::Playing | Mode::Seeking { .. } => {
                timer.get_or_insert_with(FineTimer::new);
            }
        }

        // Something changed since the plan was made: start a new one where it says.
        let mut p = match plan.take() {
            Some(p) if p.generation == st.generation => p,
            _ => {
                let (from, jump) = match st.mode {
                    Mode::Seeking { target_ms, .. } => (
                        cache
                            .keyframe_near(session, target_ms)
                            .ok()
                            .flatten()
                            .map(|k| k.position),
                        true,
                    ),
                    _ => (st.resume_at, false),
                };
                let Some(from) = from else {
                    // Nothing recorded to play from.
                    st.mode = rest(&st, false);
                    st.generation += 1;
                    continue;
                };
                // Sound restarts its timing at every new run (resuming too), so the pause
                // before it is not taken for a dropout.
                st.page.audio_jump = [true; 8];
                Plan {
                    generation: st.generation,
                    reader: cache.reader(session, from),
                    anchor: None,
                    last_ms: None,
                    jump,
                }
            }
        };

        // Read without the lock, so recording carries on meanwhile.
        drop(st);
        let next = p.reader.next_record();
        st = shared.state.lock().unwrap();
        if st.stop {
            return;
        }
        if st.generation != p.generation {
            continue;
        }
        let next = match next {
            // Caught up. Nothing is recorded while the lock is held, so look once more...
            Ok(None) => p.reader.next_record(),
            other => other,
        };
        let (at, record) = match next {
            Ok(Some(found)) => found,
            Ok(None) => {
                // ...and with still nothing new, live carries on from exactly here.
                st.mode = rest(&st, true);
                st.generation += 1;
                continue;
            }
            Err(e) => {
                eprintln!("playback: {e:#}");
                st.error = Some(format!("Could not read the rewind cache: {e:#}."));
                st.mode = rest(&st, false);
                st.generation += 1;
                continue;
            }
        };

        if let Mode::Seeking {
            target_ms,
            then_play,
        } = st.mode
        {
            if record.time_ms < target_ms {
                // On the way to the target: pictures are decoded but not shown, sound skipped.
                if record.stream == STREAM_VIDEO {
                    let flags = FLAG_PREROLL | p.flags_for(&record);
                    st.page.queue(&record, flags);
                }
                plan = Some(p);
                continue;
            }
            if !then_play {
                // Hold on the first picture at the target.
                if record.stream == STREAM_VIDEO {
                    let flags = p.flags_for(&record);
                    st.page.send(&record, flags, f64::NAN);
                    st.position_ms = Some(record.time_ms);
                    st.resume_at = Some(at.after(&record));
                    st.mode = Mode::Paused;
                    st.generation += 1;
                } else {
                    plan = Some(p);
                }
                continue;
            }
            // At the target: play on from here with this plan.
            st.mode = Mode::Playing;
        }

        // Pace records as they arrived. A jump in arrival times is a gap: skip it.
        let continuous = p
            .last_ms
            .is_some_and(|last| (0.0..=GAP_SKIP_MS).contains(&(record.time_ms - last)));
        if !continuous || p.anchor.is_none() {
            p.anchor = Some((Instant::now(), record.time_ms));
        }
        let (anchor_at, anchor_ms) = p.anchor.expect("set above");
        let due =
            anchor_at + Duration::from_secs_f64((record.time_ms - anchor_ms).max(0.0) / 1000.0);
        loop {
            let now = Instant::now();
            if now >= due || st.stop || st.generation != p.generation {
                break;
            }
            st = shared.changed.wait_timeout(st, due - now).unwrap().0;
        }
        if st.stop {
            return;
        }
        if st.generation != p.generation {
            continue;
        }
        let flags = p.flags_for(&record);
        st.page.send(&record, flags, f64::NAN);
        st.position_ms = Some(record.time_ms);
        st.resume_at = Some(at.after(&record));
        p.last_ms = Some(record.time_ms);
        plan = Some(p);
    }
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        * 1000.0
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use aw_cache::{Limits, SessionInfo};

    use super::*;
    use crate::pipeline::frame::{FLAG_KEYFRAME, HEADER_LEN, STREAM_BATCH};

    /// A message the page got, unpacked from batches.
    #[derive(Debug)]
    struct Sent {
        stream: u8,
        flags: u8,
        /// Which frame: its time after the rig started, in ms.
        at: u32,
    }

    impl Sent {
        fn has(&self, flag: u8) -> bool {
            self.flags & flag != 0
        }
    }

    /// A cache in a fresh folder, a playback recording into it, and what the page got.
    struct Rig {
        dir: PathBuf,
        cache: Option<Arc<Cache>>,
        playback: Option<Playback>,
        messages: Arc<Mutex<Vec<Vec<u8>>>>,
        keyframes_asked: Arc<AtomicUsize>,
        t0: f64,
    }

    impl Rig {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("aw-playback-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let limits = Limits {
                max_ms: 3_600_000.0,
                max_bytes: 1 << 30,
            };
            let cache = Cache::open(&dir, limits).unwrap().cache;
            let session = cache
                .begin(&SessionInfo {
                    host_name: "Chris".into(),
                    code: "K7Q-4MZ".into(),
                    tracks: vec!["Desktop".into()],
                })
                .unwrap();
            let messages = Arc::new(Mutex::new(Vec::new()));
            let sink = messages.clone();
            let playback = Playback::start(Some((cache.clone(), session)), move |m| {
                sink.lock().unwrap().push(m)
            });
            let keyframes_asked = Arc::new(AtomicUsize::new(0));
            let asked = keyframes_asked.clone();
            playback.set_keyframe_requester(move || {
                asked.fetch_add(1, Ordering::Relaxed);
            });
            Self {
                dir,
                cache: Some(cache),
                playback: Some(playback),
                messages,
                keyframes_asked,
                t0: now_ms(),
            }
        }

        fn playback(&self) -> &Playback {
            self.playback.as_ref().unwrap()
        }

        fn video(&self, at: u32, keyframe: bool) {
            self.feed(at, STREAM_VIDEO, keyframe);
        }

        fn audio(&self, at: u32) {
            self.feed(at, 1, false);
        }

        /// Video every 20 ms over [from, to), a keyframe at `from`, audio between.
        fn stream(&self, from: u32, to: u32) {
            for at in (from..to).step_by(20) {
                self.video(at, at == from);
                self.audio(at + 10);
            }
        }

        fn feed(&self, at: u32, stream: u8, keyframe: bool) {
            self.playback().on_media(Record {
                time_ms: self.t0 + at as f64,
                captured_ms: f64::NAN,
                stream,
                flags: if keyframe { aw_cache::FLAG_KEYFRAME } else { 0 },
                data: at.to_le_bytes().to_vec(),
            });
        }

        fn at(&self, ms: u32) -> f64 {
            self.t0 + ms as f64
        }

        fn sent(&self) -> Vec<Sent> {
            fn unpack(message: &[u8], out: &mut Vec<Sent>) {
                if message[5] == STREAM_BATCH {
                    let mut at = HEADER_LEN;
                    while at + 4 <= message.len() {
                        let len =
                            u32::from_le_bytes(message[at..at + 4].try_into().unwrap()) as usize;
                        unpack(&message[at + 4..at + 4 + len], out);
                        at += 4 + len;
                    }
                    return;
                }
                out.push(Sent {
                    stream: message[5],
                    flags: message[4],
                    at: u32::from_le_bytes(message[HEADER_LEN..HEADER_LEN + 4].try_into().unwrap()),
                });
            }
            let mut out = Vec::new();
            for m in self.messages.lock().unwrap().iter() {
                unpack(m, &mut out);
            }
            out
        }

        fn clear(&self) {
            self.messages.lock().unwrap().clear();
        }

        fn mode(&self) -> &'static str {
            self.playback().view().mode
        }

        /// Waits up to 3 s for `done`.
        fn wait_for(&self, done: impl Fn(&Rig) -> bool) -> bool {
            let until = Instant::now() + Duration::from_secs(3);
            while Instant::now() < until {
                if done(self) {
                    return true;
                }
                thread::sleep(Duration::from_millis(5));
            }
            done(self)
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            drop(self.playback.take());
            drop(self.cache.take());
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn video_at(sent: &[Sent]) -> Vec<u32> {
        sent.iter()
            .filter(|s| s.stream == STREAM_VIDEO)
            .map(|s| s.at)
            .collect()
    }

    /// The Studio's clip studio plays a recording that goes on being made: it shows the
    /// moment asked for, and closing it leaves the recording running.
    #[test]
    fn playing_a_recording_that_something_else_makes_does_not_end_it() {
        let rig = Rig::new("of");
        rig.stream(0, 400);
        let cache = rig.cache.clone().unwrap();
        let session = cache.recording().unwrap();
        let shown = Arc::new(Mutex::new(Vec::new()));
        let sink = shown.clone();
        let look = Playback::of(cache.clone(), session, move |m| {
            sink.lock().unwrap().push(m)
        });
        look.pause();
        look.seek(rig.at(200));
        assert!(rig.wait_for(|_| !shown.lock().unwrap().is_empty()));
        assert_eq!(look.view().mode, "paused");
        // Past the newest moment there is no live stream to join: it holds on the last
        // picture there is.
        shown.lock().unwrap().clear();
        look.seek(rig.at(10_000));
        assert!(
            rig.wait_for(|_| look.view().mode == "paused" && !shown.lock().unwrap().is_empty())
        );
        look.go_live();
        assert_eq!(look.view().mode, "paused");
        drop(look);
        assert_eq!(cache.recording(), Some(session));
        // The recording takes what comes next.
        rig.stream(400, 600);
        let timeline = cache.timeline(session).unwrap();
        assert!(timeline.end_ms.unwrap() >= rig.at(580));
    }

    #[test]
    fn live_frames_go_straight_through() {
        let rig = Rig::new("live");
        rig.stream(0, 100);
        let sent = rig.sent();
        assert_eq!(sent.len(), 10);
        assert!(sent[0].has(FLAG_KEYFRAME));
        assert!(
            sent.iter()
                .all(|s| !s.has(FLAG_PREROLL) && !s.has(FLAG_JUMP))
        );
        assert_eq!(rig.mode(), "live");
    }

    #[test]
    fn pause_holds_and_play_carries_on_from_the_cache() {
        let rig = Rig::new("pause");
        rig.stream(0, 60);
        let view = rig.playback().pause();
        assert_eq!((view.mode, view.playing), ("paused", false));
        rig.clear();
        for at in [60, 80, 100] {
            rig.video(at, false);
            rig.audio(at + 10);
        }
        thread::sleep(Duration::from_millis(100));
        assert!(rig.sent().is_empty(), "nothing while paused");

        rig.playback().play();
        assert!(rig.wait_for(|r| r.mode() == "live"), "caught up, so live");
        let sent = rig.sent();
        assert_eq!(
            video_at(&sent),
            [60, 80, 100],
            "carried on from the next frame"
        );
        let (video, audio): (Vec<&Sent>, Vec<&Sent>) =
            sent.iter().partition(|s| s.stream == STREAM_VIDEO);
        assert!(
            video.iter().all(|s| !s.has(FLAG_JUMP)),
            "the decoder carries on"
        );
        assert!(audio[0].has(FLAG_JUMP), "sound restarts its timing");
        assert!(audio[1..].iter().all(|s| !s.has(FLAG_JUMP)));

        rig.video(120, false);
        assert_eq!(video_at(&rig.sent()).last(), Some(&120), "then live again");
    }

    #[test]
    fn a_seek_decodes_from_the_keyframe_before_and_shows_from_the_target() {
        let rig = Rig::new("seek");
        rig.stream(0, 1000);
        rig.stream(1000, 2600);
        rig.clear();

        rig.playback().seek(rig.at(1500));
        assert!(rig.wait_for(|r| r.sent().iter().any(|s| s.at == 1500)));
        let sent = rig.sent();
        let first = &sent[0];
        assert_eq!(first.at, 1000, "from the keyframe before the target");
        assert!(first.has(FLAG_KEYFRAME) && first.has(FLAG_JUMP) && first.has(FLAG_PREROLL));
        let target = sent.iter().position(|s| s.at == 1500).unwrap();
        assert!(sent[..target].iter().all(|s| s.has(FLAG_PREROLL)));
        assert!(
            sent[..target].iter().all(|s| s.stream == STREAM_VIDEO),
            "no sound before the target"
        );
        assert!(!sent[target].has(FLAG_PREROLL));
        // The first sound after the jump carries it, so audio restarts its timing.
        assert!(rig.wait_for(|r| r.sent().iter().filter(|s| s.stream == 1).count() >= 2));
        let sent = rig.sent();
        let audio: Vec<&Sent> = sent.iter().filter(|s| s.stream == 1).collect();
        assert!(audio[0].has(FLAG_JUMP) && !audio.get(1).is_some_and(|a| a.has(FLAG_JUMP)));

        // Playing from 1.5 s to the end of what was recorded takes about 1.1 s.
        assert!(rig.wait_for(|r| r.mode() == "live"));
        assert_eq!(video_at(&rig.sent()).last(), Some(&2580));
    }

    #[test]
    fn a_paused_seek_shows_one_picture() {
        let rig = Rig::new("paused-seek");
        rig.stream(0, 1600);
        rig.playback().pause();
        rig.clear();
        rig.playback().seek(rig.at(500));
        assert!(rig.wait_for(|r| r.mode() == "paused" && !r.sent().is_empty()));
        thread::sleep(Duration::from_millis(100));
        let shown: Vec<u32> = rig
            .sent()
            .iter()
            .filter(|s| !s.has(FLAG_PREROLL))
            .map(|s| s.at)
            .collect();
        assert_eq!(shown, [500]);
        let view = rig.playback().view();
        assert_eq!(view.position_ms, Some(rig.at(500)));
    }

    #[test]
    fn going_live_starts_from_a_fresh_keyframe() {
        let rig = Rig::new("go-live");
        rig.stream(0, 200);
        rig.playback().seek(rig.at(50));
        rig.playback().pause();
        let view = rig.playback().go_live();
        assert_eq!(view.mode, "joiningLive");
        assert!(rig.wait_for(|r| r.keyframes_asked.load(Ordering::Relaxed) >= 1));
        rig.clear();

        rig.video(200, false);
        rig.audio(210);
        assert!(rig.sent().is_empty(), "nothing until the keyframe");
        rig.video(220, true);
        rig.audio(230);
        rig.audio(250);
        let sent = rig.sent();
        assert_eq!(sent.len(), 3);
        assert!(sent[0].has(FLAG_KEYFRAME) && sent[0].has(FLAG_JUMP));
        assert!(sent[1].has(FLAG_JUMP) && !sent[2].has(FLAG_JUMP));
        assert_eq!(rig.mode(), "live");
    }

    #[test]
    fn playback_skips_over_a_gap() {
        let rig = Rig::new("gap");
        rig.video(0, true);
        rig.playback().pause();
        rig.video(20, false);
        rig.playback().on_disconnected();
        // Back after three seconds, with a keyframe as always after a reconnect.
        rig.video(3000, true);
        rig.video(3020, false);

        let started = Instant::now();
        rig.playback().play();
        assert!(rig.wait_for(|r| r.mode() == "live"));
        assert!(
            started.elapsed() < Duration::from_millis(1000),
            "the gap is not played"
        );
        assert_eq!(video_at(&rig.sent()), [0, 20, 3000, 3020]);
        let gaps = rig.playback().view().gaps;
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0].start_ms, rig.at(20));
        assert_eq!(gaps[0].end_ms, Some(rig.at(3000)));
    }

    #[test]
    fn without_a_cache_the_player_stays_live() {
        let messages = Arc::new(Mutex::new(0));
        let count = messages.clone();
        let playback = Playback::start(None, move |_| *count.lock().unwrap() += 1);
        let view = playback.pause();
        assert_eq!((view.can_rewind, view.mode), (false, "live"));
        playback.on_media(Record {
            time_ms: now_ms(),
            captured_ms: f64::NAN,
            stream: STREAM_VIDEO,
            flags: aw_cache::FLAG_KEYFRAME,
            data: vec![0; 4],
        });
        assert_eq!(*messages.lock().unwrap(), 1);
    }
}
