//! The Studio's own sound. Voice shares and the Studio are two apps on the same hardware
//! and back end: they share the mute button and nothing else. A voice share's tracks are
//! `tracks` and `host`; this is the Studio's.
//!
//! The Studio has audio sources (the Desktop, one app, a microphone or other input), each
//! with a volume, a mute, effects (`aw_mixer::effects`) and the tracks it is assigned to.
//! There are six tracks, each the mix of the sources assigned to it:
//! - streaming sends one of them to the service (Settings › Studio › Output › Streaming);
//! - a recording keeps the ones chosen for it, each on its own (› Recording).
//!
//! Sources are captured while the Studio is open, or streams, or records. Each puts its
//! sound, after its effects and volume, into the mix a service gets if it is on the
//! streaming track, and into each recorded track's mix it is on. A mix keeps sound only
//! while something takes it (`aw_mixer::MixBus`), so an idle Studio only meters.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use aw_capture::audio::{CHANNELS, Source as Captured};
use aw_db::{AudioTrackRow, TrackKind};
use aw_encode::opus::{FRAME_SAMPLES, OpusTrackEncoder};
use aw_mixer::MixBus;
use aw_mixer::effects::{AudioEffect, Chain};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::State;

use crate::host::{HostShared, HostState};
use crate::pipeline::audio::{
    Capture, Heard, METER_WINDOW_FRAMES, Resolved, STUDIO_MIC_MUTED,
};
use crate::pipeline::meter::LevelWindow;
use crate::settings::{Settings, clean_name};
use crate::tracks::{self, MAX_GAIN, Note};

/// The Studio's tracks: what a recording keeps apart, and what streaming picks one of.
pub const TRACKS: usize = 6;
/// How many audio sources the Studio can have.
pub const MAX_SOURCES: usize = 12;
/// A source's effects, at most.
const MAX_EFFECTS: usize = 12;
/// The apps one effect can leave out of the Desktop, at most.
const MAX_LEFT_OUT: usize = 32;
const SOURCES_KEY: &str = "studio.audioSources";
/// A recorded track's Opus, before a recording or clip is saved as AAC.
const RECORD_BITRATE: i32 = 160_000;
const FRAME: Duration = Duration::from_millis(20);
/// How old the sound a mix gives is: it holds 40 ms before it gives any.
const MIX_DELAY: Duration = Duration::from_millis(45);

/// One effect in a source's list: which it is, and whether it is switched on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectItem {
    pub id: u32,
    pub on: bool,
    #[serde(flatten)]
    pub effect: AudioEffect,
}

/// An audio source as it is remembered.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceConfig {
    pub id: u32,
    pub name: String,
    pub kind: TrackKind,
    /// App: its executable. Input: the device's id, or None for the Windows default.
    pub target: Option<String>,
    /// 1 leaves it as captured; up to [`MAX_GAIN`].
    pub gain: f32,
    pub muted: bool,
    /// Not shown in the Studio's Audio panel (it still sounds).
    pub hidden: bool,
    /// The tracks it is in.
    pub tracks: [bool; TRACKS],
    /// In the order the page lists them: the last is applied first.
    #[serde(default)]
    pub effects: Vec<EffectItem>,
    /// One channel: left and right are mixed into one, heard on both sides. Otherwise the
    /// two stay apart, and the page shows a level for each.
    #[serde(default)]
    pub mono: bool,
}

impl SourceConfig {
    /// What `tracks::resolve` takes: the same three kinds of source as a voice track.
    fn row(&self) -> AudioTrackRow {
        AudioTrackRow {
            id: self.id as i64,
            name: self.name.clone(),
            kind: self.kind,
            target: self.target.clone(),
            send: true,
            gain: self.gain,
        }
    }

    /// The apps this source's "leave out apps" effects name, and whether any of them also
    /// leaves out the apps that are sources of their own. None: it has no such effect on.
    fn left_out(&self) -> Option<(bool, Vec<String>)> {
        let mut found = None;
        for e in self.effects.iter().filter(|e| e.on) {
            if let AudioEffect::LeaveOut { sources, apps } = &e.effect {
                let (all, named) = found.get_or_insert((false, Vec::new()));
                *all |= *sources;
                named.extend(apps.iter().take(MAX_LEFT_OUT).cloned());
            }
        }
        found
    }

