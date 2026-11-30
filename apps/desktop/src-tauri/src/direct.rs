//! Direct drawing: a watched stream that comes in HEVC is decoded here, by a plugin's
//! decoder program (role `video.hevc-decoder`), and drawn in a video surface of the app's
//! own laid over the page (`aw_capture::surface`), because the page's player decodes no
//! HEVC. Nothing is encoded again on the way.
//!
//! Every message a watched stream sends the page passes [`Direct::take`] first (live
//! pictures, a rewind's, a batch of preroll). A video message is taken here, and not
//! sent on, from a keyframe that is HEVC while such a plugin is on; from an H.264
//! keyframe on, the page gets them again. Sound always goes to the page.
//!
//! The page is told (`direct-view`: the stream, whether its pictures are drawn here and
//! their size, or why not) and says where the stream is on it (`place_direct_view`): the
//! surface is put there, over the page. It lets every click through to the page, and
//! nothing of the page shows over it, so the page moves it out of the way of whatever it
//! has to show there.
//!
//! One thread per watched stream decodes and draws, started with the stream and ended
//! with it; the decoder and the surface are made on the first HEVC keyframe and made
//! again when the picture's size changes.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

use aw_capture::gpu::{Gpu, GpuPriority};
use aw_capture::surface::{self, Surface};
use aw_encode::h264::EncoderDevice;
use aw_encode::program_decoder::ProgramDecoder;
use aw_proto::{h264, hevc};
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};

use crate::pipeline::frame::{FLAG_KEYFRAME, FLAG_PREROLL, HEADER_LEN, STREAM_BATCH, STREAM_VIDEO};

/// Where the page last said a stream is, and its surface's window once it has one.
#[derive(Default, Clone, Copy)]
struct Place {
    window: Option<isize>,
    rect: (i32, i32, i32, i32),
    shown: bool,
}

static PLACES: Mutex<Option<HashMap<u64, Place>>> = Mutex::new(None);

fn place<T>(sub: u64, with: impl FnOnce(&mut Place) -> T) -> T {
    let mut places = PLACES.lock().unwrap_or_else(|e| e.into_inner());
    with(places.get_or_insert_with(HashMap::new).entry(sub).or_default())
}

fn apply(p: &Place) {
    if let Some(window) = p.window {
        surface::place_window(window, p.rect.0, p.rect.1, p.rect.2, p.rect.3, p.shown);
    }
}

/// The page says where stream `sub`'s picture is on it (in its own pixels, from the
/// window's top left) and whether the surface may show there.
#[tauri::command]
pub fn place_direct_view(app: AppHandle, sub: u64, x: f64, y: f64, width: f64, height: f64, shown: bool) {
    let scale = app.get_webview_window("main").and_then(|w| w.scale_factor().ok()).unwrap_or(1.0);
    let px = |v: f64| (v * scale).round() as i32;
    place(sub, |p| {
        p.rect = (px(x), px(y), px(width), px(height));
        p.shown = shown;
        apply(p);
    });
}

/// The video messages in `message`: itself, or each one of a batch.
fn pictures(message: &[u8]) -> Vec<&[u8]> {
    if message.len() < HEADER_LEN {
        return Vec::new();
    }
    match message[5] {
        STREAM_VIDEO => vec![message],
        STREAM_BATCH => {
            let mut out = Vec::new();
            let mut at = HEADER_LEN;
            while at + 4 <= message.len() {
                let len = u32::from_le_bytes(message[at..at + 4].try_into().expect("four bytes")) as usize;
                at += 4;
                let Some(one) = message.get(at..at + len) else {
                    break;
                };
                if one.len() >= HEADER_LEN && one[5] == STREAM_VIDEO {
                    out.push(one);
                }
                at += len;
            }
            out
        }
        _ => Vec::new(),
    }
}

/// A watched stream's way to the surface.
pub struct Direct {
    /// Messages for the thread; an empty one ends what it is drawing (H.264 is back).
    to: Mutex<Sender<Vec<u8>>>,
    /// The stream's video is being taken here.
    hevc: AtomicBool,
    /// The decoder could not be had or stopped: the page gets everything again.
    broken: Arc<AtomicBool>,
}

impl Direct {
    pub fn new(app: &AppHandle, sub: u64) -> Arc<Self> {
        let (to, messages) = mpsc::channel::<Vec<u8>>();
        let broken = Arc::new(AtomicBool::new(false));
        let (app, failed) = (app.clone(), broken.clone());
        let _ = std::thread::Builder::new().name("direct view".into()).spawn(move || run(&app, sub, messages, &failed));
        Arc::new(Self { to: Mutex::new(to), hevc: AtomicBool::new(false), broken })
    }

    /// A message on its way to the page. True: it was taken here, and is not for the page.
    pub fn take(&self, message: &[u8]) -> bool {
        let found = pictures(message);
        if found.is_empty() {
            return false;
        }
        for one in &found {
            if one[4] & FLAG_KEYFRAME == 0 {
                continue;
            }
            let payload = &one[HEADER_LEN..];
            if hevc::parameter_sets(payload).is_some() {
                // Only while a plugin can decode it: without one the page says what it is.
                let can = !self.broken.load(Ordering::Relaxed) && crate::plugins::encoder_program("video.hevc-decoder").is_some();
                self.hevc.store(can, Ordering::Relaxed);
            } else if h264::parameter_sets(payload).is_some() && self.hevc.swap(false, Ordering::Relaxed) {
                // H.264 again: the surface goes, and the page's player takes over.
                let _ = self.to.lock().unwrap().send(Vec::new());
            }
        }
        if !self.hevc.load(Ordering::Relaxed) {
            return false;
        }
        self.to.lock().unwrap().send(message.to_vec()).is_ok()
    }
}

