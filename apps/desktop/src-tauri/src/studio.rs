//! The Studio: the host's channels. Every source is one (a monitor, an app's window, a
//! camera, an external source such as a GoPro or a streaming program on another PC), numbered in the
//! order added and named after its source.
//!
//! A channel's picture is captured and encoded only while it is wanted: someone gets it
//! straight from this PC, the Studio previews it, or an output sends it to a server. A
//! supervisor thread looks every [`TICK`]: it starts a wanted channel's pipeline, and
//! stops one [`LINGER`] after it stopped being wanted (a viewer who steps away and back
//! does not wait for the encoder twice). A voice share's audio tracks are captured once,
//! while one of its channels runs, and go to every live channel.
//!
//! One channel can be the Studio's program (`program`), which shows the Studio's scene
//! (`SourceRef::Program`) and is never offered to anyone; its sound is the Studio's own
//! (`studio_audio`).
//!
//! An external source that sends H.264 viewers can take as it is (no B-frames, 8-bit
//! 4:2:0) is passed through: its own pictures go to viewers, with no decoding and no
//! encoder session (`external::Passthrough`). Others are decoded and encoded again.
//!
//! While live, every available channel is offered to the group with a thumbnail taken
//! when it becomes available and every [`THUMB_EVERY`] after; viewers see it dimmed with
//! Watch on it, and only a Watch makes the channel's picture run.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, anyhow};
use aw_proto::node::ChannelKind;
use aw_proto::{StreamState, TrackInfo, VideoDesc};
use aw_transport::host::VideoFrame;
use aw_transport::node::OwnChannel;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::State;
use tauri::ipc::{Channel, InvokeResponseBody, Response};

use crate::host::{HostShared, HostState, PreviewInfo, epoch_ms, monitor_index, start_audio};
use crate::pipeline::frame::{self, FLAG_KEYFRAME, FLAG_REPEAT};
use crate::pipeline::video::{
    ProgramHooks, SnapshotSlot, VideoEvent, VideoInfo, VideoPipeline, VideoSettings, VideoSource,
};
use crate::presets::Preset;
use crate::settings::{STUDIO_CHANNELS, Settings};

/// How often the supervisor looks.
const TICK: Duration = Duration::from_millis(250);
/// How long a channel's picture keeps running after nobody wants it.
const LINGER: Duration = Duration::from_secs(10);
/// How often a live channel's thumbnail is taken again.
const THUMB_EVERY: Duration = Duration::from_secs(300);
/// A source that would not start is tried again after this.
const RETRY_FAILED: Duration = Duration::from_secs(5);
/// GeForce cards run a handful of encoder sessions at once; channels nobody watches cost
/// nothing, but this many can run together.
pub const MAX_CHANNELS: usize = 8;
/// How many channels' pictures run at once: about seven hardware encoder sessions at once
/// crash now and then on the test PC's driver (found by `aw-decode`'s tests).
const MAX_RUNNING: usize = 5;

/// What a channel shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SourceRef {
    /// A monitor by its Windows device name (`\\.\DISPLAY2`), which survives screens being
    /// plugged in or out better than its number.
    Display { device: String },
    /// A window by its app and title, found again when the app restarts. `app` is the
    /// app's own name ("Fortnite"), which names the channel.
    Window {
        exe: String,
        title: String,
        app: String,
    },
    /// A camera by its Media Foundation id.
    Camera { id: String, name: String },
    /// A stream coming in from a device or another PC (`external`), by its id; `name` is
    /// the device's ("HERO13 Black") or the one it was given.
    External { id: String, name: String },
    /// A plugin's widget part (`<plugin>/<part>`) drawn as a picture: only ever a layer
    /// in the Studio's scene, fed by the page (`plugins::widget_frame`).
    Widget { part: String, name: String },
    /// A plugin's source part (`<plugin>/<part>`): a picture its helper draws, only ever
    /// a layer in the Studio's scene. `instance` tells two layers of one part apart, so
    /// each has a picture and values of its own.
    Helper { part: String, name: String, instance: u32 },
    /// The Studio's scene (`scene`): what the Studio's program channel shows.
    Program,
}

impl SourceRef {
    /// A monitor or window can be captured twice at once (the Studio's program beside a
    /// call share); a camera or an external feed cannot.
    pub fn can_repeat(&self) -> bool {
        matches!(
            self,
            SourceRef::Display { .. } | SourceRef::Window { .. } | SourceRef::Widget { .. } | SourceRef::Helper { .. } | SourceRef::Program
        )
    }
}

impl SourceRef {
    fn kind(&self) -> ChannelKind {
        match self {
            SourceRef::Display { .. } => ChannelKind::Display,
            SourceRef::Window { .. } => ChannelKind::Window,
            SourceRef::Camera { .. } => ChannelKind::Camera,
            SourceRef::External { .. } => ChannelKind::External,
            // Never offered to anyone, so what it is called there does not matter.
            SourceRef::Widget { .. } | SourceRef::Helper { .. } | SourceRef::Program => ChannelKind::Display,
        }
    }

    /// The channel's name: "Monitor 2", the app's name, the camera's.
    pub fn name(&self) -> String {
        match self {
            SourceRef::Display { device } => {
                let digits: String = device
                    .chars()
                    .rev()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                if digits.is_empty() {
                    "Monitor".into()
                } else {
                    format!("Monitor {digits}")
                }
            }
            SourceRef::Window { app, title, exe } => {
                let name = if !app.trim().is_empty() {
                    app.trim()
                } else if !title.trim().is_empty() {
                    title.trim()
                } else {
                    exe.trim_end_matches(".exe")
                };
                name.chars().take(40).collect()
            }
            SourceRef::Camera { name, .. }
            | SourceRef::External { name, .. }
            | SourceRef::Widget { name, .. }
            | SourceRef::Helper { name, .. } => {
                name.chars().take(40).collect()
            }
            SourceRef::Program => "Studio".into(),
        }
    }
}

