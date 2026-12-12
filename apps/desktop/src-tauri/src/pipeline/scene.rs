//! The Studio's scene as the program's picture: every layer's source is captured on the
//! pipeline's own graphics device and the layers are drawn over one another on the canvas
//! (`aw_canvas`, drawn with wgpu), which the pipeline then converts and encodes like any
//! picture.
//!
//! The scene is read again whenever it changes (`scene::shared`), between two pictures:
//! a moved or resized layer, a changed effect or a new order is drawn with the next one.
//! A source new to the scene is opened on a thread of its own (a camera takes a second
//! or more), so the picture never waits for it: the layer appears when its source is
//! ready. A source two scenes share stays open when one is switched for the other.
//!
//! A source that cannot be opened is tried again every few seconds, and so is one that
//! went away (a closed window keeps its last picture until it is back).

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use aw_canvas::d3d11::Compositor;
use aw_canvas::{Cover as Covering, Effect, Filter, LayerSpec, Over, Picture, Place};
use aw_capture::capture::{Capture, Target};
use aw_capture::gpu::Gpu;
use aw_encode::mf::MediaFoundation;
use aw_file::CameraReader;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

use super::video::VideoSource;
use crate::external::ExternalPlayer;
use crate::scene::{self, LayerStatus, Scene};
use crate::pipeline::video::CaptureChoice;
use crate::studio::SourceRef;
use crate::transition::{self, Cover, CoverKind, Plan};

/// A source that would not open, or went away, is tried again after this.
const RETRY: Duration = Duration::from_secs(5);
/// How long the first picture waits for the scene's sources: a camera takes a second or
/// more, and a stream or a recording should not begin with an empty canvas.
const FIRST_PICTURE: Duration = Duration::from_millis(2500);
/// How long stopping waits for a source that is still being opened.
const OPENING_WAIT: Duration = Duration::from_secs(3);
/// How long a plugin's source keeps another size before its picture is made anew for it:
/// while a layer is being dragged larger, the old picture is shown at the new size.
const RESIZE_SETTLE: Duration = Duration::from_millis(250);
/// The sides of a plugin's source's picture (the manifest's own limits).
const SOURCE_SIDE: (f32, f32) = (16.0, 3840.0);

/// Something made on one thread for another. Direct3D, Windows Graphics Capture and
/// Media Foundation objects are free-threaded (the device is made with multithread
/// protection, and every thread here is in the multithreaded apartment), but their Rust
/// types do not say so.
struct Handover<T>(T);
unsafe impl<T> Send for Handover<T> {}

/// A layer's source, open.
enum Open {
    Capture(Capture),
    Camera(CameraReader),
    External(ExternalPlayer),
    /// A plugin's widget, as the page draws it; the number is the last picture taken.
    Widget(Arc<crate::plugins::WidgetPicture>, u64),
    /// A plugin's source: a see-through picture that its helper draws into as the layer's
    /// first effect. The picture is as large as the layer is on the canvas, so what is
    /// drawn is never stretched: a layer given another size gets another picture, and the
    /// helper draws for that one.
    Blank {
        /// The part's own size: the shape of a layer that has no place yet (None: the
        /// canvas's).
        declared: Option<[u32; 2]>,
        /// What was handed to the compositor, once it was.
        given: Option<(u32, u32)>,
        /// Another size the layer has now, and since when: taken once it has stayed.
        waiting: Option<((u32, u32), Instant)>,
    },
}

enum State {
    Opening(Receiver<Handover<Result<Open, String>>>),
    Open(Open),
    /// Its window closed or its sender stopped: the last picture stays.
    Lost { since: Instant },
    Failed { error: String, since: Instant },
}

/// One source of the scene, whichever layers show it.
struct Feed {
    source: SourceRef,
    /// How it is captured, for a screen or a window: the same one captured another way
    /// is another feed.
    capture: CaptureChoice,
    /// The compositor's name for its picture.
    key: u64,
    state: State,
}

/// The compositor's name for the picture that covers a switch (sources count up from 1).
const COVER_KEY: u64 = u64::MAX;
/// How often the settings are looked at for another cover file.
const COVER_LOOK: Duration = Duration::from_secs(1);

