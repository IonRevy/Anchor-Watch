//! Watching: the group as this PC sees it, the channels its members offer with their
//! thumbnails, watching channels side by side, the rewind controls.
//!
//! Each watched channel is a subscription: a `ChannelWatch` (which gets the channel from
//! its streamer or from a member passing it on, and passes it on in turn), and a
//! `Playback` that sends the page its frames in the format of `pipeline::frame`, over a
//! Channel the page gives (the main window's tile, or a POP window). Every channel is
//! also recorded in the rewind cache (unless asked not to be, as a face cam is), each in
//! a session of its own, so any of them can be rewound and clipped. One is the focused
//! one, which commands that name no channel act on. Others play
//! live. A dropped connection is rejoined automatically; the page hears about it through
//! `reconnecting` and `connected` events, and the cache marks the gap.

use std::collections::{BTreeMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use aw_cache::{Cache, Limits, Record, SessionInfo};
use aw_proto::StreamState;
use aw_transport::node::{ChannelWatch, MemberView, Node, WatchRequest};
use aw_transport::signal::SignalError;
use aw_transport::viewer::{EndReason, WatchEvent};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::ipc::{Channel, InvokeResponseBody, Response};
use tauri::{AppHandle, Manager, State};

use crate::host::HostState;
use crate::pipeline::frame;
use crate::playback::{Playback, PlaybackView};

/// How far back a viewer can rewind, in minutes.
const REWIND_MINUTES: u32 = 30;
/// How many channels can be watched at once.
pub const MAX_WATCHED: usize = 6;

#[derive(Default)]
pub struct WatchState {
    subs: Mutex<Subs>,
    next_sub: AtomicU64,
    /// The channel rewind and clips act on.
    focused: Mutex<Option<u64>>,
    cache: Mutex<Option<CacheSlot>>,
    /// Thumbnails fetched, by member and channel, with their version.
    thumbs: Mutex<BTreeMap<(String, u32), Thumbnail>>,
}

/// A thumbnail's version and JPEG.
type Thumbnail = (u32, Arc<Vec<u8>>);

/// The subscriptions, with the channels being joined right now (`pending`, by streamer
/// and channel) kept under the same lock, so two joins of one channel, or one too many,
/// cannot both pass the checks while neither is in the map yet. `focus_pending` is set
/// while one of them is to become the focused channel, so two first joins at once do
/// not both start recording.
#[derive(Default)]
struct Subs {
    live: BTreeMap<u64, Watching>,
    pending: HashSet<(String, u32)>,
    focus_pending: bool,
}

impl Deref for Subs {
    type Target = BTreeMap<u64, Watching>;
    fn deref(&self) -> &Self::Target {
        &self.live
    }
}

impl DerefMut for Subs {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.live
    }
}

/// A channel's place among the subscriptions while it is being joined, and its claim on
/// focus if it is to be the focused one. Dropped on any early return, so a failed join
/// frees the place and the claim.
struct Reservation<'a> {
    state: &'a WatchState,
    key: (String, u32),
    focus: bool,
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let mut subs = self.state.subs.lock().unwrap();
        subs.pending.remove(&self.key);
        if self.focus {
            subs.focus_pending = false;
        }
    }
}

/// Where a subscription's frames go: the page channel can change (popped out into a POP
/// window, and back).
#[derive(Clone)]
struct Outlet {
    media: Arc<Mutex<Channel<InvokeResponseBody>>>,
    playback: Arc<Mutex<Arc<Playback>>>,
}

impl Outlet {
    fn playback(&self) -> Arc<Playback> {
        self.playback.lock().unwrap().clone()
    }
}

/// A channel being watched. Fields drop in order: the connection first, so no frame
/// arrives after playback has stopped.
struct Watching {
    watch: ChannelWatch,
    outlet: Outlet,
    events: Channel<Value>,
    streamer: String,
    channel: u32,
    /// The channel's state as last told since the join, if it changed (a channel nobody
    /// watched has no picture size until its first viewer is in).
    state: Arc<Mutex<Option<StreamState>>>,
}

