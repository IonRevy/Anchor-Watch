//! Starting over (Settings › Privacy): Reset App and Delete All Data.
//!
//! Neither deletes anything while the app runs: the database, the keys and the web
//! view's storage are open then, and Windows does not delete open files. The command
//! leaves a note in the data folder (`reset.pending`) and restarts the app; the new run
//! reads the note before it opens anything, deletes, and starts as if for the first time.
//!
//! - `preferences` (Reset App): every preference and the saved themes: the settings,
//!   saved encoder settings and audio tracks in the database, the `themes` folder, and
//!   the web view's storage (the page's own preferences: voice, hot keys, plugins, the
//!   Studio's scenes). The ID and keys, friends, groups, chats, stickers, sound buttons,
//!   the keys for /claude and /gpt and the list of clips stay.
//! - `all` (Delete All Data): everything in the app's data folders: settings, keys and
//!   ID, friends, groups, chats, sound buttons, stickers, themes, caches, and other
//!   copies' profiles; and the keys for /claude and /gpt.
//!
//! Recordings and clips are never touched: they are in `Videos\Anchor Clips`, outside
//! these folders.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

const NOTE: &str = "reset.pending";
const APP_FOLDER: &str = crate::folders::NAME;
/// The preferences every profile shares, in the data folder.
const DATABASE: &str = "anchor-watch.db";

#[derive(Serialize, Deserialize)]
struct Pending {
    mode: String,
}

/// Why a reset cannot be done now, if it cannot: another copy of the app is open. Its
/// files could not be deleted, and it would write its friends and groups back.
fn blocked() -> Option<String> {
    // A copy pointed at its own folder (a test) claims no profile of the user's.
    let own = usize::from(crate::dev_var("AW_DATA_DIR").is_none());
    (crate::social::copies_open() > own).then(|| {
        "Another copy of Anchor Watch is open. Close every other copy first, then try again."
            .to_string()
    })
}

/// Says whether a reset can be done now (an error says why not), before the page tells
/// friends and groups that we are leaving (when everything is deleted).
#[tauri::command]
pub fn reset_ready() -> Result<(), String> {
    blocked().map_or(Ok(()), Err)
}

/// The data folder without an app handle: `AW_DATA_DIR`, or the app's folder in
/// `%APPDATA%`. The flag says it is the real one (so its local folder goes too).
fn data_dir() -> Option<(PathBuf, bool)> {
    if let Some(dir) = crate::dev_var("AW_DATA_DIR") {
        return Some((PathBuf::from(dir), false));
    }
    let roaming = std::env::var_os("APPDATA")?;
    Some((PathBuf::from(roaming).join(APP_FOLDER), true))
}

fn local_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(APP_FOLDER))
}

/// Leaves the note and restarts the app. `mode` is `preferences` or `all`.
#[tauri::command]
pub fn reset_app(app: AppHandle, mode: String) -> Result<(), String> {
    if mode != "all" && mode != "preferences" {
        return Err("Unknown kind of reset.".into());
    }
    if let Some(why) = blocked() {
        return Err(why);
    }
    let (dir, _) = data_dir().ok_or("Could not find the app's data folder.")?;
    let everything = mode == "all";
    let note = serde_json::to_vec(&Pending { mode }).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not prepare the reset: {e}"))?;
    std::fs::write(dir.join(NOTE), note)
        .map_err(|e| format!("Could not prepare the reset: {e}"))?;
    // The keys for /claude and /gpt and the streaming services' sign-ins are in Windows
    // Credential Manager, not in a folder. They are no preference: only deleting
    // everything forgets them.
    if everything {
        crate::llm::forget_keys();
        crate::services::forget_all();
    }
    std::thread::spawn(move || {
        // Long enough for the answer to reach the page.
        std::thread::sleep(Duration::from_millis(300));
        app.restart();
    });
    Ok(())
}

