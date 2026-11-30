//! Clips: saving them from the rewind cache (`aw-clip`), where they go and what they are
//! called, the record kept of each (`aw-db`), and the clip library's commands.
//!
//! Clips go to `Videos\Anchor Clips` (`AW_CLIP_DIR` in a debug build puts them elsewhere).
//! The library plays clips in the page through Tauri's asset protocol, which may read only
//! the clip files listed (nothing else on disk). Deleting a clip moves it to the Recycle
//! Bin.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};

use aw_db::{Clip, ClipTrack, NewClip};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};

use crate::settings::Settings;
use crate::watch::WatchState;

const MAX_NAME_CHARS: usize = 100;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipRequest {
    /// In and out points on the stream's timeline, ms since the Unix epoch.
    in_ms: f64,
    out_ms: f64,
    /// Each audio track's level for the clip, 0 to 1.
    volumes: Vec<f32>,
    /// One mixed track, or each track on its own.
    mix: bool,
    /// The watched channel it is cut from; None: the focused one.
    #[serde(default)]
    sub: Option<u64>,
    /// The file's name, without `.mp4`.
    name: String,
    /// The group whose call the stream is in: clips are kept in a folder per group.
    #[serde(default)]
    group: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedClip {
    /// The library's id for it; None if it could not be recorded.
    id: Option<i64>,
    path: String,
    file_name: String,
    #[serde(flatten)]
    result: aw_clip::ClipResult,
}

/// Cuts a clip from the stream being watched and saves it as an MP4.
#[tauri::command]
pub async fn save_clip(
    app: AppHandle,
    watch: State<'_, WatchState>,
    settings: State<'_, Settings>,
    request: ClipRequest,
) -> Result<SavedClip, String> {
    let (cache, session) = watch
        .recording(request.sub)
        .ok_or("Clips come from a stream you are watching, and that one is not being recorded.")?;
    let folder = clips_folder(&app, request.group.as_deref())?;
    std::fs::create_dir_all(&folder)
        .map_err(|e| format!("Could not create {}: {e}.", folder.display()))?;
    let path = unique_path(&folder, &file_name(&request.name));
    let export = aw_clip::ClipRequest {
        session,
        in_ms: request.in_ms,
        out_ms: request.out_ms,
        volumes: request.volumes.clone(),
        mix: request.mix,
        path: path.clone(),
        audio_bitrate: None,
        recording: false,
    };
    let host_name = cache
        .session_info(session)
        .ok()
        .flatten()
        .map(|info| (info.host_name, info.tracks))
        .unwrap_or_default();
    let result = tauri::async_runtime::spawn_blocking(move || aw_clip::export(&cache, &export))
        .await
        .map_err(|e| e.to_string())?;
    let result = match result {
        Ok(result) => result,
        Err(e) => {
            let _ = std::fs::remove_file(&path);
            eprintln!("clip: {e:#}");
            return Err(format!("{e:#}"));
        }
    };
    let (host_name, track_names) = host_name;
    let id = settings.add_clip(&NewClip {
        path: path.display().to_string(),
        host_name,
        in_ms: request.in_ms,
        duration_ms: result.duration_ms,
        tracks: track_names
            .into_iter()
            .enumerate()
            .map(|(i, name)| ClipTrack {
                name,
                volume: request.volumes.get(i).copied().unwrap_or(1.0),
            })
            .collect(),
        mixed: request.mix,
        bytes: result.bytes,
    });
    Ok(SavedClip {
        id,
        file_name: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        path: path.display().to_string(),
        result,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipView {
    #[serde(flatten)]
    clip: Clip,
    file_name: String,
    /// False once the file was moved or deleted outside Anchor Watch.
    exists: bool,
}

/// Every clip saved, newest first. The page may play the ones still there.
#[tauri::command]
pub fn list_clips(app: AppHandle, settings: State<'_, Settings>) -> Vec<ClipView> {
    let scope = app.asset_protocol_scope();
    settings
        .clips()
        .into_iter()
        .map(|clip| {
            let path = PathBuf::from(&clip.clip.path);
            let exists = path.is_file();
            if exists && let Err(e) = scope.allow_file(&path) {
                eprintln!("clips: cannot play {}: {e}", path.display());
            }
            ClipView {
                file_name: path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                exists,
                clip,
            }
        })
        .collect()
}

/// How deep under the clips folder files are looked for: the folder, a group's folder,
/// and `Recordings`.
const ADOPT_DEPTH: usize = 3;

/// Takes into the library every MP4 in the clips folder that it has no record of: the
/// library is a list in the settings, and the clips are files, which outlive it (a reset,
/// settings from another version, a clip copied in by hand). Done once at start, on a
/// thread of its own: reading each file's length takes a moment.
pub fn adopt_strays(app: &AppHandle) {
    let Some(settings) = app.try_state::<Settings>() else {
        return;
    };
    let Ok(base) = clips_folder(app, None) else {
        return;
    };
    let known: std::collections::HashSet<String> = settings
        .clips()
        .into_iter()
        .map(|c| c.clip.path.to_lowercase())
        .collect();
    let mut files = Vec::new();
    mp4s_under(&base, ADOPT_DEPTH, &mut files);
    for path in files {
        let text = path.display().to_string();
        if known.contains(&text.to_lowercase()) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        // Only a file Windows reads as a video; anything else in the folder is left be.
        let Ok(info) = aw_file::probe(&path) else {
            continue;
        };
        let created = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis() as i64);
        let duration_ms = info.duration.as_secs_f64() * 1000.0;
        settings.adopt_clip(
            &NewClip {
                path: text,
                host_name: path
                    .file_stem()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                in_ms: created as f64 - duration_ms,
                duration_ms,
                tracks: Vec::new(),
                mixed: true,
                bytes: meta.len(),
            },
            created,
        );
    }
}

/// The `.mp4` files in `dir` and the folders in it, `depth` folders deep.
fn mp4s_under(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if depth > 1 {
                mp4s_under(&path, depth - 1, out);
            }
        } else if kind.is_file()
            && path
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("mp4"))
        {
            out.push(path);
        }
    }
}

