//! Commands behind sharing in a call and the Studio's outputs (the host's side): the node,
//! a voice share's audio tracks, presets, going live, outputs and the internet. The
//! Studio's own sound is `studio_audio`: the two share nothing but the mute button.
//!
//! This PC is a node from the moment the app starts (`aw_transport::node`): announced on
//! the LAN, in its group, able to relay. Its channels and their pictures are the
//! Studio's (`studio`). Going live offers the available channels to the group; a channel's
//! picture runs only while someone watches it or the Studio previews it.
//!
//! The host's name, quality and audio tracks are saved as they change (`settings`).
//! Tracks (`tracks`) can be added and removed only while not live: each viewer's
//! connection is set up with the tracks there were when they joined.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use aw_db::{AudioTrackRow, EncoderProfile, TrackKind};
use aw_proto::TrackInfo;
use aw_transport::host::ViewerStatus;
use aw_transport::nat::{Method, Verdict};
use aw_transport::node::{InternetStatus, Node, NodeConfig, NodeEvent, OwnChannel};
use aw_transport::output::{Output, OutputConfig, OutputState, OutputStatus, Protocol};
use aw_transport::route::{Rendezvous, RendezvousStatus};
use aw_transport::rtmp::RtmpConfig;
use aw_transport::signal::DEFAULT_PORT;
use aw_transport::srt::SrtConfig;
use aw_transport::whip::WhipConfig;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, State};

use crate::pipeline::audio::{AudioTrack, TrackEvent};
use crate::pipeline::outlet::{LiveLink, Outlet};
use crate::pipeline::output::OutputAudio;
use crate::pipeline::video::{self, EncoderOption, VideoInfo};
use crate::presets::{self, PRESETS, Preset};
use crate::settings::{
    HOST_PRESET, LIVE_INTERNET, NET_RENDEZVOUS, Settings, clean_name, rendezvous_url,
};
use crate::studio::{self, Look, PreviewSink, Slot};
use crate::tracks::{self, MAX_GAIN, MAX_TRACKS, Note, Track, TrackView};

/// Sessions straight from this PC, over all channels and the channels it passes on: each
/// is a copy of a stream, so the upload limits this.
const MAX_VIEWERS: usize = 8;

pub struct HostState {
    pub(crate) shared: Arc<HostShared>,
}

impl HostState {
    /// The host as saved last time: name, audio tracks and channels. Starts this PC's node.
    pub fn new(settings: &Settings, app: AppHandle, id: String) -> Result<Self> {
        let tracks = settings
            .audio_tracks()
            .into_iter()
            .enumerate()
            .map(|(i, config)| Arc::new(Track::new(config, i)))
            .collect();
        let node = Arc::new(start_node(settings, app, id)?);
        // For tests between PCs: the console says where this one can be reached, once
        // the STUN server has answered (a few seconds in) and whenever that changes. A
        // debug build only: a release build has no console.
        if cfg!(debug_assertions) {
            let node = node.clone();
            let _ = std::thread::Builder::new()
                .name("reach report".into())
                .spawn(move || {
                    let mut last = None;
                    for _ in 0..600 {
                        std::thread::sleep(std::time::Duration::from_secs(3));
                        let card = node.card();
                        let now = (card.addresses.clone(), card.media.clone());
                        if last.as_ref() != Some(&now) {
                            eprintln!(
                                "node: reachable at tcp {} / media {} (code {})",
                                card.addresses.join(", "),
                                card.media.join(", "),
                                card.code
                            );
                            last = Some(now);
                        }
                    }
                });
        }
        // Reachable from other networks from the start if the user turned that on
        // (`set_internet`). Resolving the STUN server's name can take seconds on a bad
        // network, and this runs in Tauri's setup hook on the main thread: so on its own
        // thread.
        if settings.get::<bool>(LIVE_INTERNET).unwrap_or(false) {
            let node = node.clone();
            let _ = std::thread::Builder::new()
                .name("internet on".into())
                .spawn(move || node.set_internet(true));
        }
        let channels: Vec<Slot> = studio::load_channels(settings)
            .into_iter()
            .map(|config| {
                let slot = Slot::new(config);
                node.set_keyframe_flag(slot.config.id, slot.keyframe());
                slot
            })
            .collect();
        let preset = settings
            .get::<String>(HOST_PRESET)
            .and_then(|id| find_preset(settings, &id))
            .unwrap_or_else(|| presets::find(presets::DEFAULT_PRESET).expect("the default preset"));
        let state = Self {
            shared: Arc::new(HostShared {
                name: Mutex::new(settings.name_or("Anchor Watch user")),
                tracks: Mutex::new(tracks),
                outlet: Arc::new(Outlet::default()),
                output: Mutex::new(None),
                node,
                live: AtomicBool::new(false),
                channels: Mutex::new(channels),
                preview: Mutex::new(None),
                looks: Mutex::new(Vec::new()),
                next_look: AtomicU64::new(0),
                preset: Mutex::new((preset, 0)),
                audio: Mutex::new(None),
                live_channels: Arc::new(Mutex::new(Vec::new())),
                published: Mutex::new(Vec::new()),
                stopping: AtomicBool::new(false),
                generation: AtomicU64::new(0),
                ui_events: Mutex::new(None),
                share_scope: Mutex::new(None),
            }),
        };
        follow_network(&state.shared);
        studio::supervise(&state.shared);
        Ok(state)
    }

    /// The user's name, which viewers see too when this user watches someone else.
    pub fn name(&self) -> String {
        self.shared.name.lock().unwrap().clone()
    }

    /// This PC's node, which watching and the sound board use too.
    pub fn node(&self) -> Arc<Node> {
        self.shared.node.clone()
    }

