//! Cleaning up (Settings › Privacy, the brush at the bottom): deletes what the app keeps
//! on this PC and can do without. Nothing of the user's goes: the ID and keys, friends,
//! groups, chats, preferences, themes, stickers, sound buttons, plugins and their own
//! files, recordings and clips all stay.
//!
//! What goes:
//! - the logs: the crash log, and the debug log with the one of the run before (the log
//!   being written now, while debug mode is on, stays);
//! - the viewer rewind cache, unless a channel is being watched;
//! - the Studio's replay cache, unless the Studio is recording into it (a recording that
//!   was never saved, `studio-recording`, is the user's and stays);
//! - emote pictures fetched for streams' chats, but those of the last few minutes;
//! - what plugins' programs were unpacked and compiled into, for plugins that are gone or
//!   were replaced by another version;
//! - what a run that ended badly left behind: a plugin half taken in, and a rewind cache
//!   in the temporary folder.
//!
//! Files sent in chats are not here: they are deleted every time the app closes. The web
//! view's own cache is not here either: it is the web view's to clear, and its storage
//! beside it holds the page's preferences.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Serialize;
use tauri::{AppHandle, Manager};

/// Emote pictures younger than this may be on screen now.
const PICTURES_IN_USE: Duration = Duration::from_secs(10 * 60);
/// A file being written (a plugin being taken in) is younger than this.
const BEING_WRITTEN: Duration = Duration::from_secs(10 * 60);

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cleaned {
    /// Bytes deleted.
    bytes: u64,
    /// What was left because it is in use, in words ("the rewind cache").
    left: Vec<String>,
}

/// The size of a file, or of everything in a folder.
fn size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return 0 };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| size(&e.path())).sum()
}

/// Deletes a file or folder. Gives the bytes that went (none if it is still there).
fn delete(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return 0 };
    let bytes = size(path);
    let gone = if meta.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
    match gone {
        Ok(()) => bytes,
        Err(e) => {
            eprintln!("clean up: could not delete {}: {e}", path.display());
            bytes.saturating_sub(size(path))
        }
    }
}

fn older_than(path: &Path, age: Duration) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .is_ok_and(|at| SystemTime::now().duration_since(at).is_ok_and(|d| d > age))
}

/// Empties a rewind or recording cache's folder (`aw_cache`: an index, its segments and a
/// lock file), keeping whatever else is in the folder. None when an app has it open (the
/// lock file is locked for as long as it does).
pub(crate) fn empty_cache(dir: &Path) -> Option<u64> {
    if !dir.is_dir() {
        return Some(0);
    }
    let lock = dir.join("lock");
    if lock.exists() {
        let file = std::fs::OpenOptions::new().write(true).open(&lock).ok()?;
        file.try_lock().ok()?;
        // Held until the files are gone.
        let bytes = ["index.db", "index.db-wal", "index.db-shm", "segments"].iter().map(|n| delete(&dir.join(n))).sum();
        drop(file);
        let _ = std::fs::remove_file(&lock);
        return Some(bytes);
    }
    Some(["index.db", "index.db-wal", "index.db-shm", "segments"].iter().map(|n| delete(&dir.join(n))).sum())
}

/// `LOCALAPPDATA\Anchor Watch`, or a test copy's own folder.
fn local() -> Option<PathBuf> {
    crate::dev_var("AW_DATA_DIR").map(PathBuf::from).or_else(|| crate::folders::local().ok())
}

fn logs(cleaned: &mut Cleaned) {
    let Some(dir) = crate::crash::folder() else { return };
    cleaned.bytes += delete(&dir.join("crash.log"));
    cleaned.bytes += crate::debuglog::delete_logs();
}

fn pictures(cleaned: &mut Cleaned) {
    let Some(dir) = local().map(|l| l.join("cache").join("stream-images")) else { return };
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if older_than(&entry.path(), PICTURES_IN_USE) {
            cleaned.bytes += delete(&entry.path());
        }
    }
}

/// Rewind caches in the temporary folder (`anchor-watch-cache-<process>`) whose app is
/// gone: one still in use has its lock held.
fn temporary(cleaned: &mut Cleaned) {
    for entry in std::fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with("anchor-watch-cache-")
            && let Some(bytes) = empty_cache(&entry.path())
        {
            cleaned.bytes += bytes;
            let _ = std::fs::remove_dir(entry.path());
        }
    }
}

/// Deletes what the app can do without. Says how much went, and what was in use.
#[tauri::command]
pub async fn clean_up(app: AppHandle) -> Result<Cleaned, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut cleaned = Cleaned::default();
        logs(&mut cleaned);
        match app.state::<crate::watch::WatchState>().clear_rewind() {
            Some(bytes) => cleaned.bytes += bytes,
            None => cleaned.left.push("the rewind cache (a channel is being watched)".into()),
        }
        if let Some(replay) = (crate::dev_var("AW_DATA_DIR").is_none()).then(|| crate::folders::local().ok()).flatten().map(|l| l.join("studio-replay")) {
            match empty_cache(&replay) {
                Some(bytes) => cleaned.bytes += bytes,
                None => cleaned.left.push("the Studio's replay cache (it is recording)".into()),
            }
        }
        pictures(&mut cleaned);
        for stale in crate::plugins::stale_files(BEING_WRITTEN) {
            cleaned.bytes += delete(&stale);
        }
        temporary(&mut cleaned);
        println!("clean up: {} bytes deleted; left: {:?}", cleaned.bytes, cleaned.left);
        cleaned
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cache_is_emptied_unless_it_is_open_and_what_is_beside_it_stays() {
        let dir = std::env::temp_dir().join(format!("aw-cleanup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("segments")).unwrap();
        std::fs::create_dir_all(dir.join("blobs")).unwrap();
        std::fs::write(dir.join("segments").join("1.awc"), [0u8; 100]).unwrap();
        std::fs::write(dir.join("index.db"), [0u8; 10]).unwrap();
        std::fs::write(dir.join("blobs").join("kept"), b"x").unwrap();
        let lock = std::fs::File::create(dir.join("lock")).unwrap();
        lock.lock().unwrap();
        assert_eq!(empty_cache(&dir), None);
        assert!(dir.join("segments").join("1.awc").exists());
        drop(lock);
        assert_eq!(empty_cache(&dir), Some(110));
        assert!(!dir.join("segments").exists() && !dir.join("index.db").exists() && !dir.join("lock").exists());
        assert!(dir.join("blobs").join("kept").exists());
        assert_eq!(empty_cache(&dir.join("not there")), Some(0));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