/// A channel as it is remembered.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelConfig {
    pub id: u32,
    pub source: SourceRef,
    /// Offered to the group while live.
    pub available: bool,
}

/// A channel and what runs for it.
pub(crate) struct Slot {
    pub config: ChannelConfig,
    /// Set when a viewer needs a keyframe; outlives restarts of the picture.
    keyframe: Arc<AtomicBool>,
    run: Option<Run>,
    starting: bool,
    unwanted_since: Option<Instant>,
    next_thumb: Instant,
    thumb_busy: bool,
    thumb: Option<Arc<Vec<u8>>>,
    thumb_version: u32,
    /// Why it would not start or stopped, until it runs again.
    error: Option<String>,
    failed_at: Option<Instant>,
    snapshot: SnapshotSlot,
}

impl Slot {
    pub fn new(config: ChannelConfig) -> Self {
        Self {
            config,
            keyframe: Arc::default(),
            run: None,
            starting: false,
            unwanted_since: None,
            next_thumb: Instant::now(),
            thumb_busy: false,
            thumb: None,
            thumb_version: 0,
            error: None,
            failed_at: None,
            snapshot: Arc::default(),
        }
    }

    pub fn keyframe(&self) -> Arc<AtomicBool> {
        self.keyframe.clone()
    }

    fn video(&self) -> Option<VideoDesc> {
        self.run.as_ref().map(|r| {
            let info = r.picture.info();
            VideoDesc {
                width: info.width,
                height: info.height,
                fps: info.fps,
            }
        })
    }
}

/// What makes a channel's pictures: its own encoder, or a device's stream passed through.
enum Picture {
    Encoded(VideoPipeline),
    Passed(crate::external::Passthrough),
}

impl Picture {
    fn info(&self) -> &VideoInfo {
        match self {
            Picture::Encoded(p) => &p.info,
            Picture::Passed(p) => &p.info,
        }
    }

    fn encoded(&self) -> bool {
        matches!(self, Picture::Encoded(_))
    }
}

struct Run {
    picture: Picture,
    /// The preset's generation and the source it started with: any change restarts it.
    preset_generation: u64,
    source: SourceRef,
    /// Set by the pipeline when it stops by itself (its source failed).
    ended: Arc<AtomicBool>,
    /// An external source's sound, sent as the channel's own extra track. Declared after
    /// the pipeline so the picture stops first.
    _sound: Option<crate::external::Sound>,
}

/// The Studio page's preview: which channel it shows, and where its pictures go.
pub(crate) struct PreviewSink {
    pub channel: u32,
    frames: Channel<InvokeResponseBody>,
    seq: u32,
}

/// The page looking at one of this PC's own channels: what is shared in the call, as the
/// people watching get it, or a camera before it is shared. Any number at once, next to
/// the Studio's preview; a channel looked at runs like one that is watched.
pub(crate) struct Look {
    id: u64,
    channel: u32,
    frames: Channel<InvokeResponseBody>,
    seq: u32,
}

/// The channels as they were saved, or the primary display as channel 1.
pub(crate) fn load_channels(settings: &Settings) -> Vec<ChannelConfig> {
    if let Some(mut channels) = settings.get::<Vec<ChannelConfig>>(STUDIO_CHANNELS) {
        // The Studio makes its program channel when it opens and removes it when it
        // closes: one still saved was left by a run that ended with the Studio open.
        channels.retain(|c| c.source != SourceRef::Program);
        return channels;
    }
    let channels = vec![ChannelConfig {
        id: 1,
        source: primary_display(),
        available: true,
    }];
    settings.set(STUDIO_CHANNELS, &channels);
    channels
}

fn primary_display() -> SourceRef {
    let monitors = aw_capture::capture::monitors();
    let device = monitors
        .iter()
        .find(|m| m.primary)
        .or(monitors.first())
        .map(|m| m.name.clone())
        .unwrap_or_else(|| r"\\.\DISPLAY1".into());
    SourceRef::Display { device }
}

/// Starts the supervisor; it runs until the app exits.
pub(crate) fn supervise(shared: &Arc<HostShared>) {
    let shared = shared.clone();
    let _ = thread::Builder::new().name("studio".into()).spawn(move || {
        while !shared.stopping.load(Ordering::Relaxed) {
            tick(&shared);
            thread::sleep(TICK);
        }
    });
}

