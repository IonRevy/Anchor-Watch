//! Screen or window capture and video encoding (H.264, or HEVC by a plugin) on a
//! dedicated thread.
//!
//! A shared window keeps the picture size it started with: if it is resized, its picture
//! is scaled to fit, black around it (`Nv12Converter`). If it closes, the last picture
//! stays and the pipeline says so (`VideoEvent::SourceLost`), so a live stream carries
//! on until the host picks something else.
//!
//! A camera can be the source instead (`aw_file::CameraReader`), whose pictures come at
//! its own rate, and so can an external source (a GoPro, an IP camera, a streaming program on another PC:
//! `external::ExternalPlayer`), whose H.264 or JPEG pictures are decoded on this
//! pipeline's device as they arrive. One that stops sending is lost, as a closed window
//! is.
//!
//! Anyone may ask for a thumbnail of the picture (`VideoSettings::snapshot`): the next
//! picture that comes in goes out as a JPEG too. Screens and windows are snapshotted
//! without a pipeline (`aw_capture::snapshot`); this is for cameras.
//!
//! The Studio's program is a scene instead (`scene::SceneRunner`): several sources laid
//! over one another on a canvas, which is then converted and encoded like any picture.
//!
//! The encoder is the one the host chose (`EncoderChoice`): Automatic takes a hardware
//! encoder on the default graphics card, else one on another card (the device is then
//! made there: Windows Graphics Capture copies a monitor's frames across cards), else
//! Windows' software encoder on the processor. A hardware encoder that will not start
//! (a GeForce card runs a few sessions at once) gives way to the software one, and
//! `VideoInfo` says so.
//!
//! The pipeline owns its teardown (`Parts::shut_down`), so the shutdown order that keeps
//! the encoder from crashing cannot be got wrong by callers.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, anyhow, bail};
use aw_capture::clock::{Clock, TICKS_PER_SEC, ticks_to_duration};
use aw_canvas::Filter;
use aw_capture::capture::{Capture, CaptureOptions, Method, Target};
use aw_capture::gpu::{self, Gpu, GpuPriority, Vendor};
use aw_capture::nv12::{Nv12Converter, ScaleQuality};
use aw_encode::h264::{Codec, 
    Encoder, EncoderAdapter, EncoderConfig, EncoderDevice, EncoderEvent, EncoderInfo,
    HwEncoder, ProgramEncoder, SwEncoder, Tuning, list_encoders,
};
use aw_encode::mf::MediaFoundation;
use aw_file::CameraReader;
use serde::Serialize;
use windows::Win32::Foundation::LUID;
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};

use super::scene::SceneRunner;
use crate::external::{ExternalInput, ExternalPlayer};
use crate::presets;

/// What the pipeline captures.
#[derive(Clone)]
pub enum VideoSource {
    /// Monitor index from `aw_capture::capture::monitors`; None means the primary one.
    Display(Option<usize>),
    /// A window handle from `aw_capture::capture::windows`.
    Window(isize),
    /// A camera, by its Media Foundation id (`aw_file::cameras`).
    Camera(String),
    /// A stream coming in from a device or another PC.
    External(ExternalInput),
    /// The Studio's scene (`scene`): its layers drawn over one another on the canvas.
    Scene,
}

/// Which H.264 encoder a pipeline uses.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, serde::Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum EncoderChoice {
    /// The best hardware encoder there is, else software.
    #[default]
    Automatic,
    /// One hardware encoder: the graphics card's LUID (hex) and the encoder's name.
    Hardware { adapter: String, name: String },
    /// Windows' own software H.264 encoder, on the processor.
    Software,
}

/// One entry of the Studio's encoder choice.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EncoderOption {
    pub choice: EncoderChoice,
    /// The encoder's own name, or "Automatic".
    pub name: String,
    /// The graphics card it runs on (for Automatic, the one it uses now); empty for
    /// software.
    pub card: String,
    /// "nvidia", "amd", "intel", "software" or "other".
    pub vendor: &'static str,
    pub hardware: bool,
}

/// The encoders to choose from: Automatic first (saying what it uses now), then each
/// hardware encoder with its card, then software. Needs COM on the calling thread.
pub fn encoder_options() -> Vec<EncoderOption> {
    let here = Encoders::here();
    let option = |info: &EncoderInfo| match &info.adapter {
        Some(card) => EncoderOption {
            choice: EncoderChoice::Hardware {
                adapter: gpu::luid_hex(card.luid),
                name: info.name.clone(),
            },
            name: info.name.clone(),
            card: card.name.clone(),
            vendor: Vendor::from_pci_id(card.vendor_id).as_str(),
            hardware: true,
        },
        None => EncoderOption {
            choice: EncoderChoice::Software,
            name: info.name.clone(),
            card: String::new(),
            vendor: "software",
            hardware: false,
        },
    };
    let automatic = match here.automatic() {
        Some(info) => option(info),
        None => option(&EncoderInfo {
            name: aw_encode::h264::SOFTWARE_NAME.into(),
            adapter: None,
            index: 0,
        }),
    };
    let mut options = vec![EncoderOption {
        choice: EncoderChoice::Automatic,
        name: "Automatic".into(),
        ..automatic
    }];
    options.extend(here.encoders.iter().map(option));
    options
}

/// The encoder `AW_ENCODER` asks for (debug builds: `software` or `automatic`), else the
/// saved one.
fn wanted_encoder(saved: &EncoderChoice) -> EncoderChoice {
    match crate::dev_var_str("AW_ENCODER").as_deref() {
        Some("software") => EncoderChoice::Software,
        Some("automatic") => EncoderChoice::Automatic,
        _ => saved.clone(),
    }
}

/// This PC's H.264 encoders and its default graphics card.
struct Encoders {
    encoders: Vec<EncoderInfo>,
    default_card: Option<LUID>,
}

impl Encoders {
    /// Needs COM on the calling thread.
    fn here() -> Self {
        let cards = gpu::adapters().unwrap_or_default();
        let adapters: Vec<EncoderAdapter> = cards
            .iter()
            .map(|c| EncoderAdapter {
                luid: c.luid,
                name: c.name.clone(),
                vendor_id: c.vendor_id,
            })
            .collect();
        Self {
            encoders: list_encoders(&adapters),
            default_card: cards.iter().find(|c| c.default).map(|c| c.luid),
        }
    }

    /// What Automatic uses: a hardware encoder on the default card, else one on another
    /// card. None is software.
    fn automatic(&self) -> Option<&EncoderInfo> {
        let hardware = || self.encoders.iter().filter(|e| e.hardware());
        hardware()
            .find(|e| self.on_default(e))
            .or_else(|| hardware().next())
    }