    /// Tells viewers every channel ended, stops every picture and the node. On exit.
    pub fn shut_down(&self) {
        let shared = &self.shared;
        shared.stopping.store(true, Ordering::Relaxed);
        shared.live.store(false, Ordering::Relaxed);
        shared.outlet.set(None);
        studio::publish(shared);
        *shared.preview.lock().unwrap() = None;
        shared.looks.lock().unwrap().clear();
        let output = take_output(shared);
        drop(output);
        let runs: Vec<Slot> = std::mem::take(&mut *shared.channels.lock().unwrap());
        drop(runs);
        let audio = shared.audio.lock().unwrap().take();
        drop(audio);
        crate::studio_audio::shut_down();
        shared.node.stop();
        *shared.ui_events.lock().unwrap() = None;
    }
}

/// This PC's node: its ID is the hash of this profile's keys (`aw_social::identity`), so
/// friends know it is us; the user's name; a new code. Not reachable from other networks
/// yet: `HostState::new` turns that on afterwards, off the main thread.
fn start_node(settings: &Settings, app: AppHandle, id: String) -> Result<Node> {
    Node::start(
        NodeConfig {
            id,
            name: settings.name_or("Anchor Watch user"),
            code: aw_transport::code::JoinCode::random(),
            preferred_port: DEFAULT_PORT,
            max_viewers: MAX_VIEWERS,
            advertise: true,
            internet: false,
            forward_ports: crate::dev_var("AW_NO_PORT_FORWARD").is_none(),
            rendezvous: rendezvous_url(settings),
            // A debug build's switch for testing the relay: viewers are offered nothing else.
            relay_only: crate::dev_var("AW_FORCE_RELAY").is_some(),
            stun_servers: aw_transport::nat::stun::DEFAULT_SERVERS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            relay_slots: aw_proto::node::DEFAULT_RELAY_SLOTS,
            // Friends and groups are the app's (`social`): no member learns of another
            // through this node, and a code alone links no one.
            ipv6: true,
        },
        move |event| {
            let payload = match event {
                NodeEvent::Members => json!({ "type": "members" }),
                NodeEvent::Sound { from, id, age, intro } => {
                    json!({ "type": "sound", "from": from, "id": id, "age": age, "intro": intro })
                }
            };
            let _ = app.emit("node", payload);
        },
    )
}

/// What the pipelines and the commands share.
pub(crate) struct HostShared {
    pub name: Mutex<String>,
    /// In the order viewers get them.
    pub tracks: Mutex<Vec<Arc<Track>>>,
    pub outlet: Arc<Outlet>,
    /// Sending to servers, while it does.
    output: Mutex<Option<OutputRun>>,
    pub node: Arc<Node>,
    /// Gone live: the available channels are offered to the group.
    pub live: AtomicBool,
    pub channels: Mutex<Vec<Slot>>,
    pub preview: Mutex<Option<PreviewSink>>,
    /// The page looking at this PC's own channels (`studio::look_channel`).
    pub looks: Mutex<Vec<Look>>,
    pub next_look: AtomicU64,
    /// The quality every channel is encoded at, and a generation bumped when it changes.
    pub preset: Mutex<(Preset, u64)>,
    /// The audio tracks' capture, while anything runs.
    pub audio: Mutex<Option<Vec<(i64, AudioTrack)>>>,
    /// The channels live now; every audio packet goes to each.
    pub live_channels: Arc<Mutex<Vec<u32>>>,
    /// The channels as the node was last told.
    pub published: Mutex<Vec<OwnChannel>>,
    /// The app is closing.
    pub stopping: AtomicBool,
    generation: AtomicU64,
    /// The Studio page's event channel. Audio tracks and pictures outlive a preview
    /// restart, so they send through here and reach whichever page channel is current.
    pub ui_events: Mutex<Option<Channel<Value>>>,
    /// The group this PC's channels are shared with (the voice channel's group while
    /// sharing a screen or camera in a call).
    pub share_scope: Mutex<Option<String>>,
}

impl HostShared {
    /// The tracks as the viewers of a channel showing `source` see them: each one muted
    /// unless the host has it play always, or with this kind of picture (the Desktop with
    /// a monitor, an app with its own window, a microphone with a camera).
    pub fn track_infos_for(&self, source: Option<&crate::studio::SourceRef>) -> Vec<TrackInfo> {
        use crate::studio::SourceRef;
        self.tracks
            .lock()
            .unwrap()
            .iter()
            .map(|t| {
                let c = t.config.lock().unwrap();
                let muted = match tracks::plays(&c).as_str() {
                    "always" => false,
                    "muted" => true,
                    _ => source.is_some_and(|s| match (c.kind, s) {
                        (TrackKind::Desktop, SourceRef::Display { .. }) => false,
                        (TrackKind::App, SourceRef::Window { exe, .. }) => !c
                            .target
                            .as_deref()
                            .is_some_and(|t| t.eq_ignore_ascii_case(exe)),
                        (TrackKind::Input, SourceRef::Camera { .. }) => false,
                        _ => true,
                    }),
                };
                TrackInfo {
                    name: c.name.clone(),
                    sending: t.controls.send.load(Ordering::Relaxed),
                    available: t.available.load(Ordering::Relaxed),
                    muted,
                }
            })
            .collect()
    }

    /// Restarts every encoded picture on the supervisor's next look (the Studio's
    /// program changed how it is encoded); viewers stay connected.
    pub fn restart_pictures(&self) {
        self.preset.lock().unwrap().1 += 1;
    }

    /// Asks channel `id` for a keyframe.
    pub fn request_keyframe(&self, id: u32) {
        if let Some(s) = self
            .channels
            .lock()
            .unwrap()
            .iter()
            .find(|s| s.config.id == id)
        {
            s.keyframe().store(true, Ordering::Relaxed);
        }
    }