    /// The effects that are on, in the order they are applied.
    fn chain(&self) -> Vec<AudioEffect> {
        self.effects
            .iter()
            .rev()
            .filter(|e| e.on)
            .map(|e| e.effect.clone())
            .collect()
    }
}

struct Source {
    config: Mutex<SourceConfig>,
    /// Bumped when the config changes, so the capture thread reads it again.
    version: AtomicU64,
    recheck: Arc<AtomicBool>,
    available: AtomicBool,
    note: Mutex<Option<Note>>,
}

impl Source {
    fn new(config: SourceConfig) -> Arc<Self> {
        Arc::new(Self {
            config: Mutex::new(config),
            version: AtomicU64::new(1),
            recheck: Arc::default(),
            available: AtomicBool::new(false),
            note: Mutex::new(None),
        })
    }

    fn id(&self) -> u32 {
        self.config.lock().unwrap().id
    }

    fn view(&self) -> SourceView {
        SourceView {
            config: self.config.lock().unwrap().clone(),
            available: self.available.load(Ordering::Relaxed),
            note: self.note.lock().unwrap().clone(),
        }
    }
}

/// A source as the page shows it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceView {
    #[serde(flatten)]
    config: SourceConfig,
    available: bool,
    note: Option<Note>,
}

pub struct StudioAudio {
    sources: Mutex<Vec<Arc<Source>>>,
    /// The sources' capture, while the Studio is open or in use.
    running: Mutex<Option<Vec<(u32, Capture)>>>,
    /// What a service gets: the streaming track's sources.
    pub stream_mix: Arc<MixBus>,
    /// Each track's sources, for a recording.
    record_mix: [Arc<MixBus>; TRACKS],
    recorder: Mutex<Option<RecordAudio>>,
    /// The sources of the scene on the program, when each scene has audio sources of its
    /// own: the others are silent. None: every source sounds in every scene.
    scene: Mutex<Option<Vec<u32>>>,
}

static AUDIO: OnceLock<StudioAudio> = OnceLock::new();

pub fn get() -> &'static StudioAudio {
    AUDIO.get_or_init(|| StudioAudio {
        sources: Mutex::new(Vec::new()),
        running: Mutex::new(None),
        stream_mix: Arc::new(MixBus::new()),
        record_mix: std::array::from_fn(|_| Arc::new(MixBus::new())),
        recorder: Mutex::new(None),
        scene: Mutex::new(None),
    })
}

/// The sources as they were saved, or the Desktop and the microphone, both on track 1.
pub fn init(settings: &Settings) {
    let saved = settings
        .get::<Vec<SourceConfig>>(SOURCES_KEY)
        .unwrap_or_else(|| {
            let first = |id, name: &str, kind| SourceConfig {
                id,
                name: name.into(),
                kind,
                target: None,
                gain: 1.0,
                muted: false,
                hidden: false,
                tracks: first_track(),
                effects: Vec::new(),
                mono: kind == TrackKind::Input,
            };
            vec![
                first(1, "Desktop", TrackKind::Desktop),
                first(2, "Microphone", TrackKind::Input),
            ]
        });
    *get().sources.lock().unwrap() = saved.into_iter().map(Source::new).collect();
}

fn first_track() -> [bool; TRACKS] {
    std::array::from_fn(|i| i == 0)
}

fn save(settings: &Settings) {
    let configs: Vec<SourceConfig> = get()
        .sources
        .lock()
        .unwrap()
        .iter()
        .map(|s| s.config.lock().unwrap().clone())
        .collect();
    settings.set(SOURCES_KEY, &configs);
}