    /// The listed encoder `choice` names, by its place in the list; None for Automatic,
    /// and for a hardware encoder that is not here.
    fn find(&self, choice: &EncoderChoice) -> Option<usize> {
        match choice {
            EncoderChoice::Automatic => None,
            EncoderChoice::Software => self.encoders.iter().position(|e| !e.hardware()),
            EncoderChoice::Hardware { adapter, name } => {
                let luid = gpu::parse_luid(adapter);
                let named = |e: &&EncoderInfo| e.hardware() && e.name == *name;
                let on_card = self
                    .encoders
                    .iter()
                    .filter(named)
                    .find(|e| e.adapter.as_ref().map(|a| a.luid) == luid);
                // A card's LUID changes when the PC restarts: then its encoder by name.
                let found = on_card.or_else(|| self.encoders.iter().find(named))?;
                self.encoders.iter().position(|e| std::ptr::eq(e, found))
            }
        }
    }

    fn on_default(&self, info: &EncoderInfo) -> bool {
        info.adapter.as_ref().map(|a| a.luid) == self.default_card && self.default_card.is_some()
    }

    /// Where the device goes and which encoder opens there, for `choice`.
    fn plan(&self, choice: &EncoderChoice) -> EncoderPlan {
        let on = |info: Option<&EncoderInfo>, note: Option<String>| match info {
            Some(info) => EncoderPlan {
                // The default card the way the pipeline always made it.
                card: info
                    .adapter
                    .as_ref()
                    .filter(|_| !self.on_default(info))
                    .map(|a| (a.luid, a.name.clone())),
                hardware: Some((info.index, info.name.clone())),
                note,
            },
            None => EncoderPlan {
                card: None,
                hardware: None,
                note,
            },
        };
        match choice {
            EncoderChoice::Software => on(None, None),
            EncoderChoice::Automatic => on(self.automatic(), None),
            EncoderChoice::Hardware { name, .. } => match self.find(choice) {
                Some(i) => on(Some(&self.encoders[i]), None),
                None => on(
                    self.automatic(),
                    Some(format!(
                        "{name} is not on this PC now, so the encoder was chosen automatically."
                    )),
                ),
            },
        }
    }
}

/// Where a pipeline's device goes and which encoder it opens there.
#[derive(Clone)]
struct EncoderPlan {
    /// The graphics card for the device (LUID and name); None is Windows' default.
    card: Option<(LUID, String)>,
    /// A hardware encoder on that card (its index and name); None is software.
    hardware: Option<(usize, String)>,
    /// Why the choice was not followed, if it was not.
    note: Option<String>,
}

/// Where a thumbnail asked for goes: the next picture, as a JPEG at most 1280x720.
pub type SnapshotSlot = Arc<Mutex<Option<Sender<Result<Vec<u8>, String>>>>>;

pub struct VideoSettings {
    pub source: VideoSource,
    pub max_height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    /// The bitrate is a preset's, for its largest picture: a smaller one gets less
    /// (`presets::bitrate_for`). Not for the Studio's program, whose bitrate is as set.
    pub scale_bitrate: bool,
    /// Set by anyone who needs a keyframe (a viewer joining or losing packets); the
    /// pipeline clears it when it makes one. Outlives pipeline restarts.
    pub keyframe: Arc<AtomicBool>,
    /// Set to get the next picture as a JPEG.
    pub snapshot: SnapshotSlot,
    pub encoder: EncoderChoice,
    /// The Studio's program: an exact picture size (the source fitted inside, black
    /// around it), the scaler's quality, the keyframe interval and the rate control.
    /// Channels shared in a call keep the defaults.
    pub canvas: Option<(u32, u32)>,
    pub scale: ScaleQuality,
    pub keyframe_interval_s: u32,
    pub tuning: Tuning,
    /// A channel shared in a call only: what it is to be encoded as, as things stand
    /// (HEVC while everyone watching shows it). Asked every second; another answer is
    /// another encoder, starting on a keyframe.
    pub codec: Option<Box<dyn Fn() -> Codec + Send>>,
    /// The Studio's program only: what it has that a shared channel has not.
    pub program: Option<ProgramHooks>,
}

/// What the Studio's program has that a shared channel has not.
///
/// Its picture goes two ways. The program itself (the canvas at its own size and frame
/// rate) is encoded only while something takes it: an output, a recording, someone
/// watching. The Studio's preview is a stream of its own, the canvas made smaller and
/// at a lower frame rate, encoded apart (`VideoEvent::Preview`), so that the Studio open
/// and idle costs a small picture, not the program's. With the preview hidden and
/// nothing taking the program, the canvas is not drawn at all.
pub struct ProgramHooks {
    /// Whether anything takes the program's own pictures now.
    pub taken: Box<dyn Fn() -> bool + Send>,
    /// Whether something that takes them needs a steady rate: a stream to a service.
    /// A recording, a viewer in a call and a look do not; each picture has its own time.
    pub steady: Box<dyn Fn() -> bool + Send>,
    pub preview: Arc<PreviewOptions>,
    /// Counts the changes to how the program is encoded that need only another encoder
    /// (the bitrate, the rate control, the keyframe interval): the sources, the canvas
    /// and the preview carry on.
    pub retune: Arc<AtomicU64>,
    /// How it is encoded now: the bitrate, the keyframe interval and the rest.
    pub encode: Box<dyn Fn() -> Option<(u32, u32, Tuning)> + Send>,
}

/// The Studio's preview, as set under it; read by the pipeline at every picture.
pub struct PreviewOptions {
    /// No preview is made at all.
    pub hidden: AtomicBool,
    /// The canvas's size is divided by this: 1, 2 or 4.
    pub divide: AtomicU32,
    pub fps: AtomicU32,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        Self {
            hidden: AtomicBool::new(false),
            divide: AtomicU32::new(2),
            fps: AtomicU32::new(30),
        }
    }
}

/// The Studio's canvas when none is given.
const DEFAULT_CANVAS: (u32, u32) = (1920, 1080);

