//! The Studio's scene: the video sources on the program's canvas, layered, each with its
//! place (moved, sized, turned) and its effects. The page owns the scenes and hands the
//! one on the program here whenever it changes (`set_program_scene`); the program's
//! pipeline draws it (`pipeline::scene`), picking a change up between two pictures, so
//! moving a source about restarts nothing.
//!
//! The pipeline says back how each layer is doing (`program_layers`): whether its source
//! is open, and how large its picture is, which the page needs (with the layer's crops)
//! to draw the frame it is moved and sized by. It also gives one layer's picture
//! on its own, effects applied, for the effects window (`layer_snapshot`).
//!
//! A mask's picture is kept in the app's data folder as one byte a pixel (`save_mask`);
//! the page makes it from any image the browser can read.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use aw_canvas::{Area, Effect, MaskImage, Picture, Place};
use serde::{Deserialize, Serialize};
use tauri::ipc::Response;
use tauri::AppHandle;

use crate::studio::SourceRef;

/// A scene's layers, at most.
pub const MAX_LAYERS: usize = 16;
/// A layer's effects, at most.
pub const MAX_EFFECTS: usize = 12;
/// A mask picture's longer side, at most.
const MASK_MAX: u32 = 1024;
/// A color table's steps a side, at most.
const TABLE_MAX: u32 = 64;

/// One effect in a layer's list: which it is, and whether it is switched on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectItem {
    pub id: u32,
    pub on: bool,
    /// The part of the picture it is kept to; None: all of it.
    #[serde(default)]
    pub area: Option<Area>,
    #[serde(flatten)]
    pub effect: Effect,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layer {
    pub id: u32,
    pub source: SourceRef,
    /// Shown; off keeps it in the scene (and its source open) without drawing it.
    pub on: bool,
    /// Where it is on the canvas; None: as large as fits, in the middle.
    #[serde(default)]
    pub place: Option<Place>,
    /// As the page lists them: the last is applied first.
    #[serde(default)]
    pub effects: Vec<EffectItem>,
    /// For a plugin's source: this layer's own values of the part's settings, by key.
    #[serde(default)]
    pub values: std::collections::BTreeMap<String, f32>,
    /// How large its source's picture was when `place` was set. A source whose picture
    /// has another size now (a window resized, or made full screen) is drawn at the same
    /// scale, in its new shape, about the same middle: never stretched into the old frame.
    #[serde(default)]
    pub size: Option<[u32; 2]>,
    /// For a screen or a window: how it is captured. The Studio's own, apart from what
    /// Settings › Voice and Video › Video says for calls. The page always says (a screen
    /// by DXGI and a window by WGC, unless the source was given another).
    #[serde(default)]
    pub capture: crate::pipeline::video::CaptureChoice,
}

/// `place`, set for a picture of size `made`, for the picture of size `now`: the same
/// scale each way, so the frame takes the picture's new shape.
pub fn sized(place: Place, made: Option<[u32; 2]>, now: (u32, u32)) -> Place {
    match made {
        Some([w, h]) if w > 0 && h > 0 && now.0 > 0 && now.1 > 0 && (w, h) != now => Place {
            w: place.w * now.0 as f32 / w as f32,
            h: place.h * now.1 as f32 / h as f32,
            ..place
        },
        _ => place,
    }
}

impl Layer {
    /// The effects that are on, in the order they are applied.
    pub fn chain(&self) -> Vec<Effect> {
        // A plugin's source is a see-through picture its helper draws into, first of all:
        // the same sharing of pictures a helper effect has, with nothing to read.
        let source = match &self.source {
            SourceRef::Helper { part, .. } => Some(Effect::Plugin {
                part: part.clone(),
                settings: self.values.clone(),
            }),
            _ => None,
        };
        source
            .into_iter()
            .chain(self.own_effects())
            .collect()
    }