/// Opens Explorer with the clip selected.
#[tauri::command]
pub fn show_clip(settings: State<'_, Settings>, id: i64) -> Result<(), String> {
    let path = clip_file(&settings, id)?;
    explorer(&format!("/select,\"{}\"", path.display()))
}

/// Opens one of the clip browser's folders (by its tab's key) in Explorer.
#[tauri::command]
pub fn open_clips_folder(app: AppHandle, key: String) -> Result<(), String> {
    let folder = folders(&app)?
        .into_iter()
        .find(|f| f.key == key)
        .map(|f| PathBuf::from(f.folder))
        .ok_or("There is no such clips folder.")?;
    std::fs::create_dir_all(&folder)
        .map_err(|e| format!("Could not create {}: {e}.", folder.display()))?;
    explorer(&format!("\"{}\"", folder.display()))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipFolder {
    /// What the tab is known by: a group's ID, "" for clips from calls with friends
    /// (the top folder), [`STUDIO`] or [`RECORDINGS`].
    key: String,
    name: String,
    folder: String,
}

/// The tab, and folder, of clips cut in the Studio.
const STUDIO: &str = "studio";
/// The tab of the Studio's recordings.
const RECORDINGS: &str = "recordings";

/// Where clips cut in the Studio go: `Videos\Anchor Clips\Studio`.
pub(crate) fn studio_folder(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(clips_folder(app, None)?.join("Studio"))
}

/// Where the Studio's recordings go: `Videos\Anchor Clips\Recordings`.
pub(crate) fn recordings_folder(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(clips_folder(app, None)?.join("Recordings"))
}

/// The clip browser's tabs: each group's folder, the top folder for calls outside any
/// group, then the Studio's clips and its recordings.
fn folders(app: &AppHandle) -> Result<Vec<ClipFolder>, String> {
    let mut out = Vec::new();
    if let Some(social) = app.try_state::<std::sync::Arc<crate::social::Social>>() {
        for (id, name) in social.group_names() {
            out.push(ClipFolder {
                folder: clips_folder(app, Some(&id))?.display().to_string(),
                key: id,
                name,
            });
        }
    }
    out.push(ClipFolder {
        key: String::new(),
        name: "Direct messages".into(),
        folder: clips_folder(app, None)?.display().to_string(),
    });
    out.push(ClipFolder {
        key: STUDIO.into(),
        name: "Studio".into(),
        folder: studio_folder(app)?.display().to_string(),
    });
    out.push(ClipFolder {
        key: RECORDINGS.into(),
        name: "Recordings".into(),
        folder: recordings_folder(app)?.display().to_string(),
    });
    Ok(out)
}

#[tauri::command]
pub fn clip_folders(app: AppHandle) -> Result<Vec<ClipFolder>, String> {
    folders(&app)
}

/// Moves the clip's file to the Recycle Bin (if it is still there) and forgets the clip.
#[tauri::command]
pub fn delete_clip(settings: State<'_, Settings>, id: i64) -> Result<(), String> {
    let clip = settings
        .clip(id)
        .ok_or("That clip is not in the library.")?;
    let path = PathBuf::from(&clip.clip.path);
    if path.is_file() {
        recycle(&path)?;
    }
    settings.delete_clip(id);
    Ok(())
}

/// A clip's file, if the library knows the clip and the file is still there.
pub(crate) fn clip_file(settings: &Settings, id: i64) -> Result<PathBuf, String> {
    let clip = settings
        .clip(id)
        .ok_or("That clip is not in the library.")?;
    let path = PathBuf::from(clip.clip.path);
    if !path.is_file() {
        return Err("The clip's file was moved or deleted.".into());
    }
    Ok(path)
}

fn explorer(args: &str) -> Result<(), String> {
    std::process::Command::new("explorer.exe")
        .raw_arg(args)
        .spawn()
        .map(drop)
        .map_err(|e| format!("Could not open Explorer: {e}."))
}

/// To the Recycle Bin, where the user can still get it back.
fn recycle(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW,
        SHFileOperationW,
    };
    use windows::core::PCWSTR;

    // A list of paths, each ending in a zero, the list in another.
    let mut from: Vec<u16> = path.as_os_str().encode_wide().collect();
    from.extend([0, 0]);
    let mut operation = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT).0 as u16,
        ..Default::default()
    };
    let result = unsafe { SHFileOperationW(&mut operation) };
    if result != 0 || operation.fAnyOperationsAborted.as_bool() {
        return Err(format!(
            "Could not move the clip to the Recycle Bin (error {result})."
        ));
    }
    Ok(())
}

