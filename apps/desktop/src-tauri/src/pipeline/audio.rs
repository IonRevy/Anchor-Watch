//! Audio capture on dedicated threads, for the two things that capture sound:
//! - a voice share's tracks ([`AudioTrack`]): the track's level, a meter for the page,
//!   and while live, Opus packets for viewers;
//! - the Studio's audio sources (`studio_audio`), which run their own effects and mixes.
//!
//! Both use [`Capture`], which is the thread and nothing else. What it captures is decided
//! again every couple of seconds (`resolve`): an app can start, quit or restart with a new
//! process. When the answer changes, capture restarts on the new source; a track's Opus
//! timeline carries on, so viewers hear a gap, not a jump.

use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use anyhow::Result;
use aw_capture::audio::{AudioPacket, CHANNELS, RATE, Source, capture_stream};
use aw_capture::clock::{Clock, TICKS_PER_SEC, ticks_to_duration};
use aw_encode::opus::{FRAME_SAMPLES, OpusTrackEncoder};
use aw_transport::host::AudioFrame;

use super::meter::{Level, LevelWindow};
use super::outlet::{LiveLink, Outlet};

/// Levels are reported every 50 ms: smooth enough for a meter, cheap to send.
pub const METER_WINDOW_FRAMES: usize = RATE as usize / 20;
/// Per track. Opus at 128 kbit/s stereo is transparent for game and desktop audio.
const OPUS_BITRATE: i32 = 128_000;
/// How often a capture checks whether its source changed.
const RESOLVE_EVERY: Duration = Duration::from_secs(2);

/// What a capture takes right now.
pub struct Resolved {
    /// None: nothing to capture yet (the app is not running).
    pub source: Option<Source>,
    /// Why nothing is captured, for the page.
    pub waiting: Option<String>,
}

/// What a capture thread hands on.
pub enum Heard {
    /// 10 ms or so of sound, already silent if it is a microphone's and the microphone
    /// is muted.
    Packet(AudioPacket),
    /// Sound is coming in (before the first packet from a source).
    Capturing,
    /// Nothing to capture yet, and why (the app is not running).
    Waiting(String),
    /// Capture could not start or stopped, e.g. no microphone. It is tried again.
    Failed(String),
}

pub enum TrackEvent {
    Level(Level),
    Capturing,
    Waiting(String),
    Failed(String),
}

/// The microphone is muted (or its owner is deafened): a voice share's microphone
/// capture is silent for as long, so nothing said while muted is in a stream or a clip.
pub static MIC_MUTED: AtomicBool = AtomicBool::new(false);

/// The same for the Studio's microphone captures. It follows the mute while the two are
/// linked (Settings, Studio, Audio) and stays false while they are not: the Studio's
/// audience then goes on hearing someone who muted for the voice channel only.
pub static STUDIO_MIC_MUTED: AtomicBool = AtomicBool::new(false);

/// Says whether the microphone is muted now: for voice shares (`muted`) and for the
/// Studio (`studio`).
#[tauri::command]
pub fn set_mic_muted(muted: bool, studio: bool) {
    MIC_MUTED.store(muted, Ordering::Relaxed);
    STUDIO_MIC_MUTED.store(studio, Ordering::Relaxed);
}