    /// The channel an output sends, while one runs.
    pub fn output_channel(&self) -> Option<u32> {
        self.output.lock().unwrap().as_ref().map(|o| o.channel)
    }

    /// Encodes every channel at `preset` from now on: the pictures that run restart on
    /// the supervisor's next look; viewers stay connected.
    pub fn use_preset(&self, preset: Preset) {
        let mut current = self.preset.lock().unwrap();
        if current.0 != preset {
            *current = (preset, current.1 + 1);
        }
    }

    /// Whether channel `id` is offered to the group now.
    pub fn is_live_channel(&self, id: u32) -> bool {
        self.live_channels.lock().unwrap().contains(&id)
    }

    fn track(&self, id: i64) -> Option<Arc<Track>> {
        self.tracks
            .lock()
            .unwrap()
            .iter()
            .find(|t| t.id() == id)
            .cloned()
    }

    fn track_views(&self) -> Vec<TrackView> {
        self.tracks
            .lock()
            .unwrap()
            .iter()
            .map(|t| t.view())
            .collect()
    }

    fn is_live(&self) -> bool {
        self.live.load(Ordering::Relaxed)
    }

    /// Tells the group about a change (name, tracks), if live.
    pub(crate) fn publish(&self) {
        studio::publish(self);
    }

    pub fn send_ui(&self, message: Value) {
        if let Some(channel) = self.ui_events.lock().unwrap().as_ref() {
            let _ = channel.send(message);
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorView {
    index: usize,
    name: String,
    width: u32,
    height: u32,
    primary: bool,
}

#[tauri::command]
pub fn list_monitors() -> Vec<MonitorView> {
    aw_capture::capture::monitors()
        .into_iter()
        .map(|m| MonitorView {
            index: m.index,
            name: m.name,
            width: m.width,
            height: m.height,
            primary: m.primary,
        })
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetList {
    presets: Vec<Preset>,
}

/// The built-in presets, then the host's Custom preset if they made one.
#[tauri::command]
pub fn list_presets(settings: State<'_, Settings>) -> PresetList {
    let mut presets = PRESETS.to_vec();
    presets.extend(custom_preset(&settings));
    PresetList { presets }
}

pub(crate) fn custom_preset(settings: &Settings) -> Option<Preset> {
    settings
        .encoder_profile(presets::CUSTOM_PROFILE)
        .map(|profile| presets::custom(&profile))
}

pub(crate) fn find_preset(settings: &Settings, id: &str) -> Option<Preset> {
    if id == presets::CUSTOM_ID {
        custom_preset(settings)
    } else {
        presets::find(id)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostProfile {
    name: String,
    tracks: Vec<TrackView>,
    /// The quality chosen last time, or the default.
    preset: String,
}

/// A screen's index now, from the device name it was saved by.
pub(crate) fn monitor_index(name: &str) -> Option<usize> {
    aw_capture::capture::monitors()
        .into_iter()
        .find(|m| m.name == name)
        .map(|m| m.index)
}

/// The host's name, audio tracks and quality.
#[tauri::command]
pub fn host_profile(state: State<'_, HostState>, settings: State<'_, Settings>) -> HostProfile {
    let name = state.name();
    let preset = settings
        .get::<String>(HOST_PRESET)
        .filter(|id| find_preset(&settings, id).is_some())
        .unwrap_or_else(|| presets::DEFAULT_PRESET.into());
    HostProfile {
        name,
        tracks: state.shared.track_views(),
        preset,
    }
}

/// Sets the name people see, as a host and as a viewer, and keeps it. Returns the name as
/// stored (trimmed and shortened).
#[tauri::command]
pub fn set_display_name(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    name: String,
) -> Result<String, String> {
    let name = clean_name(&name);
    if name.is_empty() {
        return Err("Enter a name people will recognize.".into());
    }
    settings.set_name(&name);
    *state.shared.name.lock().unwrap() = name.clone();
    state.shared.node.rename(&name);
    // The channels carry the name too.
    state.shared.published.lock().unwrap().clear();
    state.shared.publish();
    Ok(name)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppView {
    exe: String,
    name: String,
    playing: bool,
}

/// Apps with sound on this PC, for an app track.
#[tauri::command]
pub async fn list_audio_apps() -> Result<Vec<AppView>, String> {
    let apps = tauri::async_runtime::spawn_blocking(|| {
        aw_capture::processes::audio_apps(std::process::id())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("{e:#}"))?;
    Ok(apps
        .into_iter()
        .map(|a| AppView {
            exe: a.exe,
            name: a.name,
            playing: a.playing,
        })
        .collect())
}

/// A window of an app, enough to take its thumbnail.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppWindow {
    title: String,
    exe: String,
    app: String,
}

/// One running copy of an app with sound, for Share Audio.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareAppView {
    exe: String,
    name: String,
    playing: bool,
    /// The copy's process: what `share_audio_start` is told, so that copy is the one heard.
    pid: u32,
    /// Its open windows (not the minimised ones, which have no picture).
    windows: Vec<AppWindow>,
    /// It has a window, minimised or not. One with none (something in the background
    /// that makes a sound) is not offered.
    open: bool,
}

/// Apps with sound for Share Audio: each running copy on its own, with its windows, so
/// two copies of one app can be told apart by what they show.
#[tauri::command]
pub async fn list_share_apps() -> Result<Vec<ShareAppView>, String> {
    use aw_capture::processes;
    tauri::async_runtime::spawn_blocking(|| {
        let own = std::process::id();
        let apps = processes::audio_instances(own).map_err(|e| format!("{e:#}"))?;
        let procs = processes::snapshot().map_err(|e| format!("{e:#}"))?;
        let windows = aw_capture::capture::windows(own);
        Ok(apps
            .into_iter()
            .map(|a| ShareAppView {
                open: windows.iter().any(|w| processes::app_root(&procs, w.pid) == a.root),
                windows: windows
                    .iter()
                    .filter(|w| !w.minimized && processes::app_root(&procs, w.pid) == a.root)
                    .map(|w| {
                        let exe = processes::exe_name(&procs, w.pid);
                        AppWindow {
                            title: w.title.clone(),
                            app: processes::display_name(w.pid, &exe),
                            exe,
                        }
                    })
                    .collect(),
                exe: a.exe,
                name: a.name,
                playing: a.playing,
                pid: a.root,
            })
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InputView {
    id: String,
    name: String,
    default: bool,
}

/// Microphones and other recording devices.
#[tauri::command]
pub async fn list_inputs() -> Result<Vec<InputView>, String> {
    let inputs = tauri::async_runtime::spawn_blocking(aw_capture::audio::input_devices)
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))?;
    Ok(inputs
        .into_iter()
        .map(|i| InputView {
            id: i.id,
            name: i.name,
            default: i.default,
        })
        .collect())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewTrack {
    kind: TrackKind,
    target: Option<String>,
    name: String,
}

/// Adds a track after the others; it starts capturing at once if the preview is on.
#[tauri::command]
pub fn add_audio_track(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    track: NewTrack,
) -> Result<TrackView, String> {
    let shared = &state.shared;
    if shared.is_live() {
        return Err("End the stream to add a track: viewers' connections are set up with the tracks there were when they joined.".into());
    }
    let mut tracks = shared.tracks.lock().unwrap();
    if tracks.len() >= MAX_TRACKS {
        return Err(format!(
            "A stream can have up to {MAX_TRACKS} audio tracks."
        ));
    }
    let name = clean_name(&track.name);
    let mut config = AudioTrackRow {
        id: 0,
        name: if name.is_empty() {
            "Audio".into()
        } else {
            name
        },
        kind: track.kind,
        target: track.target,
        send: true,
        gain: 1.0,
    };
    // A track the database could not keep still works for this run.
    config.id = settings
        .add_audio_track(&config)
        .unwrap_or_else(|| tracks.iter().map(|t| t.id()).max().unwrap_or(0) + 1);
    let added = Arc::new(Track::new(config, tracks.len()));
    tracks.push(added.clone());
    drop(tracks);
    if let Some(audio) = shared.audio.lock().unwrap().as_mut() {
        let started = start_track(shared, &added).map_err(|e| format!("{e:#}"))?;
        audio.push((added.id(), started));
    }
    shared.publish();
    Ok(added.view())
}

/// Missing means "leave as it is"; null means "none".
fn double_option<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    Ok(Some(Option::deserialize(deserializer)?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackChange {
    name: Option<String>,
    send: Option<bool>,
    gain: Option<f32>,
    #[serde(default, deserialize_with = "double_option")]
    target: Option<Option<String>>,
}

/// Changes a track's name, Send switch, level or source. Works while live; a new source
/// is picked up within moments.
#[tauri::command]
pub fn update_audio_track(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    id: i64,
    change: TrackChange,
) -> Result<TrackView, String> {
    let shared = &state.shared;
    let track = shared.track(id).ok_or("There is no such track.")?;
    {
        let mut config = track.config.lock().unwrap();
        if let Some(name) = change.name {
            let name = clean_name(&name);
            if name.is_empty() {
                return Err("Give the track a name viewers will recognize.".into());
            }
            config.name = name;
        }
        if let Some(send) = change.send {
            config.send = send;
            track.controls.send.store(send, Ordering::Relaxed);
        }
        if let Some(gain) = change.gain {
            config.gain = gain.clamp(0.0, MAX_GAIN);
            track.controls.set_gain(config.gain);
        }
        let mut source_changed = false;
        if let Some(target) = change.target {
            source_changed |= config.target != target;
            config.target = target;
        }
        if source_changed {
            track.controls.recheck.store(true, Ordering::Relaxed);
        }
        settings.update_audio_track(&config);
    }
    shared.publish();
    Ok(track.view())
}

/// Removes a track and stops its capture.
#[tauri::command]
pub async fn remove_audio_track(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    id: i64,
) -> Result<(), String> {
    let shared = &state.shared;
    if shared.is_live() {
        return Err("End the stream to remove a track: viewers' connections are set up with the tracks there were when they joined.".into());
    }
    {
        let mut tracks = shared.tracks.lock().unwrap();
        let before = tracks.len();
        tracks.retain(|t| t.id() != id);
        if tracks.len() == before {
            return Err("There is no such track.".into());
        }
        for (i, t) in tracks.iter().enumerate() {
            t.controls.index.store(i, Ordering::Relaxed);
        }
    }
    settings.remove_audio_track(id);
    let stopped = shared.audio.lock().unwrap().as_mut().and_then(|audio| {
        let at = audio.iter().position(|(track, _)| *track == id)?;
        Some(audio.remove(at))
    });
    shared.publish();
    // Stopping a capture thread can take a moment; keep it off the async runtime.
    tauri::async_runtime::spawn_blocking(move || drop(stopped))
        .await
        .map_err(|e| e.to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowView {
    /// The window handle, as text: valid while the window is open.
    id: String,
    title: String,
    /// The app's name ("Google Chrome").
    app: String,
    exe: String,
    width: u32,
    height: u32,
    minimized: bool,
    /// It looks like a game's window (`games`): the Studio lists it under Game.
    game: bool,
}

/// Windows that can be shared, apps' names included.
#[tauri::command]
pub async fn list_windows() -> Result<Vec<WindowView>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let procs = aw_capture::processes::snapshot().map_err(|e| format!("{e:#}"))?;
        let known = crate::games::known_to_windows();
        Ok(aw_capture::capture::windows(std::process::id())
            .into_iter()
            .map(|w| {
                let exe = aw_capture::processes::exe_name(&procs, w.pid);
                let path = aw_capture::processes::exe_path(w.pid);
                WindowView {
                    game: crate::games::is_game(&exe, path.as_deref(), &known),
                    id: w.handle.to_string(),
                    app: aw_capture::processes::display_name(w.pid, &exe),
                    title: w.title,
                    exe,
                    width: w.width,
                    height: w.height,
                    minimized: w.minimized,
                }
            })
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Remembers the quality preset.
#[tauri::command]
pub fn set_host_preset(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    preset: String,
) -> Result<(), String> {
    let Some(found) = find_preset(&settings, &preset) else {
        return Err(format!("unknown quality preset '{preset}'"));
    };
    settings.set(HOST_PRESET, &preset);
    state.shared.use_preset(found);
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomPreset {
    max_height: u32,
    fps: u32,
    bitrate_kbps: u32,
}

/// Saves the Custom preset and chooses it. Returns it as `list_presets` lists it.
#[tauri::command]
pub fn save_custom_preset(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    custom: CustomPreset,
) -> Result<Preset, String> {
    presets::check_custom(custom.max_height, custom.fps, custom.bitrate_kbps)?;
    let profile = EncoderProfile {
        name: presets::CUSTOM_PROFILE.into(),
        max_height: custom.max_height,
        fps: custom.fps,
        bitrate_kbps: custom.bitrate_kbps,
    };
    settings.save_encoder_profile(&profile);
    settings.set(HOST_PRESET, presets::CUSTOM_ID);
    let preset = presets::custom(&profile);
    state.shared.use_preset(preset.clone());
    Ok(preset)
}

/// The H.264 encoders to choose from: Automatic first (saying what it uses now), each
/// hardware encoder with its graphics card, then software on the processor.
#[tauri::command]
pub async fn list_encoders() -> Result<Vec<EncoderOption>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        // Listing Media Foundation's encoders needs it (and COM) on this thread.
        let _mf = aw_encode::mf::MediaFoundation::start().map_err(|e| format!("{e:#}"))?;
        Ok(video::encoder_options())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewInfo {
    #[serde(flatten)]
    pub video: VideoInfo,
    pub preset: Preset,
}

/// What runs while the program is sent to servers: one sender for each, and the one
/// mix they all get.
struct OutputRun {
    /// The channel they send.
    channel: u32,
    senders: Vec<Sender>,
    _audio: Option<OutputAudio>,
}

/// One place the program is sent to.
struct Sender {
    /// Which of the places in Settings › Studio › Connections it is.
    id: String,
    /// None: it could not be started at all, and `refused` says why.
    output: Option<Arc<Output>>,
    refused: Option<OutputStatus>,
}

/// How sending to one place goes.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetStatus {
    id: String,
    #[serde(flatten)]
    status: OutputStatus,
}

impl Sender {
    fn status(&self) -> Option<TargetStatus> {
        let status = match &self.output {
            Some(output) => output.status(),
            None => self.refused.clone()?,
        };
        Some(TargetStatus {
            id: self.id.clone(),
            status,
        })
    }
}

/// Takes the outputs off the pipelines; dropping what comes back ends each on its
/// server (WHIP's DELETE, RTMP's deleteStream, SRT's shutdown).
fn take_output(shared: &HostShared) -> Option<OutputRun> {
    shared.outlet.set_outputs(0, Vec::new());
    shared.output.lock().unwrap().take()
}

/// How a stream is sent to an address: by the way it starts. `srt://` is SRT, `http://`
/// and `https://` are WHIP, anything else is taken for RTMP (`rtmp://`, `rtmps://`).
fn protocol_of(url: &str) -> Protocol {
    let url = url.trim().to_ascii_lowercase();
    if url.starts_with("srt") {
        Protocol::Srt
    } else if url.starts_with("http://") || url.starts_with("https://") {
        Protocol::Whip
    } else {
        Protocol::Rtmp
    }
}

/// Whether a stream is being sent anywhere.
pub fn sending(state: &HostState) -> bool {
    state.shared.output.lock().unwrap().is_some()
}

/// Where one place's stream goes, worked out when the stream starts.
enum Plan {
    /// A server of the user's own: its address from the settings, with its saved key (as
    /// the stream key; SRT: as the passphrase; WHIP: as the token).
    Custom { url: String, secret: Option<String> },
    /// A service: its address and stream key are asked of it, as the signed-in account.
    Service(aw_services::Service),
    /// Nothing can be sent there; why.
    Not(String),
}

fn output_config(url: &str, secret: Option<String>) -> OutputConfig {
    let url = url.trim().to_string();
    match protocol_of(&url) {
        Protocol::Whip => OutputConfig::Whip(WhipConfig { url, token: secret }),
        Protocol::Rtmp => OutputConfig::Rtmp(RtmpConfig {
            url,
            key: secret.unwrap_or_default(),
        }),
        Protocol::Srt => OutputConfig::Srt(SrtConfig {
            url,
            stream_id: None,
            passphrase: secret,
        }),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputRequest {
    /// The channel to send; None: the one the Studio shows.
    #[serde(default)]
    channel: Option<u32>,
    /// The ids of the places to send to, as Settings › Studio › Connections has them.
    targets: Vec<String>,
}

/// Starts sending the stream to every one of the servers named (the preview must be
/// running), in place of any outputs already running. The picture is encoded once and
/// each server gets the same packets; each connection is retried, or refused, on its
/// own. A server whose address cannot be used at all is reported as failed while the
/// others carry on; if none can be started, that is the error.
#[tauri::command]
pub async fn start_outputs(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    services: State<'_, crate::services::Services>,
    request: OutputRequest,
) -> Result<Vec<TargetStatus>, String> {
    let OutputRequest { channel, targets } = request;
    if targets.is_empty() {
        return Err("Switch a service on in Settings › Studio › Connections first.".into());
    }
    if targets.len() > crate::program::MAX_LIVE {
        return Err(format!(
            "The Studio sends to {} places at once at most.",
            crate::program::MAX_LIVE
        ));
    }
    // The channel the Studio shows, unless the page named one.
    let channel = channel
        .or_else(|| {
            state
                .shared
                .preview
                .lock()
                .unwrap()
                .as_ref()
                .map(|p| p.channel)
        })
        .ok_or("Choose a channel to send first.")?;
    let keyframe = state
        .shared
        .channels
        .lock()
        .unwrap()
        .iter()
        .find(|s| s.config.id == channel)
        .map(|s| s.keyframe())
        .ok_or("There is no such channel.")?;
    let plans: Vec<(String, Plan)> = targets
        .into_iter()
        .map(|id| {
            let plan = match crate::program::target(&id) {
                None => Plan::Not("That place is no longer in the settings.".into()),
                Some(t) if t.kind == "custom" => {
                    if t.url.trim().is_empty() {
                        Plan::Not("It has no server address.".into())
                    } else {
                        Plan::Custom {
                            url: t.url,
                            secret: settings
                                .get_sealed::<String>(&crate::program::service_key(&id))
                                .filter(|k| !k.is_empty()),
                        }
                    }
                }
                Some(t) => match aw_services::Service::from_id(&t.kind) {
                    Some(service) => Plan::Service(service),
                    None => Plan::Not("That kind of place is not known.".into()),
                },
            };
            (id, plan)
        })
        .collect();
    let hub = services.hub.clone();
    let shared = state.shared.clone();
    let old = take_output(&shared);
    let statuses = tauri::async_runtime::spawn_blocking(move || {
        drop(old);
        let refused = |id: String, protocol: Protocol, server: String, reason: String| Sender {
            id,
            output: None,
            refused: Some(OutputStatus {
                state: OutputState::Failed { reason },
                protocol,
                server,
                frames_sent: 0,
                frames_dropped: 0,
                keyframe_requests: 0,
                kbps: 0,
                fps: 0.0,
            }),
        };
        let senders: Vec<Sender> = plans
            .into_iter()
            .map(|(id, plan)| {
                // A place that cannot be sent to is said for that one; the others go on.
                let (url, secret) = match plan {
                    Plan::Custom { url, secret } => (url, secret),
                    Plan::Service(service) => match hub.ingest(service) {
                        Ok((url, key)) => (url, Some(key)),
                        Err(e) => {
                            return refused(id, Protocol::Rtmp, service.name().into(), format!("{e:#}"));
                        }
                    },
                    Plan::Not(why) => return refused(id, Protocol::Rtmp, String::new(), why),
                };
                let config = output_config(&url, secret);
                let protocol = config.protocol();
                match Output::start(config, keyframe.clone()) {
                    Ok(output) => Sender {
                        id,
                        output: Some(Arc::new(output)),
                        refused: None,
                    },
                    Err(e) => refused(id, protocol, server_name(&url), format!("{e:#}")),
                }
            })
            .collect();
        // Chat and events are read while a stream is sent, Studio window open or not.
        hub.start();
        let outputs: Vec<Arc<Output>> = senders.iter().filter_map(|s| s.output.clone()).collect();
        if outputs.is_empty() {
            let why: Vec<String> = senders
                .iter()
                .filter_map(|s| match &s.refused.as_ref()?.state {
                    OutputState::Failed { reason } => Some(reason.clone()),
                    _ => None,
                })
                .collect();
            return Err(why.join(" "));
        }
        // Every service gets the Studio's streaming track.
        let mix = crate::studio_audio::get().stream_mix.clone();
        let audio = OutputAudio::start(mix, outputs.clone()).map_err(|e| format!("{e:#}"))?;
        shared.outlet.set_outputs(channel, outputs);
        let statuses = senders.iter().filter_map(Sender::status).collect();
        *shared.output.lock().unwrap() = Some(OutputRun {
            channel,
            senders,
            _audio: Some(audio),
        });
        Ok::<_, String>(statuses)
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(statuses)
}

/// A server's name for people, from its address: the host, without what follows it
/// (a path can hold a key).
fn server_name(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let host = rest.split(['/', '?']).next().unwrap_or("");
    host.rsplit_once('@').map_or(host, |(_, h)| h).to_string()
}

/// Stops sending to the server.
#[tauri::command]
pub async fn stop_output(state: State<'_, HostState>) -> Result<(), String> {
    let output = take_output(&state.shared);
    tauri::async_runtime::spawn_blocking(move || drop(output))
        .await
        .map_err(|e| e.to_string())
}

/// How sending goes to each place, while it runs; empty when nothing is sent.
#[tauri::command]
pub fn output_status(state: State<'_, HostState>) -> Vec<TargetStatus> {
    state
        .shared
        .output
        .lock()
        .unwrap()
        .as_ref()
        .map(|o| o.senders.iter().filter_map(Sender::status).collect())
        .unwrap_or_default()
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct LiveInfo {
    /// For people: `K7Q-4MZ`.
    code: String,
    /// Also carries the address, for networks where discovery does not work.
    link: String,
    address: String,
    /// Viewers on the LAN can find the stream by code. False if the announcement failed.
    announced: bool,
    announce_error: Option<String>,
    internet: InternetView,
    /// The code registered on a rendezvous server, while viewers on the internet are let in.
    rendezvous: Option<RendezvousView>,
    /// Seconds since the stream moved to a new address (this PC's network changed).
    moved_seconds_ago: Option<u64>,
}

/// The code on the rendezvous server, as the page gets it.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RendezvousView {
    server: String,
    /// "connecting", "registered" or "trouble".
    state: &'static str,
    message: Option<String>,
}

fn rendezvous_view(node: &Node) -> Option<RendezvousView> {
    let (server, status) = node.rendezvous()?;
    let (state, message) = match status {
        RendezvousStatus::Connecting => ("connecting", None),
        RendezvousStatus::Registered => ("registered", None),
        RendezvousStatus::Trouble(m) => ("trouble", Some(m)),
    };
    Some(RendezvousView {
        server,
        state,
        message,
    })
}

/// Whether people on other networks can get in, for Settings → System → Network.
#[derive(Serialize, Clone)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum InternetView {
    Off,
    Opening,
    /// The router forwards our ports: `link` works from anywhere.
    Open {
        link: String,
        address: String,
        /// How: "UPnP on FRITZ!Box 7590", "NAT-PMP".
        how: String,
    },
    /// The internet provider (or a second router) shares one address among many.
    Shared {
        router_ip: String,
        public_ip: Option<String>,
    },
    /// The router did not forward; forwarding by hand would make `link` work.
    NotForwarded {
        link: String,
        public_ip: String,
        local_ip: String,
        signal_port: u16,
        media_port: u16,
        reason: String,
    },
    Offline {
        reason: String,
    },
}

fn internet_view(node: &Node) -> InternetView {
    match node.internet() {
        // Let in through the rendezvous server only, with port forwarding off.
        InternetStatus::Off if node.internet_on() => InternetView::Opening,
        InternetStatus::Off => InternetView::Off,
        InternetStatus::Opening => InternetView::Opening,
        InternetStatus::Done(Verdict::Open { signal, method, .. }) => InternetView::Open {
            link: aw_transport::code::link(&node.code, signal),
            address: signal.to_string(),
            how: match method {
                Method::Upnp { router } => format!("UPnP on {router}"),
                Method::Pcp => "PCP".into(),
                Method::NatPmp => "NAT-PMP".into(),
            },
        },
        InternetStatus::Done(Verdict::Shared {
            router_ip,
            public_ip,
        }) => InternetView::Shared {
            router_ip: router_ip.to_string(),
            public_ip: public_ip.map(|ip| ip.to_string()),
        },
        InternetStatus::Done(Verdict::NotForwarded {
            public_ip,
            local_ip,
            reason,
        }) => InternetView::NotForwarded {
            link: aw_transport::code::link(
                &node.code,
                std::net::SocketAddr::new(public_ip, node.address().port()),
            ),
            public_ip: public_ip.to_string(),
            local_ip: local_ip.to_string(),
            signal_port: node.address().port(),
            media_port: node.media_port(),
            reason,
        },
        InternetStatus::Done(Verdict::Offline { reason }) => InternetView::Offline { reason },
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveStatus {
    #[serde(flatten)]
    info: LiveInfo,
    /// Everyone who gets a stream straight from this PC: viewers of its channels, and of
    /// channels it passes on for others (`channel` from `RELAY_KEY_BASE`).
    viewers: Vec<ViewerStatus>,
    live: bool,
    /// This PC's node ID: members' relays name it as the streamer of its channels.
    node: String,
}

fn live_info(node: &Node) -> LiveInfo {
    LiveInfo {
        code: node.code.to_string(),
        link: node.link(),
        address: node.address().to_string(),
        announced: node.advertise_error.is_none(),
        announce_error: node.advertise_error.clone(),
        internet: internet_view(node),
        rendezvous: rendezvous_view(node),
        moved_seconds_ago: node.moved_ago().map(|d| d.as_secs()),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RendezvousCheck {
    /// For people: `rdv.example.com`.
    server: String,
    reachable: bool,
    message: String,
}

/// The rendezvous server, as set.
#[tauri::command]
pub fn rendezvous_server(settings: State<'_, Settings>) -> Option<String> {
    rendezvous_url(&settings)
}

/// Sets the rendezvous server (None: none) and checks that it answers. The node uses it
/// at once.
#[tauri::command]
pub async fn set_rendezvous_server(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    url: Option<String>,
) -> Result<Option<RendezvousCheck>, String> {
    let url = url
        .map(|u| u.trim().trim_end_matches('/').to_string())
        .filter(|u| !u.is_empty());
    let check = match &url {
        None => None,
        Some(url) => {
            check_rendezvous_url(url)?;
            let rendezvous = Rendezvous::new(url).map_err(|e| format!("{e:#}"))?;
            Some(
                tauri::async_runtime::spawn_blocking(move || {
                    let server = rendezvous.display();
                    match rendezvous.health(std::time::Duration::from_secs(4)) {
                        Ok(_) => RendezvousCheck {
                            server,
                            reachable: true,
                            message: "It answers.".into(),
                        },
                        Err(e) => RendezvousCheck {
                            server,
                            reachable: false,
                            message: format!(
                                "It did not answer ({e}). Saved anyway; check the address."
                            ),
                        },
                    }
                })
                .await
                .map_err(|e| e.to_string())?,
            )
        }
    };
    settings.set(NET_RENDEZVOUS, &url);
    state.shared.node.set_rendezvous(url);
    Ok(check)
}

/// A rendezvous server's address, as the page gives it, before it is asked anything:
/// `https://` or `http://` only, with no name and password in it and no query or
/// fragment, so the app is not sent to make requests it never would on its own.
fn check_rendezvous_url(url: &str) -> Result<(), String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or("A rendezvous server's address starts with https:// (or http:// for testing).")?;
    let authority = rest.split('/').next().unwrap_or_default();
    if authority.is_empty() {
        return Err("The rendezvous server's address has no host name.".into());
    }
    if authority.contains('@') {
        return Err("A rendezvous server's address holds no name or password.".into());
    }
    if url.contains(['?', '#']) {
        return Err(
            "A rendezvous server's address is just the server, with no ? or # part.".into(),
        );
    }
    Ok(())
}

/// Lets people on other networks reach this PC, or stops it: the router is asked to
/// forward the node's ports (or to stop) and the node registers with the rendezvous
/// server, live or not, so friends can reach it between streams too. Remembered.
#[tauri::command]
pub async fn set_internet(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    on: bool,
) -> Result<InternetView, String> {
    settings.set(LIVE_INTERNET, &on);
    let shared = state.shared.clone();
    // Turning it off waits for the router to drop the forwards.
    tauri::async_runtime::spawn_blocking(move || {
        shared.node.set_internet(on);
        internet_view(&shared.node)
    })
    .await
    .map_err(|e| e.to_string())
}

/// Offers the available channels to the group. Their pictures start when someone
/// watches them.
#[tauri::command]
pub async fn go_live(state: State<'_, HostState>) -> Result<LiveInfo, String> {
    let shared = state.shared.clone();
    if !shared.is_live() {
        let generation = shared.generation.fetch_add(1, Ordering::Relaxed) + 1;
        shared.outlet.set(Some(LiveLink {
            generation,
            media: shared.node.media(),
            channels: shared.live_channels.clone(),
            started: Instant::now(),
        }));
        shared.live.store(true, Ordering::Relaxed);
        studio::publish(&shared);
    }
    Ok(live_info(&shared.node))
}

/// Stops offering the channels: their viewers hear they ended. Previews carry on, and so
/// does being reachable from other networks (`set_internet`): the node is always on.
#[tauri::command]
pub async fn end_live(state: State<'_, HostState>) -> Result<(), String> {
    let shared = state.shared.clone();
    shared.live.store(false, Ordering::Relaxed);
    shared.outlet.set(None);
    studio::publish(&shared);
    Ok(())
}

/// The node's code, link and internet status, and who gets what from this PC. Always
/// there: this PC is a node whether or not it is live.
#[tauri::command]
pub fn live_status(state: State<'_, HostState>) -> Option<LiveStatus> {
    let node = &state.shared.node;
    Some(LiveStatus {
        info: live_info(node),
        viewers: node.viewers(),
        live: state.shared.is_live(),
        node: node.id().to_string(),
    })
}

/// Moves the node when this PC's address changes and remakes the router's forwards after
/// sleep, so viewers rejoin at once (they are told) into their seats.
fn follow_network(shared: &Arc<HostShared>) {
    let events = aw_transport::netwatch::NetWatch::global().subscribe();
    let shared = shared.clone();
    let _ = std::thread::Builder::new()
        .name("host network".into())
        .spawn(move || {
            use aw_transport::netwatch::NetEvent;
            for event in events {
                eprintln!("host: {event:?}");
                let node = &shared.node;
                match event {
                    NetEvent::AddressChanged { to, .. } | NetEvent::Back(to) => {
                        crate::notice::network(true);
                        if let Err(e) = node.rebind(to) {
                            eprintln!("host: moving the node to {to}: {e:#}");
                        }
                    }
                    NetEvent::Woke(_) => node.woke(),
                    NetEvent::Lost => crate::notice::network(false),
                }
            }
        });
}

pub(crate) fn start_audio(shared: &Arc<HostShared>) -> Result<Vec<(i64, AudioTrack)>> {
    let tracks: Vec<Arc<Track>> = shared.tracks.lock().unwrap().clone();
    tracks
        .iter()
        .map(|track| Ok((track.id(), start_track(shared, track)?)))
        .collect()
}

/// Starts one track's capture thread. Its levels and notes go to the page.
fn start_track(shared: &Arc<HostShared>, track: &Arc<Track>) -> Result<AudioTrack> {
    let id = track.id();
    let name = track.config.lock().unwrap().name.clone();
    let own_pid = std::process::id();
    let resolver = track.clone();
    let reporter = track.clone();
    let ui = shared.clone();
    AudioTrack::start(
        &name,
        move || tracks::resolve(&resolver.config.lock().unwrap(), own_pid),
        track.controls.clone(),
        shared.outlet.clone(),
        move |event| {
            let note = match event {
                TrackEvent::Level(l) => {
                    ui.send_ui(json!({ "type": "level", "track": id, "peakDb": l.peak_db, "rmsDb": l.rms_db }));
                    return;
                }
                TrackEvent::Capturing => None,
                TrackEvent::Waiting(why) => Some(Note::Waiting(why)),
                TrackEvent::Failed(error) => {
                    eprintln!("audio track {id}: {error}");
                    Some(Note::Failed(tracks::failure_note(&error)))
                }
            };
            reporter.available.store(note.is_none(), Ordering::Relaxed);
            *reporter.note.lock().unwrap() = note.clone();
            ui.publish();
            ui.send_ui(json!({ "type": "trackNote", "track": id, "note": note }));
        },
    )
}

pub(crate) fn epoch_ms(t: SystemTime) -> f64 {
    t.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        * 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rendezvous_addresses_are_checked_before_use() {
        assert!(check_rendezvous_url("https://rdv.example.com").is_ok());
        assert!(check_rendezvous_url("http://127.0.0.1:47900/anchor").is_ok());
        assert!(check_rendezvous_url("rdv.example.com").is_err());
        assert!(check_rendezvous_url("ftp://rdv.example.com").is_err());
        assert!(check_rendezvous_url("https://user:secret@rdv.example.com").is_err());
        assert!(check_rendezvous_url("https://rdv.example.com/?probe=1").is_err());
        assert!(check_rendezvous_url("https://rdv.example.com#x").is_err());
        assert!(check_rendezvous_url("https://").is_err());
    }
}

/// Shares this PC's channels with one voice channel or call only (`<group>/<channel>`
/// or the call's room: only who is in it may watch), or with no one in particular (None).
#[tauri::command]
pub fn set_share_scope(state: State<'_, HostState>, group: Option<String>) {
    *state.shared.share_scope.lock().unwrap() = group;
    state.shared.publish();
}