    fn own_effects(&self) -> impl Iterator<Item = Effect> + '_ {
        self.effects
            .iter()
            .rev()
            .filter(|e| e.on)
            .map(|e| match e.area {
                Some(area) => Effect::Within {
                    area,
                    effect: Box::new(e.effect.clone()),
                },
                None => e.effect.clone(),
            })
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Scene {
    /// Top first.
    pub layers: Vec<Layer>,
}

/// How a layer is doing, for the page.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LayerStatus {
    pub id: u32,
    /// "starting", "ready", "lost" (its window closed: the last picture stays) or "failed".
    pub state: &'static str,
    pub error: Option<String>,
    /// Its source's picture size, before its effects; 0 by 0 before its first picture.
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LayersView {
    /// The canvas the program draws on; 0 by 0 while the program does not run.
    width: u32,
    height: u32,
    layers: Vec<LayerStatus>,
}

/// Someone asked for one layer's picture.
pub struct SnapshotAsk {
    pub layer: u32,
    pub reply: Sender<Result<Vec<u8>, String>>,
}

#[derive(Default)]
pub struct Shared {
    scene: Mutex<Arc<Scene>>,
    /// The scene picked to go on the program next, shown beside it meanwhile.
    next: Mutex<Option<Arc<Scene>>>,
    next_ask: Mutex<Option<Sender<Result<Vec<u8>, String>>>>,
    version: AtomicU64,
    /// How many times the scene on the program was switched for another (not changed).
    switches: AtomicU64,
    status: Mutex<(u32, u32, Vec<LayerStatus>)>,
    snapshot: Mutex<Option<SnapshotAsk>>,
    masks: Mutex<Option<PathBuf>>,
}

static SHARED: OnceLock<Shared> = OnceLock::new();

pub fn shared() -> &'static Shared {
    SHARED.get_or_init(Shared::default)
}

impl Shared {
    /// The scene now, and a number that changes whenever it does.
    pub fn scene(&self) -> (Arc<Scene>, u64) {
        let scene = self.scene.lock().unwrap().clone();
        (scene, self.version.load(Ordering::Relaxed))
    }

    /// The scene picked to go on next, if one is.
    pub fn next(&self) -> Option<Arc<Scene>> {
        self.next.lock().unwrap().clone()
    }

    pub fn take_next_ask(&self) -> Option<Sender<Result<Vec<u8>, String>>> {
        self.next_ask.lock().unwrap().take()
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }

    /// Changes whenever another scene was put on the program.
    pub fn switches(&self) -> u64 {
        self.switches.load(Ordering::Relaxed)
    }

    /// The pipeline's word on the canvas and the layers.
    pub fn report(&self, canvas: (u32, u32), layers: Vec<LayerStatus>) {
        *self.status.lock().unwrap() = (canvas.0, canvas.1, layers);
    }

    /// The program stopped: nothing is drawn.
    pub fn stopped(&self) {
        *self.status.lock().unwrap() = (0, 0, Vec::new());
        if let Some(ask) = self.snapshot.lock().unwrap().take() {
            let _ = ask.reply.send(Err("The program is not running.".into()));
        }
        if let Some(reply) = self.next_ask.lock().unwrap().take() {
            let _ = reply.send(Err("The program is not running.".into()));
        }
    }

    pub fn take_snapshot_ask(&self) -> Option<SnapshotAsk> {
        self.snapshot.lock().unwrap().take()
    }
}

/// Where mask pictures are kept; set once at start.
pub fn init(_app: &AppHandle) {
    let base = match crate::dev_var("AW_DATA_DIR") {
        Some(dir) => Some(PathBuf::from(dir)),
        None => crate::folders::data().ok(),
    };
    *shared().masks.lock().unwrap() = base.map(|b| b.join("studio-masks"));
}

fn mask_path(id: &str) -> Option<PathBuf> {
    // An id is the hex this module made: nothing that could name another file.
    if id.is_empty() || id.len() > 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let dir = shared().masks.lock().unwrap().clone()?;
    Some(dir.join(format!("{id}.mask")))
}

/// A saved mask picture: 8 bytes of width and height, then one byte a pixel.
pub fn load_mask(id: &str) -> Option<MaskImage> {
    let bytes = std::fs::read(mask_path(id)?).ok()?;
    let (head, pixels) = bytes.split_at_checked(8)?;
    let width = u32::from_le_bytes(head[..4].try_into().ok()?);
    let height = u32::from_le_bytes(head[4..].try_into().ok()?);
    (width > 0
        && height > 0
        && width <= MASK_MAX
        && height <= MASK_MAX
        && pixels.len() == (width * height) as usize)
        .then(|| MaskImage {
            width,
            height,
            pixels: pixels.to_vec(),
        })
}

