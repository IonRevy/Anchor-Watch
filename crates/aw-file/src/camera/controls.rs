//! A camera's own settings: what its driver lets an app change (brightness, exposure,
//! focus, zoom...), which is done in the camera, before any picture leaves it.
//!
//! Windows has two sets, both asked of the camera's media source: the picture's
//! (`IAMVideoProcAmp`) and the lens's (`IAMCameraControl`). A camera offers some of each,
//! each with a range, a step, a default, and for some a mode in which the camera sets it
//! itself.
//!
//! Whoever holds a [`super::CameraReader`] is on a thread of its own, so the controls of
//! every open camera are kept here by the camera's id, for any thread to list and set:
//! [`controls`], [`set`], [`defaults`]. What should be set whenever a camera is opened is
//! told with [`remember`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use anyhow::{Context, Result, anyhow, bail};
use aw_encode::mf::MediaFoundation;
use windows::Win32::Media::DirectShow::{IAMCameraControl, IAMVideoProcAmp};
use windows::Win32::Media::MediaFoundation::IMFMediaSource;
use windows::core::Interface;

/// The camera sets the value itself (`VideoProcAmp_Flags_Auto`, `CameraControl_Flags_Auto`:
/// the same in both sets).
const AUTO: i32 = 1;
const MANUAL: i32 = 2;

/// Which of the two sets a control is in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Set {
    Picture,
    Lens,
}

/// Every control Windows knows: its key (what it is saved under), its name, its set and
/// its number there.
const KNOWN: [(&str, &str, Set, i32); 17] = [
    ("brightness", "Brightness", Set::Picture, 0),
    ("contrast", "Contrast", Set::Picture, 1),
    ("saturation", "Saturation", Set::Picture, 3),
    ("hue", "Hue", Set::Picture, 2),
    ("sharpness", "Sharpness", Set::Picture, 4),
    ("gamma", "Gamma", Set::Picture, 5),
    ("whiteBalance", "White balance", Set::Picture, 7),
    ("backlight", "Backlight compensation", Set::Picture, 8),
    ("gain", "Gain", Set::Picture, 9),
    ("color", "Color", Set::Picture, 6),
    ("exposure", "Exposure", Set::Lens, 4),
    ("focus", "Focus", Set::Lens, 6),
    ("zoom", "Zoom", Set::Lens, 3),
    ("pan", "Pan", Set::Lens, 0),
    ("tilt", "Tilt", Set::Lens, 1),
    ("roll", "Roll", Set::Lens, 2),
    ("iris", "Iris", Set::Lens, 5),
];

/// One control of a camera, as it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraControl {
    /// What it is saved under: "brightness", "exposure"...
    pub key: &'static str,
    pub name: &'static str,
    pub min: i32,
    pub max: i32,
    pub step: i32,
    pub default: i32,
    pub value: i32,
    /// The camera sets it itself; None for a control that has no such mode.
    pub auto: Option<bool>,
    /// Whether the camera's default is to set it itself.
    pub default_auto: bool,
}

/// A value to give a control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub key: String,
    pub value: i32,
    pub auto: bool,
}

/// An open camera's two sets of controls. They are the media source's own, which Media
/// Foundation makes free-threaded: any thread that has started COM may call them.
struct Open {
    token: u64,
    picture: Option<IAMVideoProcAmp>,
    lens: Option<IAMCameraControl>,
}

unsafe impl Send for Open {}

static OPEN: Mutex<Option<HashMap<String, Open>>> = Mutex::new(None);
static WANTED: Mutex<Option<HashMap<String, Vec<Wanted>>>> = Mutex::new(None);
static TOKENS: AtomicU64 = AtomicU64::new(1);

