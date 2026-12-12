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
//! A stream in a POP window is drawn there the same way, by the same decoder: the
//! surface's window is moved into the window whose page last said where the picture is
//! (`place_direct_view` goes by the window that calls it), and back into the main
//! window before a POP window closes ([`leave_window`]), since a window takes what is in
//! it along when it goes.
//!
//! One thread per watched stream decodes and draws, started with the stream and ended
//! with it; the decoder and the surface are made on the first HEVC keyframe and made
//! again when the picture's size changes.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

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
    /// The window (its handle) whose page last put the picture somewhere, and so the
    /// one the surface is in: the main window, or the stream's POP window.
    parent: Option<isize>,
    /// The size of the pictures being drawn, while they are.
    size: Option<(u32, u32)>,
}

/// POP windows on their way out (by their label): what their pages still say about a
/// picture's place is not taken, or the surface would go back in and close with them.
static LEAVING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A window with this label opened: its page's word counts again.
pub fn window_opened(label: &str) {
    LEAVING.lock().unwrap_or_else(|e| e.into_inner()).retain(|l| l != label);
}

/// Window `label` is about to close: every surface in it goes back into the main
/// window, hidden until the main window's page places it. On the main thread, before
/// the window is closed.
pub fn leave_window(app: &AppHandle, label: &str) {
    let handle = |label: &str| app.get_webview_window(label).and_then(|w| w.hwnd().ok()).map(|h| h.0 as isize);
    let (Some(leaving), Some(main)) = (handle(label), handle("main")) else {
        return;
    };
    {
        let mut going = LEAVING.lock().unwrap_or_else(|e| e.into_inner());
        if !going.iter().any(|l| l == label) {
            going.push(label.to_string());
        }
    }
    let mut places = PLACES.lock().unwrap_or_else(|e| e.into_inner());
    for p in places.iter_mut().flat_map(|places| places.values_mut()) {
        if p.parent == Some(leaving) {
            p.parent = Some(main);
            p.shown = false;
        }
        if let Some(window) = p.window.filter(|w| surface::parent_of(*w) == Some(leaving)) {
            surface::move_window(window, main);
        }
    }
}

/// The size of stream `sub`'s pictures while the app draws them itself, for a page that
/// opened after `direct-view` said so.
#[tauri::command]
pub fn direct_view_size(sub: u64) -> Option<(u32, u32)> {
    PLACES.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|places| places.get(&sub)).and_then(|p| p.size)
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