/// One source captured on a thread of its own until dropped.
pub struct Capture {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Capture {
    /// `resolve` says what to capture; setting `recheck` asks it again at once rather
    /// than at the next scheduled look; a microphone is silent while `muted` is set
    /// (`MIC_MUTED` or `STUDIO_MIC_MUTED`); `on` gets everything, on the capture thread.
    pub fn start(
        name: &str,
        resolve: impl Fn() -> Resolved + Send + 'static,
        recheck: Arc<AtomicBool>,
        muted: &'static AtomicBool,
        mut on: impl FnMut(Heard) + Send + 'static,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = stop.clone();
            thread::Builder::new()
                .name(format!("audio {name}"))
                .spawn(move || {
                    let mut waiting: Option<String> = None;
                    while !stop.load(Ordering::Relaxed) {
                        let resolved = resolve();
                        let Some(source) = resolved.source else {
                            let why = resolved.waiting.unwrap_or_default();
                            if waiting.as_ref() != Some(&why) {
                                on(Heard::Waiting(why.clone()));
                                waiting = Some(why);
                            }
                            pause(&stop, &recheck, RESOLVE_EVERY);
                            continue;
                        };
                        waiting = None;
                        let mut first = true;
                        // Stops for good, or to start again on a different source.
                        let last_look = Cell::new(Instant::now());
                        let should_stop = || {
                            if stop.load(Ordering::Relaxed) {
                                return true;
                            }
                            let due = last_look.get().elapsed() >= RESOLVE_EVERY;
                            if !(due || recheck.swap(false, Ordering::Relaxed)) {
                                return false;
                            }
                            last_look.set(Instant::now());
                            resolve().source.as_ref() != Some(&source)
                        };
                        let microphone =
                            matches!(&source, Source::Input(_) | Source::DefaultMicrophone);
                        let mut failed = None;
                        {
                            let mut on_packet = |mut packet: AudioPacket| {
                                if std::mem::take(&mut first) {
                                    on(Heard::Capturing);
                                }
                                if microphone && muted.load(Ordering::Relaxed) {
                                    packet.samples.fill(0.0);
                                }
                                on(Heard::Packet(packet));
                            };
                            if let Err(e) =
                                capture_shared(source.clone(), 10, should_stop, &mut on_packet)
                            {
                                failed = Some(format!("{e:#}"));
                            }
                        }
                        if let Some(error) = failed {
                            on(Heard::Failed(error));
                            pause(&stop, &recheck, RESOLVE_EVERY);
                        }
                    }
                })?
        };
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Windows lets only one capture take an app's sound at a time: a second one on the same
/// process tree fails ("no 48 kHz stereo format accepted"). So an app's sound is captured
/// once, and everything that wants it (the call's shared audio, a Studio audio source)
/// takes it from that one capture. The capture runs while anyone takes it.
mod shared {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
    use std::sync::{Arc, Mutex};

    use aw_capture::audio::{AudioPacket, Source, capture_stream};

    /// Packets each taker can fall behind by before it is dropped (about 1.3 s).
    const BEHIND: usize = 128;
    /// How long a shared capture's buffer is.
    const BUFFER_MS: u32 = 10;

    type Takers = Vec<(u64, SyncSender<Result<AudioPacket, String>>)>;

    /// The captures that run, by process: each with whoever takes from it.
    static CAPTURES: Mutex<Option<HashMap<u32, Arc<Mutex<Takers>>>>> = Mutex::new(None);
    static NEXT: AtomicU64 = AtomicU64::new(1);

    /// One taker of a process's sound; it stops taking when dropped.
    pub struct Taker {
        pid: u32,
        id: u64,
        pub packets: Receiver<Result<AudioPacket, String>>,
    }

    impl Taker {
        /// The process tree it takes.
        pub fn pid(&self) -> u32 {
            self.pid
        }
    }

    impl Drop for Taker {
        fn drop(&mut self) {
            if let Some(takers) = CAPTURES.lock().unwrap().as_ref().and_then(|m| m.get(&self.pid)) {
                takers.lock().unwrap().retain(|(id, _)| *id != self.id);
            }
        }
    }