fn table_path(id: &str) -> Option<PathBuf> {
    mask_path(id).map(|p| p.with_extension("table"))
}

/// A saved color table: 4 bytes of how many steps a side it has, then its squares side
/// by side, blue, green, red and alpha for each pixel.
pub fn load_table(id: &str) -> Option<Picture> {
    let bytes = std::fs::read(table_path(id)?).ok()?;
    let (head, pixels) = bytes.split_at_checked(4)?;
    let n = u32::from_le_bytes(head.try_into().ok()?);
    ((2..=TABLE_MAX).contains(&n) && pixels.len() == (n * n * n * 4) as usize).then(|| Picture {
        width: n * n,
        height: n,
        pixels: pixels.to_vec(),
    })
}

fn check(scene: &Scene) -> Result<(), String> {
    if scene.layers.len() > MAX_LAYERS {
        return Err(format!("A scene can have up to {MAX_LAYERS} video sources."));
    }
    if scene.layers.iter().any(|l| l.effects.len() > MAX_EFFECTS) {
        return Err(format!("A source can have up to {MAX_EFFECTS} effects."));
    }
    Ok(())
}

/// The scene picked to go on the program next (None: none is). The pipeline opens its
/// sources and draws it small on request (`next_scene_snapshot`); the program is not
/// changed. A source both scenes have stays open when the one takes the other's place.
#[tauri::command]
pub fn set_next_scene(scene: Option<Scene>) -> Result<(), String> {
    if let Some(scene) = &scene {
        check(scene)?;
    }
    let s = shared();
    let mut current = s.next.lock().unwrap();
    if current.as_deref() != scene.as_ref() {
        *current = scene.map(Arc::new);
        s.version.fetch_add(1, Ordering::Relaxed);
    }
    Ok(())
}