/// A share whose picture has not changed for this long repeats it only every
/// [`STILL_REPEAT`] (in the clock's ticks).
const STILL_AFTER: i64 = TICKS_PER_SEC / 2;
/// A viewer takes a stream with no pictures for three seconds for a lost one.
const STILL_REPEAT: i64 = TICKS_PER_SEC / 4;

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    pub capture_width: u32,
    pub capture_height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub encoder: String,
    /// The encoder runs on the graphics card; false is software, on the processor.
    pub hardware_encoder: bool,
    /// Why the chosen encoder is not the one running, if it is not.
    pub encoder_note: Option<String>,
    /// How the picture is had: "Windows Graphics Capture", "Desktop Duplication", a
    /// camera, ...
    pub capture: String,
    /// Why the capture does not go the way it was meant to (without Windows' outline,
    /// say), if it does not.
    pub capture_note: Option<String>,
    pub gpu: String,
}

pub struct EncodedVideo {
    /// One picture, H.264 or HEVC, Annex B.
    pub data: Vec<u8>,
    pub keyframe: bool,
    /// When the picture was picked up from screen capture.
    pub captured: SystemTime,
    /// The screen had not changed, so this repeats the previous picture.
    pub repeat: bool,
}

pub enum VideoEvent {
    Frame(EncodedVideo),
    /// A picture of the Studio's preview: the program made smaller, encoded apart.
    Preview(EncodedVideo),
    /// The shared window closed. Its last picture keeps being sent.
    SourceLost,
    /// The pipeline stopped. `error` is set if it stopped because something failed.
    Ended {
        error: Option<String>,
    },
}

pub struct VideoPipeline {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub info: VideoInfo,
}

impl VideoPipeline {
    /// Starts capture and encoding and waits until the encoder is running. `sink` gets
    /// every encoded picture on the pipeline thread; returning false stops the pipeline.
    pub fn start(
        settings: VideoSettings,
        sink: impl FnMut(VideoEvent) -> bool + Send + 'static,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread = {
            let stop = stop.clone();
            thread::Builder::new()
                .name("video".into())
                .spawn(move || run(settings, sink, ready_tx, &stop))?
        };
        match ready_rx.recv_timeout(Duration::from_secs(15)) {
            Ok(Ok(info)) => Ok(Self {
                stop,
                thread: Some(thread),
                info,
            }),
            Ok(Err(message)) => {
                let _ = thread.join();
                Err(anyhow!(message))
            }
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                bail!("the video pipeline did not start within 15 seconds")
            }
        }
    }

    fn shut_down(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for VideoPipeline {
    fn drop(&mut self) {
        self.shut_down();
    }
}

fn run(
    settings: VideoSettings,
    mut sink: impl FnMut(VideoEvent) -> bool,
    ready: Sender<Result<VideoInfo, String>>,
    stop: &AtomicBool,
) {
    let media_foundation = match MediaFoundation::start() {
        Ok(started) => started,
        Err(e) => {
            let _ = ready.send(Err(format!("{e:#}")));
            return;
        }
    };
    unsafe { timeBeginPeriod(1) };

    let mut announced = false;
    let result = encode_loop(&settings, &mut sink, &ready, &mut announced, stop);
    let error = result.err().map(|e| format!("{e:#}"));
    if announced {
        sink(VideoEvent::Ended { error });
    } else {
        let _ = ready.send(Err(
            error.unwrap_or_else(|| "the video pipeline stopped".into())
        ));
    }

    unsafe { timeEndPeriod(1) };
    drop(media_foundation);
}

fn encode_loop(
    settings: &VideoSettings,
    sink: &mut impl FnMut(VideoEvent) -> bool,
    ready: &Sender<Result<VideoInfo, String>>,
    announced: &mut bool,
    stop: &AtomicBool,
) -> Result<()> {
    // How long each step takes is logged once the picture is ready: a start that feels
    // slow can then be put down to the step that was.
    let begun = Instant::now();
    let mut steps: Vec<(&str, u128)> = Vec::new();
    let mut step = |name: &'static str, since: &mut Instant| {
        steps.push((name, since.elapsed().as_millis()));
        *since = Instant::now();
    };
    let mut since = Instant::now();
    // The card the device goes on depends on the encoder, so that is chosen first.
    let choice = wanted_encoder(&settings.encoder);
    let mut plan = match choice {
        EncoderChoice::Software => Encoders {
            encoders: Vec::new(),
            default_card: None,
        }
        .plan(&choice),
        _ => Encoders::here().plan(&choice),
    };
    step("encoders listed", &mut since);
    // Realtime GPU priority keeps a running game from delaying our frames.
    let gpu = match plan.card.take() {
        None => Gpu::new(GpuPriority::Realtime)?,
        Some((luid, name)) => match Gpu::on_adapter(luid, GpuPriority::Realtime) {
            Ok(gpu) => gpu,
            // The card went away since it was listed: the default card, on the processor.
            Err(e) => {
                plan.hardware = None;
                plan.note = Some(format!(
                    "Could not use {name} ({e:#}), so this channel is encoded on the processor."
                ));
                Gpu::new(GpuPriority::Realtime)?
            }
        },
    };
    step("graphics device", &mut since);
    let mut main = match &settings.source {
        // A camera takes a second or so to send its first picture after it is started:
        // it warms up while the converter and the encoder below are set up, and is
        // waited for after them.
        VideoSource::Camera(id) => Main::Camera(CameraReader::begin(
            id,
            &gpu.device,
            settings.max_height,
            settings.fps,
        )?),
        VideoSource::External(input) => Main::External(ExternalPlayer::open(input, &gpu.device)?),
        // The scene's sources open as it runs; the canvas is there at once.
        VideoSource::Scene => Main::Scene(SceneRunner::new(
            &gpu,
            settings.canvas.unwrap_or(DEFAULT_CANVAS),
            settings.fps,
            // Sources are scaled as they are drawn on the canvas, which is then encoded
            // at its own size: the scaling quality is the compositor's.
            match settings.scale {
                ScaleQuality::Fastest => Filter::Fast,
                ScaleQuality::Balanced => Filter::Smooth,
                ScaleQuality::Sharpest => Filter::Sharp,
            },
        )?),
        source => Main::Capture(open_capture(&gpu, source.clone(), settings.fps)?),
    };
    step("source opened", &mut since);
    let (capture_width, capture_height) = main.size();
    let (width, height) = settings
        .canvas
        .unwrap_or_else(|| presets::fit(capture_width, capture_height, settings.max_height));
    let bitrate_kbps = if settings.scale_bitrate {
        presets::bitrate_for(settings.bitrate_kbps, settings.max_height, width, height)
    } else {
        settings.bitrate_kbps
    };
    let converter = Nv12Converter::with_quality(
        &gpu,
        capture_width,
        capture_height,
        width,
        height,
        settings.fps,
        settings.scale,
    )?;
    let config = EncoderConfig {
        width,
        height,
        fps: settings.fps,
        bitrate_kbps,
        profile: settings.tuning.profile,
        // Long GOP by default; viewers that join or lose packets ask for a keyframe
        // instead. Services want one every 2 s or so: the Studio's program sets that.
        keyframe_interval_s: settings.keyframe_interval_s,
        tuning: settings.tuning,
    };
    let again = EncoderPlan {
        card: None,
        hardware: plan.hardware.clone(),
        note: None,
    };
    let (encoder, encoder_note) = open_encoder(&gpu, &config, plan)?;
    step("converter and encoder", &mut since);
    if let Main::Camera(camera) = &mut main {
        camera.first_picture()?;
        step("camera's first picture", &mut since);
    }
    println!(
        "video: {width}x{height} from {capture_width}x{capture_height} ready in {} ms ({})",
        begun.elapsed().as_millis(),
        steps
            .iter()
            .map(|(name, ms)| format!("{name} {ms}"))
            .collect::<Vec<_>>()
            .join(", ")
    );

    let info = VideoInfo {
        width,
        height,
        capture_width,
        capture_height,
        fps: settings.fps,
        bitrate_kbps,
        encoder: encoder.name().to_string(),
        hardware_encoder: encoder.is_hardware(),
        encoder_note,
        capture: main.way().to_string(),
        capture_note: main.note().map(str::to_string),
        gpu: format!("{} (priority: {})", gpu.adapter_name, gpu.priority),
    };
    let _ = ready.send(Ok(info));
    *announced = true;

    let mut parts = Parts {
        gpu,
        main,
        converter,
        encoder,
        size: (width, height),
        fps: settings.fps,
        bitrate_kbps,
        plan: again,
        small: None,
    };
    // The first picture of a new pipeline is a keyframe anyway; a stale request from
    // before the restart would only make a second one.
    settings.keyframe.store(false, Ordering::Relaxed);
    let result = pump(&mut parts, settings, sink, stop);
    parts.shut_down();
    result
}