/// The rewind cache, opened on first use.
struct CacheSlot {
    cache: Result<Arc<Cache>, String>,
    /// A folder for this run only, deleted on exit: a second window, or no app data
    /// folder.
    temporary: Option<PathBuf>,
}

impl WatchState {
    pub fn shut_down(&self) {
        let subs = std::mem::take(&mut *self.subs.lock().unwrap());
        drop(subs);
        if let Some(slot) = self.cache.lock().unwrap().take() {
            drop(slot.cache);
            if let Some(dir) = slot.temporary {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    /// The rewind cache, opened on first use. None if it cannot be used: watching still
    /// works, live only.
    fn cache(&self) -> Option<Arc<Cache>> {
        let mut slot = self.cache.lock().unwrap();
        let slot = slot.get_or_insert_with(open_cache);
        slot.cache.as_ref().ok().cloned()
    }

    /// Deletes what the rewind cache holds (cleaning up, `cleanup.rs`) and gives the
    /// bytes that went. None while a channel is watched or joined: it is in use. The
    /// cache is closed for it, and opened again by the next channel watched.
    pub fn clear_rewind(&self) -> Option<u64> {
        // Both held until the files are gone: no channel is joined meanwhile.
        let subs = self.subs.lock().unwrap();
        if !subs.live.is_empty() || !subs.pending.is_empty() {
            return None;
        }
        let mut slot = self.cache.lock().unwrap();
        let mut bytes = 0;
        if let Some(open) = slot.take() {
            drop(open.cache);
            if let Some(dir) = open.temporary {
                bytes += crate::cleanup::empty_cache(&dir).unwrap_or(0);
                let _ = std::fs::remove_dir(dir);
            }
        }
        // Another copy of the app may have the folder open: then it is that copy's.
        Some(bytes + rewind_dir().and_then(|dir| crate::cleanup::empty_cache(&dir)).unwrap_or(0))
    }

    /// The cache and session a channel is recorded in, for clips; None: the focused one's.
    pub fn recording(&self, sub: Option<u64>) -> Option<(Arc<Cache>, i64)> {
        self.playback(sub).and_then(|p| p.recording())
    }

    /// A subscription's playback; None: the focused one's.
    fn playback(&self, sub: Option<u64>) -> Option<Arc<Playback>> {
        let sub = sub.or(*self.focused.lock().unwrap())?;
        self.subs
            .lock()
            .unwrap()
            .get(&sub)
            .map(|w| w.outlet.playback())
    }
}

/// `%LOCALAPPDATA%\Anchor Watch\cache`, or `AW_DATA_DIR\cache`.
fn rewind_dir() -> Option<PathBuf> {
    match crate::dev_var("AW_DATA_DIR") {
        Some(dir) => Some(PathBuf::from(dir).join("cache")),
        None => crate::folders::local().ok().map(|d| d.join("cache")),
    }
}

/// The rewind cache's folder ([`rewind_dir`]). A second Anchor Watch window (the folder
/// is in use) and a missing app data folder get a temporary folder instead.
fn open_cache() -> CacheSlot {
    let limits = rewind_limits();
    if let Some(dir) = rewind_dir() {
        match Cache::open(&dir, limits) {
            Ok(opened) => {
                println!("rewind cache: {}", dir.display());
                if let Some(why) = opened.wiped {
                    eprintln!("rewind cache: started empty ({why})");
                }
                return CacheSlot {
                    cache: Ok(opened.cache),
                    temporary: None,
                };
            }
            Err(e) => eprintln!("rewind cache: {e:#}; using a temporary one"),
        }
    }
    let dir = std::env::temp_dir().join(format!("anchor-watch-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cache = Cache::open(&dir, limits).map(|o| o.cache).map_err(|e| {
        eprintln!("rewind cache: {e:#}; watching without rewind");
        format!("{e:#}")
    });
    CacheSlot {
        cache,
        temporary: Some(dir),
    }
}

/// The time limit, and a disk limit (2 GB) that at the Quality preset's 18 Mbit/s holds
/// about half of it: there the disk limit is the one that counts.
fn rewind_limits() -> Limits {
    Limits {
        max_ms: REWIND_MINUTES as f64 * 60_000.0,
        max_bytes: 2 << 30,
    }
}

/// The group as this PC sees it: every member, online or away, with what it offers.
#[tauri::command]
pub fn group(host: State<'_, HostState>) -> Vec<MemberView> {
    host.node().members()
}

/// A member's channel thumbnail (JPEG bytes), fetched once per version.
#[tauri::command]
pub async fn channel_thumbnail(
    app: AppHandle,
    member: String,
    channel: u32,
    version: u32,
) -> Result<Response, String> {
    let cached = {
        let state = app.state::<WatchState>();
        let thumbs = state.thumbs.lock().unwrap();
        thumbs
            .get(&(member.clone(), channel))
            .filter(|(v, _)| *v >= version)
            .map(|(_, bytes)| bytes.clone())
    };
    if let Some(bytes) = cached {
        return Ok(Response::new(bytes.to_vec()));
    }
    let bytes = tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        let member = member.clone();
        move || {
            app.state::<HostState>()
                .node()
                .fetch_thumbnail(&member, channel)
                .map_err(|e| e.to_string())
        }
    })
    .await
    .map_err(|e| e.to_string())??;
    let bytes = Arc::new(bytes);
    app.state::<WatchState>()
        .thumbs
        .lock()
        .unwrap()
        .insert((member, channel), (version, bytes.clone()));
    Ok(Response::new(bytes.to_vec()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchChannel {
    streamer: String,
    channel: u32,
    /// Kept in the rewind cache, for rewinding and clips. A face cam is not.
    #[serde(default = "yes")]
    record: bool,
    /// Straight from the streamer, never by way of another viewer: for a game share,
    /// where every hop is time between a press and what it does.
    #[serde(default)]
    dedicated: bool,
}

fn yes() -> bool {
    true
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchInfo {
    /// The subscription: the other watch commands take it.
    sub: u64,
    streamer: String,
    channel: u32,
    state: StreamState,
    /// The node it comes from (the streamer, or a member passing it on).
    parent: String,
    /// The streamer runs on this PC: its Desktop track would pick up our playback.
    same_machine: bool,
    /// How far apart the two clocks were measured to be, for the delay figure.
    clock_uncertainty_ms: f64,
    /// Rewind and clips act on this one.
    focused: bool,
}

/// Starts watching a channel, next to any others. Frames go to `media`; connected,
/// state changes, reconnecting and the end go to `events` as JSON.
fn start_watching(
    app: &AppHandle,
    request: WatchChannel,
    media: Channel<InvokeResponseBody>,
    events: Channel<Value>,
) -> Result<WatchInfo, String> {
    let state = app.state::<WatchState>();
    let host = app.state::<HostState>();
    let node = host.node();
    let key = (request.streamer.clone(), request.channel);
    let focus = {
        let mut subs = state.subs.lock().unwrap();
        if subs.len() + subs.pending.len() >= MAX_WATCHED {
            return Err(format!(
                "You can watch up to {MAX_WATCHED} channels at once."
            ));
        }
        if subs.pending.contains(&key)
            || subs
                .values()
                .any(|w| w.streamer == key.0 && w.channel == key.1)
        {
            return Err("You are watching that channel already.".into());
        }
        subs.pending.insert(key.clone());
        // The first channel watched is the focused one. Decided here, under the same
        // lock, so two first joins at once do not both take it: the second sees the
        // first's claim. (`subs` is never taken while `focused` is held, so taking
        // `focused` inside `subs` here cannot deadlock.)
        let focus =
            !subs.focus_pending && subs.live.is_empty() && state.focused.lock().unwrap().is_none();
        if focus {
            subs.focus_pending = true;
        }
        focus
    };
    // Held until the subscription is in the map, or let go if joining fails.
    let mut reservation = Reservation {
        state: &state,
        key,
        focus,
    };
    let sub = state.next_sub.fetch_add(1, Ordering::Relaxed) + 1;
    let media = Arc::new(Mutex::new(media));
    let recording = if request.record {
        state
            .cache()
            .and_then(|cache| begin_recording(&cache, &request.streamer, &node))
    } else {
        None
    };
    let direct = crate::direct::Direct::new(app, sub);
    let playback = Arc::new(new_playback(recording, &media, direct.clone()));
    let outlet = Outlet {
        media,
        playback: Arc::new(Mutex::new(playback.clone())),
    };
    let latest: Arc<Mutex<Option<StreamState>>> = Arc::default();
    let watch = node
        .watch(
            WatchRequest {
                streamer: request.streamer.clone(),
                channel: request.channel,
                dedicated: request.dedicated,
            },
            event_sink(outlet.clone(), events.clone(), latest.clone()),
        )
        .map_err(|e| match e {
            SignalError::Refused(r) => r.message,
            SignalError::Unreachable(e) => format!("Could not get the channel: {e}."),
            SignalError::Protocol(e) => format!("Something went wrong while connecting: {e}."),
        })?;
    playback.set_keyframe_requester(watch.keyframe_requester());
    direct.set_keyframe_requester(watch.keyframe_requester());
    let joined = watch.joined().clone();
    if let Some((cache, id)) = playback.recording() {
        describe_recording(&cache, id, &joined.state);
    }
    let mut info = WatchInfo {
        sub,
        streamer: request.streamer.clone(),
        channel: request.channel,
        state: joined.state.clone(),
        parent: watch.parent(),
        same_machine: joined.same_machine,
        clock_uncertainty_ms: joined.clock.round_trip_ms / 2.0,
        focused: focus,
    };
    {
        let mut subs = state.subs.lock().unwrap();
        subs.pending.remove(&reservation.key);
        if focus {
            // The claim is made good here, under `subs`, so the reservation's drop does
            // not clear a claim a later join has made since.
            subs.focus_pending = false;
            reservation.focus = false;
            let mut focused = state.focused.lock().unwrap();
            if focused.is_none() {
                *focused = Some(sub);
            } else {
                // Focus went to another channel while this one was joining (it was
                // focused by hand).
                info.focused = false;
            }
        }
        subs.insert(
            sub,
            Watching {
                watch,
                outlet,
                events,
                streamer: request.streamer,
                channel: request.channel,
                state: latest,
            },
        );
    }
    drop(reservation);
    Ok(info)
}

fn new_playback(
    recording: Option<(Arc<Cache>, i64)>,
    media: &Arc<Mutex<Channel<InvokeResponseBody>>>,
    direct: Arc<crate::direct::Direct>,
) -> Playback {
    let media = media.clone();
    Playback::start(recording, move |message| {
        // HEVC pictures are decoded and drawn by the app itself (`direct`): the page's
        // player shows none.
        if direct.take(&message) {
            return;
        }
        let _ = media.lock().unwrap().send(InvokeResponseBody::Raw(message));
    })
}

/// Starts recording a channel of `streamer`'s; its name and tracks are added once known.
fn begin_recording(cache: &Arc<Cache>, streamer: &str, node: &Node) -> Option<(Arc<Cache>, i64)> {
    let name = node
        .members()
        .into_iter()
        .find(|m| m.card.id == streamer)
        .map(|m| m.card.name)
        .unwrap_or_default();
    let info = SessionInfo {
        host_name: name,
        code: String::new(),
        tracks: Vec::new(),
    };
    match cache.begin(&info) {
        Ok(session) => Some((cache.clone(), session)),
        Err(e) => {
            eprintln!("rewind cache: {e:#}");
            None
        }
    }
}

fn describe_recording(cache: &Cache, id: i64, state: &StreamState) {
    let info = SessionInfo {
        host_name: state.name.clone(),
        code: String::new(),
        tracks: state.tracks.iter().map(|t| t.name.clone()).collect(),
    };
    if let Err(e) = cache.describe(id, &info) {
        eprintln!("rewind cache: {e:#}");
    }
}

/// A channel's events: media to its playback, the rest to the page.
fn event_sink(
    outlet: Outlet,
    events: Channel<Value>,
    latest: Arc<Mutex<Option<StreamState>>>,
) -> impl FnMut(WatchEvent) + Send + 'static {
    move |event| match event {
        WatchEvent::Video {
            data,
            keyframe,
            captured_ms,
        } => outlet.playback().on_media(Record {
            time_ms: now_ms(),
            captured_ms: captured_ms.unwrap_or(f64::NAN),
            stream: aw_cache::STREAM_VIDEO,
            flags: if keyframe { aw_cache::FLAG_KEYFRAME } else { 0 },
            data,
        }),
        // The page plays up to 8 tracks.
        WatchEvent::Audio {
            track,
            data,
            captured_ms,
            ..
        } if track < 8 => outlet.playback().on_media(Record {
            time_ms: now_ms(),
            captured_ms: captured_ms.unwrap_or(f64::NAN),
            stream: frame::stream_audio(track),
            flags: 0,
            data,
        }),
        WatchEvent::Audio { .. } => {}
        WatchEvent::Connected => {
            let _ = events.send(json!({ "type": "connected" }));
        }
        WatchEvent::State(state) => {
            *latest.lock().unwrap() = Some(state.clone());
            let _ = events.send(json!({ "type": "state", "state": state }));
        }
        WatchEvent::Reconnecting { attempt, retry_in } => {
            outlet.playback().on_disconnected();
            let _ = events.send(json!({
                "type": "reconnecting",
                "attempt": attempt,
                "retryInMs": retry_in.as_millis() as u64,
            }));
        }
        WatchEvent::Ended(reason) => {
            let message = match reason {
                EndReason::HostEnded => json!({ "type": "ended", "reason": "hostEnded" }),
                // The session rejoins after a move itself; it never ends with one.
                EndReason::Lost | EndReason::Moved => {
                    json!({ "type": "ended", "reason": "lost" })
                }
                EndReason::NoPath => json!({ "type": "ended", "reason": "noPath" }),
                EndReason::Refused(message) => {
                    json!({ "type": "ended", "reason": "refused", "message": message })
                }
            };
            let _ = events.send(message);
        }
    }
}

/// Watches a member's channel, next to any already watched.
#[tauri::command]
pub async fn watch_channel(
    app: AppHandle,
    request: WatchChannel,
    media: Channel<InvokeResponseBody>,
    events: Channel<Value>,
) -> Result<WatchInfo, String> {
    tauri::async_runtime::spawn_blocking(move || start_watching(&app, request, media, events))
        .await
        .map_err(|e| e.to_string())?
}

/// Stops watching a channel. If it was focused, the next one is.
#[tauri::command]
pub async fn stop_watching(app: AppHandle, sub: u64) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<WatchState>();
        let watching = state.subs.lock().unwrap().remove(&sub);
        drop(watching);
        let was_focused = *state.focused.lock().unwrap() == Some(sub);
        if was_focused {
            *state.focused.lock().unwrap() = None;
            let next = state.subs.lock().unwrap().keys().next().copied();
            if let Some(next) = next {
                focus(&app, next);
            }
        }
    })
    .await
    .map_err(|e| e.to_string())
}

/// Makes another channel the focused one: what commands that name no channel act on.
/// Every channel is recorded, so nothing else changes.
fn focus(app: &AppHandle, sub: u64) {
    let state = app.state::<WatchState>();
    let previous = state.focused.lock().unwrap().replace(sub);
    if previous == Some(sub) {
        return;
    }
    if let Some(new) = state.subs.lock().unwrap().get(&sub) {
        let _ = new.events.send(json!({ "type": "focused" }));
    }
}

#[tauri::command]
pub fn focus_channel(app: AppHandle, sub: u64) -> Result<(), String> {
    if !app
        .state::<WatchState>()
        .subs
        .lock()
        .unwrap()
        .contains_key(&sub)
    {
        return Err("not watching that".into());
    }
    focus(&app, sub);
    Ok(())
}

/// Sends a channel's frames to another page channel: a POP window takes it, or gives it
/// back. A keyframe is asked for, so the new decoder starts at once.
#[tauri::command]
pub fn retarget_channel(
    state: State<'_, WatchState>,
    sub: u64,
    media: Channel<InvokeResponseBody>,
) -> Result<(), String> {
    let subs = state.subs.lock().unwrap();
    let w = subs.get(&sub).ok_or("not watching that")?;
    *w.outlet.media.lock().unwrap() = media;
    w.watch.request_keyframe();
    Ok(())
}

/// One watched channel as a POP window needs it: whose, which, and its tracks.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchedView {
    sub: u64,
    streamer: String,
    channel: u32,
    state: StreamState,
    same_machine: bool,
}

