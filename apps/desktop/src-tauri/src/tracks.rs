//! A voice share's audio tracks: what each one captures, and what the page shows of it
//! (Settings › Voice and Video › Video). The Studio's audio sources are its own
//! (`studio_audio`); they find what to capture the same way (`resolve`).
//!
//! A track is the Desktop (everything the PC plays except Anchor Watch), one app (its
//! whole process tree), or a microphone or other input. Windows can leave only one app
//! out of a capture (process loopback excludes one process tree), and for the Desktop
//! that one is always Anchor Watch: the voices and streams it plays would come back to
//! the people watching as an echo. What Anchor Watch plays, its web view plays, and
//! Windows does not count the web view's audio process as part of the app's tree, so the
//! tree left out is the web view's (`own_sound`). Anchor Watch's own sound has a track of
//! its own, which, like a microphone, viewers never hear (they are in the call): it is
//! for clips.
//! Apps are remembered by executable name and found again whenever they start.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use aw_capture::audio::Source;
use aw_capture::processes;
use aw_db::{AudioTrackRow, TrackKind};
use serde::Serialize;
use tauri::State;

use crate::host::HostState;
use crate::pipeline::audio::{Resolved, TrackControls};
use crate::pipeline::video::CaptureChoice;
use crate::settings::Settings;

const PLAYS_KEY: &str = "voice.trackPlays";
const AUTO_KEY: &str = "voice.autoTracks";

/// The tracks' playback for viewers, by track id: "muted", "source" or "always".
static PLAYS: OnceLock<Mutex<BTreeMap<i64, String>>> = OnceLock::new();

fn plays_map() -> &'static Mutex<BTreeMap<i64, String>> {
    PLAYS.get_or_init(Mutex::default)
}

/// Loads what was saved; called once at start.
pub fn init(settings: &Settings) {
    if let Some(saved) = settings.get::<BTreeMap<i64, String>>(PLAYS_KEY) {
        *plays_map().lock().unwrap() = saved;
    }
}

/// Sets a track's playback for viewers: "muted" (still sent, and in clips), "source"
/// (only with its own picture) or "always".
#[tauri::command]
pub fn set_track_plays(
    state: State<'_, HostState>,
    settings: State<'_, Settings>,
    id: i64,
    plays: String,
) -> Result<(), String> {
    if !["muted", "source", "always"].contains(&plays.as_str()) {
        return Err("A track is muted, plays with its picture, or always plays.".into());
    }
    let snapshot = {
        let mut map = plays_map().lock().unwrap();
        map.insert(id, plays);
        map.clone()
    };
    settings.set(PLAYS_KEY, &snapshot);
    state.shared.publish();
    Ok(())
}

/// Whether a track is added for each screen or app as it is shared.
#[tauri::command]
pub fn auto_tracks(settings: State<'_, Settings>) -> bool {
    settings.get::<bool>(AUTO_KEY).unwrap_or(true)
}

#[tauri::command]
pub fn set_auto_tracks(settings: State<'_, Settings>, on: bool) {
    settings.set(AUTO_KEY, &on);
}

const CAPTURE_KEY: &str = "video.capture";

/// How a screen or a window shared in a call (a game share too) is captured. The
/// Studio's sources each have their own choice (`scene::Layer`).
static SHARE_CAPTURE: Mutex<Option<CaptureChoice>> = Mutex::new(None);

pub fn share_capture() -> CaptureChoice {
    SHARE_CAPTURE.lock().unwrap().unwrap_or_default()
}

/// Takes in what the settings say, once, as the app starts.
pub fn init_share_capture(settings: &Settings) {
    *SHARE_CAPTURE.lock().unwrap() = settings.get::<CaptureChoice>(CAPTURE_KEY);
}

#[tauri::command]
pub fn share_capture_choice() -> CaptureChoice {
    share_capture()
}