/// A page says where stream `sub`'s picture is on it (in its own pixels, from its
/// window's top left) and whether the surface may show there. The surface goes into the
/// window that says it may show; a window that does not have the surface cannot hide it.
///
/// Not async: it runs on the main thread, which owns every window that is moved here.
#[tauri::command]
pub fn place_direct_view(window: tauri::WebviewWindow, sub: u64, x: f64, y: f64, width: f64, height: f64, shown: bool) {
    if LEAVING.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|l| l == window.label()) {
        return;
    }
    let Some(parent) = window.hwnd().ok().map(|h| h.0 as isize) else {
        return;
    };
    let scale = window.scale_factor().unwrap_or(1.0);
    let px = |v: f64| (v * scale).round() as i32;
    place(sub, |p| {
        let theirs = p.parent.is_none_or(|has| has == parent || !surface::is_window(has));
        if !shown && !theirs {
            return;
        }
        p.parent = Some(parent);
        if let Some(surface) = p.window {
            surface::move_window(surface, parent);
        }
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
    /// The decoder could not be had, or stopped and did not come back in [`RESTARTS`]
    /// tries: the page gets everything again, and this PC stops saying it shows HEVC
    /// ([`gave_up`]), so the one sharing goes back to H.264.
    broken: Arc<Broken>,
    /// How the thread asks the one sharing for a keyframe, to start a new decoder on.
    keyframe: Arc<OnceLock<Box<dyn Fn() + Send + Sync>>>,
}

/// How many times in a row a decoder that stopped is started again before the stream is
/// given up on.
const RESTARTS: u32 = 3;
/// A decoder that ran this long is counted as working: what stops it next starts a new
/// count.
const SETTLED: Duration = Duration::from_secs(30);
/// How often the keyframe a new decoder waits for is asked for again.
const ASK_AGAIN: Duration = Duration::from_secs(1);

/// The streams being watched whose decoder was given up on.
static GAVE_UP: AtomicUsize = AtomicUsize::new(0);

/// A decoder was given up on for a stream being watched now: this PC does not say it
/// shows HEVC while that is so (`crate::hevc`). The next stream watched tries again.
pub fn gave_up() -> bool {
    GAVE_UP.load(Ordering::Relaxed) > 0
}

/// One stream's "given up" mark, counted in [`GAVE_UP`] while the stream is watched.
#[derive(Default)]
struct Broken(AtomicBool);

impl Broken {
    fn is(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    fn set(&self) {
        if !self.0.swap(true, Ordering::Relaxed) {
            GAVE_UP.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Drop for Broken {
    fn drop(&mut self) {
        if self.is() {
            GAVE_UP.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

impl Direct {
    pub fn new(app: &AppHandle, sub: u64) -> Arc<Self> {
        let (to, messages) = mpsc::channel::<Vec<u8>>();
        let broken = Arc::new(Broken::default());
        let keyframe: Arc<OnceLock<Box<dyn Fn() + Send + Sync>>> = Arc::new(OnceLock::new());
        let (app, failed, ask) = (app.clone(), broken.clone(), keyframe.clone());
        let _ = std::thread::Builder::new().name("direct view".into()).spawn(move || {
            run(&app, sub, messages, &failed, &|| {
                if let Some(ask) = ask.get() {
                    ask()
                }
            })
        });
        Arc::new(Self { to: Mutex::new(to), hevc: AtomicBool::new(false), broken, keyframe })
    }

    /// How to ask the one sharing for a keyframe (`WatchSession::keyframe_requester`).
    pub fn set_keyframe_requester(&self, request: impl Fn() + Send + Sync + 'static) {
        let _ = self.keyframe.set(Box::new(request));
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
                let can = !self.broken.is() && crate::plugins::encoder_program("video.hevc-decoder").is_some();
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
    // The window is a child of the window the picture is in (the main window, unless a
    // POP window's page has placed it), made on that window's thread; kept for the
    // stream, and made again if it went with a window that closed.
    let window = match place(sub, |p| p.window).filter(|w| surface::is_window(*w)) {
        Some(window) => window,
        None => {
            let main = app.get_webview_window("main").and_then(|w| w.hwnd().ok()).map(|h| h.0 as isize).ok_or("The app's window is not there.")?;
            let wanted = place(sub, |p| p.parent);
            let (made, answer) = mpsc::channel();
            app.run_on_main_thread(move || {
                let parent = wanted.filter(|w| surface::is_window(*w)).unwrap_or(main);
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

fn run(app: &AppHandle, sub: u64, messages: mpsc::Receiver<Vec<u8>>, broken: &Broken, keyframe: &dyn Fn()) {
    let mut running: Option<Running> = None;
    // The decoder stopped and a new one is wanted: how many times in a row, since when
    // the last one ran, and when a keyframe was last asked for.
    let mut restarts = 0u32;
    let mut since = Instant::now();
    let mut asked: Option<Instant> = None;
    let tell = |on: bool, size: (u32, u32), problem: Option<&str>| {
        place(sub, |p| p.size = on.then_some(size));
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
                            since = Instant::now();
                            asked = None;
                            // The page puts the surface where the stream is, now that it knows its shape.
                            tell(true, size, None);
                            place(sub, |p| apply(p));
                        }
                        // A decoder that would not start again counts as a try, and the
                        // next keyframe is the next one.
                        Err(why) if asked.is_some() && restarts < RESTARTS => {
                            restarts += 1;
                            eprintln!("direct view: {why}; trying again ({restarts} of {RESTARTS})");
                            keyframe();
                            asked = Some(Instant::now());
                        }
                        Err(why) => {
                            eprintln!("direct view: {why}");
                            broken.set();
                            hide();
                            tell(false, size, Some(&why));
                        }
                    }
                }
            }
            let Some(r) = running.as_mut() else {
                // Waiting for the keyframe a new decoder starts on.
                if asked.is_some_and(|at| at.elapsed() >= ASK_AGAIN) && !broken.is() {
                    keyframe();
                    asked = Some(Instant::now());
                }
                continue;
            };
            let seq = u32::from_le_bytes(one[0..4].try_into().expect("four bytes")) as i64;
            let preroll = flags & FLAG_PREROLL != 0;
            let (shown, size) = (&mut r.shown, r.size);
            // A preroll picture is decoded for the ones after it, and not shown.
            if let Err(e) = r.decoder.decode(payload, seq, |picture, _| if preroll { Ok(()) } else { shown.draw(picture, size.0, size.1) }) {
                let why = format!("{e:#}");
                running = None;
                if since.elapsed() >= SETTLED {
                    restarts = 0;
                }
                if restarts < RESTARTS {
                    // The program stopped: a new one starts on the next keyframe, which
                    // is asked for now. The surface's window stays where it is.
                    restarts += 1;
                    eprintln!("direct view: {why}; starting the decoder again ({restarts} of {RESTARTS})");
                    keyframe();
                    asked = Some(Instant::now());
                } else {
                    eprintln!("direct view: {why}; given up after {RESTARTS} new starts");
                    broken.set();
                    hide();
                    tell(false, size, Some(&why));
                }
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