/// Captures the sources while `wanted` (the Studio is open, streams or records), and
/// stops when it is not. Called by the Studio's supervisor on every look.
pub(crate) fn ensure(shared: &Arc<HostShared>, wanted: bool) {
    let audio = get();
    let mut running = audio.running.lock().unwrap();
    if wanted && running.is_none() {
        let sources: Vec<Arc<Source>> = audio.sources.lock().unwrap().clone();
        *running = Some(
            sources
                .iter()
                .filter_map(|s| Some((s.id(), start_source(shared, s)?)))
                .collect(),
        );
    } else if !wanted && let Some(captures) = running.take() {
        drop(running);
        // Stopping a capture thread takes a moment.
        drop(captures);
        for source in audio.sources.lock().unwrap().iter() {
            source.available.store(false, Ordering::Relaxed);
        }
    }
}

/// Stops everything; on exit.
pub(crate) fn shut_down() {
    let audio = get();
    drop(audio.recorder.lock().unwrap().take());
    drop(audio.running.lock().unwrap().take());
}

/// What a source captures now: as a voice track of its kind would (`tracks::resolve`),
/// but for the Desktop with apps left out of it (its "leave out apps" effect), which is
/// everything but those apps and Anchor Watch.
fn resolve(source: &Source, own_pid: u32) -> Resolved {
    let config = source.config.lock().unwrap().clone();
    let plain = tracks::resolve(&config.row(), own_pid);
    if config.kind != TrackKind::Desktop {
        return plain;
    }
    let Some((sources, mut apps)) = config.left_out() else {
        return plain;
    };
    if sources {
        for other in get().sources.lock().unwrap().iter() {
            let other = other.config.lock().unwrap();
            if other.id != config.id && other.kind == TrackKind::App {
                apps.extend(other.target.clone());
            }
        }
    }
    let apps = tidy_apps(apps);
    if apps.is_empty() {
        return plain;
    }
    Resolved {
        source: Some(Captured::AllBut { own: own_pid, apps }),
        waiting: None,
    }
}

/// Executables as a capture names them: lower case, each once, in order; Anchor Watch's
/// own is never among them (the Desktop leaves it out as it is).
fn tidy_apps(apps: Vec<String>) -> Vec<String> {
    let mut apps: Vec<String> = apps
        .into_iter()
        .map(|a| a.trim().to_ascii_lowercase())
        .filter(|a| !a.is_empty() && a.len() <= 260 && !a.eq_ignore_ascii_case(tracks::OWN_EXE))
        .collect();
    apps.sort();
    apps.dedup();
    apps
}

/// Every source looks again at what it captures, now: a source came or went, or an effect
/// changed, and a Desktop that leaves the other sources out follows.
fn look_again() {
    for source in get().sources.lock().unwrap().iter() {
        source.recheck.store(true, Ordering::Relaxed);
    }
}