/// Where clips go: `Videos\Anchor Clips\<group name>`, or the top folder for a stream
/// outside any group. Two groups with the same name get folders told apart by the start
/// of their IDs (`Friends (a1b2c3)`), so neither's clips land in the other's.
pub(crate) fn clips_folder(app: &AppHandle, group: Option<&str>) -> Result<PathBuf, String> {
    let base = if let Some(dir) = crate::dev_var("AW_CLIP_DIR") {
        PathBuf::from(dir)
    } else {
        app.path()
            .video_dir()
            .or_else(|_| app.path().document_dir())
            .map(|dir| dir.join("Anchor Clips"))
            .map_err(|e| format!("Could not find your Videos folder: {e}."))?
    };
    let name = group.and_then(|g| {
        let social = app.try_state::<std::sync::Arc<crate::social::Social>>()?;
        let name = social.group_name(g)?;
        Some(folder_name(&name, g, &social.group_names()))
    });
    Ok(match name {
        Some(n) => base.join(n),
        None => base,
    })
}

/// The folder name for group `id` called `name`: the name, tidied, with the start of the
/// ID added when another of `groups` (IDs and names) tidies to the same name.
fn folder_name(name: &str, id: &str, groups: &[(String, String)]) -> String {
    let cleaned = file_name(name);
    // Windows folds case for every letter, not only ASCII (Équipe and équipe share a
    // folder), so compare the same way.
    let folded = cleaned.to_lowercase();
    let shared = groups
        .iter()
        .any(|(g, n)| g != id && file_name(n).to_lowercase() == folded);
    if shared {
        format!("{cleaned} ({})", id.chars().take(6).collect::<String>())
    } else {
        cleaned
    }
}

/// Whether `stem` (the part of a name before its first dot) is a name Windows keeps for
/// a device: CON, PRN, AUX, NUL, or COM/LPT followed by a single digit 1-9 or one of the
/// superscripts ¹ ² ³, which Windows counts as digits too. A file or folder cannot be
/// called one, with or without an extension. Case does not matter. COM0 and LPT0 stay
/// out: Windows 10 creates them despite the docs.
pub(crate) fn is_device_name(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let mut chars = upper.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    matches!(prefix.as_str(), "COM" | "LPT")
        && matches!(
            chars.next(),
            Some('1'..='9' | '\u{B9}' | '\u{B2}' | '\u{B3}')
        )
        && chars.next().is_none()
}

/// A name Windows accepts: no reserved characters, no trailing dots or spaces, not a
/// device's name.
pub(crate) fn file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_NAME_CHARS)
        .collect();
    let cleaned = cleaned.trim_end_matches(['.', ' ']).to_string();
    if cleaned.is_empty() {
        return "Clip".into();
    }
    // `CON`, `NUL.mp4`: the part before the first dot is what Windows looks at.
    let stem = cleaned.split('.').next().unwrap_or_default().trim_end();
    if is_device_name(stem) {
        format!("{cleaned} clip")
    } else {
        cleaned
    }
}