fn tick(shared: &Arc<HostShared>) {
    // What this PC's status says of HEVC follows its plugins and its settings.
    crate::hevc::refresh(&shared.node);
    let live = shared.live.load(Ordering::Relaxed);
    let viewers = shared.node.viewers();
    let preview = shared.preview.lock().unwrap().as_ref().map(|p| p.channel);
    let looked: Vec<u32> = shared
        .looks
        .lock()
        .unwrap()
        .iter()
        .map(|l| l.channel)
        .collect();
    let output = shared.output_channel();
    let (preset, generation) = shared.preset.lock().unwrap().clone();
    let mut stopping = Vec::new();
    let mut starting = Vec::new();
    {
        let mut channels = shared.channels.lock().unwrap();
        // Only encoder sessions count: a stream passed through uses none.
        // The Studio's program counts twice: its preview has an encoder of its own.
        let sessions = |source: &SourceRef| if *source == SourceRef::Program { 2 } else { 1 };
        let mut running: usize = channels
            .iter()
            .filter(|s| s.starting || s.run.as_ref().is_some_and(|r| r.picture.encoded()))
            .map(|s| sessions(&s.config.source))
            .sum();
        for slot in channels.iter_mut() {
            let id = slot.config.id;
            if let Some(run) = &slot.run {
                // An external source passed through or re-encoded the other way now.
                let mode_changed = match &slot.config.source {
                    SourceRef::External { id, .. } => match crate::external::mode(id) {
                        crate::external::Mode::Passthrough => run.picture.encoded(),
                        crate::external::Mode::Reencode(_) => !run.picture.encoded(),
                        crate::external::Mode::Unknown => false,
                    },
                    _ => false,
                };
                let stale = (run.preset_generation != generation && run.picture.encoded())
                    || run.source != slot.config.source
                    || mode_changed;
                if run.ended.load(Ordering::Relaxed) {
                    slot.failed_at = Some(Instant::now());
                    stopping.extend(slot.run.take());
                } else if stale {
                    stopping.extend(slot.run.take());
                }
            }
            // A viewer whose connection dropped keeps their seat for two minutes, and is not
            // watching meanwhile: the channel stops after [`LINGER`] and starts again when
            // they are back, instead of encoding for no one.
            let watched = live && slot.config.available && viewers.iter().any(|v| v.channel == id && !v.reconnecting);
            let wanted =
                watched || preview == Some(id) || output == Some(id) || looked.contains(&id);
            if wanted {
                slot.unwanted_since = None;
                let may_retry = slot.failed_at.is_none_or(|t| t.elapsed() >= RETRY_FAILED);
                if slot.run.is_none() && !slot.starting && may_retry {
                    let needed = sessions(&slot.config.source);
                    if running + needed > MAX_RUNNING {
                        slot.error = Some(format!(
                            "At most {MAX_RUNNING} channels can run at once; this one starts when another stops."
                        ));
                    } else {
                        running += needed;
                        slot.starting = true;
                        starting.push(id);
                    }
                }
            } else if slot.run.is_some() {
                let since = *slot.unwanted_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= LINGER {
                    stopping.extend(slot.run.take());
                    slot.unwanted_since = None;
                }
            }
        }
    }
    let changed = !stopping.is_empty() || !starting.is_empty();
    drop(stopping);
    for id in starting {
        start_slot(shared, id, &preset, generation);
    }
    // A voice share's tracks are captured while one of its channels runs; the Studio's
    // own sources while the Studio is open, streams or records. Neither needs the other.
    let program = crate::program::channel();
    let shared_running = shared
        .channels
        .lock()
        .unwrap()
        .iter()
        .any(|s| s.run.is_some() && Some(s.config.id) != program);
    ensure_audio(shared, shared_running);
    crate::studio_audio::ensure(shared, program.is_some() || crate::program::in_use());
    publish(shared);
    // The Studio's own cards want pictures too, before going live.
    if live || preview.is_some() {
        take_thumbnails(shared);
    }
    if changed {
        shared.send_ui(json!({ "type": "channels" }));
    }
}

/// Starts channel `id`'s picture now (the caller marked it `starting`).
fn start_slot(shared: &Arc<HostShared>, id: u32, preset: &Preset, generation: u64) {
    let found = {
        let channels = shared.channels.lock().unwrap();
        channels
            .iter()
            .find(|s| s.config.id == id)
            .map(|s| (s.config.clone(), s.keyframe.clone(), s.snapshot.clone()))
    };
    let Some((config, keyframe, snapshot)) = found else {
        return;
    };
    let ended = Arc::new(AtomicBool::new(false));
    let result = start_pipeline(shared, &config, preset, keyframe, snapshot, ended.clone());
    // An external source's sound runs with its picture.
    let sound = match (&result, &config.source) {
        (Ok(_), SourceRef::External { id: source, .. }) => crate::external::feed(source)
            .map(|input| crate::external::Sound::start(&input, id, shared.clone())),
        _ => None,
    };
    let mut channels = shared.channels.lock().unwrap();
    let Some(slot) = channels.iter_mut().find(|s| s.config.id == id) else {
        return;
    };
    slot.starting = false;
    match result {
        Ok(pipeline) => {
            slot.error = None;
            slot.failed_at = None;
            slot.run = Some(Run {
                picture: pipeline,
                preset_generation: generation,
                source: config.source,
                ended,
                _sound: sound,
            });
            // Whoever waits gets a keyframe from the new encoder.
            slot.keyframe.store(true, Ordering::Relaxed);
        }
        Err(e) => {
            eprintln!("studio: channel {id}: {e:#}");
            slot.error = Some(format!("{e:#}"));
            slot.failed_at = Some(Instant::now());
            shared.send_ui(
                json!({ "type": "channelError", "channel": id, "error": format!("{e:#}") }),
            );
        }
    }
}

/// What a source is to the pipeline: a monitor's index now, a window's handle now, a
/// camera, an external source's feed.
pub(crate) fn video_source(source: &SourceRef) -> Result<VideoSource> {
    Ok(match source {
        SourceRef::Display { device } => VideoSource::Display(monitor_index(device)),
        SourceRef::Window { exe, title, .. } => VideoSource::Window(
            find_window(exe, title).ok_or_else(|| anyhow!("the window \"{title}\" is not open"))?,
        ),
        SourceRef::Camera { id, .. } => VideoSource::Camera(id.clone()),
        SourceRef::External { id, .. } => VideoSource::External(
            crate::external::feed(id).ok_or_else(|| anyhow!("that external source was removed"))?,
        ),
        SourceRef::Program => VideoSource::Scene,
        SourceRef::Widget { .. } => return Err(anyhow!("a widget is drawn only as a layer of the Studio's scene")),
        SourceRef::Helper { .. } => return Err(anyhow!("a plugin's source is drawn only as a layer of the Studio's scene")),
    })
}

/// A window by app and title: the same title first, else the app's first window.
pub(crate) fn find_window(exe: &str, title: &str) -> Option<isize> {
    let procs = aw_capture::processes::snapshot().ok()?;
    let windows = aw_capture::capture::windows(std::process::id());
    let exe_of = |pid| aw_capture::processes::exe_name(&procs, pid);
    windows
        .iter()
        .find(|w| w.title == title && exe_of(w.pid).eq_ignore_ascii_case(exe))
        .or_else(|| windows.iter().find(|w| w.title == title))
        .or_else(|| {
            windows
                .iter()
                .find(|w| !exe.is_empty() && exe_of(w.pid).eq_ignore_ascii_case(exe))
        })
        .map(|w| w.handle)
}

