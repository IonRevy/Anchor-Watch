//! The Studio's scenes, kept in a file as well as in the page's own storage.
//!
//! The page works from its storage (`aw.studio.scenes`), which the web view can lose or
//! hand back damaged, and a scene can be hours of work. So every change is also written
//! here, to `scenes.json` in the data folder, and the page reads it back when its own
//! copy is missing or cannot be used. Before a copy that is more than [`AGE`] old is
//! written over, it is put aside as `scenes.<time>.json`; the newest [`KEPT`] of those
//! stay. Text the page could not use is kept too (`scenes.unreadable.<time>.json`),
//! never thrown away.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The most a scene file holds. Far more than any real set of scenes.
const MAX: usize = 8 * 1024 * 1024;
/// A copy older than this is put aside before it is written over.
const AGE: Duration = Duration::from_secs(60 * 60);
/// How many copies put aside are kept.
const KEPT: usize = 10;

fn folder() -> Result<PathBuf, String> {
    crate::crash::folder().ok_or_else(|| "The app's data folder could not be found.".to_string())
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Drops the oldest files whose names start with `prefix`, beyond the newest [`KEPT`].
fn thin(dir: &std::path::Path, prefix: &str) {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(prefix) && n.ends_with(".json") && n != "scenes.json"))
        .collect();
    // The time is in the name, in digits of one length: by name is by age.
    found.sort();
    let extra = found.len().saturating_sub(KEPT);
    for old in found.into_iter().take(extra) {
        let _ = std::fs::remove_file(old);
    }
}

fn is_scenes(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text).is_ok_and(|v| v["scenes"].as_array().is_some_and(|s| !s.is_empty()))
}

/// Writes the scenes as the page has them now.
#[tauri::command(async)]
pub fn keep_scenes(text: String) -> Result<(), String> {
    if text.len() > MAX || !is_scenes(&text) {
        return Err("Those are not scenes.".into());
    }
    let dir = folder()?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("scenes.json");
    if let Ok(was) = std::fs::read(&path) {
        if was == text.as_bytes() {
            return Ok(());
        }
        let old = std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|at| at.elapsed().ok()).is_some_and(|age| age >= AGE);
        if old {
            let _ = std::fs::copy(&path, dir.join(format!("scenes.{:012}.json", now())));
            thin(&dir, "scenes.0");
        }
    }
    let temp = dir.join("scenes.tmp");
    std::fs::write(&temp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&temp, &path).map_err(|e| e.to_string())
}

/// The scenes last written, for a page whose own copy is gone or cannot be used: the
/// file, or the newest copy put aside that can be read.
#[tauri::command(async)]
pub fn kept_scenes() -> Option<String> {
    let dir = folder().ok()?;
    let mut tries = vec![dir.join("scenes.json")];
    let mut aside: Vec<PathBuf> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("scenes.0") && n.ends_with(".json")))
        .collect();
    aside.sort();
    tries.extend(aside.into_iter().rev());
    tries.into_iter().filter_map(|p| std::fs::read_to_string(p).ok()).find(|text| text.len() <= MAX && is_scenes(text))
}

/// Keeps text the page found in its storage and could not use as scenes.
#[tauri::command(async)]
pub fn keep_unreadable_scenes(text: String) -> Result<(), String> {
    if text.is_empty() || text.len() > MAX {
        return Ok(());
    }
    let dir = folder()?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(format!("scenes.unreadable.{:012}.json", now())), text).map_err(|e| e.to_string())?;
    thin(&dir, "scenes.unreadable.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_text_with_scenes_in_it_is_kept() {
        assert!(is_scenes(r#"{"scenes":[{"id":1,"name":"Scene 1","layers":[]}],"active":1}"#));
        assert!(!is_scenes(r#"{"scenes":[]}"#));
        assert!(!is_scenes("null"));
        assert!(!is_scenes("{ not json"));
    }
}