/// One scene on its way out for another (`transition`).
struct Switching {
    /// The scene that is going, bottom first.
    from: Vec<Drawn>,
    began: Instant,
    plan: Plan,
}

/// One layer as it is drawn.
struct Drawn {
    id: u32,
    key: u64,
    on: bool,
    place: Option<Place>,
    /// The size of its source's picture that `place` was set for (`scene::sized`).
    size: Option<[u32; 2]>,
    effects: Vec<Effect>,
    /// For a plugin's source, its part: its helper says whether its picture is moving.
    helper: Option<String>,
}

pub struct SceneRunner {
    gpu: Gpu,
    compositor: Compositor,
    fps: u32,
    seen: u64,
    feeds: Vec<Feed>,
    next_key: u64,
    /// Bottom first.
    layers: Vec<Drawn>,
    /// The scene picked to go on next, bottom first; empty when none is.
    next: Vec<Drawn>,
    dirty: bool,
    reported: Vec<LayerStatus>,
    /// The scene on the program, and how often it has been switched for another.
    now: Arc<Scene>,
    switches: u64,
    /// A switch under way.
    switching: Option<Switching>,
    /// The scene that is going: its sources stay open until it has gone.
    leaving: Option<Arc<Scene>>,
    /// The file that covers a switch, if the settings name one, and when they were last
    /// looked at.
    cover: Option<Cover>,
    cover_seen: Option<Instant>,
}

/// A picture the canvas read back, as a JPEG of the same size.
fn jpeg(picture: Picture) -> Result<Vec<u8>, String> {
    let picture = aw_capture::snapshot::Picture {
        width: picture.width,
        height: picture.height,
        pixels: picture.pixels,
    };
    aw_capture::snapshot::jpeg_of_picture(&picture).map_err(|e| format!("{e:#}"))
}

/// A second handle on the same device, for a thread that opens a source on it.
fn same_device(gpu: &Gpu) -> Gpu {
    Gpu {
        device: gpu.device.clone(),
        context: gpu.context.clone(),
        winrt_device: gpu.winrt_device.clone(),
        adapter_name: gpu.adapter_name.clone(),
        adapter_luid: gpu.adapter_luid,
        priority: gpu.priority.clone(),
    }
}