/// An H.264 encoder for a clip being converted (`clip_convert`), on `gpu`: what a share
/// on that card would be encoded with.
pub(crate) fn clip_encoder(gpu: &Gpu, config: &EncoderConfig) -> Result<Encoder> {
    let plan = Encoders::here().plan(&EncoderChoice::Automatic);
    open_encoder(gpu, config, plan).map(|(encoder, _)| encoder)
}

/// The planned encoder on `gpu`'s device, or the software one if a hardware encoder will
/// not start, with the note to show.
fn open_encoder(
    gpu: &Gpu,
    config: &EncoderConfig,
    plan: EncoderPlan,
) -> Result<(Encoder, Option<String>)> {
    let device = EncoderDevice {
        device: &gpu.device,
        adapter_luid: gpu.adapter_luid,
        adapter_name: &gpu.adapter_name,
    };
    let mut note = plan.note;
    let mut refused = None;
    // HEVC (a Studio recording's, when Settings › Studio › Output asks for it) is made
    // only by a plugin's encoder: the app has none of its own. One that is not there, or
    // will not take this stream, leaves the recording to be made in H.264, with a word
    // why. One that stops later ends the stream: a recording cannot change from one to
    // the other halfway.
    let h264 = EncoderConfig {
        tuning: Tuning { codec: Codec::H264, ..config.tuning },
        ..*config
    };
    if config.tuning.codec == Codec::Hevc {
        let why = match crate::plugins::encoder_program("video.hevc-encoder") {
            Some((part, mut spec)) => {
                spec.priority = gpu_priority(gpu);
                match ProgramEncoder::new(&device, config, &spec) {
                    Ok(mut encoder) => {
                        crate::plugins::part_fine(&part);
                        encoder.fallback = Some(Box::new(move |why: &str| {
                            crate::plugins::part_problem(&part, why);
                            Err(anyhow::anyhow!("the HEVC encoder stopped, and what it made cannot be carried on in H.264"))
                        }));
                        return Ok((encoder.into(), note));
                    }
                    Err(e) => {
                        crate::plugins::part_problem(&part, &format!("It did not encode a {}×{} HEVC stream: {e:#}", config.width, config.height));
                        format!("the HEVC encoder would not start ({e:#})")
                    }
                }
            }
            None => "no plugin that encodes HEVC is on".to_string(),
        };
        note = Some(format!("This is encoded in H.264: {why}."));
    }
    let config = &h264;
    // A plugin's encoder (role `video.h264-encoder`) in the hardware encoder's place,
    // when one is on and its program takes this card and stream. The app does not know
    // which cards a plugin is for: the program says, and one that refuses or stops
    // leaves the stream to the hardware encoder.
    if let Some((index, _)) = &plan.hardware
        && let Some((part, mut spec)) = crate::plugins::encoder_program("video.h264-encoder")
    {
        spec.priority = gpu_priority(gpu);
        match ProgramEncoder::new(&device, config, &spec) {
            Ok(mut encoder) => {
                crate::plugins::part_fine(&part);
                let (device, luid, card) = (gpu.device.clone(), gpu.adapter_luid, gpu.adapter_name.clone());
                let (config, index) = (*config, *index);
                encoder.fallback = Some(Box::new(move |why: &str| {
                    crate::plugins::encoder_stopped(&part, why);
                    let device = EncoderDevice {
                        device: &device,
                        adapter_luid: luid,
                        adapter_name: &card,
                    };
                    match HwEncoder::new(&device, &config, index) {
                        Ok(encoder) => Ok(encoder.into()),
                        Err(_) => SwEncoder::new(&device, &config).map(Into::into),
                    }
                }));
                return Ok((encoder.into(), note));
            }
            Err(e) => crate::plugins::part_problem(&part, &format!("It did not encode a {}×{} stream: {e:#}", config.width, config.height)),
        }
    }
    if let Some((index, name)) = plan.hardware {
        match HwEncoder::new(&device, config, index) {
            Ok(encoder) => return Ok((encoder.into(), note)),
            Err(e) => {
                note = Some(format!(
                    "{name} would not start ({e:#}), so this channel is encoded on the processor."
                ));
                refused = Some(e);
            }
        }
    }
    match SwEncoder::new(&device, config) {
        Ok(encoder) => Ok((encoder.into(), note)),
        Err(e) => match refused {
            Some(hardware) => Err(hardware.context(format!(
                "could not start the hardware encoder, nor the software one ({e:#})"
            ))),
            None => Err(e.context("could not start the software encoder")),
        },
    }
}

