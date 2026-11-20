//! A camera's own settings (brightness, exposure, focus, zoom...), for the page: the
//! Studio shows them as the "Camera" entry of a camera source's effects.
//!
//! The settings are the camera's, changed in the camera itself (`aw_file::camera::controls`),
//! so they are the same wherever that camera is shown. What the user set is saved by
//! camera, and set again whenever the camera is opened: most cameras forget when they
//! lose power.

use std::collections::HashMap;

use aw_file::camera::controls::{self, CameraControl, Wanted};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::settings::Settings;

/// Camera id -> control key -> what the user set.
const KEY: &str = "camera.controls";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Saved {
    value: i32,
    auto: bool,
}

type Store = HashMap<String, HashMap<String, Saved>>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlView {
    key: &'static str,
    name: &'static str,
    min: i32,
    max: i32,
    step: i32,
    default: i32,
    value: i32,
    /// The camera sets it itself; null for a control with no such mode.
    auto: Option<bool>,
}

impl From<CameraControl> for ControlView {
    fn from(c: CameraControl) -> Self {
        Self {
            key: c.key,
            name: c.name,
            min: c.min,
            max: c.max,
            step: c.step,
            default: c.default,
            value: c.value,
            auto: c.auto,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraControlsView {
    /// The camera is open, so its settings can be read and changed.
    open: bool,
    controls: Vec<ControlView>,
}

fn wanted(saved: &HashMap<String, Saved>) -> Vec<Wanted> {
    saved
        .iter()
        .map(|(key, s)| Wanted {
            key: key.clone(),
            value: s.value,
            auto: s.auto,
        })
        .collect()
}

/// Tells the cameras what was saved for each, once, as the app starts.
pub fn init(settings: &Settings) {
    for (id, saved) in settings.get::<Store>(KEY).unwrap_or_default() {
        controls::remember(&id, wanted(&saved));
    }
}

fn view(id: &str) -> CameraControlsView {
    let found = controls::controls(id);
    CameraControlsView {
        open: found.is_some(),
        controls: found.unwrap_or_default().into_iter().map(Into::into).collect(),
    }
}

/// The settings camera `id` offers, as they are now. A camera nothing has open has none
/// to show (`open` false).
#[tauri::command]
pub async fn camera_controls(id: String) -> CameraControlsView {
    view(&id)
}

/// Gives one setting of the open camera a value, or has the camera set it itself, and
/// saves that for the next time the camera is opened.
#[tauri::command]
pub async fn set_camera_control(
    settings: State<'_, Settings>,
    id: String,
    key: String,
    value: i32,
    auto: bool,
) -> Result<ControlView, String> {
    let now = controls::set(&id, &key, value, auto).map_err(|e| format!("{e:#}"))?;
    let mut store = settings.get::<Store>(KEY).unwrap_or_default();
    let saved = store.entry(id.clone()).or_default();
    saved.insert(
        now.key.to_string(),
        Saved {
            value: now.value,
            auto: now.auto.unwrap_or(false),
        },
    );
    controls::remember(&id, wanted(saved));
    settings.set(KEY, &store);
    Ok(now.into())
}

/// Puts every setting of the open camera back to the camera's own default, and forgets
/// what was saved for it.
#[tauri::command]
pub async fn reset_camera_controls(settings: State<'_, Settings>, id: String) -> Result<CameraControlsView, String> {
    controls::defaults(&id).map_err(|e| format!("{e:#}"))?;
    let mut store = settings.get::<Store>(KEY).unwrap_or_default();
    store.remove(&id);
    controls::remember(&id, Vec::new());
    settings.set(KEY, &store);
    Ok(view(&id))
}