impl SceneRunner {
    pub fn new(
        gpu: &Gpu,
        canvas: (u32, u32),
        fps: u32,
        filter: Filter,
    ) -> Result<Self> {
        let mut compositor = Compositor::new(&gpu.device, &gpu.context, canvas.0, canvas.1, filter)?;
        compositor.set_mask_loader(scene::load_mask);
        compositor.set_image_loader(scene::load_table);
        compositor.set_plugin_loader(crate::plugins::part);
        let mut runner = Self {
            gpu: same_device(gpu),
            compositor,
            fps,
            seen: u64::MAX,
            feeds: Vec::new(),
            next_key: 1,
            layers: Vec::new(),
            next: Vec::new(),
            dirty: true,
            reported: Vec::new(),
            now: Arc::default(),
            switches: scene::shared().switches(),
            switching: None,
            leaving: None,
            cover: None,
            cover_seen: None,
        };
        // The sources of the layers that are shown get a moment to send their first
        // picture, so the first one that goes out is whole. One that takes longer (or
        // cannot be opened) appears when it is ready, like one added later.
        let deadline = Instant::now() + FIRST_PICTURE;
        loop {
            runner.poll(true)?;
            let waiting = runner.layers.iter().filter(|l| l.on).any(|l| {
                runner.feeds.iter().any(|f| {
                    f.key == l.key
                        && match &f.state {
                            State::Opening(_) => true,
                            State::Open(_) => !runner.compositor.has(f.key),
                            State::Lost { .. } | State::Failed { .. } => false,
                        }
                })
            });
            if !waiting || Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(runner)
    }

    pub fn size(&self) -> (u32, u32) {
        self.compositor.size()
    }

    /// The canvas, as last drawn.
    pub fn canvas(&self) -> &ID3D11Texture2D {
        self.compositor.canvas()
    }

    /// Takes in a changed scene, sources that finished opening and, if `take`, every
    /// source's newest picture. True if the canvas needs drawing again.
    ///
    /// `take` is false while no picture is due to go out: a screen sends its pictures
    /// faster than the program's frame rate (144 a second against 60), and each one taken
    /// is a copy on the card and a draw that nobody would see.
    pub fn poll(&mut self, take: bool) -> Result<bool> {
        let shared = scene::shared();
        self.keep_cover();
        if shared.version() != self.seen {
            let (scene, version) = shared.scene();
            self.seen = version;
            let switches = shared.switches();
            if std::mem::replace(&mut self.switches, switches) != switches {
                self.begin_switch();
            }
            self.now = scene.clone();
            let leaving = self.leaving.clone();
            self.take_scene(&scene, shared.next().as_deref(), leaving.as_deref());
            self.dirty = true;
        }
        // Every picture of a switch is another.
        if self.switching.is_some() {
            self.dirty = true;
        }
        let mut changed = false;
        let max_height = self.size_hint();
        // How large each plugin's source is on the canvas: the largest layer showing it.
        let canvas = self.compositor.size();
        let mut boxes: Vec<(u64, (f32, f32))> = Vec::new();
        for l in self.layers.iter().chain(&self.next) {
            let (Some(_), Some(size)) = (&l.helper, whole_size(l, canvas)) else {
                continue;
            };
            match boxes.iter_mut().find(|(k, _)| *k == l.key) {
                Some((_, had)) => *had = (had.0.max(size.0), had.1.max(size.1)),
                None => boxes.push((l.key, size)),
            }
        }
        for feed in &mut self.feeds {
            let key = feed.key;
            let wanted = boxes.iter().find(|(k, _)| *k == key).map(|(_, s)| *s);
            match &mut feed.state {
                State::Opening(opened) => match opened.try_recv() {
                    Ok(Handover(Ok(open))) => {
                        feed.state = State::Open(open);
                        changed = true;
                    }
                    Ok(Handover(Err(error))) => {
                        eprintln!("studio: {}: {error}", feed.source.name());
                        feed.state = State::Failed {
                            error,
                            since: Instant::now(),
                        };
                        changed = true;
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                    Err(mpsc::TryRecvError::Disconnected) => {
                        feed.state = State::Failed {
                            error: "the source could not be opened".into(),
                            since: Instant::now(),
                        };
                        changed = true;
                    }
                },
                State::Open(_) if !take => {}
                State::Open(open) => match take_picture(open, &mut self.compositor, key, wanted) {
                    Ok(Taken::New) => self.dirty = true,
                    Ok(Taken::Nothing) => {}
                    Ok(Taken::Gone) => {
                        stop(open);
                        feed.state = State::Lost {
                            since: Instant::now(),
                        };
                        changed = true;
                    }
                    Err(e) => {
                        stop(open);
                        feed.state = State::Failed {
                            error: format!("{e:#}"),
                            since: Instant::now(),
                        };
                        changed = true;
                    }
                },
                State::Lost { since } | State::Failed { since, .. } => {
                    if since.elapsed() >= RETRY {
                        // What is let go here was stopped when it was lost.
                        self.gpu.wait_idle(Duration::from_millis(100));
                        feed.state =
                            open(&self.gpu, &feed.source, feed.capture, max_height, self.fps);
                    }
                }
            }
        }
        if changed {
            self.dirty = true;
        }
        if let Some(ask) = shared.take_snapshot_ask() {
            let answer = match self.layers.iter().find(|l| l.id == ask.layer) {
                Some(layer) => match self.compositor.snapshot(layer.key, &layer.effects) {
                    Ok(Some(picture)) => jpeg(picture),
                    Ok(None) => Err("no picture yet".to_string()),
                    Err(e) => Err(format!("{e:#}")),
                },
                None => Err("That source is not in the scene.".to_string()),
            };
            let _ = ask.reply.send(answer);
        }
        if let Some(reply) = shared.take_next_ask() {
            let specs: Vec<LayerSpec> = self
                .next
                .iter()
                .filter(|l| l.on)
                .map(|l| LayerSpec {
                    key: l.key,
                    effects: &l.effects,
                    place: l.place,
                })
                .collect();
            let small = self.compositor.render_small(&specs).map_err(|e| format!("{e:#}"));
            let _ = reply.send(small.and_then(jpeg));
        }
        self.report();
        Ok(self.dirty)
    }

    /// Draws the canvas if anything changed since it was last drawn. True if it did.
    pub fn draw(&mut self) -> Result<bool> {
        // An effect that moves (film grain, a glitch) is drawn again though no picture
        // changed.
        // So is a plugin's source while its helper says its picture is changing.
        let moving = self.layers.iter().any(|l| {
            l.on && (aw_canvas::Canvas::animated(&l.effects) || l.helper.as_deref().is_some_and(crate::plugins::source_moving))
        });
        if !std::mem::take(&mut self.dirty) && !moving {
            return Ok(false);
        }
        // A place is for the size its source's picture had; one of another size now keeps its scale.
        let sizes: std::collections::HashMap<u64, (u32, u32)> = self
            .layers
            .iter()
            .chain(self.switching.iter().flat_map(|s| s.from.iter()))
            .filter(|l| l.size.is_some())
            .filter_map(|l| Some((l.key, self.compositor.size_of(l.key, &[])?)))
            .collect();
        fn specs_of<'a>(layers: &'a [Drawn], sizes: &std::collections::HashMap<u64, (u32, u32)>) -> Vec<LayerSpec<'a>> {
            layers
                .iter()
                .filter(|l| l.on)
                .map(|l| LayerSpec {
                    key: l.key,
                    effects: &l.effects,
                    place: l.place.map(|p| scene::sized(p, l.size, sizes.get(&l.key).copied().unwrap_or((0, 0)))),
                })
                .collect()
        }
        if let Some(switching) = &self.switching {
            if let Some(stage) = transition::stage(&switching.plan, switching.began.elapsed()) {
                let (old, new) = (specs_of(&switching.from, &sizes), specs_of(&self.layers, &sizes));
                let under = if stage.new_under { &new } else { &old };
                let over = Over {
                    scene: stage.scene.map(|strength| (new.as_slice(), strength)),
                    color: stage.color,
                    picture: stage.cover.map(|(strength, alpha)| Covering {
                        key: COVER_KEY,
                        strength,
                        alpha,
                    }),
                };
                self.compositor.render_over(under, &over)?;
                return Ok(true);
            }
            // Over: the scene that went is let go of with the next look at the scene.
            self.switching = None;
            self.leaving = None;
            self.seen = u64::MAX;
        }
        let specs = specs_of(&self.layers, &sizes);
        self.compositor.render(&specs)?;
        Ok(true)
    }