/// The capture method a person chose: DXGI (Desktop Duplication, which draws nothing on
/// the screen) or WGC (Windows Graphics Capture).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CaptureMethod {
    #[default]
    Dxgi,
    Wgc,
}

/// How a screen or a window is captured: what is shared in a call has one choice
/// (Settings › Voice and Video › Video, `tracks`), and each of the Studio's sources its
/// own (`scene::Layer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CaptureChoice {
    pub method: CaptureMethod,
    /// WGC only: Windows' yellow border is wanted. Not wanted, Windows is asked to leave
    /// it out, which Windows 11 does and Windows 10 cannot.
    pub outline: bool,
}

impl CaptureChoice {
    pub fn options(self, fps: u32) -> CaptureOptions {
        CaptureOptions {
            fps,
            method: match self.method {
                CaptureMethod::Dxgi => Method::Dxgi,
                CaptureMethod::Wgc => Method::Wgc,
            },
            outline: self.outline,
        }
    }
}

/// How far ahead of other programs' work on the card the app has put its own, as an
/// encoder's program is told.
fn gpu_priority(gpu: &Gpu) -> &'static str {
    if gpu.priority.starts_with("class realtime") {
        "realtime"
    } else if gpu.priority.starts_with("class high") {
        "high"
    } else {
        "off"
    }
}

/// A share's capture, by the method chosen for calls.
fn open_capture(gpu: &Gpu, source: VideoSource, fps: u32) -> Result<Capture> {
    let target = match source {
        VideoSource::Display(index) => Target::Monitor(index),
        VideoSource::Window(handle) => Target::Window(handle),
        VideoSource::Camera(_) | VideoSource::External(_) | VideoSource::Scene => {
            bail!("only a monitor or a window is captured")
        }
    };
    Capture::open(gpu, target, crate::tracks::share_capture().options(fps))
}

/// The main picture: captured, from a camera, or from an external source.
enum Main {
    Capture(Capture),
    Camera(CameraReader),
    External(ExternalPlayer),
    Scene(SceneRunner),
}

impl Main {
    fn size(&self) -> (u32, u32) {
        match self {
            Main::Capture(c) => (c.width, c.height),
            Main::Camera(c) => c.size(),
            Main::External(e) => e.size(),
            Main::Scene(s) => s.size(),
        }
    }

    /// How the picture is had.
    fn way(&self) -> &'static str {
        match self {
            Main::Capture(c) => c.way(),
            Main::Camera(_) => "camera",
            Main::External(_) => "external source",
            Main::Scene(_) => "Studio scene",
        }
    }

    /// Why the capture does not go the way it was meant to, if it does not.
    fn note(&self) -> Option<&str> {
        match self {
            Main::Capture(c) => c.note(),
            _ => None,
        }
    }

    /// The source went away: a closed window, an unplugged camera, a sender that stopped.
    fn lost(&self) -> bool {
        match self {
            Main::Capture(c) => c.is_closed(),
            Main::Camera(c) => c.is_lost(),
            Main::External(e) => e.lost(),
            // A scene outlives its sources: one that goes away is opened again.
            Main::Scene(_) => false,
        }
    }
}

/// Everything that must be released in a particular order.
struct Parts {
    gpu: Gpu,
    main: Main,
    converter: Nv12Converter,
    encoder: Encoder,
    /// What the encoder was opened with, to open another like it.
    size: (u32, u32),
    fps: u32,
    bitrate_kbps: u32,
    plan: EncoderPlan,
    /// The Studio's preview, while it is shown.
    small: Option<Small>,
}

/// The Studio's preview: the canvas made smaller, with an encoder of its own.
struct Small {
    converter: Nv12Converter,
    encoder: Encoder,
    size: (u32, u32),
    fps: u32,
    interval: i64,
    /// sample time -> when the canvas was drawn
    in_flight: HashMap<i64, SystemTime>,
    last_submit: i64,
    /// Which drawing of the canvas the converter holds, and which went out last.
    loaded: Option<u64>,
    sent: Option<u64>,
    /// How many more times the last picture is sent, to sharpen it, now that nothing changes.
    sharpen: u32,
}

impl Small {
    /// Lets go of it in the order the pipeline's own parts are let go of.
    fn close(mut self) {
        self.encoder.finish(Duration::from_millis(200));
        let Small { converter, encoder, .. } = self;
        drop(converter);
        drop(encoder);
    }
}

impl Parts {
    /// The order found safe (75 runs without a crash): stop captures, let queued
    /// copies finish, release capture, drain the encoder, release the converter while the
    /// encoder is still alive, then the encoder, then the device.
    fn shut_down(self) {
        let Parts {
            gpu,
            mut main,
            converter,
            mut encoder,
            small,
            ..
        } = self;
        let wait = Duration::from_millis(500);
        match &mut main {
            Main::Capture(capture) => capture.stop(),
            Main::Scene(scene) => scene.stop(),
            Main::Camera(_) | Main::External(_) => {}
        }
        gpu.wait_idle(wait);
        if let Some(small) = small {
            small.close();
        }
        drop(main);
        encoder.finish(Duration::from_secs(1));
        drop(converter);
        drop(encoder);
        gpu.wait_idle(wait);
        drop(gpu);
    }
}

impl Parts {
    /// Another encoder for the program, like the one it has but encoding as now asked
    /// (the bitrate, the keyframe interval, the rate control): the pictures already in
    /// the old one are let go, and the new one starts with a keyframe.
    fn retune(&mut self, bitrate_kbps: u32, keyframe_interval_s: u32, tuning: Tuning) -> Result<()> {
        let config = EncoderConfig {
            width: self.size.0,
            height: self.size.1,
            fps: self.fps,
            bitrate_kbps,
            profile: tuning.profile,
            keyframe_interval_s,
            tuning,
        };
        self.encoder.finish(Duration::from_millis(200));
        let (encoder, _) = open_encoder(&self.gpu, &config, self.plan.clone())?;
        self.bitrate_kbps = bitrate_kbps;
        drop(std::mem::replace(&mut self.encoder, encoder));
        Ok(())
    }