/// Starts one source's capture thread: effects, volume, its level for the page, and its
/// sound into the mixes it belongs in.
fn start_source(shared: &Arc<HostShared>, source: &Arc<Source>) -> Option<Capture> {
    let audio = get();
    let id = source.id();
    let name = source.config.lock().unwrap().name.clone();
    let own_pid = std::process::id();
    let resolver = source.clone();
    let reader = source.clone();
    let ui = shared.clone();
    let mut window = LevelWindow::new(CHANNELS as usize, METER_WINDOW_FRAMES);
    let mut chain = Chain::default();
    let mut seen = 0;
    let mut now = reader.config.lock().unwrap().clone();
    let mix_id = id as i64;
    let leave = move || {
        audio.stream_mix.remove(mix_id);
        for mix in &audio.record_mix {
            mix.remove(mix_id);
        }
    };
    let started = Capture::start(
        &name,
        move || resolve(&resolver, own_pid),
        source.recheck.clone(),
        &STUDIO_MIC_MUTED,
        move |heard| {
            let mut packet = match heard {
                Heard::Packet(packet) => packet,
                other => {
                    let note = match other {
                        Heard::Waiting(why) => Some(Note::Waiting(why)),
                        Heard::Failed(error) => {
                            eprintln!("studio audio {id}: {error}");
                            Some(Note::Failed(tracks::failure_note(&error)))
                        }
                        _ => None,
                    };
                    if note.is_some() {
                        leave();
                    }
                    reader.available.store(note.is_none(), Ordering::Relaxed);
                    *reader.note.lock().unwrap() = note.clone();
                    ui.send_ui(json!({ "type": "studioAudioNote", "source": id, "note": note }));
                    return;
                }
            };
            let version = reader.version.load(Ordering::Relaxed);
            if version != seen {
                seen = version;
                now = reader.config.lock().unwrap().clone();
                chain.set(&now.chain());
            }
            chain.process(&mut packet.samples);
            for s in &mut packet.samples {
                *s = (*s * now.gain).clamp(-1.0, 1.0);
            }
            if now.mono {
                for pair in packet.samples.chunks_exact_mut(CHANNELS as usize) {
                    let mixed = pair.iter().sum::<f32>() / pair.len() as f32;
                    pair.fill(mixed);
                }
            }
            for level in window.push(&packet.samples) {
                ui.send_ui(json!({ "type": "studioLevel", "source": id, "peakDb": level.peak_db, "rmsDb": level.rms_db, "leftDb": level.sides_db[0], "rightDb": level.sides_db[1] }));
            }
            // Muted, or not one of the sources of the scene on the program.
            let out = audio
                .scene
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|ids| !ids.contains(&id));
            if now.muted || out {
                return leave();
            }
            if now.tracks[crate::program::stream_track()] {
                audio.stream_mix.push(mix_id, &packet.samples);
            } else {
                audio.stream_mix.remove(mix_id);
            }
            for (on, mix) in now.tracks.iter().zip(&audio.record_mix) {
                if *on {
                    mix.push(mix_id, &packet.samples);
                } else {
                    mix.remove(mix_id);
                }
            }
        },
    );
    started
        .inspect_err(|e| eprintln!("studio audio {id}: {e:#}"))
        .ok()
}

// ---------------------------------------------------------------------------------
// A recording's sound

/// The tracks a recording keeps, each the mix of its sources, encoded on one thread and
/// handed to the recording as its tracks 0, 1, 2… in the order given.
struct RecordAudio {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl RecordAudio {
    fn start(tracks: Vec<usize>) -> Self {
        let audio = get();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = stop.clone();
            thread::Builder::new()
                .name("record audio".into())
                .spawn(move || {
                    let mut encoders: Vec<(usize, OpusTrackEncoder)> = tracks
                        .iter()
                        .filter_map(|&t| match OpusTrackEncoder::new(RECORD_BITRATE) {
                            Ok(e) => Some((t, e)),
                            Err(e) => {
                                eprintln!("recording: track {}: {e:#}", t + 1);
                                None
                            }
                        })
                        .collect();
                    for (t, _) in &encoders {
                        audio.record_mix[*t].set_active(true);
                    }
                    let mut next = Instant::now() + FRAME;
                    while !stop.load(Ordering::Relaxed) {
                        let now = Instant::now();
                        if now < next {
                            thread::sleep(next - now);
                        }
                        next += FRAME;
                        let captured = SystemTime::now() - MIX_DELAY;
                        for (position, (t, encoder)) in encoders.iter_mut().enumerate() {
                            let samples = audio.record_mix[*t].take(FRAME_SAMPLES);
                            for p in encoder.push(&samples).unwrap_or_default() {
                                crate::program::record_audio(position, &p.data, Some(captured));
                            }
                        }
                    }
                    for (t, _) in &encoders {
                        audio.record_mix[*t].set_active(false);
                    }
                })
                .ok()
        };
        Self { stop, thread }
    }
}

