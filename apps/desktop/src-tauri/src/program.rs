//! The Studio's program: the channel it streams to a service and records, how that
//! channel is encoded (Settings › Studio), and its recording.
//!
//! While the Studio is open, one channel is its program: it shows the Studio's scene
//! (`scene`), drawn on the canvas. It is encoded as the Studio's
//! settings say (canvas size, scaler, encoder, rate control, keyframe interval) rather
//! than at the share quality, so a service gets a keyframe every couple of seconds and
//! the bitrate it expects. A channel is encoded once, and a stream's settings come first:
//! a recording started while a stream runs saves the stream's feed, and going live while
//! a recording runs switches the recording to the stream's feed (it waits for that feed's
//! first keyframe and carries on in the same file). Recording alone uses the recording's
//! own settings. What is in use stays until both have stopped.
//!
//! Recording keeps the program's pictures and the Studio's audio tracks chosen for it
//! (`studio_audio`), each on its own, in a cache like the viewers' rewind cache
//! (`aw-cache`):
//! - Continuous: everything from Record to Stop, saved when it stops as one MP4 in
//!   `Videos\Anchor Clips\Recordings`.
//! - Cached (a replay buffer): only the last few minutes.
//!
//! While either records, the clip studio cuts a part of the last two minutes into a clip
//! in `Videos\Anchor Clips\Studio`, the way a viewer clips a stream: it plays the
//! recording back through a [`Playback`] of its own, so the part can be looked at first.
//!
//! The Studio's sound is its own: neither streaming nor recording needs this PC to be
//! live for a call, and a call's share is not touched by either.
//!
//! A continuous recording's cache is cleared only once the recording is saved. A cache
//! still there when the next recording starts was never saved (the app closed or crashed
//! while recording), so it is set aside next to it rather than thrown away.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use aw_cache::{Cache, FLAG_KEYFRAME, Limits, Record, STREAM_VIDEO, SessionInfo};
use aw_capture::nv12::ScaleQuality;
use aw_db::NewClip;
use aw_encode::h264::{H264Profile, RateControl, Tuning};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use tauri::ipc::{Channel, InvokeResponseBody};

use crate::host::{HostState, epoch_ms};
use crate::pipeline::frame;
use crate::pipeline::video::{EncoderChoice, PreviewOptions};
use crate::playback::{Playback, PlaybackView};
use crate::settings::Settings;
use crate::watch::PlaybackControl;

const CONFIG_KEY: &str = "studio.config";
const TRACKS: usize = crate::studio_audio::TRACKS;

// ---------------------------------------------------------------------------------
// Settings › Studio

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StudioConfig {
    /// The services and servers Go Live can send to; it sends to every one that is on.
    pub targets: Vec<Target>,
    pub canvas: Canvas,
    pub stream: Encode,
    pub record: RecordConfig,
    /// The one of the Studio's six audio tracks a service gets (0-based).
    pub stream_track: usize,
    /// The tracks a recording keeps, each on its own.
    pub record_tracks: [bool; TRACKS],
    /// A scene picked in the Studio is shown beside the program first, and goes on it
    /// with Switch; off, a picked scene goes on at once.
    pub preview_scenes: bool,
    /// A source moved or sized in the Studio's preview snaps to the canvas and to the
    /// other sources.
    pub snap: bool,
    /// How one scene takes another's place on the program.
    pub transition: crate::transition::Transition,
}

impl Default for StudioConfig {
    fn default() -> Self {
        Self {
            targets: vec![
                Target::new("twitch", "twitch", "Twitch", ""),
                Target::new("youtube", "youtube", "YouTube", ""),
                Target::new("kick", "kick", "Kick", ""),
                Target::new("custom-1", "custom", "Custom", ""),
            ],
            canvas: Canvas::default(),
            stream: Encode::default(),
            record: RecordConfig::default(),
            stream_track: 0,
            record_tracks: std::array::from_fn(|i| i == 0),
            preview_scenes: true,
            snap: true,
            transition: Default::default(),
        }
    }
}

/// Somewhere Go Live can send the program: a service the user is signed in to, or a
/// server of the user's own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    /// Names it (and a custom server's saved stream key); letters, digits and dashes.
    pub id: String,
    /// "twitch", "youtube", "kick" or "custom".
    pub kind: String,
    pub name: String,
    /// A custom server's address. A service has none: its address and stream key are
    /// asked of the service, through the account signed in to it, each time a stream
    /// starts.
    #[serde(default)]
    pub url: String,
    /// Go Live sends to it.
    #[serde(default)]
    pub on: bool,
}

impl Target {
    fn new(id: &str, kind: &str, name: &str, url: &str) -> Self {
        Self {
            id: id.into(),
            kind: kind.into(),
            name: name.into(),
            url: url.into(),
            on: false,
        }
    }
}

/// The most places Go Live sends to at once, and the most it lists.
pub const MAX_LIVE: usize = 4;
const MAX_TARGETS: usize = 16;