    /// Another scene was put on the program: the one that was there goes the way the
    /// Studio's settings say, unless that is at once.
    fn begin_switch(&mut self) {
        let settings = crate::program::config().transition;
        let cover = self.cover.as_ref().filter(|c| c.path() == settings.cover);
        let kind = cover.and_then(Cover::kind);
        let Some(plan) = settings.plan(kind) else {
            self.switching = None;
            self.leaving = None;
            return;
        };
        if let (Plan::Cover { .. }, Some(cover), Some(CoverKind::Video { .. })) = (&plan, cover, kind) {
            cover.play();
        }
        // A switch in the middle of another starts from the scene that was coming.
        self.leaving = Some(self.now.clone());
        self.switching = Some(Switching {
            from: std::mem::take(&mut self.layers),
            began: Instant::now(),
            plan,
        });
    }

    /// Keeps the file open that the settings name as the cover of a switch, and takes in
    /// what has been read of it.
    fn keep_cover(&mut self) {
        if self.cover_seen.is_none_or(|t| t.elapsed() >= COVER_LOOK) && self.switching.is_none() {
            self.cover_seen = Some(Instant::now());
            let settings = crate::program::config().transition;
            let wanted = (settings.kind == transition::Kind::Cover && !settings.cover.is_empty())
                .then_some(settings.cover);
            if self.cover.as_ref().map(Cover::path) != wanted.as_deref() {
                self.compositor.forget(COVER_KEY);
                self.cover = wanted
                    .map(|path| Cover::open(&path, same_device(&self.gpu)));
            }
        }
        let Some(cover) = &self.cover else { return };
        let taken = match (cover.take_image(), cover.take_frame()) {
            (Some(image), _) => self
                .compositor
                .upload(COVER_KEY, image.width, image.height, &image.pixels),
            (None, Some(frame)) => self.compositor.load(
                COVER_KEY,
                &frame.texture,
                frame.subresource,
                frame.width,
                frame.height,
            ),
            (None, None) => Ok(()),
        };
        if let Err(e) = taken {
            eprintln!("studio: the transition's cover could not be shown: {e:#}");
        }
    }