/// What decodes and draws one stream, for one size of picture.
struct Running {
    // Dropped in this order: the program first, then the surface, then the device.
    decoder: ProgramDecoder,
    shown: Surface,
    size: (u32, u32),
    _gpu: Gpu,
}

fn start(app: &AppHandle, sub: u64, size: (u32, u32)) -> Result<Running, String> {
    let (part, mut spec) = crate::plugins::encoder_program("video.hevc-decoder").ok_or("No plugin that decodes HEVC is on.")?;
    spec.priority = "high";
    // The window is the main window's child, made on its thread; kept for the stream.
    let window = match place(sub, |p| p.window) {
        Some(window) => window,
        None => {
            let parent = app.get_webview_window("main").and_then(|w| w.hwnd().ok()).map(|h| h.0 as isize).ok_or("The app's window is not there.")?;
            let (made, answer) = mpsc::channel();
            app.run_on_main_thread(move || {
                let _ = made.send(surface::make_window(parent).map_err(|e| format!("{e:#}")));
            })
            .map_err(|e| e.to_string())?;
            let window = answer.recv_timeout(std::time::Duration::from_secs(5)).map_err(|_| "The app's window did not answer.".to_string())??;
            place(sub, |p| {
                p.window = Some(window);
                apply(p);
            });
            window
        }
    };
    let gpu = Gpu::new(GpuPriority::High).map_err(|e| format!("{e:#}"))?;
    let device = EncoderDevice { device: &gpu.device, adapter_luid: gpu.adapter_luid, adapter_name: &gpu.adapter_name };
    let decoder = match ProgramDecoder::new(&device, &spec, "hevc", size.0, size.1) {
        Ok(decoder) => decoder,
        Err(e) => {
            let why = format!("It did not decode a {}×{} HEVC stream: {e:#}", size.0, size.1);
            crate::plugins::part_problem(&part, &why);
            return Err(why);
        }
    };
    crate::plugins::part_fine(&part);
    let shown = Surface::new(&gpu, window).map_err(|e| format!("{e:#}"))?;
    Ok(Running { decoder, shown, size, _gpu: gpu })
}

fn run(app: &AppHandle, sub: u64, messages: mpsc::Receiver<Vec<u8>>, broken: &AtomicBool) {
    let mut running: Option<Running> = None;
    let tell = |on: bool, size: (u32, u32), problem: Option<&str>| {
        let _ = app.emit("direct-view", json!({ "sub": sub, "on": on, "width": size.0, "height": size.1, "problem": problem }));
    };
    let hide = || {
        place(sub, |p| {
            if let Some(window) = p.window {
                surface::place_window(window, 0, 0, 0, 0, false);
            }
        })
    };
    for message in messages {
        if message.is_empty() {
            if running.take().is_some() {
                hide();
                tell(false, (0, 0), None);
            }
            continue;
        }
        for one in pictures(&message) {
            let (flags, payload) = (one[4], &one[HEADER_LEN..]);
            if flags & FLAG_KEYFRAME != 0
                && let Some((_, sps, _)) = hevc::parameter_sets(payload)
                && let Ok(about) = hevc::Sps::parse(&sps)
            {
                let size = (about.width & !1, about.height & !1);
                if running.as_ref().is_none_or(|r| r.size != size) {
                    running = None;
                    match start(app, sub, size) {
                        Ok(started) => {
                            running = Some(started);
                            // The page puts the surface where the stream is, now that it knows its shape.
                            tell(true, size, None);
                            place(sub, |p| apply(p));
                        }
                        Err(why) => {
                            eprintln!("direct view: {why}");
                            broken.store(true, Ordering::Relaxed);
                            hide();
                            tell(false, size, Some(&why));
                        }
                    }
                }
            }
            let Some(r) = running.as_mut() else {
                continue;
            };
            let seq = u32::from_le_bytes(one[0..4].try_into().expect("four bytes")) as i64;
            let preroll = flags & FLAG_PREROLL != 0;
            let (shown, size) = (&mut r.shown, r.size);
            // A preroll picture is decoded for the ones after it, and not shown.
            if let Err(e) = r.decoder.decode(payload, seq, |picture, _| if preroll { Ok(()) } else { shown.draw(picture, size.0, size.1) }) {
                let why = format!("{e:#}");
                eprintln!("direct view: {why}");
                running = None;
                broken.store(true, Ordering::Relaxed);
                hide();
                tell(false, size, Some(&why));
            }
        }
    }
    // The stream is over: its window goes, on the thread that made it.
    drop(running);
    let window = PLACES.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|places| places.remove(&sub)).and_then(|p| p.window);
    if let Some(window) = window {
        let _ = app.run_on_main_thread(move || surface::close_window(window));
    }
}