fn start_pipeline(
    shared: &Arc<HostShared>,
    config: &ChannelConfig,
    preset: &Preset,
    keyframe: Arc<AtomicBool>,
    snapshot: SnapshotSlot,
    ended: Arc<AtomicBool>,
) -> Result<Picture> {
    let id = config.id;
    if let SourceRef::External { id: source, .. } = &config.source
        && crate::external::mode(source) == crate::external::Mode::Passthrough
    {
        let passed =
            crate::external::Passthrough::start(source, id, shared.clone(), ended, keyframe)?;
        return Ok(Picture::Passed(passed));
    }
    let source = video_source(&config.source)?;
    // The Studio's program is encoded as Settings › Studio says; the rest at the preset.
    let program = crate::program::encode_for(id);
    let settings = VideoSettings {
        source,
        max_height: program.as_ref().map_or(preset.max_height, |p| p.max_height),
        fps: program.as_ref().map_or(preset.fps, |p| p.fps),
        bitrate_kbps: program
            .as_ref()
            .map_or(preset.bitrate_kbps, |p| p.bitrate_kbps),
        scale_bitrate: program.is_none(),
        keyframe,
        snapshot,
        encoder: program
            .as_ref()
            .map(|p| p.encoder.clone())
            .unwrap_or_default(),
        canvas: program.as_ref().map(|p| p.canvas),
        scale: program.as_ref().map(|p| p.scale).unwrap_or_default(),
        keyframe_interval_s: program.as_ref().map_or(10, |p| p.keyframe_s),
        // A share is watched as it is made; the Studio's program is encoded as its settings say.
        tuning: program.as_ref().map(|p| p.tuning).unwrap_or_else(aw_encode::h264::Tuning::live),
        // A share is HEVC while everyone watching shows it, and H.264 otherwise (`hevc`).
        codec: program.is_none().then(|| {
            let node = shared.node.clone();
            Box::new(move || crate::hevc::share_codec(&node, id)) as Box<dyn Fn() -> aw_encode::h264::Codec + Send>
        }),
        program: program.is_some().then(|| {
            let taking = shared.clone();
            let steadying = shared.clone();
            ProgramHooks {
                // An output, a recording, a viewer or a look: any of them takes the
                // program's own pictures. The Studio's preview does not: it has its own.
                taken: Box::new(move || {
                    taking.is_live_channel(id)
                        || !taking.outlet.outputs_for(id).is_empty()
                        || crate::program::recording(id)
                        || taking.looks.lock().unwrap().iter().any(|l| l.channel == id)
                }),
                // Only an output (a service, or a server of the user's own) is owed a
                // steady rate.
                steady: Box::new(move || !steadying.outlet.outputs_for(id).is_empty()),
                preview: crate::program::preview_options(),
                retune: crate::program::retune_count(),
                encode: Box::new(move || {
                    crate::program::encode_for(id).map(|p| (p.bitrate_kbps, p.keyframe_s, p.tuning))
                }),
            }
        }),
    };
    let own_preview = settings.program.is_some();
    let sink = shared.clone();
    let media = shared.node.media();
    let pipeline = VideoPipeline::start(settings, move |event| match event {
        VideoEvent::Frame(f) => {
            // Repeats carry an old capture time; leave them out of viewers' delay.
            let captured = (!f.repeat).then_some(f.captured);
            if sink.is_live_channel(id) {
                media.video(
                    id,
                    VideoFrame {
                        data: f.data.clone(),
                        keyframe: f.keyframe,
                        captured,
                    },
                );
            }
            for output in sink.outlet.outputs_for(id) {
                output.video(VideoFrame {
                    data: f.data.clone(),
                    keyframe: f.keyframe,
                    captured,
                });
            }
            crate::program::record_video(id, &f.data, f.keyframe, captured);
            // The Studio's program has a preview of its own (below): these go to whoever
            // looks at the channel itself.
            let to = if own_preview { Shown::Looks } else { Shown::All };
            preview_frame(&sink, id, &f.data, f.keyframe, f.repeat, f.captured, to);
            true
        }
        VideoEvent::Preview(f) => {
            preview_frame(&sink, id, &f.data, f.keyframe, false, f.captured, Shown::Preview);
            true
        }
        VideoEvent::SourceLost => {
            sink.send_ui(json!({ "type": "sourceLost", "channel": id }));
            true
        }
        VideoEvent::Ended { error } => {
            ended.store(true, Ordering::Relaxed);
            if error.is_some() {
                crate::notice::fail(if own_preview {
                    "The Studio's picture stopped: the encoder failed."
                } else {
                    "A share stopped: its capture or encoder failed."
                });
            }
            sink.send_ui(json!({ "type": "videoEnded", "channel": id, "error": error }));
            false
        }
    })?;
    Ok(Picture::Encoded(pipeline))
}

/// Who a picture is shown to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shown {
    /// The Studio's preview and every look at the channel.
    All,
    Preview,
    Looks,
}