    /// Makes the preview what `wanted` says (its size and frame rate; None: none), if it
    /// is not that already. False if it could not be made.
    fn fit_small(&mut self, wanted: Option<((u32, u32), u32)>, now: i64) -> bool {
        if self.small.as_ref().map(|s| (s.size, s.fps)) == wanted {
            return true;
        }
        if let Some(old) = self.small.take() {
            old.close();
        }
        let Some((size, fps)) = wanted else {
            return true;
        };
        // A preview is looked at, not kept: the fastest scaler. Its bits go no further
        // than the page, so they are not saved on: a fifth of a bit for each pixel, which
        // is what a recording that looks clean takes (3 Mbit/s for half of 1080p at 30
        // pictures a second). Tied to the program's bitrate, as it was, half a 6 Mbit/s
        // stream's picture got 1 Mbit/s and showed its blocks.
        let made = (|| -> Result<Small> {
            let converter = Nv12Converter::with_quality(
                &self.gpu,
                self.size.0,
                self.size.1,
                size.0,
                size.1,
                fps,
                ScaleQuality::Fastest,
            )?;
            let config = EncoderConfig {
                width: size.0,
                height: size.1,
                fps,
                bitrate_kbps: small_kbps(size, fps),
                profile: Tuning::default().profile,
                keyframe_interval_s: 10,
                tuning: Tuning::live(),
            };
            let (encoder, _) = open_encoder(&self.gpu, &config, self.plan.clone())?;
            let interval = TICKS_PER_SEC / fps as i64;
            Ok(Small {
                converter,
                encoder,
                size,
                fps,
                interval,
                in_flight: HashMap::new(),
                last_submit: now - interval,
                loaded: None,
                sent: None,
                sharpen: 0,
            })
        })();
        match made {
            Ok(small) => {
                self.small = Some(small);
                true
            }
            Err(e) => {
                eprintln!("video: the preview could not start: {e:#}");
                false
            }
        }
    }
}

/// The preview's bitrate for its size and frame rate: a fifth of a bit for each pixel.
fn small_kbps(size: (u32, u32), fps: u32) -> u32 {
    ((size.0 as u64 * size.1 as u64 * fps as u64) / 5000).clamp(1500, 16_000) as u32
}

/// How many times the preview's last picture is sent again once the canvas stops
/// changing: the encoder sent it in a hurry, and each repeat sharpens it.
const SMALL_SHARPEN: u32 = 8;

/// The preview's size for a canvas of `canvas` divided by `divide`: even, and no smaller
/// than encoders take.
fn small_size(canvas: (u32, u32), divide: u32) -> (u32, u32) {
    let side = |v: u32| ((v / divide.clamp(1, 8)) & !1).max(64);
    (side(canvas.0), side(canvas.1))
}