/// Takes effect for what is shared from now on.
#[tauri::command]
pub fn set_share_capture(settings: State<'_, Settings>, capture: CaptureChoice) {
    settings.set(CAPTURE_KEY, &capture);
    *SHARE_CAPTURE.lock().unwrap() = Some(capture);
}

/// Whether this Windows can leave the yellow border out of a WGC capture when asked
/// (Windows 11 can; Windows 10 always draws it).
#[tauri::command]
pub fn capture_hides_border() -> bool {
    aw_capture::capture::graphics_hides_outline()
}

/// Viewers' players and the frame format take up to 8; six keeps the rail usable.
pub const MAX_TRACKS: usize = 6;
/// Up to 4x, i.e. +12 dB, for a quiet microphone.
pub const MAX_GAIN: f32 = 4.0;

/// One track as the host set it up, and how its capture is doing.
pub struct Track {
    pub config: Mutex<AudioTrackRow>,
    pub controls: Arc<TrackControls>,
    /// Sound is coming in.
    pub available: AtomicBool,
    /// Why not, if it is not.
    pub note: Mutex<Option<Note>>,
}

/// Why a track has no sound.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", content = "message", rename_all = "camelCase")]
pub enum Note {
    /// Nothing to capture yet, e.g. the app is not running.
    Waiting(String),
    /// Capture failed, e.g. the microphone was unplugged. It is tried again.
    Failed(String),
}

/// A track as the page shows it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackView {
    #[serde(flatten)]
    pub config: AudioTrackRow,
    pub available: bool,
    pub note: Option<Note>,
    /// For viewers: "muted" (kept for clips), "source" (with its own picture) or "always".
    pub plays: String,
}

impl Track {
    pub fn new(config: AudioTrackRow, index: usize) -> Self {
        Self {
            controls: Arc::new(TrackControls::new(index, config.send, config.gain)),
            config: Mutex::new(config),
            available: AtomicBool::new(false),
            note: Mutex::new(None),
        }
    }

    pub fn id(&self) -> i64 {
        self.config.lock().unwrap().id
    }

    pub fn view(&self) -> TrackView {
        let config = self.config.lock().unwrap().clone();
        TrackView {
            plays: plays(&config),
            config,
            available: self.available.load(Ordering::Relaxed),
            note: self.note.lock().unwrap().clone(),
        }
    }
}

/// Anchor Watch's own program, as an app track names it.
pub const OWN_EXE: &str = "anchor-watch.exe";

/// A microphone, or Anchor Watch's own sound: heard in the call already, so viewers of a
/// stream never get it. It is sent muted and kept for clips, whatever was chosen.
pub fn clips_only(config: &AudioTrackRow) -> bool {
    match config.kind {
        TrackKind::Input => true,
        TrackKind::App => config
            .target
            .as_deref()
            .is_some_and(|exe| exe.eq_ignore_ascii_case(OWN_EXE)),
        _ => false,
    }
}

/// A track's playback for viewers: "muted" (kept for clips), "source" (with its own
/// picture) or "always", as the host chose; always "muted" for a clips-only track.
pub fn plays(config: &AudioTrackRow) -> String {
    if clips_only(config) {
        "muted".into()
    } else {
        plays_map()
            .lock()
            .unwrap()
            .get(&config.id)
            .cloned()
            .unwrap_or_else(|| "source".into())
    }
}

/// The process tree that plays Anchor Watch's sound (voices, watched streams, sound
/// bites): its web view's, or the app's own until the web view is up.
fn own_sound(procs: Option<&[processes::ProcessInfo]>, own_pid: u32) -> u32 {
    procs.map_or(own_pid, |procs| processes::sound_root(procs, own_pid))
}