#[tauri::command]
pub fn watched(state: State<'_, WatchState>, sub: u64) -> Option<WatchedView> {
    let subs = state.subs.lock().unwrap();
    let w = subs.get(&sub)?;
    Some(WatchedView {
        sub,
        streamer: w.streamer.clone(),
        channel: w.channel,
        state: w.state.lock().unwrap().clone().unwrap_or_else(|| w.watch.joined().state.clone()),
        same_machine: w.watch.joined().same_machine,
    })
}

/// Where playback is, and what the rewind cache holds for the focused channel (or
/// `sub`'s).
#[tauri::command]
pub fn playback_state(state: State<'_, WatchState>, sub: Option<u64>) -> Option<PlaybackView> {
    state.playback(sub).map(|p| p.view())
}

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PlaybackControl {
    Pause,
    Play,
    /// Back to the live stream.
    Live,
    /// To a moment, as an arrival time in ms since the Unix epoch.
    Seek {
        position_ms: f64,
    },
    /// Forward or (negative) back from where playback is.
    Skip {
        by_ms: f64,
    },
}

#[tauri::command]
pub fn playback_control(
    state: State<'_, WatchState>,
    control: PlaybackControl,
    sub: Option<u64>,
) -> Result<PlaybackView, String> {
    let playback = state.playback(sub).ok_or("not watching")?;
    Ok(match control {
        PlaybackControl::Pause => playback.pause(),
        PlaybackControl::Play => playback.play(),
        PlaybackControl::Live => playback.go_live(),
        PlaybackControl::Seek { position_ms } => playback.seek(position_ms),
        PlaybackControl::Skip { by_ms } => playback.skip(by_ms),
    })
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
    use super::*;

    #[test]
    fn rewind_limits_hold_half_an_hour_or_two_gigabytes() {
        assert_eq!(rewind_limits().max_ms, 1_800_000.0);
        assert_eq!(rewind_limits().max_bytes, 2 << 30);
        // At the Quality preset (18 Mbit/s), 2 GB holds about 15 of the 30 minutes: the
        // disk cap wins, as intended, but not by much.
        assert!(rewind_limits().max_bytes as f64 > 15.0 * 60.0 * 18e6 / 8.0);
    }

    #[test]
    fn a_dropped_reservation_frees_the_channel_and_the_focus_claim() {
        let state = WatchState::default();
        let key = ("streamer".to_string(), 1);
        {
            let mut subs = state.subs.lock().unwrap();
            subs.pending.insert(key.clone());
            subs.focus_pending = true;
        }
        let reservation = Reservation {
            state: &state,
            key: key.clone(),
            focus: true,
        };
        drop(reservation);
        let subs = state.subs.lock().unwrap();
        assert!(!subs.pending.contains(&key));
        assert!(!subs.focus_pending);
    }

    #[test]
    fn a_made_good_reservation_leaves_a_later_claim_alone() {
        // The second joiner's claim, made after the first's join completed, must survive
        // the first reservation's drop.
        let state = WatchState::default();
        let key = ("streamer".to_string(), 1);
        state.subs.lock().unwrap().focus_pending = true;
        let mut reservation = Reservation {
            state: &state,
            key,
            focus: true,
        };
        // As `start_watching` does once the subscription is in the map.
        {
            let mut subs = state.subs.lock().unwrap();
            subs.focus_pending = false;
            reservation.focus = false;
            subs.focus_pending = true;
        }
        drop(reservation);
        assert!(state.subs.lock().unwrap().focus_pending);
    }
}