fn lock<T>(m: &'static Mutex<Option<HashMap<String, T>>>) -> MutexGuard<'static, Option<HashMap<String, T>>> {
    let mut guard = m.lock().unwrap_or_else(PoisonError::into_inner);
    guard.get_or_insert_with(HashMap::new);
    guard
}

impl Open {
    fn range(&self, set: Set, number: i32) -> Option<(i32, i32, i32, i32, i32)> {
        let (mut min, mut max, mut step, mut default, mut caps) = (0, 0, 0, 0, 0);
        unsafe {
            match set {
                Set::Picture => self
                    .picture
                    .as_ref()?
                    .GetRange(number, &mut min, &mut max, &mut step, &mut default, &mut caps),
                Set::Lens => self
                    .lens
                    .as_ref()?
                    .GetRange(number, &mut min, &mut max, &mut step, &mut default, &mut caps),
            }
            .ok()?;
        }
        // A control with nothing to choose between is not one.
        (max > min).then_some((min, max, step.max(1), default, caps))
    }

    fn get(&self, set: Set, number: i32) -> Option<(i32, i32)> {
        let (mut value, mut flags) = (0, 0);
        unsafe {
            match set {
                Set::Picture => self.picture.as_ref()?.Get(number, &mut value, &mut flags),
                Set::Lens => self.lens.as_ref()?.Get(number, &mut value, &mut flags),
            }
            .ok()?;
        }
        Some((value, flags))
    }

    fn put(&self, set: Set, number: i32, value: i32, flags: i32) -> Result<()> {
        unsafe {
            match set {
                Set::Picture => self
                    .picture
                    .as_ref()
                    .context("the camera has no such setting")?
                    .Set(number, value, flags),
                Set::Lens => self
                    .lens
                    .as_ref()
                    .context("the camera has no such setting")?
                    .Set(number, value, flags),
            }
            .context("the camera did not take the setting")
        }
    }

    fn control(&self, known: &(&'static str, &'static str, Set, i32)) -> Option<CameraControl> {
        let (key, name, set, number) = *known;
        let (min, max, step, default, caps) = self.range(set, number)?;
        let (value, flags) = self.get(set, number)?;
        Some(CameraControl {
            key,
            name,
            min,
            max,
            step,
            default,
            value: value.clamp(min, max),
            auto: (caps & AUTO != 0).then_some(flags & AUTO != 0),
            // Cameras report every mode they have, not which one they start in; one
            // that can set a value itself does so until told otherwise.
            default_auto: caps & AUTO != 0,
        })
    }

    fn all(&self) -> Vec<CameraControl> {
        KNOWN.iter().filter_map(|k| self.control(k)).collect()
    }

    /// Gives one control a value, kept inside its range and on its steps. A control the
    /// camera does not have is an error.
    fn apply(&self, key: &str, value: i32, auto: bool) -> Result<CameraControl> {
        let known = KNOWN
            .iter()
            .find(|k| k.0 == key)
            .with_context(|| format!("there is no camera setting called {key}"))?;
        let (_, _, set, number) = *known;
        let (min, max, step, _, caps) = self
            .range(set, number)
            .context("the camera has no such setting")?;
        let value = min + ((value.clamp(min, max) - min) as f64 / step as f64).round() as i32 * step;
        let flags = if auto && caps & AUTO != 0 { AUTO } else { MANUAL };
        self.put(set, number, value.clamp(min, max), flags)?;
        self.control(known).context("the camera has no such setting")
    }
}

/// A camera was opened: its controls are kept for [`controls`] and [`set`], and what was
/// told with [`remember`] is set. The number is for [`closed`].
pub(super) fn opened(id: &str, source: &IMFMediaSource) -> u64 {
    let open = Open {
        token: TOKENS.fetch_add(1, Ordering::Relaxed),
        picture: source.cast().ok(),
        lens: source.cast().ok(),
    };
    let token = open.token;
    let wanted = lock(&WANTED).as_ref().and_then(|w| w.get(id).cloned());
    for want in wanted.unwrap_or_default() {
        // A setting the camera no longer has, or will not take, is left.
        let _ = open.apply(&want.key, want.value, want.auto);
    }
    lock(&OPEN)
        .get_or_insert_with(HashMap::new)
        .insert(id.to_string(), open);
    token
}

/// The camera `opened` gave `token` for was closed.
pub(super) fn closed(id: &str, token: u64) {
    let mut open = lock(&OPEN);
    let map = open.get_or_insert_with(HashMap::new);
    if map.get(id).is_some_and(|o| o.token == token) {
        map.remove(id);
    }
}

fn with<T>(id: &str, f: impl FnOnce(&Open) -> Result<T>) -> Result<T> {
    // The camera's controls are COM objects: this thread may never have started COM.
    let _mf = MediaFoundation::start()?;
    let open = lock(&OPEN);
    let camera = open
        .as_ref()
        .and_then(|m| m.get(id))
        .ok_or_else(|| anyhow!("the camera is not open"))?;
    f(camera)
}

/// The controls camera `id` offers, as they are now. None if no [`super::CameraReader`]
/// has it open.
pub fn controls(id: &str) -> Option<Vec<CameraControl>> {
    with(id, |camera| Ok(camera.all())).ok()
}

/// Gives one control of the open camera `id` a value (kept inside its range), or has the
/// camera set it itself (`auto`, for a control that can). Gives the control as it then is.
pub fn set(id: &str, key: &str, value: i32, auto: bool) -> Result<CameraControl> {
    with(id, |camera| camera.apply(key, value, auto))
}

/// Puts every control of the open camera `id` back to the camera's default, and gives
/// them as they then are.
pub fn defaults(id: &str) -> Result<Vec<CameraControl>> {
    with(id, |camera| {
        let mut failed = None;
        for control in camera.all() {
            if let Err(e) = camera.apply(control.key, control.default, control.default_auto) {
                failed = Some(e.context(control.name));
            }
        }
        match failed {
            Some(e) if camera.all().is_empty() => bail!(e),
            _ => Ok(camera.all()),
        }
    })
}

/// What to set whenever camera `id` is opened from now on (nothing, if `wanted` is
/// empty). An open camera is not touched.
pub fn remember(id: &str, wanted: Vec<Wanted>) {
    let mut all = lock(&WANTED);
    let map = all.get_or_insert_with(HashMap::new);
    if wanted.is_empty() {
        map.remove(id);
    } else {
        map.insert(id.to_string(), wanted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_camera_that_is_not_open_has_no_controls() {
        assert_eq!(controls("no such camera"), None);
        assert!(set("no such camera", "brightness", 1, false).is_err());
        assert!(defaults("no such camera").is_err());
        // Remembering for a camera that is not there is fine, and forgetting too.
        remember(
            "no such camera",
            vec![Wanted {
                key: "brightness".into(),
                value: 1,
                auto: false,
            }],
        );
        remember("no such camera", Vec::new());
    }

    #[test]
    fn every_control_has_a_key_of_its_own() {
        let mut keys: Vec<&str> = KNOWN.iter().map(|k| k.0).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), KNOWN.len());
    }

    /// By hand, with a camera plugged in and free: lists its controls, moves the first
    /// one a step and puts it back.
    #[test]
    #[ignore]
    fn the_first_camera_lists_and_takes_its_controls() {
        let _mf = MediaFoundation::start().unwrap();
        let camera = crate::cameras().unwrap().into_iter().next().expect("a camera");
        let (device, _context) = crate::tests::device();
        let _reader = crate::CameraReader::begin(&camera.id, &device, 720, 30).unwrap();
        let all = controls(&camera.id).expect("open");
        for c in &all {
            eprintln!(
                "{:<24} {:>6} to {:<6} step {:<4} default {:<6} now {:<6} auto {:?}",
                c.name, c.min, c.max, c.step, c.default, c.value, c.auto
            );
        }
        let Some(first) = all.iter().find(|c| c.auto.is_none()) else {
            return;
        };
        let other = if first.value + first.step <= first.max {
            first.value + first.step
        } else {
            first.value - first.step
        };
        let changed = set(&camera.id, first.key, other, false).unwrap();
        assert_eq!(changed.value, other, "{}", first.name);
        let back = set(&camera.id, first.key, first.value, false).unwrap();
        assert_eq!(back.value, first.value);
    }
}