impl Drop for RecordAudio {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Starts keeping `tracks` (0-based) for a recording, as its tracks in that order.
pub(crate) fn start_recording(tracks: Vec<usize>) {
    let recorder = RecordAudio::start(tracks);
    *get().recorder.lock().unwrap() = Some(recorder);
}

pub(crate) fn stop_recording() {
    let recorder = get().recorder.lock().unwrap().take();
    drop(recorder);
}

// ---------------------------------------------------------------------------------
// Commands

#[tauri::command]
pub fn studio_audio_sources() -> Vec<SourceView> {
    get().sources.lock().unwrap().iter().map(|s| s.view()).collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSource {
    kind: TrackKind,
    target: Option<String>,
    name: String,
}

/// Adds an audio source after the others, on track 1. It starts capturing at once if the
/// Studio is open.
#[tauri::command]
pub fn add_studio_audio(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    source: NewSource,
) -> Result<SourceView, String> {
    let audio = get();
    let added = {
        let mut sources = audio.sources.lock().unwrap();
        if sources.len() >= MAX_SOURCES {
            return Err(format!("The Studio can have up to {MAX_SOURCES} audio sources."));
        }
        let same = |s: &Arc<Source>| {
            let c = s.config.lock().unwrap();
            c.kind == source.kind
                && match (&c.target, &source.target) {
                    (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                    (None, None) => true,
                    _ => false,
                }
        };
        if sources.iter().any(same) {
            return Err("The Studio has that audio source already.".into());
        }
        let name = clean_name(&source.name);
        let added = Source::new(SourceConfig {
            id: sources.iter().map(|s| s.id()).max().unwrap_or(0) + 1,
            name: if name.is_empty() { "Audio".into() } else { name },
            kind: source.kind,
            target: source.target,
            gain: 1.0,
            muted: false,
            hidden: false,
            tracks: first_track(),
            effects: Vec::new(),
            // A microphone is one voice: one channel until said otherwise.
            mono: source.kind == TrackKind::Input,
        });
        sources.push(added.clone());
        added
    };
    save(&settings);
    if let Some(running) = audio.running.lock().unwrap().as_mut()
        && let Some(capture) = start_source(&state.shared, &added)
    {
        running.push((added.id(), capture));
    }
    look_again();
    Ok(added.view())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceChange {
    name: Option<String>,
    gain: Option<f32>,
    muted: Option<bool>,
    hidden: Option<bool>,
    tracks: Option<[bool; TRACKS]>,
    effects: Option<Vec<EffectItem>>,
    mono: Option<bool>,
}

/// Changes a source's name, volume, mute, whether the Audio panel shows it, its tracks
/// or its effects. Heard at once.
#[tauri::command]
pub fn update_studio_audio(
    settings: State<'_, Settings>,
    id: u32,
    change: SourceChange,
) -> Result<SourceView, String> {
    let source = find(id)?;
    {
        let mut config = source.config.lock().unwrap();
        if let Some(name) = change.name {
            let name = clean_name(&name);
            if name.is_empty() {
                return Err("Give the source a name.".into());
            }
            config.name = name;
        }
        if let Some(gain) = change.gain {
            config.gain = if gain.is_finite() {
                gain.clamp(0.0, MAX_GAIN)
            } else {
                1.0
            };
        }
        if let Some(muted) = change.muted {
            config.muted = muted;
        }
        if let Some(hidden) = change.hidden {
            config.hidden = hidden;
        }
        if let Some(tracks) = change.tracks {
            config.tracks = tracks;
        }
        if let Some(mono) = change.mono {
            config.mono = mono;
        }
        if let Some(effects) = change.effects {
            if effects.len() > MAX_EFFECTS {
                return Err(format!("A source can have up to {MAX_EFFECTS} effects."));
            }
            config.effects = effects;
        }
    }
    source.version.fetch_add(1, Ordering::Relaxed);
    save(&settings);
    look_again();
    Ok(source.view())
}

/// Which sources sound: those of the scene on the program (when scenes have audio
/// sources of their own), or every one (None).
#[tauri::command]
pub fn set_studio_audio_scene(sources: Option<Vec<u32>>) {
    *get().scene.lock().unwrap() = sources;
}

/// Moves a source to place `to` in the list (0 first).
#[tauri::command]
pub fn move_studio_audio(settings: State<'_, Settings>, id: u32, to: usize) -> Vec<SourceView> {
    {
        let mut sources = get().sources.lock().unwrap();
        if let Some(from) = sources.iter().position(|s| s.id() == id) {
            let moved = sources.remove(from);
            let to = to.min(sources.len());
            sources.insert(to, moved);
        }
    }
    save(&settings);
    studio_audio_sources()
}

/// Removes a source and stops its capture.
#[tauri::command]
pub async fn remove_studio_audio(settings: State<'_, Settings>, id: u32) -> Result<(), String> {
    let audio = get();
    {
        let mut sources = audio.sources.lock().unwrap();
        let before = sources.len();
        sources.retain(|s| s.id() != id);
        if sources.len() == before {
            return Err("There is no such audio source.".into());
        }
    }
    save(&settings);
    look_again();
    let stopped = audio.running.lock().unwrap().as_mut().and_then(|running| {
        let at = running.iter().position(|(source, _)| *source == id)?;
        Some(running.remove(at))
    });
    // Stopping a capture thread can take a moment; keep it off the async runtime.
    tauri::async_runtime::spawn_blocking(move || {
        drop(stopped);
        let audio = get();
        audio.stream_mix.remove(id as i64);
        for mix in &audio.record_mix {
            mix.remove(id as i64);
        }
    })
    .await
    .map_err(|e| e.to_string())
}

fn find(id: u32) -> Result<Arc<Source>, String> {
    get()
        .sources
        .lock()
        .unwrap()
        .iter()
        .find(|s| s.id() == id)
        .cloned()
        .ok_or_else(|| "There is no such audio source.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_desktop_source_names_the_apps_it_leaves_out() {
        let effect = |id, on, sources, apps: &[&str]| EffectItem {
            id,
            on,
            effect: AudioEffect::LeaveOut {
                sources,
                apps: apps.iter().map(|a| a.to_string()).collect(),
            },
        };
        let source = SourceConfig {
            id: 1,
            name: "Desktop".into(),
            kind: TrackKind::Desktop,
            target: None,
            gain: 1.0,
            muted: false,
            hidden: false,
            tracks: first_track(),
            effects: vec![effect(1, true, false, &["Spotify.exe"]), effect(2, false, true, &["chrome.exe"]), effect(3, true, false, &["Talk.exe"])],
            mono: false,
        };
        // The one switched off counts for nothing.
        assert_eq!(source.left_out(), Some((false, vec!["Spotify.exe".to_string(), "Talk.exe".to_string()])));
        let json = serde_json::to_value(&source.effects[1]).unwrap();
        assert_eq!((json["kind"].as_str(), json["sources"].as_bool()), (Some("leaveOut"), Some(true)));
        assert_eq!(serde_json::from_value::<EffectItem>(json).unwrap(), source.effects[1]);
        assert_eq!(
            tidy_apps(vec!["Spotify.exe".into(), " spotify.EXE ".into(), "ANCHOR WATCH.exe".into(), "".into(), "chrome.exe".into()]),
            ["chrome.exe", "spotify.exe"]
        );
    }

    #[test]
    fn a_source_is_saved_with_its_tracks_and_effects() {
        let source = SourceConfig {
            id: 3,
            name: "Microphone".into(),
            kind: TrackKind::Input,
            target: None,
            gain: 1.5,
            muted: false,
            hidden: true,
            tracks: [true, false, true, false, false, false],
            effects: vec![
                EffectItem {
                    id: 2,
                    on: true,
                    effect: AudioEffect::Gain { db: 3.0 },
                },
                EffectItem {
                    id: 1,
                    on: false,
                    effect: AudioEffect::HighPass { hz: 80.0 },
                },
                EffectItem {
                    id: 4,
                    on: true,
                    effect: AudioEffect::Limiter {
                        ceiling_db: -1.0,
                        release_ms: 60.0,
                    },
                },
            ],
            mono: true,
        };
        let json = serde_json::to_value(&source).unwrap();
        assert_eq!(json["effects"][0]["kind"], "gain");
        assert_eq!(json["effects"][0]["db"], 3.0);
        assert_eq!(json["tracks"][2], true);
        let back: SourceConfig = serde_json::from_value(json).unwrap();
        assert_eq!(back, source);
        assert_eq!(source.left_out(), None);
        // The lowest in the list is applied first; what is switched off is left out.
        assert_eq!(
            source.chain(),
            vec![
                AudioEffect::Limiter {
                    ceiling_db: -1.0,
                    release_ms: 60.0
                },
                AudioEffect::Gain { db: 3.0 }
            ]
        );
    }
}