    fn size_hint(&self) -> u32 {
        self.compositor.size().1
    }

    /// The new scenes' layers (the program's, and the one picked to go on next); sources
    /// neither has any more are let go, new ones opened.
    fn take_scene(&mut self, scene: &Scene, next: Option<&Scene>, leaving: Option<&Scene>) {
        // The scene that is going keeps its sources until it has gone.
        let all = || {
            scene
                .layers
                .iter()
                .chain(next.iter().flat_map(|n| n.layers.iter()))
                .chain(leaving.iter().flat_map(|n| n.layers.iter()))
        };
        let wanted = |feed: &Feed| all().any(|l| l.source == feed.source && choice(l) == feed.capture);
        let (kept, gone): (Vec<Feed>, Vec<Feed>) =
            std::mem::take(&mut self.feeds).into_iter().partition(wanted);
        self.feeds = kept;
        if !gone.is_empty() {
            let mut gone = gone;
            for feed in &mut gone {
                if let State::Open(open) = &mut feed.state {
                    stop(open);
                }
                self.compositor.forget(feed.key);
            }
            // Queued copies of their last frames finish before they are released.
            self.gpu.wait_idle(Duration::from_millis(200));
            drop(gone);
        }
        let sources: Vec<(SourceRef, CaptureChoice)> = all().map(|l| (l.source.clone(), choice(l))).collect();
        for (source, capture) in &sources {
            if self.feeds.iter().any(|f| &f.source == source && f.capture == *capture) {
                continue;
            }
            let key = self.next_key;
            self.next_key += 1;
            let state = open(&self.gpu, source, *capture, self.size_hint(), self.fps);
            self.feeds.push(Feed {
                source: source.clone(),
                capture: *capture,
                key,
                state,
            });
        }
        let drawn = |scene: &Scene| -> Vec<Drawn> {
            scene
                .layers
                .iter()
                .rev()
                .filter_map(|l| {
                    let feed = self.feeds.iter().find(|f| f.source == l.source && f.capture == choice(l))?;
                    Some(Drawn {
                        id: l.id,
                        key: feed.key,
                        on: l.on,
                        place: l.place,
                        size: l.size,
                        effects: l.chain(),
                        helper: match &l.source {
                            SourceRef::Helper { part, .. } => Some(part.clone()),
                            _ => None,
                        },
                    })
                })
                .collect()
        };
        let layers = drawn(scene);
        let next = next.map(drawn).unwrap_or_default();
        self.layers = layers;
        self.next = next;
    }

    /// Tells the page how the layers are doing, when that changed.
    fn report(&mut self) {
        // The next scene's layers too: the page draws their frames as well.
        let layers: Vec<LayerStatus> = self
            .layers
            .iter()
            .rev()
            .chain(self.next.iter().rev())
            .map(|l| {
                let feed = self.feeds.iter().find(|f| f.key == l.key);
                let (state, error) = match feed.map(|f| &f.state) {
                    Some(State::Open(_)) if self.compositor.has(l.key) => ("ready", None),
                    Some(State::Open(_) | State::Opening(_)) | None => ("starting", None),
                    Some(State::Lost { .. }) => ("lost", None),
                    Some(State::Failed { error, .. }) => ("failed", Some(error.clone())),
                };
                let (width, height) = self.compositor.size_of(l.key, &[]).unwrap_or((0, 0));
                LayerStatus {
                    id: l.id,
                    state,
                    error,
                    width,
                    height,
                }
            })
            .collect();
        if layers != self.reported || self.reported.is_empty() {
            scene::shared().report(self.compositor.size(), layers.clone());
            self.reported = layers;
        }
    }