/// One encoded picture for the Studio's preview, if it shows channel `id`, and for every
/// look at that channel. A failed send means the page went away: previewing (or that
/// look) stops, not the channel.
pub(crate) fn preview_frame(
    shared: &HostShared,
    id: u32,
    data: &[u8],
    keyframe: bool,
    repeat: bool,
    captured: SystemTime,
    to: Shown,
) {
    let mut flags = 0;
    if keyframe {
        flags |= FLAG_KEYFRAME;
    }
    if repeat {
        flags |= FLAG_REPEAT;
    }
    let message = |seq: u32| {
        InvokeResponseBody::Raw(frame::encode(
            seq,
            flags,
            frame::STREAM_VIDEO,
            epoch_ms(captured),
            epoch_ms(SystemTime::now()),
            data,
        ))
    };
    if to != Shown::Looks {
        let mut preview = shared.preview.lock().unwrap();
        if let Some(p) = preview.as_mut().filter(|p| p.channel == id) {
            let sent = p.frames.send(message(p.seq));
            p.seq = p.seq.wrapping_add(1);
            if let Err(e) = sent {
                eprintln!("preview: stopped sending frames: {e}");
                *preview = None;
            }
        }
    }
    if to == Shown::Preview {
        return;
    }
    shared.looks.lock().unwrap().retain_mut(|look| {
        if look.channel != id {
            return true;
        }
        let sent = look.frames.send(message(look.seq));
        look.seq = look.seq.wrapping_add(1);
        sent.is_ok()
    });
}

/// Audio runs while anything does (or the Studio previews), and stops when nothing does.
fn ensure_audio(shared: &Arc<HostShared>, wanted: bool) {
    let mut audio = shared.audio.lock().unwrap();
    if wanted && audio.is_none() {
        match start_audio(shared) {
            Ok(tracks) => *audio = Some(tracks),
            Err(e) => eprintln!("studio: audio: {e:#}"),
        }
    } else if !wanted && let Some(tracks) = audio.take() {
        drop(audio);
        drop(tracks);
    }
}

/// The channels the group sees: while live, every available one with its tracks and its
/// picture's size (None while nobody watches it).
pub(crate) fn publish(shared: &HostShared) {
    let live = shared.live.load(Ordering::Relaxed);
    let name = shared.name.lock().unwrap().clone();
    let wanted: Vec<OwnChannel> = if live {
        shared
            .channels
            .lock()
            .unwrap()
            .iter()
            // The Studio's program is never offered, whatever its channel says.
            .filter(|s| s.config.available && s.config.source != SourceRef::Program)
            .map(|s| OwnChannel {
                id: s.config.id,
                name: s.config.source.name(),
                kind: s.config.source.kind(),
                state: StreamState {
                    name: name.clone(),
                    tracks: channel_tracks(
                        &s.config.source,
                        &shared.track_infos_for(Some(&s.config.source)),
                    ),
                    video: s.video(),
                },
                direct_slots: aw_proto::node::DEFAULT_DIRECT_SLOTS,
                scope: shared.share_scope.lock().unwrap().clone(),
            })
            .collect()
    } else {
        Vec::new()
    };
    let ids: Vec<u32> = wanted.iter().map(|c| c.id).collect();
    *shared.live_channels.lock().unwrap() = ids;
    let mut published = shared.published.lock().unwrap();
    if *published != wanted {
        // Channels offered just now get the thumbnail taken before, if there is one.
        let fresh: Vec<(u32, Arc<Vec<u8>>)> = {
            let channels = shared.channels.lock().unwrap();
            wanted
                .iter()
                .filter(|c| !published.iter().any(|p| p.id == c.id))
                .filter_map(|c| {
                    let slot = channels.iter().find(|s| s.config.id == c.id)?;
                    Some((c.id, slot.thumb.clone()?))
                })
                .collect()
        };
        shared.node.set_channels(wanted.clone());
        for (id, jpeg) in fresh {
            shared.node.set_thumbnail(id, jpeg.to_vec());
        }
        *published = wanted;
    }
}

/// A channel's tracks: the host's, and for an external source its own sound last.
fn channel_tracks(source: &SourceRef, host: &[TrackInfo]) -> Vec<TrackInfo> {
    let mut tracks = host.to_vec();
    if let SourceRef::External { id, name } = source {
        tracks.push(crate::external::sound_track(id, name));
    }
    tracks
}

/// Takes the thumbnails that are due, each on a thread of its own.
fn take_thumbnails(shared: &Arc<HostShared>) {
    let mut due = Vec::new();
    {
        let mut channels = shared.channels.lock().unwrap();
        let now = Instant::now();
        for slot in channels
            .iter_mut()
            .filter(|s| s.config.available && !s.thumb_busy && s.next_thumb <= now)
        {
            slot.thumb_busy = true;
            slot.next_thumb = now + THUMB_EVERY;
            due.push((
                slot.config.id,
                slot.config.source.clone(),
                slot.run.is_some(),
                slot.snapshot.clone(),
            ));
        }
    }
    for (id, source, running, snapshot) in due {
        let shared = shared.clone();
        let _ = thread::Builder::new()
            .name("thumbnail".into())
            .spawn(move || {
                let taken = thumbnail(&source, running, &snapshot);
                let mut channels = shared.channels.lock().unwrap();
                let Some(slot) = channels.iter_mut().find(|s| s.config.id == id) else {
                    return;
                };
                slot.thumb_busy = false;
                match taken {
                    Ok(jpeg) if slot.config.source == source => {
                        slot.thumb = Some(Arc::new(jpeg.clone()));
                        slot.thumb_version += 1;
                        drop(channels);
                        shared.node.set_thumbnail(id, jpeg);
                        shared.send_ui(json!({ "type": "thumbnail", "channel": id }));
                    }
                    Ok(_) => {}
                    Err(e) => {
                        eprintln!("studio: thumbnail of channel {id}: {e:#}");
                        // Try again a little later rather than in five minutes.
                        slot.next_thumb = Instant::now() + Duration::from_secs(20);
                    }
                }
            });
    }
}