/// At the very start of a run: does the reset a note asks for, if there is one.
pub fn run_pending() {
    let Some((dir, real)) = data_dir() else {
        return;
    };
    let note = dir.join(NOTE);
    let Ok(bytes) = std::fs::read(&note) else {
        return;
    };
    // The note goes first: whatever happens next, a later run never deletes again.
    if std::fs::remove_file(&note).is_err() {
        return;
    }
    let Ok(pending) = serde_json::from_slice::<Pending>(&bytes) else {
        return;
    };
    // The run that asked is still closing: its files are open for a moment more.
    std::thread::sleep(Duration::from_millis(700));
    let until = Instant::now() + Duration::from_secs(8);
    match pending.mode.as_str() {
        "all" => {
            empty(&dir, &[], until);
            if real && let Some(local) = local_dir() {
                empty(&local, &[], until);
            }
        }
        "preferences" => {
            reset_preferences(&dir, until);
            // The page's own preferences (the web view's storage).
            if real && let Some(local) = local_dir() {
                remove(&local.join("EBWebView"), until);
            }
        }
        _ => {}
    }
}

/// Reset App in the data folder `dir`: the preferences in the database go (the name
/// and the list of clips stay in it), and so do the saved themes. Nothing else in the
/// folder is touched: the ID, friends, groups, chats, stickers and sound buttons stay.
fn reset_preferences(dir: &Path, until: Instant) {
    let database = dir.join(DATABASE);
    if database.exists() {
        // The run that asked may still have it open for a moment.
        loop {
            let done = aw_db::Db::open(&database).and_then(|opened| opened.db.reset_preferences());
            match done {
                Ok(()) => break,
                Err(e) if Instant::now() >= until => {
                    eprintln!("reset: could not reset the preferences: {e:#}");
                    break;
                }
                Err(_) => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    }
    remove(&dir.join("themes"), until);
}

/// Deletes everything in `dir` but the entries named in `keep`.
fn empty(dir: &Path, keep: &[&str], until: Instant) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if keep
            .iter()
            .any(|k| entry.file_name().eq_ignore_ascii_case(k))
        {
            continue;
        }
        remove(&entry.path(), until);
    }
}

/// Deletes a file or folder, trying again until `until` while something still has it open.
fn remove(path: &Path, until: Instant) {
    loop {
        let result = match std::fs::symlink_metadata(path) {
            Err(_) => return,
            Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
            Ok(_) => std::fs::remove_file(path),
        };
        if result.is_ok() || Instant::now() >= until {
            if let Err(e) = result {
                eprintln!("reset: could not delete {}: {e}", path.display());
            }
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emptying_keeps_what_is_named_and_nothing_else() {
        let dir = std::env::temp_dir().join(format!("aw-reset-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sounds")).unwrap();
        std::fs::create_dir_all(dir.join("cache").join("deep")).unwrap();
        std::fs::write(dir.join("sounds").join("horn.opus"), b"x").unwrap();
        std::fs::write(dir.join("cache").join("deep").join("a"), b"x").unwrap();
        std::fs::write(dir.join("identity.bin"), b"x").unwrap();
        let until = Instant::now() + Duration::from_secs(2);

        empty(&dir, &["sounds"], until);
        assert!(dir.join("sounds").join("horn.opus").exists());
        assert!(!dir.join("identity.bin").exists());
        assert!(!dir.join("cache").exists());

        empty(&dir, &[], until);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn resetting_preferences_leaves_the_account_and_the_clips() {
        let dir = std::env::temp_dir().join(format!("aw-reset-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["themes", "sounds", "stickers"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
            std::fs::write(dir.join(folder).join("one"), b"x").unwrap();
        }
        std::fs::write(dir.join("identity.bin"), b"x").unwrap();
        {
            let db = aw_db::Db::open(&dir.join(DATABASE)).unwrap().db;
            db.set_display_name("Chris").unwrap();
            db.set_setting("voice.autoTracks", &true).unwrap();
        }

        reset_preferences(&dir, Instant::now() + Duration::from_secs(2));
        assert!(!dir.join("themes").exists());
        assert!(dir.join("sounds").join("one").exists());
        assert!(dir.join("stickers").join("one").exists());
        assert!(dir.join("identity.bin").exists());
        let db = aw_db::Db::open(&dir.join(DATABASE)).unwrap().db;
        assert_eq!(db.display_name().unwrap().as_deref(), Some("Chris"));
        assert_eq!(db.setting::<bool>("voice.autoTracks").unwrap(), None);
        drop(db);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