/// The next scene as the canvas would show it, as a small JPEG.
#[tauri::command]
pub async fn next_scene_snapshot() -> Result<Response, String> {
    let (reply, answer) = mpsc::channel();
    *shared().next_ask.lock().unwrap() = Some(reply);
    tauri::async_runtime::spawn_blocking(move || {
        answer
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| "no picture yet".to_string())?
            .map(Response::new)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Hands the pipeline the scene to draw from now on. `switched`: it is another scene
/// than the one before, not that one changed, so it comes in with the transition set in
/// the Studio's settings (`transition`).
#[tauri::command]
pub fn set_program_scene(scene: Scene, switched: Option<bool>) -> Result<(), String> {
    check(&scene)?;
    let s = shared();
    let mut current = s.scene.lock().unwrap();
    if **current != scene {
        *current = Arc::new(scene);
        if switched == Some(true) {
            s.switches.fetch_add(1, Ordering::Relaxed);
        }
        s.version.fetch_add(1, Ordering::Relaxed);
    }
    Ok(())
}

/// The canvas and how each layer of the scene is doing.
#[tauri::command]
pub fn program_layers() -> LayersView {
    let (width, height, layers) = shared().status.lock().unwrap().clone();
    LayersView {
        width,
        height,
        layers,
    }
}

/// One layer's picture with its effects applied, as a JPEG (grey squares where it is
/// see-through). The program's pipeline makes it with its next picture.
#[tauri::command]
pub async fn layer_snapshot(layer: u32) -> Result<Response, String> {
    let (reply, answer) = mpsc::channel();
    *shared().snapshot.lock().unwrap() = Some(SnapshotAsk { layer, reply });
    tauri::async_runtime::spawn_blocking(move || {
        answer
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| "no picture yet".to_string())?
            .map(Response::new)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Keeps a color table (a LUT) and gives its id, which a color table effect names.
/// `pixels` is `steps` squares of `steps` by `steps` side by side, one for each step of
/// blue, with red across and green down: red, green, blue and alpha for each pixel.
#[tauri::command]
pub fn save_table(steps: u32, pixels: Vec<u8>) -> Result<String, String> {
    if !(2..=TABLE_MAX).contains(&steps) {
        return Err(format!("A color table has 2 to {TABLE_MAX} steps a side."));
    }
    if pixels.len() != (steps * steps * steps * 4) as usize {
        return Err("The color table is not whole.".into());
    }
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in steps.to_le_bytes().iter().chain(pixels.iter()) {
        hash = (hash ^ *b as u64).wrapping_mul(0x100000001b3);
    }
    let id = format!("{hash:016x}");
    let path = table_path(&id).ok_or("Color tables have no folder.")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Could not make the folder for color tables: {e}"))?;
    }
    let mut bytes = Vec::with_capacity(4 + pixels.len());
    bytes.extend_from_slice(&steps.to_le_bytes());
    // Kept as the canvas reads it: blue first.
    for p in pixels.chunks_exact(4) {
        bytes.extend_from_slice(&[p[2], p[1], p[0], 255]);
    }
    std::fs::write(&path, bytes).map_err(|e| format!("Could not keep the color table: {e}"))?;
    Ok(id)
}

/// Keeps a mask picture (one byte a pixel: 255 keeps, 0 hides) and gives its id, which
/// a mask effect names.
#[tauri::command]
pub fn save_mask(width: u32, height: u32, pixels: Vec<u8>) -> Result<String, String> {
    if width == 0 || height == 0 || width > MASK_MAX || height > MASK_MAX {
        return Err(format!("A mask picture is at most {MASK_MAX} by {MASK_MAX}."));
    }
    if pixels.len() != (width * height) as usize {
        return Err("The mask picture is not whole.".into());
    }
    // The same picture gets the same id (FNV-1a over its size and pixels).
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in width
        .to_le_bytes()
        .iter()
        .chain(height.to_le_bytes().iter())
        .chain(pixels.iter())
    {
        hash = (hash ^ *b as u64).wrapping_mul(0x100000001b3);
    }
    let id = format!("{hash:016x}");
    let path = mask_path(&id).ok_or("Masks have no folder.")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Could not make the masks folder: {e}"))?;
    }
    let mut bytes = Vec::with_capacity(8 + pixels.len());
    bytes.extend_from_slice(&width.to_le_bytes());
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes.extend_from_slice(&pixels);
    std::fs::write(&path, bytes).map_err(|e| format!("Could not keep the mask picture: {e}"))?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scene_is_read_as_the_page_sends_it() {
        let scene: Scene = serde_json::from_str(
            r##"{"layers":[
                {"id":2,"source":{"kind":"camera","id":"c","name":"Webcam"},"on":true,
                 "place":{"x":0.8,"y":0.8,"w":0.3,"h":0.3,"rotation":10,"flipH":true,"flipV":false},
                 "effects":[
                   {"id":1,"on":true,"kind":"chromaKey","color":"#00ff00","similarity":0.4,"smoothness":0.08,"spill":0.1},
                   {"id":2,"on":false,"kind":"sharpen","amount":0.5},
                   {"id":3,"on":true,"kind":"crop","left":0.1,"top":0,"right":0.1,"bottom":0}]},
                {"id":1,"source":{"kind":"display","device":"\\\\.\\DISPLAY1"},"on":true}]}"##,
        )
        .unwrap();
        assert_eq!(scene.layers.len(), 2);
        assert!(scene.layers[1].place.is_none() && scene.layers[1].effects.is_empty());
        // The lowest in the list is applied first; what is off is left out.
        let chain = scene.layers[0].chain();
        assert!(matches!(chain[0], Effect::Crop { .. }));
        assert!(matches!(chain[1], Effect::ChromaKey { .. }));
        assert_eq!(chain.len(), 2);
        assert!(scene.layers[0].place.unwrap().flip_h);
    }

    #[test]
    fn a_resized_source_keeps_its_scale_not_its_frame() {
        let place = Place { x: 0.5, y: 0.5, w: 0.5, h: 0.5, rotation: 0.0, flip_h: false, flip_v: false };
        // Set for 800 by 600; the window is 1600 by 600 now: twice as wide, as tall as before.
        let now = sized(place, Some([800, 600]), (1600, 600));
        assert_eq!((now.w, now.h, now.x), (1.0, 0.5, 0.5));
        // Nothing known of the size it was set for, or no picture yet: as it is.
        assert_eq!(sized(place, None, (1600, 600)), place);
        assert_eq!(sized(place, Some([800, 600]), (0, 0)), place);
    }

    #[test]
    fn mask_ids_name_no_other_file() {
        assert!(mask_path("../settings").is_none());
        assert!(mask_path("").is_none());
        assert!(mask_path("zz").is_none());
    }
}