/// One picture of a source as a JPEG at most 1280x720.
fn thumbnail(source: &SourceRef, running: bool, snapshot: &SnapshotSlot) -> Result<Vec<u8>> {
    match source {
        SourceRef::Display { device } => aw_capture::snapshot::display(monitor_index(device)),
        SourceRef::Window { exe, title, .. } => {
            let handle =
                find_window(exe, title).ok_or_else(|| anyhow!("the window is not open"))?;
            aw_capture::snapshot::window(handle)
        }
        // A camera that runs takes it from its next picture; one that does not is opened
        // for a moment (its light comes on briefly).
        SourceRef::Camera { id, .. } if running => from_pipeline(snapshot),
        SourceRef::Camera { id, .. } => camera_snapshot(id),
        // An external source's latest keyframe, decoded: it is there whether its channel
        // is passed through, re-encoded or not running.
        SourceRef::External { id, .. } => crate::external::snapshot(id),
        SourceRef::Program => Err(anyhow!("the Studio's program has no thumbnail")),
        SourceRef::Widget { part, .. } => crate::plugins::widget_thumbnail(part),
        SourceRef::Helper { .. } => Err(anyhow!("a plugin's source has no thumbnail before it is in a scene")),
    }
}

fn from_pipeline(snapshot: &SnapshotSlot) -> Result<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    *snapshot.lock().unwrap() = Some(tx);
    rx.recv_timeout(Duration::from_secs(3))
        .map_err(|_| anyhow!("no picture came in time"))?
        .map_err(|e| anyhow!(e))
}

fn camera_snapshot(id: &str) -> Result<Vec<u8>> {
    // Started first, so it is let go last, after the camera and the device.
    let _mf = aw_encode::mf::MediaFoundation::start()?;
    let gpu = aw_capture::gpu::Gpu::new(aw_capture::gpu::GpuPriority::Off)?;
    let mut camera = aw_file::CameraReader::open(id, &gpu.device, 720, 30)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Some(frame) = camera.newest_frame()? {
            let (w, h) = aw_capture::snapshot::THUMBNAIL;
            return aw_capture::snapshot::jpeg(&gpu.device, &frame.texture, w, h);
        }
        thread::sleep(Duration::from_millis(30));
    }
    Err(anyhow!("the camera sent no picture"))
}

// ---------------------------------------------------------------------------------
// Commands

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelView {
    id: u32,
    name: String,
    kind: ChannelKind,
    source: SourceRef,
    available: bool,
    /// Its picture runs now.
    running: bool,
    info: Option<VideoInfo>,
    /// How many get it straight from this PC.
    direct: u32,
    /// The thumbnail's version (0: none yet).
    thumb: u32,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioView {
    channels: Vec<ChannelView>,
    live: bool,
    preview: Option<u32>,
}

fn studio_view(shared: &HostShared) -> StudioView {
    let viewers = shared.node.viewers();
    let channels = shared
        .channels
        .lock()
        .unwrap()
        .iter()
        .map(|s| ChannelView {
            id: s.config.id,
            name: s.config.source.name(),
            kind: s.config.source.kind(),
            source: s.config.source.clone(),
            available: s.config.available,
            running: s.run.is_some(),
            info: s.run.as_ref().map(|r| r.picture.info().clone()),
            direct: viewers.iter().filter(|v| v.channel == s.config.id).count() as u32,
            thumb: s.thumb_version,
            error: s.error.clone(),
        })
        .collect();
    StudioView {
        channels,
        live: shared.live.load(Ordering::Relaxed),
        preview: shared.preview.lock().unwrap().as_ref().map(|p| p.channel),
    }
}

fn save_channels(shared: &HostShared, settings: &Settings) {
    let configs: Vec<ChannelConfig> = shared
        .channels
        .lock()
        .unwrap()
        .iter()
        .map(|s| s.config.clone())
        .collect();
    settings.set(STUDIO_CHANNELS, &configs);
}

#[tauri::command]
pub fn studio_channels(state: State<'_, HostState>) -> StudioView {
    studio_view(&state.shared)
}

/// Adds a channel for `source`, available at once unless `offered` says otherwise (a
/// camera looked at before it is shared). The Studio's program (`program`) is not
/// offered, and may show a monitor or window another channel shows too: the call share
/// and the stream to a service are separate pictures.
#[tauri::command]
pub fn add_channel(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    source: SourceRef,
    program: Option<bool>,
    offered: Option<bool>,
) -> Result<StudioView, String> {
    let program = program.unwrap_or(false);
    if let SourceRef::External { id, .. } = &source
        && !crate::external::exists(id)
    {
        return Err("There is no such external source.".into());
    }
    let shared = &state.shared;
    {
        let mut channels = shared.channels.lock().unwrap();
        if channels.len() >= MAX_CHANNELS {
            return Err(format!("You can have up to {MAX_CHANNELS} channels."));
        }
        if !(program && source.can_repeat()) && channels.iter().any(|s| s.config.source == source) {
            return Err("That source already has a channel.".into());
        }
        let id = channels.iter().map(|s| s.config.id).max().unwrap_or(0) + 1;
        let slot = Slot::new(ChannelConfig {
            id,
            source,
            available: offered.unwrap_or(!program),
        });
        shared.node.set_keyframe_flag(id, slot.keyframe());
        channels.push(slot);
    }
    save_channels(shared, &settings);
    publish(shared);
    Ok(studio_view(shared))
}

/// Takes out the channels showing external source `id` (it was removed); the caller drops
/// them off the async runtime, since stopping a picture blocks for a moment.
pub(crate) fn remove_external_channels(
    shared: &HostShared,
    settings: &Settings,
    id: &str,
) -> Vec<Slot> {
    let shows = |s: &SourceRef| matches!(s, SourceRef::External { id: i, .. } if i == id);
    let removed: Vec<Slot> = {
        let mut channels = shared.channels.lock().unwrap();
        let (gone, kept): (Vec<Slot>, Vec<Slot>) =
            channels.drain(..).partition(|s| shows(&s.config.source));
        *channels = kept;
        gone
    };
    if removed.is_empty() {
        return removed;
    }
    let mut preview = shared.preview.lock().unwrap();
    if preview
        .as_ref()
        .is_some_and(|p| removed.iter().any(|s| s.config.id == p.channel))
    {
        *preview = None;
    }
    drop(preview);
    save_channels(shared, settings);
    publish(shared);
    shared.send_ui(json!({ "type": "channels" }));
    removed
}

#[tauri::command]
pub async fn remove_channel(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    id: u32,
) -> Result<StudioView, String> {
    let shared = state.shared.clone();
    let removed = {
        let mut channels = shared.channels.lock().unwrap();
        let at = channels
            .iter()
            .position(|s| s.config.id == id)
            .ok_or("There is no such channel.")?;
        channels.remove(at)
    };
    if shared
        .preview
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|p| p.channel == id)
    {
        *shared.preview.lock().unwrap() = None;
    }
    // A channel made later may get this number again: nothing still looks at it.
    shared.looks.lock().unwrap().retain(|l| l.channel != id);
    save_channels(&shared, &settings);
    publish(&shared);
    // Stopping a pipeline blocks for a moment.
    tauri::async_runtime::spawn_blocking(move || drop(removed))
        .await
        .map_err(|e| e.to_string())?;
    Ok(studio_view(&state.shared))
}