    /// Takes process tree `pid`'s sound: from the capture that runs for it, or one started now.
    pub fn take(pid: u32) -> std::io::Result<Taker> {
        let (tx, packets) = sync_channel(BEHIND);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut map = CAPTURES.lock().unwrap();
        let map = map.get_or_insert_with(HashMap::new);
        if let Some(takers) = map.get(&pid) {
            takers.lock().unwrap().push((id, tx));
            return Ok(Taker { pid, id, packets });
        }
        let takers = Arc::new(Mutex::new(vec![(id, tx)]));
        map.insert(pid, takers.clone());
        let spawned = std::thread::Builder::new().name(format!("app sound {pid}")).spawn(move || {
            // It stops once no one takes from it; the map's lock makes that and a new
            // taker coming in one or the other, never both.
            let nobody = || {
                let mut map = CAPTURES.lock().unwrap();
                let empty = takers.lock().unwrap().is_empty();
                if empty {
                    map.as_mut().map(|m| m.remove(&pid));
                }
                empty
            };
            let result = capture_stream(Source::IncludeTree(pid), BUFFER_MS, nobody, |packet| {
                takers.lock().unwrap().retain(|(_, tx)| match tx.try_send(Ok(packet.clone())) {
                    Ok(()) => true,
                    // One that fell too far behind, or let go, is dropped.
                    Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => false,
                });
            });
            // Ended by itself (the app closed, or it failed): everyone is told, and the
            // next to take starts it again.
            let mut map = CAPTURES.lock().unwrap();
            if let Some(m) = map.as_mut() {
                if m.get(&pid).is_some_and(|t| Arc::ptr_eq(t, &takers)) {
                    m.remove(&pid);
                }
            }
            let why = match result {
                Ok(()) => "the app's sound ended".to_string(),
                Err(e) => format!("{e:#}"),
            };
            for (_, tx) in takers.lock().unwrap().drain(..) {
                let _ = tx.try_send(Err(why.clone()));
            }
        });
        if let Err(e) = spawned {
            map.remove(&pid);
            return Err(e);
        }
        Ok(Taker { pid, id, packets })
    }
}

/// How often the apps that play are looked up again, for [`Source::AllBut`].
const APPS_EVERY: Duration = Duration::from_millis(500);
/// The most apps captured at once for [`Source::AllBut`].
const MOST_APPS: usize = 24;

/// Everything the PC plays except Anchor Watch and some apps ([`Source::AllBut`]). Windows
/// leaves only one process tree out of a capture, so each app that has sound open is
/// captured on its own (shared with whatever else takes that app, see [`shared`]) and they
/// are mixed here, 10 ms at a time. An app is taken up within half a second of opening its
/// sound; system sounds belong to no app and are not in it.
fn capture_all_but(own: u32, apps: &[String], should_stop: impl Fn() -> bool, mut on: impl FnMut(AudioPacket)) -> Result<()> {
    const PACKET: Duration = Duration::from_millis(10);
    let frames = RATE as usize / 100;
    let clock = Clock::new();
    let mix = aw_mixer::MixBus::new();
    mix.set_active(true);
    let mut takers: Vec<shared::Taker> = Vec::new();
    let mut looked: Option<Instant> = None;
    let mut next = Instant::now() + PACKET;
    while !should_stop() {
        if looked.is_none_or(|at| at.elapsed() >= APPS_EVERY) {
            looked = Some(Instant::now());
            let mut wanted = aw_capture::processes::playing_trees(own, apps)?;
            wanted.truncate(MOST_APPS);
            takers.retain(|t| {
                let keep = wanted.contains(&t.pid());
                if !keep {
                    mix.remove(t.pid() as i64);
                }
                keep
            });
            for pid in wanted {
                if !takers.iter().any(|t| t.pid() == pid)
                    && let Ok(taker) = shared::take(pid)
                {
                    takers.push(taker);
                }
            }
        }
        // What came from each app since the last look; one whose capture ended (the app
        // closed) goes, and is taken up again if it still plays.
        takers.retain(|t| {
            loop {
                match t.packets.try_recv() {
                    Ok(Ok(packet)) => mix.push(t.pid() as i64, &packet.samples),
                    Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        mix.remove(t.pid() as i64);
                        return false;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => return true,
                }
            }
        });
        let now = Instant::now();
        if now < next {
            thread::sleep((next - now).min(PACKET));
            continue;
        }
        // Far behind (the PC slept): start counting from now.
        if now - next > Duration::from_millis(200) {
            next = now;
        }
        next += PACKET;
        let samples = mix.take(frames);
        let silent = samples.iter().all(|s| *s == 0.0);
        on(AudioPacket { samples, qpc: 0, received: clock.now(), silent, discontinuity: false });
    }
    Ok(())
}

/// `capture_stream`, with an app's sound (`Source::IncludeTree`) taken from the one capture
/// that runs for it (see [`shared`]) and everything but some apps (`Source::AllBut`) put
/// together from such captures; every other source is captured as it is.
pub fn capture_shared(
    source: Source,
    buffer_ms: u32,
    should_stop: impl Fn() -> bool,
    mut on: impl FnMut(AudioPacket),
) -> Result<()> {
    if let Source::AllBut { own, apps } = &source {
        return capture_all_but(*own, apps, should_stop, on);
    }
    let Source::IncludeTree(pid) = source else {
        return capture_stream(source, buffer_ms, should_stop, on);
    };
    let taker = shared::take(pid)?;
    loop {
        if should_stop() {
            return Ok(());
        }
        match taker.packets.recv_timeout(Duration::from_millis(10)) {
            Ok(Ok(packet)) => on(packet),
            Ok(Err(why)) if why == "the app's sound ended" => return Ok(()),
            Ok(Err(why)) => anyhow::bail!(why),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            // Dropped for falling behind: as if the capture had ended; the caller starts again.
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

/// Waits up to `limit`, or until the capture stops or is asked to look again.
fn pause(stop: &AtomicBool, recheck: &AtomicBool, limit: Duration) {
    let until = Instant::now() + limit;
    while Instant::now() < until && !stop.load(Ordering::Relaxed) {
        if recheck.swap(false, Ordering::Relaxed) {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// The settings a voice track's thread reads as it runs.
pub struct TrackControls {
    /// Which of the stream's audio tracks this is; changes when a track before it goes.
    pub index: AtomicUsize,
    /// Viewers get this track.
    pub send: AtomicBool,
    /// Linear gain as `f32` bits.
    pub gain: AtomicU32,
    /// Set to check the source at once rather than at the next scheduled look.
    pub recheck: Arc<AtomicBool>,
}

impl TrackControls {
    pub fn new(index: usize, send: bool, gain: f32) -> Self {
        Self {
            index: AtomicUsize::new(index),
            send: AtomicBool::new(send),
            gain: AtomicU32::new(gain.to_bits()),
            recheck: Arc::default(),
        }
    }

    pub fn gain(&self) -> f32 {
        f32::from_bits(self.gain.load(Ordering::Relaxed))
    }

    pub fn set_gain(&self, gain: f32) {
        self.gain.store(gain.to_bits(), Ordering::Relaxed);
    }
}

/// One of a voice share's audio tracks.
pub struct AudioTrack {
    _capture: Capture,
}

impl AudioTrack {
    /// `resolve` says what to capture; `outlet` is where packets go while live.
    pub fn start(
        name: &str,
        resolve: impl Fn() -> Resolved + Send + 'static,
        controls: Arc<TrackControls>,
        outlet: Arc<Outlet>,
        mut on_event: impl FnMut(TrackEvent) + Send + 'static,
    ) -> Result<Self> {
        let mut window = LevelWindow::new(CHANNELS as usize, METER_WINDOW_FRAMES);
        let mut encoder = TrackEncoder::new();
        let recheck = controls.recheck.clone();
        let capture = Capture::start(name, resolve, recheck, &MIC_MUTED, move |heard| {
            let mut packet = match heard {
                Heard::Packet(packet) => packet,
                Heard::Capturing => return on_event(TrackEvent::Capturing),
                Heard::Waiting(why) => return on_event(TrackEvent::Waiting(why)),
                Heard::Failed(error) => return on_event(TrackEvent::Failed(error)),
            };
            let gain = controls.gain();
            if gain != 1.0 {
                for s in &mut packet.samples {
                    *s = (*s * gain).clamp(-1.0, 1.0);
                }
            }
            for level in window.push(&packet.samples) {
                on_event(TrackEvent::Level(level));
            }
            encoder.push(
                &packet,
                controls.index.load(Ordering::Relaxed),
                outlet.get(),
                controls.send.load(Ordering::Relaxed),
            );
        })?;
        Ok(Self { _capture: capture })
    }
}

/// Opus for one track while live. A new live session gets a fresh encoder.
struct TrackEncoder {
    clock: Clock,
    current: Option<(u64, OpusTrackEncoder)>,
    failed: bool,
}

impl TrackEncoder {
    fn new() -> Self {
        Self {
            clock: Clock::new(),
            current: None,
            failed: false,
        }
    }

    fn push(&mut self, packet: &AudioPacket, track: usize, live: Option<LiveLink>, send: bool) {
        let Some(live) = live else {
            self.current = None;
            return;
        };
        if self
            .current
            .as_ref()
            .is_none_or(|(g, _)| *g != live.generation)
        {
            match OpusTrackEncoder::new(OPUS_BITRATE) {
                Ok(e) => self.current = Some((live.generation, e)),
                Err(e) => {
                    if !self.failed {
                        eprintln!("audio track {track}: {e:#}");
                        self.failed = true;
                    }
                    return;
                }
            }
        }
        let Some((_, encoder)) = self.current.as_mut() else {
            return;
        };
        // The timeline follows the live session's clock: a new encoder, a pipeline
        // restarted while live, or a gap while the source was away all catch up to it.
        let due = (live.started.elapsed().as_secs_f64() * RATE as f64) as u64;
        let next = encoder.next_sample_index();
        if due > next + 2 * FRAME_SAMPLES as u64 {
            encoder.skip(((due - next) / FRAME_SAMPLES as u64 * FRAME_SAMPLES as u64) as usize * 2);
        }
        if !send {
            // Keep the RTP clock in step with real time while the track is off.
            encoder.skip(packet.samples.len());
            return;
        }
        let first_index = encoder.next_sample_index() as i64;
        // WASAPI's own timestamp for the packet's first sample, or when we got it.
        let first_qpc = if packet.qpc != 0 {
            packet.qpc
        } else {
            packet.received
        };
        let packets = match encoder.push(&packet.samples) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("audio track {track}: {e:#}");
                return;
            }
        };
        for p in packets {
            // The Opus frame may have started in an earlier capture packet; extrapolate.
            let offset = (p.rtp_time as i64 - first_index) * TICKS_PER_SEC / RATE as i64;
            let captured = self.system_time(first_qpc + offset);
            live.audio(
                track,
                AudioFrame {
                    data: p.data,
                    rtp_time: p.rtp_time,
                    captured: Some(captured),
                },
            );
        }
    }

    /// A performance-counter time as wall-clock time.
    fn system_time(&self, qpc: i64) -> SystemTime {
        let age = self.clock.now() - qpc;
        if age >= 0 {
            SystemTime::now() - ticks_to_duration(age)
        } else {
            SystemTime::now() + ticks_to_duration(-age)
        }
    }
}

#[cfg(test)]
mod all_but_tests {
    use super::*;
    use std::process::{Child, Command, Stdio};

    /// A stereo 16-bit WAV of one quiet tone.
    fn tone(path: &std::path::Path, hz: f32, seconds: u32) {
        let frames = RATE * seconds;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + frames * 4).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&RATE.to_le_bytes());
        wav.extend_from_slice(&(RATE * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(frames * 4).to_le_bytes());
        for i in 0..frames {
            let s = ((i as f32 * hz * std::f32::consts::TAU / RATE as f32).sin() * 0.002 * 32767.0) as i16;
            wav.extend_from_slice(&s.to_le_bytes());
            wav.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(path, wav).unwrap();
    }

    /// How loud `hz` is in the left channel of `samples` (a sine's peak).
    fn loudness(samples: &[f32], hz: f32) -> f32 {
        let (mut re, mut im) = (0.0f64, 0.0f64);
        let mut n = 0usize;
        for (i, frame) in samples.chunks_exact(CHANNELS as usize).enumerate() {
            let a = i as f64 * hz as f64 * std::f64::consts::TAU / RATE as f64;
            re += frame[0] as f64 * a.cos();
            im += frame[0] as f64 * a.sin();
            n += 1;
        }
        (2.0 * (re * re + im * im).sqrt() / n.max(1) as f64) as f32
    }

    fn play(exe: &std::path::Path, wav: &std::path::Path) -> Child {
        Command::new(exe)
            .args(["-NoProfile", "-Command", &format!("(New-Object Media.SoundPlayer '{}').PlaySync()", wav.display())])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn hear(apps: &[String], seconds: u64) -> Vec<f32> {
        let began = Instant::now();
        let mut heard = Vec::new();
        capture_shared(
            Source::AllBut { own: std::process::id(), apps: apps.to_vec() },
            10,
            || began.elapsed() > Duration::from_secs(seconds),
            |p| heard.extend(p.samples),
        )
        .unwrap();
        // The last two seconds: every app is taken up by then.
        let from = heard.len().saturating_sub(RATE as usize * 2 * CHANNELS as usize);
        heard.split_off(from)
    }

    /// Plays two very quiet tones (-54 dB) for a few seconds from two programs, and
    /// captures everything, then everything but one of them.
    /// Run: cargo test -p anchor-watch all_but -- --ignored --nocapture
    #[test]
    #[ignore = "plays (quietly) through the speakers"]
    fn everything_but_one_app_has_the_others_and_not_that_one() {
        let dir = std::env::temp_dir().join(format!("aw-all-but-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shell = std::path::PathBuf::from(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
        let other = dir.join("aw-tone-two.exe");
        std::fs::copy(&shell, &other).unwrap();
        let (one, two) = (dir.join("one.wav"), dir.join("two.wav"));
        tone(&one, 3170.0, 14);
        tone(&two, 4390.0, 14);
        let mut players = [play(&shell, &one), play(&other, &two)];
        thread::sleep(Duration::from_secs(3));
        let all = hear(&[], 4);
        let but = hear(&["aw-tone-two.exe".to_string()], 4);
        for p in &mut players {
            let _ = p.kill();
            let _ = p.wait();
        }
        let _ = std::fs::remove_dir_all(&dir);
        let (a1, a2, b1, b2) = (loudness(&all, 3170.0), loudness(&all, 4390.0), loudness(&but, 3170.0), loudness(&but, 4390.0));
        println!("everything: {a1:.5} {a2:.5}; without the second: {b1:.5} {b2:.5}");
        assert!(a1 > 0.001 && a2 > 0.001, "both are heard");
        assert!(b1 > 0.001, "the first is still heard");
        assert!(b2 < 0.0004, "the second is left out");
    }
}