fn target_id_ok(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Profile {
    Baseline,
    Main,
    /// The best pictures for the bitrate; every service and player takes it.
    #[default]
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub scale: Scale,
}

impl Default for Canvas {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 60,
            scale: Scale::Fastest,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Scale {
    #[default]
    Fastest,
    Balanced,
    Sharpest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum RateMode {
    #[default]
    Cbr,
    Vbr,
    Quality,
}

/// What a recording's pictures are encoded as. A stream is always H.264.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Codec {
    #[default]
    H264,
    /// HEVC (H.265), by a plugin's encoder (role `video.hevc-encoder`).
    Hevc,
}

/// How an output (streaming, a recording) is encoded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Encode {
    pub audio_kbps: u32,
    pub encoder: EncoderChoice,
    /// A recording's only: a stream's is H.264 whatever this says.
    pub codec: Codec,
    pub rate_control: RateMode,
    pub bitrate_kbps: u32,
    /// VBR's peak.
    pub peak_kbps: u32,
    /// Constant quality, 1 to 100.
    pub quality: u32,
    pub keyframe_s: u32,
    /// The quality preset, P1 (fastest) to P7 (best pictures): NVIDIA's own presets with
    /// the NVENC plugin, and the same scale for any other encoder.
    pub preset: u32,
    pub profile: Profile,
    /// Each picture is looked over once before it is encoded, so the bits go where they
    /// are needed. Only an encoder that has it does it (the NVENC plugin).
    pub two_pass: bool,
}

impl Default for Encode {
    fn default() -> Self {
        Self {
            audio_kbps: 160,
            encoder: EncoderChoice::Automatic,
            codec: Codec::H264,
            rate_control: RateMode::Cbr,
            bitrate_kbps: 6000,
            peak_kbps: 9000,
            quality: 70,
            keyframe_s: 2,
            preset: 4,
            profile: Profile::High,
            two_pass: false,
        }
    }
}

impl Encode {
    fn tuning(&self) -> Tuning {
        Tuning {
            codec: match self.codec {
                Codec::H264 => aw_encode::h264::Codec::H264,
                Codec::Hevc => aw_encode::h264::Codec::Hevc,
            },
            rate_control: match self.rate_control {
                RateMode::Cbr => RateControl::Cbr,
                RateMode::Vbr => RateControl::Vbr {
                    peak_kbps: self.peak_kbps,
                },
                RateMode::Quality => RateControl::Quality {
                    quality: self.quality,
                },
            },
            max_references: None,
            // P1 to P7 spread evenly over fastest to best.
            quality_vs_speed: Some((self.preset.clamp(1, 7) - 1) * 100 / 6),
            least_delay: false,
            two_pass: self.two_pass,
            profile: match self.profile {
                Profile::Baseline => H264Profile::ConstrainedBaseline,
                Profile::Main => H264Profile::Main,
                Profile::High => H264Profile::High,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum RecordMode {
    #[default]
    Continuous,
    Cached,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RecordConfig {
    /// Which of the two Record starts: chosen beside the button, not in Settings.
    pub mode: RecordMode,
    /// How a recording of either kind is encoded.
    pub encode: Encode,
    /// How much the replay buffer keeps.
    pub cache_minutes: u32,
}

impl Default for RecordConfig {
    fn default() -> Self {
        Self {
            mode: RecordMode::Continuous,
            // Constant quality with the encoder's best effort: a recording is for
            // looking at, not for a connection to carry.
            encode: Encode {
                rate_control: RateMode::Quality,
                quality: 80,
                bitrate_kbps: 12000,
                peak_kbps: 18000,
                audio_kbps: 192,
                preset: 7,
                ..Encode::default()
            },
            cache_minutes: 5,
        }
    }
}

// ---------------------------------------------------------------------------------
// State

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Use {
    Stream,
    Record,
}

#[derive(Default)]
struct Program {
    config: Mutex<StudioConfig>,
    /// The program channel, while the Studio is open.
    channel: Mutex<Option<u32>>,
    /// What runs on it now, and the encode the first of them started with.
    uses: Mutex<(Vec<Use>, Option<Encode>)>,
    /// When the stream that runs now began (ms since 1970), for the timer in the
    /// window's top bar.
    live_since: Mutex<Option<f64>>,
    /// The Studio's preview, as set under it.
    preview: Arc<PreviewOptions>,
    /// Counts the changes of encode that the running program takes in with another
    /// encoder, its sources and canvas carrying on.
    retune: Arc<AtomicU64>,
    recorder: Mutex<Option<Arc<Recorder>>>,
    /// The clip studio's playback of what is being recorded, while it is open.
    clip: Mutex<Option<Arc<Playback>>>,
    /// An unsaved recording's cache found when recording started, set aside for the user.
    /// Held only until `start_recording` has told the page, so it is reported once.
    unsaved: Mutex<Option<PathBuf>>,
    /// Bumped whenever the program's encode changes, for the page to know.
    version: AtomicU64,
}

static PROGRAM: OnceLock<Program> = OnceLock::new();

fn get() -> &'static Program {
    PROGRAM.get_or_init(Program::default)
}

/// Loads the saved Studio settings; called once at start.
pub fn init(settings: &Settings) {
    let p = get();
    if let Some(config) = settings.get::<StudioConfig>(CONFIG_KEY) {
        *p.config.lock().unwrap() = config;
    }
    if let Some(preview) = settings.get::<PreviewView>(PREVIEW_KEY) {
        preview.keep(&p.preview);
    }
}

const PREVIEW_KEY: &str = "studio.preview";

/// The Studio's preview: hidden or not, how much smaller than the canvas, how many
/// pictures a second. It is a stream of its own, so none of this changes what is
/// streamed or recorded.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewView {
    pub hidden: bool,
    /// The canvas's size is divided by this: 1, 2 or 4.
    pub divide: u32,
    pub fps: u32,
}

impl PreviewView {
    fn of(options: &PreviewOptions) -> Self {
        Self {
            hidden: options.hidden.load(Ordering::Relaxed),
            divide: options.divide.load(Ordering::Relaxed),
            fps: options.fps.load(Ordering::Relaxed),
        }
    }

    /// Within what there is to choose from.
    fn tidy(self) -> Self {
        Self {
            hidden: self.hidden,
            divide: if [1, 2, 4].contains(&self.divide) { self.divide } else { 2 },
            fps: if [60, 30, 15].contains(&self.fps) { self.fps } else { 30 },
        }
    }

    fn keep(self, options: &PreviewOptions) {
        let tidy = self.tidy();
        options.hidden.store(tidy.hidden, Ordering::Relaxed);
        options.divide.store(tidy.divide, Ordering::Relaxed);
        options.fps.store(tidy.fps, Ordering::Relaxed);
    }
}

#[tauri::command]
pub fn studio_preview() -> PreviewView {
    PreviewView::of(&get().preview)
}

/// Sets the Studio's preview. The running program takes it in at its next picture.
#[tauri::command]
pub fn set_studio_preview(settings: State<'_, Settings>, preview: PreviewView) -> PreviewView {
    let p = get();
    preview.keep(&p.preview);
    let kept = PreviewView::of(&p.preview);
    settings.set(PREVIEW_KEY, &kept);
    kept
}

/// The preview's options, for the program's pipeline.
pub fn preview_options() -> Arc<PreviewOptions> {
    get().preview.clone()
}

/// See `Program::retune`.
pub fn retune_count() -> Arc<AtomicU64> {
    get().retune.clone()
}

/// Whether channel `id` is being recorded.
pub fn recording(id: u32) -> bool {
    get().recorder.lock().unwrap().as_ref().is_some_and(|r| r.channel == id)
}

/// Whether a stream or a recording uses the program now.
pub fn in_use() -> bool {
    !get().uses.lock().unwrap().0.is_empty()
}

/// The program channel, while the Studio is open.
pub fn channel() -> Option<u32> {
    *get().channel.lock().unwrap()
}

pub fn config() -> StudioConfig {
    get().config.lock().unwrap().clone()
}

/// How channel `id` is encoded, if it is the program: the canvas, the frame rate and the
/// encoder settings in use.
pub struct ProgramEncode {
    pub canvas: (u32, u32),
    pub max_height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub keyframe_s: u32,
    pub tuning: Tuning,
    pub scale: ScaleQuality,
    pub encoder: EncoderChoice,
}

pub fn encode_for(id: u32) -> Option<ProgramEncode> {
    let p = get();
    if *p.channel.lock().unwrap() != Some(id) {
        return None;
    }
    let config = p.config.lock().unwrap().clone();
    let encode = p
        .uses
        .lock()
        .unwrap()
        .1
        .clone()
        .unwrap_or_else(|| config.stream.clone());
    let c = config.canvas;
    let (canvas, max_height) = canvas_size(&c);
    Some(ProgramEncode {
        canvas,
        max_height,
        fps: c.fps.clamp(5, 240),
        bitrate_kbps: encode.bitrate_kbps.clamp(500, 100_000),
        keyframe_s: encode.keyframe_s.clamp(1, 10),
        tuning: encode.tuning(),
        scale: match c.scale {
            Scale::Fastest => ScaleQuality::Fastest,
            Scale::Balanced => ScaleQuality::Balanced,
            Scale::Sharpest => ScaleQuality::Sharpest,
        },
        encoder: encode.encoder,
    })
}

/// The canvas's size, which is the size the program is encoded at, and its height: kept
/// within what the encoders take, like the frame rate and bitrate are, and even, which
/// every encoder wants. So a size typed wrong cannot stop the picture.
fn canvas_size(c: &Canvas) -> ((u32, u32), u32) {
    let heights = crate::presets::HEIGHTS;
    let height = (c.height & !1).clamp(*heights.start(), *heights.end());
    let width = (c.width & !1).clamp(320, 7680);
    ((width, height), height)
}

/// The one of the Studio's audio tracks a service gets (0-based).
pub fn stream_track() -> usize {
    get().config.lock().unwrap().stream_track.min(TRACKS - 1)
}

/// The AAC bitrate for a service, in bits per second.
pub fn stream_audio_bitrate() -> u32 {
    let kbps = get().config.lock().unwrap().stream.audio_kbps;
    // What the AAC encoder offers (aw_encode::aac::BITRATES), the nearest at or below.
    let wanted = kbps.clamp(96, 192) * 1000;
    aw_encode::aac::BITRATES
        .iter()
        .copied()
        .filter(|b| *b <= wanted)
        .max()
        .unwrap_or(128_000)
}

fn restart_program(state: &HostState) {
    get().version.fetch_add(1, Ordering::Relaxed);
    state.shared.restart_pictures();
}

/// The program is to be encoded as `new` says where it was `old`. With the same encoder
/// chosen, only the encoder is made again and the sources, the canvas and the preview
/// carry on (false); another encoder may be on another graphics card, so everything
/// starts again (true).
fn reencode(state: &HostState, old: &Encode, new: &Encode) -> bool {
    if old.encoder != new.encoder {
        restart_program(state);
        return true;
    }
    get().version.fetch_add(1, Ordering::Relaxed);
    get().retune.fetch_add(1, Ordering::Relaxed);
    false
}

// ---------------------------------------------------------------------------------
// Recording

pub struct Recorder {
    mode: RecordMode,
    cache: Arc<Cache>,
    session: i64,
    channel: u32,
    started_ms: f64,
    encode: Encode,
    /// How many audio tracks it keeps.
    audio_tracks: usize,
    /// Nothing is kept until the first keyframe: a recording starts with one.
    keyframed: AtomicBool,
    bytes: AtomicU64,
    /// Writing failed: said once, and nothing more is written.
    broken: AtomicBool,
    /// The disk was found almost full: said once.
    low: AtomicBool,
    /// How much was written when the disk's room was last looked at.
    looked: AtomicU64,
}

/// The disk's room is looked at each time this much more was recorded.
const LOOK_EVERY: u64 = 64 << 20;
/// Less room than this is almost full.
const ALMOST_FULL: u64 = 2 << 30;

impl Recorder {
    fn keep(&self, record: Record) {
        if self.broken.load(Ordering::Relaxed) {
            return;
        }
        let bytes = self.bytes.fetch_add(record.data.len() as u64, Ordering::Relaxed);
        if let Err(e) = self.cache.append(&record) {
            eprintln!("recording: {e:#}");
            if !self.broken.swap(true, Ordering::Relaxed) {
                crate::notice::fail("The recording stopped: it could not be written to the disk.");
            }
            return;
        }
        if bytes >= self.looked.load(Ordering::Relaxed) && !self.low.load(Ordering::Relaxed) {
            self.looked.store(bytes + LOOK_EVERY, Ordering::Relaxed);
            if free_room(self.cache.dir()).is_some_and(|free| free < ALMOST_FULL) && !self.low.swap(true, Ordering::Relaxed) {
                crate::notice::fail("The disk is almost full: the recording will stop when it is.");
            }
        }
    }
}

/// How many bytes the disk a folder is on has left for this user.
fn free_room(folder: &std::path::Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::PCWSTR;
    let wide: Vec<u16> = folder.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0u64;
    unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

fn now_ms() -> f64 {
    epoch_ms(SystemTime::now())
}

/// One of channel `channel`'s pictures, for the recording if it records that channel.
pub fn record_video(channel: u32, data: &[u8], keyframe: bool, captured: Option<SystemTime>) {
    let Some(r) = get().recorder.lock().unwrap().clone() else {
        return;
    };
    if r.channel != channel {
        return;
    }
    if !keyframe && !r.keyframed.load(Ordering::Relaxed) {
        return;
    }
    r.keyframed.store(true, Ordering::Relaxed);
    r.keep(Record {
        time_ms: now_ms(),
        captured_ms: captured.map(epoch_ms).unwrap_or(f64::NAN),
        stream: STREAM_VIDEO,
        flags: if keyframe { FLAG_KEYFRAME } else { 0 },
        data: data.to_vec(),
    });
}

/// One Opus packet of the recording's track `track` (0-based, in the order its tracks
/// were chosen), for the recording.
pub fn record_audio(track: usize, data: &[u8], captured: Option<SystemTime>) {
    let Some(r) = get().recorder.lock().unwrap().clone() else {
        return;
    };
    if !r.keyframed.load(Ordering::Relaxed) || track >= 8 {
        return;
    }
    r.keep(Record {
        time_ms: now_ms(),
        captured_ms: captured.map(epoch_ms).unwrap_or(f64::NAN),
        stream: frame::stream_audio(track),
        flags: 0,
        data: data.to_vec(),
    });
}

fn cache_dir(mode: RecordMode) -> Result<PathBuf, String> {
    let base = crate::folders::local().map_err(|e| format!("Could not find the app's cache folder: {e}."))?;
    Ok(base.join(match mode {
        RecordMode::Continuous => "studio-recording",
        RecordMode::Cached => "studio-replay",
    }))
}

// ---------------------------------------------------------------------------------
// Commands

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgramView {
    channel: Option<u32>,
    uses: Vec<Use>,
    /// When the stream that runs now began, in ms since 1970.
    live_ms: Option<f64>,
    recording: Option<RecordingView>,
    version: u64,
    /// The folder an unsaved recording's cache was set aside in by this start, for the
    /// page to tell the user once: only the view `start_recording` returns carries it.
    unsaved_recording: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingView {
    mode: RecordMode,
    started_ms: f64,
    bytes: u64,
}

fn view() -> ProgramView {
    let p = get();
    ProgramView {
        channel: *p.channel.lock().unwrap(),
        uses: p.uses.lock().unwrap().0.clone(),
        live_ms: *p.live_since.lock().unwrap(),
        recording: p.recorder.lock().unwrap().as_ref().map(|r| RecordingView {
            mode: r.mode,
            started_ms: r.started_ms,
            bytes: r.bytes.load(Ordering::Relaxed),
        }),
        version: p.version.load(Ordering::Relaxed),
        unsaved_recording: p
            .unsaved
            .lock()
            .unwrap()
            .as_ref()
            .map(|d| d.display().to_string()),
    }
}

#[tauri::command]
pub fn studio_settings() -> StudioConfig {
    config()
}

/// Saves the Studio's settings. A change to how the program is encoded restarts its
/// picture, unless a stream or recording runs (those keep the encode they started with).
#[tauri::command]
pub fn set_studio_settings(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    config: StudioConfig,
) {
    let p = get();
    let mut config = config;
    config.stream.codec = Codec::H264;
    config.targets.retain(|t| target_id_ok(&t.id));
    config.targets.truncate(MAX_TARGETS);
    let old = std::mem::replace(&mut *p.config.lock().unwrap(), config.clone());
    settings.set(CONFIG_KEY, &config);
    // A server that was removed takes its stream key with it.
    for gone in old.targets.iter().filter(|o| !config.targets.iter().any(|t| t.id == o.id)) {
        settings.set_sealed(&service_key(&gone.id), &String::new());
    }
    let idle = p.uses.lock().unwrap().0.is_empty();
    if idle && p.channel.lock().unwrap().is_some() {
        if old.canvas != config.canvas {
            restart_program(&state);
        } else if old.stream != config.stream {
            reencode(&state, &old.stream, &config.stream);
        }
    }
}

#[tauri::command]
pub fn program_state() -> ProgramView {
    view()
}

/// Makes `channel` the Studio's program (None when the Studio closes).
#[tauri::command]
pub fn set_program_channel(state: State<'_, HostState>, channel: Option<u32>) -> ProgramView {
    let p = get();
    let changed = {
        let mut current = p.channel.lock().unwrap();
        let changed = *current != channel;
        *current = channel;
        changed
    };
    if changed {
        restart_program(&state);
    }
    view()
}

/// Starts using the program for a stream or a recording, and sets the encode: a stream's
/// own settings always; a recording's own only when no stream runs (else it saves the
/// stream's feed). The picture restarts if the encode differs from what runs; resolves
/// to whether it did, so the page can wait for the new picture before a service gets
/// anything. A recording that was running then waits for the new feed's first keyframe
/// and carries on from it.
#[tauri::command]
pub fn program_begin(state: State<'_, HostState>, what: Use) -> Result<bool, String> {
    Ok(begin(&state, what)?)
}

fn begin(state: &State<'_, HostState>, what: Use) -> Result<bool, String> {
    let p = get();
    let config = config();
    let mut uses = p.uses.lock().unwrap();
    if uses.0.contains(&what) {
        return Ok(false);
    }
    // A stream is H.264, and a recording that is being made in HEVC cannot change to it
    // halfway: one file holds one or the other.
    if what == Use::Stream && uses.1.as_ref().is_some_and(|e| e.codec == Codec::Hevc) {
        return Err("A recording is being made in HEVC, which a stream cannot be. Stop the recording first, or record in H.264 (Settings › Studio › Output).".into());
    }
    let first = uses.0.is_empty();
    uses.0.push(what);
    if what == Use::Stream {
        *p.live_since.lock().unwrap() = Some(now_ms());
    }
    let encode = match what {
        Use::Stream => config.stream.clone(),
        Use::Record if first => config.record.encode.clone(),
        // A stream runs: the recording saves its feed as it is.
        Use::Record => return Ok(false),
    };
    // Idle, the program is set up for the streaming settings.
    let was = uses.1.clone().unwrap_or_else(|| config.stream.clone());
    let changed = was != encode;
    uses.1 = Some(encode.clone());
    drop(uses);
    if !changed {
        return Ok(false);
    }
    if let Some(r) = p.recorder.lock().unwrap().as_ref() {
        r.keyframed.store(false, Ordering::Relaxed);
    }
    Ok(reencode(state, &was, &encode))
}

#[tauri::command]
pub fn program_end(state: State<'_, HostState>, what: Use) {
    let p = get();
    let mut uses = p.uses.lock().unwrap();
    uses.0.retain(|u| *u != what);
    if what == Use::Stream {
        *p.live_since.lock().unwrap() = None;
    }
    if uses.0.is_empty() {
        let was = uses.1.take();
        drop(uses);
        let stream = config().stream;
        if let Some(was) = was.filter(|e| *e != stream) {
            reencode(&state, &was, &stream);
        }
    }
}

/// Starts recording the program: continuously, or into the replay buffer. `mode` is the
/// one asked for now, which is remembered as the one Record starts; None: the one
/// remembered.
#[tauri::command]
pub fn start_recording(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    mode: Option<RecordMode>,
) -> Result<ProgramView, String> {
    let p = get();
    if p.recorder.lock().unwrap().is_some() {
        return Ok(view());
    }
    let channel = (*p.channel.lock().unwrap()).ok_or("Open the Studio and pick a scene first.")?;
    if let Some(mode) = mode {
        let mut config = p.config.lock().unwrap();
        if config.record.mode != mode {
            config.record.mode = mode;
            settings.set(CONFIG_KEY, &*config);
        }
    }
    let config = config();
    let mode = config.record.mode;
    let dir = cache_dir(mode)?;
    // A continuous recording's cache is cleared once it is saved (`stop_recording`), so
    // one still here was never saved: it is set aside, with the time, not thrown away.
    if mode == RecordMode::Continuous && dir.exists() {
        let aside = dir.with_file_name(format!("studio-recording {}", stamp()));
        std::fs::rename(&dir, &aside).map_err(|e| {
            format!(
                "Could not set the unsaved recording in {} aside: {e}.",
                dir.display()
            )
        })?;
        eprintln!(
            "recording: unsaved recording set aside in {}",
            aside.display()
        );
        *p.unsaved.lock().unwrap() = Some(aside);
    }
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Could not create {}: {e}.", dir.display()))?;
    let limits = match mode {
        RecordMode::Continuous => Limits {
            max_ms: 24.0 * 3_600_000.0,
            max_bytes: 1 << 40,
        },
        RecordMode::Cached => Limits {
            max_ms: config.record.cache_minutes.clamp(1, 60) as f64 * 60_000.0,
            max_bytes: 16 << 30,
        },
    };
    let cache = Cache::open(&dir, limits)
        .map_err(|e| format!("Could not start recording: {e:#}"))?
        .cache;
    // The Studio's tracks chosen for recordings, each kept on its own.
    let tracks: Vec<usize> = (0..TRACKS).filter(|&t| config.record_tracks[t]).collect();
    let info = SessionInfo {
        host_name: state.shared.name.lock().unwrap().clone(),
        code: String::new(),
        tracks: tracks.iter().map(|t| format!("Track {}", t + 1)).collect(),
    };
    let session = cache
        .begin(&info)
        .map_err(|e| format!("Could not start recording: {e:#}"))?;
    let _ = begin(&state, Use::Record);
    // The next picture is a keyframe, so the recording starts at once.
    state.shared.request_keyframe(channel);
    *p.recorder.lock().unwrap() = Some(Arc::new(Recorder {
        mode,
        cache,
        session,
        channel,
        started_ms: now_ms(),
        encode: config.record.encode.clone(),
        audio_tracks: tracks.len(),
        keyframed: AtomicBool::new(false),
        bytes: AtomicU64::new(0),
        broken: AtomicBool::new(false),
        low: AtomicBool::new(false),
        looked: AtomicU64::new(0),
    }));
    crate::studio_audio::start_recording(tracks);
    // The set-aside folder is told once, with this start; later views leave it out.
    let v = view();
    p.unsaved.lock().unwrap().take();
    Ok(v)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedRecording {
    /// None when nothing was saved (a replay buffer stopped, or nothing was recorded).
    path: Option<String>,
    file_name: Option<String>,
    duration_ms: f64,
    bytes: u64,
}

/// Stops recording. A continuous recording is saved as an MP4 in Recordings; a replay
/// buffer is let go.
#[tauri::command]
pub async fn stop_recording(
    app: AppHandle,
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
) -> Result<SavedRecording, String> {
    let Some(r) = get().recorder.lock().unwrap().take() else {
        return Ok(SavedRecording {
            path: None,
            file_name: None,
            duration_ms: 0.0,
            bytes: 0,
        });
    };
    crate::studio_audio::stop_recording();
    // The clip studio was playing this recording: it has nothing to play now.
    get().clip.lock().unwrap().take();
    program_end(state.clone(), Use::Record);
    let _ = r.cache.end(r.session);
    if r.mode == RecordMode::Cached {
        return Ok(SavedRecording {
            path: None,
            file_name: None,
            duration_ms: 0.0,
            bytes: 0,
        });
    }
    let folder = crate::clips::recordings_folder(&app)?;
    let name = format!("Recording {}", stamp());
    let saved = save(&settings, &r, &folder, &name, Part::Whole).await;
    // Saved (or there was nothing to save): the cache is let go, so a cache found at the
    // next start is one that was never saved. A failed save keeps it for another try.
    if saved.is_ok() || matches!(&saved, Err(e) if e == NOTHING_RECORDED) {
        drop(r);
        if let Ok(dir) = cache_dir(RecordMode::Continuous) {
            let _ = tauri::async_runtime::spawn_blocking(move || remove_cache(&dir)).await;
        }
    }
    saved
}

/// Removes a recording's cache folder once its recorder is gone. The pictures and audio
/// packets arriving as it stopped may hold the recorder a moment longer, so this tries
/// again briefly before giving up (the folder is then set aside at the next start).
fn remove_cache(dir: &std::path::Path) {
    for _ in 0..20 {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }
    eprintln!("recording: could not clear {}", dir.display());
}

const NOTHING_RECORDED: &str = "Nothing was recorded: the program had no picture yet.";

const NOT_RECORDING: &str = "Start recording first: a clip is cut from what was recorded.";

/// Opens the clip studio on what is being recorded: its pictures go to `media` as the
/// clip studio moves about in it (paused to begin with, on the newest moment).
#[tauri::command]
pub fn studio_clip_open(media: Channel<InvokeResponseBody>) -> Result<PlaybackView, String> {
    let p = get();
    let r = p.recorder.lock().unwrap().clone().ok_or(NOT_RECORDING)?;
    let media = Mutex::new(media);
    let playback = Playback::of(r.cache.clone(), r.session, move |message| {
        let _ = media.lock().unwrap().send(InvokeResponseBody::Raw(message));
    });
    let view = playback.pause();
    *p.clip.lock().unwrap() = Some(Arc::new(playback));
    Ok(view)
}

fn clip_playback() -> Result<Arc<Playback>, String> {
    get()
        .clip
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "The clip studio is not open.".to_string())
}

/// Where the clip studio's playback is, and what the recording holds; None once the
/// recording stopped.
#[tauri::command]
pub fn studio_clip_state() -> Option<PlaybackView> {
    clip_playback().ok().map(|p| p.view())
}

/// Moves the clip studio's playback. There is no live picture to go back to here (the
/// Studio's preview shows that), so Live pauses.
#[tauri::command]
pub fn studio_clip_control(control: PlaybackControl) -> Result<PlaybackView, String> {
    let playback = clip_playback()?;
    Ok(match control {
        PlaybackControl::Pause | PlaybackControl::Live => playback.pause(),
        PlaybackControl::Play => playback.play(),
        PlaybackControl::Seek { position_ms } => playback.seek(position_ms),
        PlaybackControl::Skip { by_ms } => playback.skip(by_ms),
    })
}

#[tauri::command]
pub fn studio_clip_close() {
    get().clip.lock().unwrap().take();
}

/// A clip of the recording, as the clip studio set it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioClip {
    /// The file's name, without `.mp4`.
    name: String,
    in_ms: f64,
    out_ms: f64,
    /// Each audio track's level in the clip, 0 to 2.
    volumes: Vec<f32>,
}

/// Cuts the chosen part of what is being recorded into a clip in the Studio's folder,
/// its tracks mixed into one at the levels given.
#[tauri::command]
pub async fn studio_clip_save(
    app: AppHandle,
    settings: State<'_, Settings>,
    request: StudioClip,
) -> Result<SavedRecording, String> {
    let r = get()
        .recorder
        .lock()
        .unwrap()
        .clone()
        .ok_or(NOT_RECORDING)?;
    let folder = crate::clips::studio_folder(&app)?;
    let name = match request.name.trim() {
        "" => format!("Studio {}", stamp()),
        name => name.to_string(),
    };
    let part = Part::Between {
        in_ms: request.in_ms,
        out_ms: request.out_ms,
        volumes: request
            .volumes
            .iter()
            .map(|v| {
                if v.is_finite() {
                    v.clamp(0.0, 2.0)
                } else {
                    1.0
                }
            })
            .collect(),
    };
    save(&settings, &r, &folder, &name, part).await
}

/// Which part of a recording a file is made from.
enum Part {
    /// All of it, each chosen track on its own: a recording.
    Whole,
    /// From `in_ms` to `out_ms` (arrival times), the tracks mixed into one: a clip.
    Between {
        in_ms: f64,
        out_ms: f64,
        volumes: Vec<f32>,
    },
}

async fn save(
    settings: &Settings,
    r: &Recorder,
    folder: &std::path::Path,
    name: &str,
    part: Part,
) -> Result<SavedRecording, String> {
    std::fs::create_dir_all(folder)
        .map_err(|e| format!("Could not create {}: {e}.", folder.display()))?;
    let timeline = r.cache.timeline(r.session).map_err(|e| format!("{e:#}"))?;
    let (Some(start), Some(end)) = (timeline.start_ms, timeline.end_ms) else {
        return Err(NOTHING_RECORDED.into());
    };
    let whole = matches!(part, Part::Whole);
    let (in_ms, out_ms, volumes) = match part {
        Part::Whole => (start, end, vec![1.0; r.audio_tracks]),
        // The oldest of a replay buffer may have gone since the part was chosen.
        Part::Between {
            in_ms,
            out_ms,
            volumes,
        } => (in_ms.max(start), out_ms.min(end), volumes),
    };
    if !whole && out_ms - in_ms < 1000.0 {
        return Err("That part is no longer kept. Choose a later one.".into());
    }
    let path = crate::clips::unique_path(folder, &crate::clips::file_name(name));
    let request = aw_clip::ClipRequest {
        session: r.session,
        in_ms,
        out_ms,
        volumes: volumes.clone(),
        mix: !whole,
        path: path.clone(),
        audio_bitrate: Some(r.encode.audio_kbps.clamp(96, 192) * 1000),
        recording: whole,
    };
    let cache = r.cache.clone();
    let result = tauri::async_runtime::spawn_blocking(move || aw_clip::export(&cache, &request))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| {
            let _ = std::fs::remove_file(&path);
            format!("{e:#}")
        })?;
    let info = r.cache.session_info(r.session).ok().flatten();
    settings.add_clip(&NewClip {
        path: path.display().to_string(),
        host_name: info
            .as_ref()
            .map(|i| i.host_name.clone())
            .unwrap_or_default(),
        in_ms,
        duration_ms: result.duration_ms,
        tracks: info
            .map(|i| i.tracks)
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(i, name)| aw_db::ClipTrack {
                name,
                volume: if whole {
                    1.0
                } else {
                    volumes.get(i).copied().unwrap_or(1.0)
                },
            })
            .collect(),
        mixed: !whole,
        bytes: result.bytes,
    });
    Ok(SavedRecording {
        file_name: path.file_name().map(|n| n.to_string_lossy().into_owned()),
        path: Some(path.display().to_string()),
        duration_ms: result.duration_ms,
        bytes: result.bytes,
    })
}

/// "2026-11-08 21.04.12", local time, for file names.
fn stamp() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let t = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}.{:02}.{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

/// Whether a stream key is saved, for each custom server. The keys themselves are never
/// handed to the page. (A service's key is never saved at all.)
#[tauri::command]
pub fn service_keys(settings: State<'_, Settings>) -> BTreeMap<String, bool> {
    config()
        .targets
        .iter()
        .filter(|t| t.kind == "custom")
        .map(|t| {
            let has = settings
                .get_sealed::<String>(&service_key(&t.id))
                .is_some_and(|k| !k.is_empty());
            (t.id.clone(), has)
        })
        .collect()
}

/// Saves a custom server's stream key (None or "" to have none), for the servers
/// Settings › Studio lists and no other name.
#[tauri::command]
pub fn set_service_key(
    settings: State<'_, Settings>,
    service: String,
    key: Option<String>,
) -> Result<(), String> {
    if !target_id_ok(&service)
        || !config().targets.iter().any(|t| t.id == service && t.kind == "custom")
    {
        return Err("There is no such server.".into());
    }
    settings.set_sealed(
        &service_key(&service),
        &key.map(|k| k.trim().to_string()).unwrap_or_default(),
    );
    Ok(())
}

/// The place Go Live can send to with this id, as the settings have it.
pub fn target(id: &str) -> Option<Target> {
    config().targets.into_iter().find(|t| t.id == id)
}

pub fn service_key(service: &str) -> String {
    format!("studio.key.{service}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_sizes_are_kept_within_what_encoders_take() {
        let canvas = |width, height| Canvas {
            width,
            height,
            ..Canvas::default()
        };
        assert_eq!(canvas_size(&canvas(1920, 1080)), ((1920, 1080), 1080));
        // Odd sizes are made even; tiny and huge ones are brought within range.
        assert_eq!(canvas_size(&canvas(1281, 721)), ((1280, 720), 720));
        assert_eq!(canvas_size(&canvas(0, 0)), ((320, 240), 240));
        assert_eq!(canvas_size(&canvas(32_000, 18_000)), ((7680, 4320), 4320));
    }

    #[test]
    fn the_settings_are_read_as_the_page_sends_them() {
        let fresh = StudioConfig::default();
        // Four places to send to, none of them on until the user says so.
        assert_eq!(fresh.targets.len(), 4);
        assert!(fresh.targets.iter().all(|t| !t.on && target_id_ok(&t.id)));
        // Streaming: High profile at a constant bitrate. Recordings: constant quality.
        assert_eq!(fresh.stream.profile, Profile::High);
        assert_eq!((fresh.stream.preset, fresh.stream.two_pass, fresh.record.encode.preset), (4, false, 7));
        assert_eq!(fresh.record.encode.rate_control, RateMode::Quality);
        assert_eq!(fresh.stream.tuning().profile, H264Profile::High);
        let back: StudioConfig = serde_json::from_str(&serde_json::to_string(&fresh).unwrap()).unwrap();
        assert_eq!(back, fresh);

        let sent: StudioConfig = serde_json::from_str(
            r#"{"targets":[{"id":"custom-2","kind":"custom","name":"Mine","url":"srt://host:9000","on":true}],
                "stream":{"profile":"main","bFrames":0},
                "record":{"mode":"cached","encode":{"profile":"baseline"},"cacheMinutes":10}}"#,
        )
        .unwrap();
        assert!(sent.targets[0].on && sent.targets[0].id == "custom-2");
        assert_eq!(sent.stream.tuning().profile, H264Profile::Main);
        assert_eq!(sent.record.encode.tuning().profile, H264Profile::ConstrainedBaseline);
        assert_eq!((sent.record.mode, sent.record.cache_minutes), (RecordMode::Cached, 10));
    }

    #[test]
    fn a_key_is_kept_only_under_a_plain_name() {
        assert!(target_id_ok("twitch") && target_id_ok("custom-12"));
        for bad in ["", "a b", "x.y", "../up", "studio.key", &"a".repeat(33)] {
            assert!(!target_id_ok(bad), "{bad}");
        }
    }
}