fn pump(
    p: &mut Parts,
    settings: &VideoSettings,
    sink: &mut impl FnMut(VideoEvent) -> bool,
    stop: &AtomicBool,
) -> Result<()> {
    let clock = Clock::new();
    let interval = TICKS_PER_SEC / settings.fps as i64;
    let keyframe = &settings.keyframe;
    // sample time -> (captured, is a repeat)
    let mut in_flight: HashMap<i64, (SystemTime, bool)> = HashMap::new();
    let mut last_submit = clock.now() - interval;
    // A scene has a picture from the start: its canvas, black until a source is ready.
    let mut have_picture = matches!(p.main, Main::Scene(_));
    let mut fresh: Option<SystemTime> = None;
    let mut last_pickup = SystemTime::now();
    // When the last picture that was not a repeat went to the encoder.
    let mut last_fresh = clock.now();
    let mut lost = false;

    // The Studio's program: encoded only while something takes it, with a preview apart.
    let hooks = settings.program.as_ref();
    let mut taken = hooks.is_none();
    // What a shared channel is encoded as now, and when that was last asked about.
    let mut codec = settings.tuning.codec;
    let mut codec_asked = 0i64;
    let mut retuned = hooks.map_or(0, |h| h.retune.load(Ordering::Relaxed));
    // Counts the drawings of the canvas, and which of them the program's converter holds.
    let mut drawn: u64 = 0;
    let mut loaded: Option<u64> = None;
    // A keyframe was asked for: of the program, and of the preview.
    let mut key = false;
    let mut key_small = false;
    // A preview that could not be made is not tried again as it is.
    let mut refused: Option<((u32, u32), u32)> = None;

    while !stop.load(Ordering::Relaxed) {
        let now = clock.now();

        if !lost && p.main.lost() {
            lost = true;
            if !sink(VideoEvent::SourceLost) {
                return Ok(());
            }
        }
        if keyframe.swap(false, Ordering::Relaxed) {
            key = true;
            key_small = true;
        }

        if let Some(asked) = &settings.codec
            && now >= codec_asked + TICKS_PER_SEC
        {
            codec_asked = now;
            let wanted = asked();
            if wanted != codec {
                codec = wanted;
                p.retune(p.bitrate_kbps, settings.keyframe_interval_s, Tuning { codec, ..settings.tuning })?;
                in_flight.clear();
                last_submit = now - interval;
            }
        }
        if let Some(h) = hooks {
            let wanted = (h.taken)();
            if wanted && !taken {
                // It starts now, on a keyframe, on the canvas as it is.
                key = true;
                last_submit = now - interval;
            }
            taken = wanted;
            let asked = h.retune.load(Ordering::Relaxed);
            if asked != retuned {
                retuned = asked;
                if let Some((bitrate, keyframe_s, tuning)) = (h.encode)() {
                    p.retune(bitrate, keyframe_s, tuning)?;
                    in_flight.clear();
                    last_submit = now - interval;
                }
            }
            let shown = !h.preview.hidden.load(Ordering::Relaxed);
            let wanted = shown.then(|| {
                let divide = h.preview.divide.load(Ordering::Relaxed);
                let fps = h.preview.fps.load(Ordering::Relaxed).clamp(1, p.fps.max(1));
                (small_size(p.size, divide), fps)
            });
            if wanted != refused || wanted.is_none() {
                refused = None;
                if !p.fit_small(wanted, now) {
                    refused = wanted;
                }
            }
        }

        while let Some(event) = p.encoder.poll()? {
            if let EncoderEvent::Output(frame) = event {
                let (captured, repeat) = in_flight
                    .remove(&frame.sample_time)
                    .unwrap_or((SystemTime::now(), true));
                let keep_going = sink(VideoEvent::Frame(EncodedVideo {
                    data: frame.data,
                    keyframe: frame.keyframe,
                    captured,
                    repeat,
                }));
                if !keep_going {
                    return Ok(());
                }
            }
        }
        if let Some(small) = &mut p.small {
            while let Some(event) = small.encoder.poll()? {
                if let EncoderEvent::Output(frame) = event {
                    let captured = small
                        .in_flight
                        .remove(&frame.sample_time)
                        .unwrap_or_else(SystemTime::now);
                    let keep_going = sink(VideoEvent::Preview(EncodedVideo {
                        data: frame.data,
                        keyframe: frame.keyframe,
                        captured,
                        repeat: false,
                    }));
                    if !keep_going {
                        return Ok(());
                    }
                }
            }
        }

        let program_due = taken && now >= last_submit + interval * 9 / 10;
        let small_due = p
            .small
            .as_ref()
            .is_some_and(|s| now >= s.last_submit + s.interval && s.encoder.wants_input());
        let picked_up = match &mut p.main {
            // Taken only when a picture is due to go out, and read straight from where
            // the capture keeps it: a screen sends pictures faster than the frame rate
            // (144 a second against 60), and copying each one cost the card for nothing.
            Main::Capture(capture) if program_due => match capture.take()? {
                Some(frame) => {
                    p.converter.load_direct(
                        &frame.texture,
                        frame.content_width,
                        frame.content_height,
                    )?;
                    true
                }
                None => false,
            },
            Main::Capture(_) => false,
            Main::Camera(camera) => match camera.newest_frame()? {
                Some(frame) => {
                    if let Some(tx) = settings.snapshot.lock().unwrap().take() {
                        let (w, h) = aw_capture::snapshot::THUMBNAIL;
                        let jpeg = aw_capture::snapshot::jpeg(&p.gpu.device, &frame.texture, w, h);
                        let _ = tx.send(jpeg.map_err(|e| format!("{e:#}")));
                    }
                    p.converter.load_slice(
                        &frame.texture,
                        frame.subresource,
                        frame.width,
                        frame.height,
                    )?;
                    true
                }
                None => false,
            },
            Main::External(player) => player.poll(&mut p.converter, &settings.snapshot)?,
            // Its sources' pictures are taken only when one is due to go out, to the
            // program or to the preview.
            Main::Scene(scene) => scene.poll(program_due || small_due)?,
        };
        if picked_up {
            let picked = SystemTime::now();
            fresh = Some(picked);
            last_pickup = picked;
            have_picture = true;
        }

        // New pictures go to the encoder at once, capped a little above the frame rate.
        // The Studio's program, while it is sent to a service, repeats its last picture
        // whenever no new one came, at the full rate: a service wants a steady one. A
        // share does not owe anyone a rate, nor does the program while it is only
        // recorded or looked at (a recording keeps each picture's own time),
        // and encoding costs the card the same whether a picture changed or not (20% of
        // its encoder for 1080p60 either way, 2% at four a second), so a share repeats
        // a picture only once none has come for three intervals (a film at 24 pictures a
        // second is sent as 24, not padded to 60); then at the full rate for half a
        // second, in which the encoder sharpens what it sent in a hurry; and after that
        // four times a second, enough to tell a viewer the stream is alive. A keyframe
        // asked for (someone joined) does not wait. A capture that hands over pictures
        // nothing changed in (Windows Graphics Capture) compares them itself, so those
        // do not count as new here either.
        if taken && have_picture && p.encoder.wants_input() {
            let new_frame_ok = fresh.is_some() && now >= last_submit + interval * 9 / 10;
            let since_fresh = now - last_fresh;
            let repeat_due = if hooks.as_ref().is_some_and(|h| (h.steady)()) || key {
                now >= last_submit + interval
            } else if since_fresh < interval * 3 {
                false
            } else if since_fresh < STILL_AFTER {
                now >= last_submit + interval
            } else {
                now >= last_submit + interval.max(STILL_REPEAT)
            };
            if new_frame_ok || repeat_due {
                if fresh.is_some() {
                    last_fresh = now;
                }
                if std::mem::take(&mut key) {
                    p.encoder.force_keyframe();
                }
                // A scene is drawn only now, once for the picture that goes out, however
                // many pictures its sources sent since the last.
                if let Main::Scene(scene) = &mut p.main {
                    if scene.draw()? {
                        drawn += 1;
                    }
                    if loaded != Some(drawn) {
                        let (w, h) = scene.size();
                        p.converter.load_content(scene.canvas(), w, h)?;
                        loaded = Some(drawn);
                    }
                }
                let nv12 = p.converter.convert()?;
                let submitted = clock.now();
                p.encoder.submit(&nv12, submitted, interval)?;
                let entry = match fresh.take() {
                    Some(t) => (t, false),
                    None => (last_pickup, true),
                };
                in_flight.insert(submitted, entry);
                // The next picture is due one interval after this one was due, or after
                // now if this one was late. Counted from when it had been drawn and
                // converted, whatever drawing a scene costs was added to every picture's
                // wait (57 fps for 60); counted from now alone, a screen faster than the
                // frame rate, which always has a newer picture waiting, got each one a
                // tenth early (63 fps for 60).
                // A picture a millisecond or two late (this thread sleeps while the
                // encoder works) does not move the ones after it: only a real gap, of an
                // interval or more, starts the count again from now.
                let due = last_submit + interval;
                last_submit = if now - due >= interval { now } else { due };
            }
        }

        // The preview: the canvas as it is now, if it changed since the preview's last
        // picture (or the page asked to start afresh). Nothing changed: the last picture
        // is sent a few times more, which sharpens it (a picture that stopped moving was
        // left as coarse as the encoder made it in a hurry), and then nothing is sent
        // and the page keeps showing what it has.
        if small_due
            && let (Some(small), Main::Scene(scene)) = (&mut p.small, &mut p.main)
        {
            if scene.draw()? {
                drawn += 1;
            }
            let changed = small.sent != Some(drawn) || key_small;
            if changed || small.sharpen > 0 {
                small.sharpen = if changed { SMALL_SHARPEN } else { small.sharpen - 1 };
                if small.loaded != Some(drawn) {
                    let (w, h) = scene.size();
                    small.converter.load_content(scene.canvas(), w, h)?;
                    small.loaded = Some(drawn);
                }
                if std::mem::take(&mut key_small) {
                    small.encoder.force_keyframe();
                }
                let nv12 = small.converter.convert()?;
                let submitted = clock.now();
                small.encoder.submit(&nv12, submitted, small.interval)?;
                small.in_flight.insert(submitted, SystemTime::now());
                small.sent = Some(drawn);
            }
            let due = small.last_submit + small.interval;
            small.last_submit = if now - due >= small.interval { now } else { due };
        }

        // Look again soon while a picture is in an encoder so its output is collected;
        // otherwise sleep until the next screen frame or the next deadline.
        let working = !in_flight.is_empty()
            || (taken && !p.encoder.wants_input())
            || p.small
                .as_ref()
                .is_some_and(|s| !s.in_flight.is_empty() || !s.encoder.wants_input());
        if working {
            p.encoder.pause();
            continue;
        }
        if let Main::Capture(capture) = &p.main
            && !have_picture
        {
            // Nothing captured yet: wait for the first picture to come in.
            capture.wait(Duration::from_millis(100));
            continue;
        }
        if matches!(p.main, Main::Scene(_) | Main::Capture(_)) {
            // A scene or a capture goes by the clock: whatever came in meanwhile is taken
            // when a picture is due. Nothing due (the preview hidden, nothing taking the
            // program): it looks ten times a second, for a change of scene or of mind.
            let mut wake_at = now + TICKS_PER_SEC / 10;
            if taken {
                wake_at = wake_at.min(last_submit + interval * 9 / 10);
            }
            if let Some(small) = &p.small {
                wake_at = wake_at.min(small.last_submit + small.interval);
            }
            let wait = wake_at - clock.now();
            if wait > 0 {
                thread::sleep(ticks_to_duration(wait));
            } else if let Main::Capture(capture) = &p.main {
                // A still screen, between two repeats: a picture is overdue and there is
                // none to send. Waits for the screen to change, a few milliseconds at a
                // time, so the first new picture goes out as soon as it would have.
                capture.wait(Duration::from_millis(4));
            } else {
                // A still scene, between two repeats (it is recorded or looked at, not
                // sent to a service): its sources are asked again in a moment, not at
                // once, which kept a processor core busy asking.
                thread::sleep(Duration::from_millis(2));
            }
            continue;
        }
        let wake_at = if fresh.is_some() {
            last_submit + interval * 9 / 10
        } else if have_picture {
            last_submit + interval
        } else {
            now + TICKS_PER_SEC / 10
        };
        let wait = wake_at - clock.now();
        if wait > 0 {
            thread::sleep(ticks_to_duration(wait));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NVIDIA: &str = "NVIDIA H.264 Encoder MFT";
    const INTEL: &str = "Intel® Quick Sync Video H.264 Encoder MFT";

    fn luid(n: u32) -> LUID {
        LUID {
            LowPart: n,
            HighPart: 0,
        }
    }

    fn hardware(name: &str, card: u32) -> EncoderInfo {
        EncoderInfo {
            name: name.into(),
            adapter: Some(EncoderAdapter {
                luid: luid(card),
                name: format!("card {card}"),
                vendor_id: 0,
            }),
            index: 0,
        }
    }

    fn software() -> EncoderInfo {
        EncoderInfo {
            name: aw_encode::h264::SOFTWARE_NAME.into(),
            adapter: None,
            index: 0,
        }
    }

    /// An Intel processor's graphics (card 1, the default) and an NVIDIA card (card 2).
    fn two_cards() -> Encoders {
        Encoders {
            encoders: vec![hardware(INTEL, 1), hardware(NVIDIA, 2), software()],
            default_card: Some(luid(1)),
        }
    }

    fn chosen(name: &str, card: u32) -> EncoderChoice {
        EncoderChoice::Hardware {
            adapter: gpu::luid_hex(luid(card)),
            name: name.into(),
        }
    }

    #[test]
    fn automatic_takes_the_default_card_then_another_then_software() {
        let plan = two_cards().plan(&EncoderChoice::Automatic);
        assert!(plan.card.is_none(), "the default card is made as always");
        assert_eq!(plan.hardware.unwrap().1, INTEL);

        let no_default_encoder = Encoders {
            encoders: vec![hardware(NVIDIA, 2), software()],
            default_card: Some(luid(1)),
        };
        let plan = no_default_encoder.plan(&EncoderChoice::Automatic);
        assert_eq!(
            plan.card.unwrap().0,
            luid(2),
            "the device goes on the other card"
        );
        assert_eq!(plan.hardware.unwrap().1, NVIDIA);

        let none = Encoders {
            encoders: vec![software()],
            default_card: Some(luid(1)),
        };
        let plan = none.plan(&EncoderChoice::Automatic);
        assert!(plan.card.is_none() && plan.hardware.is_none() && plan.note.is_none());
    }

    #[test]
    fn a_chosen_encoder_is_found_by_card_or_by_name_or_falls_back() {
        let here = two_cards();
        let plan = here.plan(&chosen(NVIDIA, 2));
        assert_eq!(plan.card.unwrap().0, luid(2));
        assert_eq!(plan.hardware.unwrap().1, NVIDIA);
        assert!(plan.note.is_none());

        // After a restart the card has a new LUID: the same encoder by name.
        let plan = here.plan(&chosen(NVIDIA, 7));
        assert_eq!(plan.card.unwrap().0, luid(2));
        assert!(plan.note.is_none());

        // Gone: as Automatic, saying so.
        let plan = here.plan(&chosen("AMD HW H.264 Encoder MFT", 3));
        assert_eq!(plan.hardware.unwrap().1, INTEL);
        assert!(plan.note.unwrap().contains("AMD HW H.264 Encoder MFT"));

        let plan = here.plan(&EncoderChoice::Software);
        assert!(plan.card.is_none() && plan.hardware.is_none());
    }

    /// On the test PC: Automatic on the RTX 2070, its encoder, then software.
    #[test]
    fn this_pc_offers_automatic_its_card_and_software() {
        let _mf = aw_encode::mf::MediaFoundation::start().unwrap();
        let options = encoder_options();
        let names: Vec<(&str, &str, &str)> = options
            .iter()
            .map(|o| (o.name.as_str(), o.card.as_str(), o.vendor))
            .collect();
        eprintln!("{names:?}");
        assert_eq!(options[0].choice, EncoderChoice::Automatic);
        assert!(options[0].hardware && options[0].vendor == "nvidia");
        assert!(
            options
                .iter()
                .any(|o| o.hardware && o.name.contains("NVIDIA"))
        );
        let last = options.last().unwrap();
        assert_eq!(last.choice, EncoderChoice::Software);
    }

    #[test]
    fn the_choice_is_saved_as_tagged_json() {
        let json = serde_json::to_string(&chosen(NVIDIA, 2)).unwrap();
        assert_eq!(
            json,
            r#"{"kind":"hardware","adapter":"0000000000000002","name":"NVIDIA H.264 Encoder MFT"}"#
        );
        let back: EncoderChoice = serde_json::from_str(r#"{"kind":"software"}"#).unwrap();
        assert_eq!(back, EncoderChoice::Software);
    }
}
