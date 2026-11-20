//! Stickers: small pictures kept in `%APPDATA%\Anchor Watch\stickers`, sent in
//! chats and used as sound buttons' icons.
//!
//! Each is two WebP files the page makes (it scales the picture down and encodes it, so
//! nothing of the original file but its pixels is kept): `<name>.webp`, at most 256 px
//! on its longer side, and `<name>.64.webp`, at most 64 px, for icons. A sticker has
//! nothing but its name, which is the file's.

use std::path::{Path, PathBuf};

use tauri::ipc::{InvokeBody, Request, Response};
use tauri::{AppHandle, Emitter};

/// A sound button's icon holds 32 bytes, and a sticker as an icon is `s:<name>`.
const MAX_NAME_BYTES: usize = 28;
/// Far more than a 256 px WebP picture takes.
const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
const SMALL: &str = ".64.webp";
const FULL: &str = ".webp";

fn dir(_app: &AppHandle) -> Result<PathBuf, String> {
    let base = match crate::dev_var("AW_DATA_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => crate::folders::data().map_err(|e| format!("Stickers have no folder: {e}"))?,
    };
    let dir = base.join("stickers");
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Could not make the stickers folder: {e}"))?;
    Ok(dir)
}

/// A name as it can be a file's: letters, digits, spaces, `-` and `_`, at most 28 bytes.
fn clean_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        let c = if c.is_alphanumeric() || c == '-' || c == '_' {
            c
        } else if c.is_whitespace() || c == '.' {
            ' '
        } else {
            continue;
        };
        if c == ' ' && out.ends_with(' ') {
            continue;
        }
        if out.len() + c.len_utf8() > MAX_NAME_BYTES {
            break;
        }
        out.push(c);
    }
    let out = out.trim().to_string();
    // A device's name (NUL, COM1) cannot be a file's.
    if out.is_empty() || crate::clips::is_device_name(&out) {
        "sticker".into()
    } else {
        out
    }
}

/// `name`, or `name 2`, `name 3`… when a sticker has that name already.
fn free_name(dir: &Path, name: &str) -> String {
    if !dir.join(format!("{name}{FULL}")).exists() {
        return name.to_string();
    }
    (2..)
        .map(|n| {
            let tail = format!(" {n}");
            let mut stem = name.to_string();
            while stem.len() + tail.len() > MAX_NAME_BYTES {
                stem.pop();
            }
            format!("{}{tail}", stem.trim_end())
        })
        .find(|n| !dir.join(format!("{n}{FULL}")).exists())
        .expect("some number is free")
}

fn is_webp(bytes: &[u8]) -> bool {
    bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

/// The file of sticker `name`, which must be one of the stickers here.
fn file(dir: &Path, name: &str, small: bool) -> Result<PathBuf, String> {
    if name.is_empty() || name != clean_name(name) {
        return Err("There is no sticker by that name.".into());
    }
    let path = dir.join(format!("{name}{}", if small { SMALL } else { FULL }));
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!("There is no sticker called {name}."))
    }
}

