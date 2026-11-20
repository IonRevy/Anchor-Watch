//! The files the host dropped on a window in this run.
//!
//! The page names files by path when it asks the app to open one (a sound file to make a
//! bite from, a file to send in a chat). Only a file the host dropped may be opened, so a
//! page script can read nothing else on disk. The list lives in memory only: the page
//! asks for a file right after the drop, so nothing is kept between runs.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// How many paths are kept (a file can take two: as given and as resolved); the oldest
/// are let go.
const MAX_KEPT: usize = 128;

/// The files the host dropped, as given and as Windows resolves them (`canonicalize`), so
/// a path written another way for the same file still matches.
static CHOSEN: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Adds files the host dropped just now.
pub fn remember(paths: &[PathBuf]) {
    let mut chosen = CHOSEN.lock().unwrap();
    for path in paths {
        add(&mut chosen, path);
    }
    if chosen.len() > MAX_KEPT {
        let extra = chosen.len() - MAX_KEPT;
        chosen.drain(..extra);
    }
}

fn add(chosen: &mut Vec<PathBuf>, path: &Path) {
    for form in [Some(path.to_path_buf()), std::fs::canonicalize(path).ok()]
        .into_iter()
        .flatten()
    {
        if !chosen.contains(&form) {
            chosen.push(form);
        }
    }
}

/// Checks that the host dropped this file, in words for the page if not.
pub fn chosen(path: &Path) -> Result<(), String> {
    let chosen = CHOSEN.lock().unwrap();
    let known = chosen.iter().any(|p| p == path)
        || std::fs::canonicalize(path).is_ok_and(|c| chosen.contains(&c));
    if known {
        Ok(())
    } else {
        Err("Drop the file on the window first.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_chosen_files_may_be_opened() {
        let dir = std::env::temp_dir().join(format!("aw-chosen-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let picked = dir.join("picked.mp4");
        let other = dir.join("other.mp4");
        std::fs::write(&picked, b"").unwrap();
        std::fs::write(&other, b"").unwrap();
        assert!(chosen(&picked).is_err());
        remember(std::slice::from_ref(&picked));
        assert!(chosen(&picked).is_ok());
        // The same file, named another way, still counts; another file does not.
        assert!(chosen(&dir.join(".").join("picked.mp4")).is_ok());
        assert!(chosen(&other).is_err());
        assert!(chosen(&std::env::temp_dir().join("never-chosen.mp4")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