    /// Stops every capture, before the pipeline lets its parts go in their order.
    pub fn stop(&mut self) {
        self.cover = None;
        for feed in &mut self.feeds {
            // One still being opened is waited for, so it too is stopped and let go here.
            if let State::Opening(opened) = &feed.state
                && let Ok(Handover(Ok(open))) = opened.recv_timeout(OPENING_WAIT)
            {
                feed.state = State::Open(open);
            }
            if let State::Open(open) = &mut feed.state {
                stop(open);
            }
        }
        scene::shared().stopped();
    }
}

enum Taken {
    New,
    Nothing,
    /// The source went away.
    Gone,
}

/// How large the whole picture of layer `l` is on the canvas, in pixels: its place is
/// what its crops leave, so the whole is larger by what they cut. None without a place.
fn whole_size(l: &Drawn, canvas: (u32, u32)) -> Option<(f32, f32)> {
    let place = l.place?;
    let (mut w, mut h) = (1.0f32, 1.0f32);
    for e in &l.effects {
        if let Effect::Crop { left, top, right, bottom } = e.inner() {
            w *= (1.0 - left.clamp(0.0, 1.0) - right.clamp(0.0, 1.0)).max(0.002);
            h *= (1.0 - top.clamp(0.0, 1.0) - bottom.clamp(0.0, 1.0)).max(0.002);
        }
    }
    Some((place.w.abs() * canvas.0 as f32 / w, place.h.abs() * canvas.1 as f32 / h))
}

/// The picture of a plugin's source: as large as its layer is on the canvas (`wanted`),
/// or, for a layer with no place, the part's own shape as large as fits the canvas.
fn source_picture(declared: Option<[u32; 2]>, wanted: Option<(f32, f32)>, canvas: (u32, u32)) -> (u32, u32) {
    let (cw, ch) = (canvas.0 as f32, canvas.1 as f32);
    let (w, h) = wanted.unwrap_or_else(|| match declared {
        Some([w, h]) => {
            let scale = (cw / w as f32).min(ch / h as f32);
            (w as f32 * scale, h as f32 * scale)
        }
        None => (cw, ch),
    });
    let side = |v: f32| if v.is_finite() { v.round().clamp(SOURCE_SIDE.0, SOURCE_SIDE.1) as u32 } else { SOURCE_SIDE.0 as u32 };
    (side(w), side(h))
}

/// Copies a source's newest picture, if it has one, for the compositor. `wanted` is how
/// large a plugin's source is on the canvas, if a layer with a place shows it.
fn take_picture(open: &mut Open, compositor: &mut Compositor, key: u64, wanted: Option<(f32, f32)>) -> Result<Taken> {
    match open {
        Open::Capture(capture) => {
            if capture.is_closed() {
                return Ok(Taken::Gone);
            }
            // The picture stays with the capture until the next one is taken.
            let Some(frame) = capture.take()? else {
                return Ok(Taken::Nothing);
            };
            compositor.load(key, &frame.texture, 0, frame.content_width, frame.content_height)?;
            Ok(Taken::New)
        }
        Open::Camera(camera) => {
            if camera.is_lost() {
                return Ok(Taken::Gone);
            }
            let Some(frame) = camera.newest_frame()? else {
                return Ok(Taken::Nothing);
            };
            compositor.load(key, &frame.texture, frame.subresource, frame.width, frame.height)?;
            Ok(Taken::New)
        }
        Open::External(player) => {
            if player.lost() {
                return Ok(Taken::Gone);
            }
            let Some((texture, width, height)) = player.newest_picture() else {
                return Ok(Taken::Nothing);
            };
            compositor.load(key, &texture, 0, width, height)?;
            Ok(Taken::New)
        }
        Open::Widget(picture, taken) => {
            let Some((width, height, bgra, number)) = picture.newer_than(*taken) else {
                return Ok(Taken::Nothing);
            };
            *taken = number;
            // See-through where the widget painted nothing: its background can be turned
            // down to none, and what is under it on the canvas shows.
            compositor.upload_see_through(key, width, height, &bgra)?;
            Ok(Taken::New)
        }
        Open::Blank { declared, given, waiting } => {
            // Handed over once, and again when the layer is another size on the canvas:
            // the helper's session is opened afresh for the new picture, and draws for it.
            let size = source_picture(*declared, wanted, compositor.size());
            if *given == Some(size) {
                *waiting = None;
                return Ok(Taken::Nothing);
            }
            // While a layer is dragged its size changes with every picture: the new one
            // is taken once it has stayed a moment.
            if given.is_some() {
                match waiting {
                    Some((s, since)) if *s == size && since.elapsed() >= RESIZE_SETTLE => {}
                    Some((s, _)) if *s == size => return Ok(Taken::Nothing),
                    _ => {
                        *waiting = Some((size, Instant::now()));
                        return Ok(Taken::Nothing);
                    }
                }
            }
            let (width, height) = size;
            compositor.upload_see_through(key, width, height, &vec![0u8; width as usize * height as usize * 4])?;
            *given = Some(size);
            *waiting = None;
            Ok(Taken::New)
        }
    }
}

