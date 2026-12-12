//! Share Audio: one application's sound for the voice channel.
//!
//! The page asks for an app by its exe name and gets that app's sound (and its child
//! processes') as raw 48 kHz stereo f32 samples over a channel, 60 ms at a time (as
//! Windows hands them over they are collected: see `PIECE_MS`). The page plays them into a second track of the voice
//! connections, so everyone in the channel hears them without tuning in to a stream.
//! Nothing is sent while the app is silent. One app at a time: starting another stops
//! the one before. An empty message says the capture ended (the app closed, or it was
//! stopped).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use aw_capture::audio::Source;
use aw_capture::processes;
use tauri::State;
use tauri::ipc::{Channel, InvokeResponseBody};

/// Windows hands over what it has this often.
const BUFFER_MS: u32 = 20;
/// The page gets this much sound in one message (48 kHz, two channels). Every message
/// is a request through the web view, which is where sharing audio costs: as Windows
/// hands the sound over, 10 ms at a time, that was a hundred requests a second and a
/// good part of a processor core. The price is this much more delay, which nobody
/// hears on music.
const PIECE_MS: usize = 60;
const PIECE_SAMPLES: usize = 48 * PIECE_MS * 2;

#[derive(Default)]
pub struct ShareAudioState {
    /// Set to stop the capture that runs now.
    running: Mutex<Option<Arc<AtomicBool>>>,
}

impl ShareAudioState {
    pub fn stop(&self) {
        if let Some(stop) = self.running.lock().unwrap().take() {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

/// Starts sending `exe`'s sound to `out`. Fails if that app is not running. `pid` names
/// one running copy of it (from `list_share_apps`); without one, or once that copy has
/// gone, it is whichever copy is found.
#[tauri::command]
pub async fn share_audio_start(
    state: State<'_, ShareAudioState>,
    exe: String,
    pid: Option<u32>,
    out: Channel<InvokeResponseBody>,
) -> Result<(), String> {
    let looked = exe.clone();
    let pid = tauri::async_runtime::spawn_blocking(move || {
        let procs = processes::snapshot().map_err(|e| format!("{e:#}"))?;
        let copy = pid.filter(|&pid| {
            procs
                .iter()
                .any(|p| p.pid == pid && p.exe.eq_ignore_ascii_case(&looked))
        });
        copy.or_else(|| processes::find_app(&procs, &looked))
            // An app that plays through a web view of its own is captured there: its
            // own process tree would be silent.
            .map(|app| processes::sound_root(&procs, app))
            .ok_or_else(|| format!("{} is not running.", processes::exe_stem(&looked)))
    })
    .await
    .map_err(|e| e.to_string())??;

    // A program that sends its own sound (a plugin says where) is read there, not captured.
    let source = match crate::plugins::audio_pipe(&exe) {
        Some(pipe) => Source::Pipe(pipe),
        None => Source::IncludeTree(pid),
    };
    let stop = Arc::new(AtomicBool::new(false));
    if let Some(old) = state.running.lock().unwrap().replace(stop.clone()) {
        old.store(true, Ordering::Relaxed);
    }
    let spawned = thread::Builder::new()
        .name("share audio".into())
        .spawn(move || {
            let gone = AtomicBool::new(false);
            // What is collected for the next message, as bytes.
            let mut piece: Vec<u8> = Vec::with_capacity(PIECE_SAMPLES * 4 + 8192);
            // From the one capture of this app, which a Studio audio source may take too.
            let result = crate::pipeline::audio::capture_shared(
                source,
                BUFFER_MS,
                || stop.load(Ordering::Relaxed) || gone.load(Ordering::Relaxed),
                |packet| {
                    let quiet = packet.silent || packet.samples.is_empty();
                    if !quiet {
                        for sample in &packet.samples {
                            piece.extend_from_slice(&sample.to_le_bytes());
                        }
                    }
                    // A full piece goes; so does the end of the sound when silence follows,
                    // which is not kept back until there is more.
                    if piece.len() < PIECE_SAMPLES * 4 && !(quiet && !piece.is_empty()) {
                        return;
                    }
                    let bytes = std::mem::replace(&mut piece, Vec::with_capacity(PIECE_SAMPLES * 4 + 8192));
                    // The page let go of the channel: nothing listens any more.
                    if out.send(InvokeResponseBody::Raw(bytes)).is_err() {
                        gone.store(true, Ordering::Relaxed);
                    }
                },
            );
            if let Err(e) = result {
                eprintln!("share audio: {exe}: {e:#}");
            }
            let _ = out.send(InvokeResponseBody::Raw(Vec::new()));
        });
    spawned
        .map(|_| ())
        .map_err(|e| format!("Could not start sharing audio: {e}."))
}

#[tauri::command]
pub fn share_audio_stop(state: State<'_, ShareAudioState>) {
    state.stop();
}