/// What `config` captures right now. `own_pid` is Anchor Watch, which the Desktop always
/// leaves out, so nothing the app plays (voices, watched streams) echoes into the stream.
pub fn resolve(config: &AudioTrackRow, own_pid: u32) -> Resolved {
    let capture = |source| Resolved {
        source: Some(source),
        waiting: None,
    };
    let wait = |why: String| Resolved {
        source: None,
        waiting: Some(why),
    };
    match config.kind {
        TrackKind::Desktop => {
            let procs = processes::snapshot().ok();
            capture(Source::ExcludeTree(own_sound(procs.as_deref(), own_pid)))
        }
        TrackKind::App => {
            let Some(exe) = config.target.as_deref() else {
                return wait("Choose an app for this track.".into());
            };
            let procs = processes::snapshot().ok();
            let running = if exe.eq_ignore_ascii_case(OWN_EXE) {
                Some(own_sound(procs.as_deref(), own_pid))
            } else {
                // An app that plays through a web view of its own is captured there.
                procs.as_deref().and_then(|procs| {
                    processes::find_app(procs, exe).map(|app| processes::sound_root(procs, app))
                })
            };
            match running {
                // A program that sends its own sound (a plugin says where) is read there.
                Some(_) if let Some(pipe) = crate::plugins::audio_pipe(exe) => capture(Source::Pipe(pipe)),
                Some(root) => capture(Source::IncludeTree(root)),
                None => wait(format!(
                    "{} isn't running. The track picks it up when it starts.",
                    processes::exe_stem(exe)
                )),
            }
        }
        TrackKind::Input => capture(match &config.target {
            Some(id) => Source::Input(id.clone()),
            None => Source::DefaultMicrophone,
        }),
    }
}

/// A failure in words for the page.
pub fn failure_note(error: &str) -> String {
    let lower = error.to_lowercase();
    if lower.contains("no microphone") {
        "No microphone found.".into()
    } else if lower.contains("not connected") || lower.contains("not found") {
        "This input isn't connected.".into()
    } else {
        "Not available right now. Trying again…".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(kind: TrackKind, target: Option<&str>) -> AudioTrackRow {
        AudioTrackRow {
            id: 1,
            name: "Track".into(),
            kind,
            target: target.map(Into::into),
            send: true,
            gain: 1.0,
        }
    }

    #[test]
    fn the_desktop_always_leaves_out_anchor_watch() {
        let own = std::process::id();
        let plain = resolve(&track(TrackKind::Desktop, None), own);
        assert_eq!(plain.source, Some(Source::ExcludeTree(own)));
    }

    #[test]
    fn microphones_and_anchor_watch_are_for_clips_only() {
        assert!(clips_only(&track(TrackKind::Input, None)));
        assert!(clips_only(&track(TrackKind::App, Some("Anchor-Watch.exe"))));
        assert!(!clips_only(&track(TrackKind::App, Some("Spotify.exe"))));
        assert!(!clips_only(&track(TrackKind::Desktop, None)));
        assert_eq!(plays(&track(TrackKind::App, Some(OWN_EXE))), "muted");
    }

    #[test]
    fn an_app_track_waits_for_its_app() {
        let waiting = resolve(&track(TrackKind::App, Some("no-such-app.exe")), 1);
        assert_eq!(waiting.source, None);
        assert!(
            waiting
                .waiting
                .unwrap()
                .starts_with("no-such-app isn't running")
        );
        let unset = resolve(&track(TrackKind::App, None), 1);
        assert!(unset.source.is_none() && unset.waiting.is_some());
    }

    #[test]
    fn inputs_capture_their_device_or_the_default() {
        let chosen = resolve(&track(TrackKind::Input, Some("{0.0.1.00000000}.{x}")), 1);
        assert_eq!(
            chosen.source,
            Some(Source::Input("{0.0.1.00000000}.{x}".into()))
        );
        let default = resolve(&track(TrackKind::Input, None), 1);
        assert_eq!(default.source, Some(Source::DefaultMicrophone));
    }

    #[test]
    fn failures_are_put_in_words() {
        assert_eq!(
            failure_note("microphone capture failed: no microphone found"),
            "No microphone found."
        );
        assert_eq!(
            failure_note("input capture failed: that input device is not connected"),
            "This input isn't connected."
        );
    }
}