/// What a channel shows. Its picture restarts on the new source if it runs (viewers stay
/// connected), and its name follows the source.
#[tauri::command]
pub fn set_channel_source(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    id: u32,
    source: SourceRef,
) -> Result<StudioView, String> {
    let shared = &state.shared;
    {
        let mut channels = shared.channels.lock().unwrap();
        let program = crate::program::channel() == Some(id) && source.can_repeat();
        if !program
            && channels
                .iter()
                .any(|s| s.config.id != id && s.config.source == source)
        {
            return Err("Another channel shows that already.".into());
        }
        let slot = channels
            .iter_mut()
            .find(|s| s.config.id == id)
            .ok_or("There is no such channel.")?;
        if slot.config.source != source {
            slot.config.source = source;
            slot.error = None;
            slot.failed_at = None;
            slot.next_thumb = Instant::now();
        }
    }
    save_channels(shared, &settings);
    publish(shared);
    Ok(studio_view(shared))
}

/// Whether the group is offered the channel while live.
#[tauri::command]
pub fn set_channel_available(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    id: u32,
    available: bool,
) -> Result<StudioView, String> {
    let shared = &state.shared;
    {
        let mut channels = shared.channels.lock().unwrap();
        let slot = channels
            .iter_mut()
            .find(|s| s.config.id == id)
            .ok_or("There is no such channel.")?;
        slot.config.available = available;
        if available {
            slot.next_thumb = Instant::now();
        }
    }
    save_channels(shared, &settings);
    publish(shared);
    Ok(studio_view(shared))
}

/// A channel's latest thumbnail, as JPEG bytes.
#[tauri::command]
pub fn studio_thumbnail(state: State<'_, HostState>, id: u32) -> Result<Response, String> {
    let channels = state.shared.channels.lock().unwrap();
    let thumb = channels
        .iter()
        .find(|s| s.config.id == id)
        .and_then(|s| s.thumb.clone())
        .ok_or("no picture yet")?;
    Ok(Response::new(thumb.to_vec()))
}