/// The stickers' names, newest first.
#[tauri::command(async)]
pub fn stickers(app: AppHandle) -> Result<Vec<String>, String> {
    let dir = dir(&app)?;
    let mut found: Vec<(std::time::SystemTime, String)> = std::fs::read_dir(&dir)
        .map_err(|e| format!("Could not read the stickers folder: {e}"))?
        .flatten()
        .filter_map(|entry| {
            let file = entry.file_name().into_string().ok()?;
            if file.ends_with(SMALL) {
                return None;
            }
            let name = file.strip_suffix(FULL)?.to_string();
            let at = entry.metadata().and_then(|m| m.modified()).ok()?;
            (name == clean_name(&name)).then_some((at, name))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    Ok(found.into_iter().map(|(_, name)| name).collect())
}

/// Keeps a sticker. The body is the length of the full picture (4 bytes, little endian),
/// the full picture, then the small one, both WebP; the `name` header is the name asked
/// for (percent-encoded). Returns the name it got.
#[tauri::command]
pub async fn add_sticker(app: AppHandle, request: Request<'_>) -> Result<String, String> {
    let InvokeBody::Raw(body) = request.body() else {
        return Err("The sticker did not arrive as a picture.".into());
    };
    let asked = request
        .headers()
        .get("name")
        .and_then(|v| v.to_str().ok())
        .map(percent_decode)
        .unwrap_or_default();
    if body.len() < 4 {
        return Err("The sticker did not arrive whole.".into());
    }
    let full_len = u32::from_le_bytes([body[0], body[1], body[2], body[3]]) as usize;
    let rest = &body[4..];
    if full_len > rest.len() || rest.len() > 2 * MAX_FILE_BYTES {
        return Err("The sticker did not arrive whole.".into());
    }
    let (full, small) = rest.split_at(full_len);
    if !is_webp(full) || !is_webp(small) || full.len() > MAX_FILE_BYTES {
        return Err("The sticker is not a WebP picture.".into());
    }
    let dir = dir(&app)?;
    let name = free_name(&dir, &clean_name(&asked));
    let write = |suffix: &str, bytes: &[u8]| {
        std::fs::write(dir.join(format!("{name}{suffix}")), bytes)
            .map_err(|e| format!("Could not save the sticker: {e}"))
    };
    write(SMALL, small)?;
    write(FULL, full)?;
    let _ = app.emit("stickers", ());
    Ok(name)
}

/// A sticker's 64 px picture, for a sound button to carry as its icon.
pub fn small(app: &AppHandle, name: &str) -> Option<Vec<u8>> {
    std::fs::read(file(&dir(app).ok()?, name, true).ok()?).ok()
}

/// A sticker's picture: the full one, or the 64 px one for icons.
#[tauri::command(async)]
pub fn sticker(app: AppHandle, name: String, small: bool) -> Result<Response, String> {
    let path = file(&dir(&app)?, &name, small)?;
    std::fs::read(&path)
        .map(Response::new)
        .map_err(|e| format!("Could not read the sticker {name}: {e}"))
}

/// Where a sticker's full picture is, to send it in a chat as a file. The page asks by
/// name (`send_message`), so it never names a file on disk.
pub fn path(app: &AppHandle, name: &str) -> Result<PathBuf, String> {
    file(&dir(app)?, name, false)
}

#[tauri::command(async)]
pub fn delete_sticker(app: AppHandle, name: String) -> Result<(), String> {
    let dir = dir(&app)?;
    let full = file(&dir, &name, false)?;
    std::fs::remove_file(&full).map_err(|e| format!("Could not delete {name}: {e}"))?;
    let _ = std::fs::remove_file(dir.join(format!("{name}{SMALL}")));
    let _ = app.emit("stickers", ());
    Ok(())
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_made_safe_for_files_and_short_enough_for_an_icon() {
        assert_eq!(clean_name("  cat  jam.png "), "cat jam png");
        assert_eq!(clean_name("..\\..\\evil"), "evil");
        assert_eq!(clean_name("a/b:c*d"), "abcd");
        assert_eq!(clean_name("???"), "sticker");
        assert!(clean_name(&"é".repeat(40)).len() <= MAX_NAME_BYTES);
        let long = clean_name(&"x".repeat(60));
        assert_eq!(long.len(), MAX_NAME_BYTES);
        assert_eq!(clean_name(&long), long);
    }

    #[test]
    fn a_taken_name_gets_a_number() {
        let dir = std::env::temp_dir().join(format!("aw-stickers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(free_name(&dir, "cat"), "cat");
        std::fs::write(dir.join("cat.webp"), b"x").unwrap();
        assert_eq!(free_name(&dir, "cat"), "cat 2");
        let long = "x".repeat(MAX_NAME_BYTES);
        std::fs::write(dir.join(format!("{long}.webp")), b"x").unwrap();
        let next = free_name(&dir, &long);
        assert!(next.len() <= MAX_NAME_BYTES && next.ends_with(" 2"));
        assert!(file(&dir, "cat", false).is_ok());
        assert!(file(&dir, "../cat", false).is_err());
        assert!(file(&dir, "dog", false).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("cat%20jam"), "cat jam");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%C3%A9"), "é");
    }
}