fn stop(open: &mut Open) {
    if let Open::Capture(capture) = open {
        capture.stop();
    }
}

/// How a layer's source is captured: its own choice for a screen or a window, and
/// nothing to tell two layers apart by for anything else.
fn choice(layer: &crate::scene::Layer) -> CaptureChoice {
    match layer.source {
        SourceRef::Display { .. } | SourceRef::Window { .. } => layer.capture,
        _ => CaptureChoice::default(),
    }
}

/// Opens a source on a thread of its own; the result comes through the channel.
fn open(gpu: &Gpu, source: &SourceRef, capture: CaptureChoice, max_height: u32, fps: u32) -> State {
    let (done, opened) = mpsc::channel();
    let gpu = Handover(same_device(gpu));
    let source = source.clone();
    let spawned = thread::Builder::new()
        .name("studio source".into())
        .spawn(move || {
            let gpu = gpu;
            let result = open_now(&gpu.0, &source, capture, max_height, fps)
                .map_err(|e| format!("{e:#}"));
            let _ = done.send(Handover(result));
        });
    match spawned {
        Ok(_) => State::Opening(opened),
        Err(e) => State::Failed {
            error: e.to_string(),
            since: Instant::now(),
        },
    }
}

fn open_now(gpu: &Gpu, source: &SourceRef, capture: CaptureChoice, max_height: u32, fps: u32) -> Result<Open> {
    // Cameras and decoders are Media Foundation's. It stays up after this thread ends:
    // the pipeline's own thread holds it for as long as it runs.
    let _mf = MediaFoundation::start()?;
    if let SourceRef::Widget { part, .. } = source {
        return Ok(Open::Widget(crate::plugins::widget_picture(part), 0));
    }
    if let SourceRef::Helper { part, .. } = source {
        let size = crate::plugins::source_size(part).ok_or_else(|| anyhow!("its plugin is off, or cannot work on this PC"))?;
        return Ok(Open::Blank { declared: size, given: None, waiting: None });
    }
    Ok(match crate::studio::video_source(source)? {
        VideoSource::Display(index) => {
            Open::Capture(Capture::open(gpu, Target::Monitor(index), capture.options(fps))?)
        }
        VideoSource::Window(handle) => {
            Open::Capture(Capture::open(gpu, Target::Window(handle), capture.options(fps))?)
        }
        VideoSource::Camera(id) => {
            let mut camera = CameraReader::begin(&id, &gpu.device, max_height, fps)?;
            camera.first_picture()?;
            Open::Camera(camera)
        }
        VideoSource::External(input) => Open::External(ExternalPlayer::open(&input, &gpu.device)?),
        VideoSource::Scene => return Err(anyhow!("a scene cannot be a source of itself")),
    })
}