/// One picture of a source before it is shared (the share picker's thumbnails), as JPEG
/// bytes. A source already on a channel gives that channel's latest picture instead: a
/// camera in use cannot be opened a second time.
#[tauri::command]
pub async fn source_thumbnail(
    state: State<'_, HostState>,
    source: SourceRef,
) -> Result<Response, String> {
    let on_channel = state
        .shared
        .channels
        .lock()
        .unwrap()
        .iter()
        .find(|s| s.config.source == source)
        .map(|s| s.thumb.clone());
    match on_channel {
        Some(Some(thumb)) => return Ok(Response::new(thumb.to_vec())),
        Some(None) if matches!(source, SourceRef::Camera { .. }) => {
            return Err("no picture yet".into());
        }
        _ => {}
    }
    tauri::async_runtime::spawn_blocking(move || {
        let unused: SnapshotSlot = Default::default();
        thumbnail(&source, false, &unused)
            .map(Response::new)
            .map_err(|e| format!("{e:#}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraView {
    id: String,
    name: String,
}

/// Cameras Windows' Media Foundation knows (webcams, GoPro Webcam).
#[tauri::command]
pub async fn list_cameras() -> Result<Vec<CameraView>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        aw_file::cameras()
            .map(|list| {
                list.into_iter()
                    .map(|c| CameraView {
                        id: c.id,
                        name: c.name,
                    })
                    .collect()
            })
            .map_err(|e| format!("{e:#}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewRequest {
    channel: u32,
    preset: String,
}

/// Previews a channel in the Studio: its picture starts if it does not run (and keeps
/// running for whoever watches it), and its encoded pictures go to `frames` in the
/// format of `pipeline::frame`. Levels, notes and the channels' events go to `events` as
/// JSON. A new quality restarts every channel that runs; viewers stay connected.
#[tauri::command]
pub async fn start_preview(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    request: PreviewRequest,
    frames: Channel<InvokeResponseBody>,
    events: Channel<Value>,
) -> Result<PreviewInfo, String> {
    let preset = crate::host::find_preset(&settings, &request.preset)
        .ok_or_else(|| format!("unknown quality preset '{}'", request.preset))?;
    let shared = state.shared.clone();
    let id = request.channel;
    let generation = {
        let mut current = shared.preset.lock().unwrap();
        if current.0 != preset {
            *current = (preset.clone(), current.1 + 1);
        }
        current.1
    };
    // From now on the page's events go here.
    *shared.ui_events.lock().unwrap() = Some(events);
    *shared.preview.lock().unwrap() = Some(PreviewSink {
        channel: id,
        frames,
        seq: 0,
    });
    let preset_for_start = preset.clone();
    let info = tauri::async_runtime::spawn_blocking(move || -> Result<VideoInfo, String> {
        // Start (or restart, for a new quality or source) the channel now rather than
        // on the supervisor's next look, so the preview shows at once.
        let stale = {
            let mut channels = shared.channels.lock().unwrap();
            let slot = channels
                .iter_mut()
                .find(|s| s.config.id == id)
                .ok_or("There is no such channel.")?;
            let stale = slot.run.as_ref().is_some_and(|r| {
                (r.preset_generation != generation && r.picture.encoded())
                    || r.source != slot.config.source
                    || r.ended.load(Ordering::Relaxed)
            });
            let old = if stale { slot.run.take() } else { None };
            let start = slot.run.is_none() && !slot.starting;
            if start {
                slot.starting = true;
            }
            (old, start)
        };
        let (old, start) = stale;
        drop(old);
        if start {
            start_slot(&shared, id, &preset_for_start, generation);
        }
        await_picture(&shared, id)
    })
    .await
    .map_err(|e| e.to_string())?;
    let info = match info {
        Ok(info) => info,
        Err(e) => {
            *state.shared.preview.lock().unwrap() = None;
            return Err(e);
        }
    };
    crate::studio_audio::ensure(&state.shared, true);
    publish(&state.shared);
    Ok(PreviewInfo {
        video: info,
        preset,
    })
}

/// Waits until channel `id`'s picture runs (it is starting, or the supervisor starts it)
/// and asks it for a keyframe, so whoever just began to look can decode.
fn await_picture(shared: &HostShared, id: u32) -> Result<VideoInfo, String> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        {
            let channels = shared.channels.lock().unwrap();
            let slot = channels
                .iter()
                .find(|s| s.config.id == id)
                .ok_or("There is no such channel.")?;
            if let Some(run) = &slot.run {
                slot.keyframe.store(true, Ordering::Relaxed);
                return Ok(run.picture.info().clone());
            }
            if !slot.starting
                && let Some(e) = &slot.error
            {
                return Err(e.clone());
            }
        }
        if Instant::now() > deadline {
            return Err("the channel's picture did not start".into());
        }
        thread::sleep(Duration::from_millis(30));
    }
}

/// Stops previewing. Channels someone watches carry on; the rest stop shortly after.
#[tauri::command]
pub fn stop_preview(state: State<'_, HostState>) {
    *state.shared.preview.lock().unwrap() = None;
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LookInfo {
    /// What `stop_look` takes.
    look: u64,
    width: u32,
    height: u32,
}

/// Looks at one of this PC's own channels: its picture starts if it does not run, at the
/// quality everything is shared at, and its encoded pictures go to `frames` in the format
/// of `pipeline::frame` until `stop_look`. Offered or not, watched or not: the channel is
/// not changed, and several looks (and the Studio's preview) go side by side.
#[tauri::command]
pub async fn look_channel(
    state: State<'_, HostState>,
    channel: u32,
    frames: Channel<InvokeResponseBody>,
) -> Result<LookInfo, String> {
    let shared = state.shared.clone();
    let look = shared.next_look.fetch_add(1, Ordering::Relaxed) + 1;
    shared.looks.lock().unwrap().push(Look {
        id: look,
        channel,
        frames,
        seq: 0,
    });
    let started = {
        let shared = shared.clone();
        tauri::async_runtime::spawn_blocking(move || -> Result<VideoInfo, String> {
            let (preset, generation) = shared.preset.lock().unwrap().clone();
            let start = {
                let mut channels = shared.channels.lock().unwrap();
                let slot = channels
                    .iter_mut()
                    .find(|s| s.config.id == channel)
                    .ok_or("There is no such channel.")?;
                // One that failed a moment ago is tried again now: the page asked.
                let start = slot.run.is_none() && !slot.starting;
                if start {
                    slot.starting = true;
                }
                start
            };
            if start {
                start_slot(&shared, channel, &preset, generation);
            }
            await_picture(&shared, channel)
        })
        .await
        .map_err(|e| e.to_string())?
    };
    match started {
        Ok(info) => Ok(LookInfo {
            look,
            width: info.width,
            height: info.height,
        }),
        Err(e) => {
            shared.looks.lock().unwrap().retain(|l| l.id != look);
            Err(e)
        }
    }
}

/// Stops a look. A channel nobody watches or looks at stops shortly after.
#[tauri::command]
pub fn stop_look(state: State<'_, HostState>, look: u64) {
    state.shared.looks.lock().unwrap().retain(|l| l.id != look);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_are_named_after_their_sources() {
        let display = SourceRef::Display {
            device: r"\\.\DISPLAY2".into(),
        };
        assert_eq!(display.name(), "Monitor 2");
        let window = SourceRef::Window {
            exe: "FortniteClient-Win64-Shipping.exe".into(),
            title: "Fortnite  ".into(),
            app: "Fortnite".into(),
        };
        assert_eq!(window.name(), "Fortnite");
        let untitled = SourceRef::Window {
            exe: "notepad.exe".into(),
            title: String::new(),
            app: String::new(),
        };
        assert_eq!(untitled.name(), "notepad");
        let camera = SourceRef::Camera {
            id: "x".into(),
            name: "GoPro Webcam".into(),
        };
        assert_eq!(camera.name(), "GoPro Webcam");
        let gopro = SourceRef::External {
            id: "ext-1".into(),
            name: "HERO13 Black".into(),
        };
        assert_eq!(gopro.name(), "HERO13 Black");
        assert_eq!(gopro.kind(), ChannelKind::External);
        let json = serde_json::to_value(&gopro).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "kind": "external", "id": "ext-1", "name": "HERO13 Black" })
        );
    }

    #[test]
    fn sources_are_saved_by_kind() {
        let json = serde_json::to_value(SourceRef::Display {
            device: r"\\.\DISPLAY1".into(),
        })
        .unwrap();
        assert_eq!(json["kind"], "display");
        assert_eq!(json["device"], r"\\.\DISPLAY1");
        let back: SourceRef = serde_json::from_value(json).unwrap();
        assert_eq!(back.name(), "Monitor 1");
    }
}