/// `name.mp4` in `folder`, or `name (2).mp4` and so on if that is taken.
pub(crate) fn unique_path(folder: &Path, name: &str) -> PathBuf {
    (1..)
        .map(|n| {
            let file = if n == 1 {
                format!("{name}.mp4")
            } else {
                format!("{name} ({n}).mp4")
            };
            folder.join(file)
        })
        .find(|path| !path.exists())
        .expect("some name is free")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_files_are_found_in_the_folder_and_the_ones_in_it() {
        let dir = std::env::temp_dir().join(format!("aw-adopt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Friends").join("deeper").join("too deep")).unwrap();
        for file in [
            "a.mp4",
            "Friends/b.MP4",
            "Friends/notes.txt",
            "Friends/deeper/c.mp4",
        ] {
            std::fs::write(dir.join(file), b"x").unwrap();
        }
        std::fs::write(dir.join("Friends/deeper/too deep/d.mp4"), b"x").unwrap();
        let mut found = Vec::new();
        mp4s_under(&dir, ADOPT_DEPTH, &mut found);
        let mut names: Vec<String> = found
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["a.mp4", "b.MP4", "c.mp4"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn file_names_are_tidied() {
        assert_eq!(
            file_name("Chris 2026-11-03 21.04.12"),
            "Chris 2026-11-03 21.04.12"
        );
        assert_eq!(file_name("a/b\\c:d*e?f\"g<h>i|j"), "a b c d e f g h i j");
        assert_eq!(file_name("  ends with dots...  "), "ends with dots");
        assert_eq!(file_name("\u{7}"), "Clip");
        assert_eq!(file_name(&"x".repeat(300)).len(), MAX_NAME_CHARS);
        // Windows' device names cannot be files or folders.
        assert_eq!(file_name("con"), "con clip");
        assert_eq!(file_name("NUL.mp4"), "NUL.mp4 clip");
        assert_eq!(file_name("COM1"), "COM1 clip");
        // Windows treats the superscript digits as digits here too.
        assert_eq!(file_name("COM\u{B9}"), "COM\u{B9} clip");
        assert_eq!(file_name("lpt\u{B2}.mp4"), "lpt\u{B2}.mp4 clip");
        assert_eq!(file_name("Console"), "Console");
        assert_eq!(file_name("COM0"), "COM0"); // creatable on Windows, despite the docs
        assert_eq!(file_name("COM10"), "COM10");
    }

    #[test]
    fn same_named_groups_get_folders_of_their_own() {
        let groups = vec![
            ("a1b2c3d4e5f6a7b8".to_string(), "Friends".to_string()),
            ("f6e5d4c3b2a1f6e5".to_string(), "friends".to_string()),
            ("0123456789abcdef".to_string(), "Gaming".to_string()),
            ("1111111111111111".to_string(), "Équipe".to_string()),
            ("2222222222222222".to_string(), "équipe".to_string()),
        ];
        assert_eq!(
            folder_name("Friends", "a1b2c3d4e5f6a7b8", &groups),
            "Friends (a1b2c3)"
        );
        assert_eq!(
            folder_name("friends", "f6e5d4c3b2a1f6e5", &groups),
            "friends (f6e5d4)"
        );
        assert_eq!(folder_name("Gaming", "0123456789abcdef", &groups), "Gaming");
        // Windows folds case beyond ASCII, so these share a folder too.
        assert_eq!(
            folder_name("Équipe", "1111111111111111", &groups),
            "Équipe (111111)"
        );
        assert_eq!(
            folder_name("équipe", "2222222222222222", &groups),
            "équipe (222222)"
        );
        // A group on its own, or one a name was just given, keeps a plain folder.
        assert_eq!(folder_name("Raids", "fedcba9876543210", &groups), "Raids");
    }

    #[test]
    fn names_already_taken_get_a_number() {
        let dir = std::env::temp_dir().join(format!("aw-clips-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(unique_path(&dir, "Chris"), dir.join("Chris.mp4"));
        std::fs::write(dir.join("Chris.mp4"), b"").unwrap();
        std::fs::write(dir.join("Chris (2).mp4"), b"").unwrap();
        assert_eq!(unique_path(&dir, "Chris"), dir.join("Chris (3).mp4"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
