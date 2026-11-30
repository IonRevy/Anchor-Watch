//! A plugin's game pages (a `game` part, role `game.app`), served to the frame the app
//! shows a game in: `awgame://localhost/<plugin id>/<fingerprint>/games/...` (on Windows
//! `http://awgame.localhost/...`).
//!
//! Only files under `games/` of a plugin that is on and can work here are served, and only
//! for the version of the plugin that is loaded now (its fingerprint is in the address, so
//! a page never mixes two versions' files). Every answer carries a policy that shuts the
//! page in: it loads nothing but its own files and what it makes itself, reaches no
//! network, and runs no script that is not one of its files (WebAssembly among them). The frame adds the rest
//! (`GameAppView`: its own origin, no storage, no way out of its page).

use tauri::http::{Request, Response, StatusCode, header};

/// Where the pages are, as the web view names it: `http://awgame.localhost` on Windows
/// (and Android), the scheme itself elsewhere. A request does not say which (the web view's
/// address reaches this code already turned into `awgame://localhost`), so both are named.
const ORIGIN: &str = "awgame: http://awgame.localhost";

/// What a game's page may load: its plugin's files from this address, pictures and sound
/// it makes itself, and nothing else. It may run WebAssembly (a chess engine, a physics
/// library) and workers, which have no more reach than the page: a worker is made from the
/// page's own files (read with `fetch`, which is why the page may connect to this address
/// and to nothing else), and what it loads falls under this same policy.
fn policy() -> String {
    let origin = ORIGIN;
    format!(
        "default-src 'none'; script-src {origin} 'wasm-unsafe-eval'; style-src {origin} 'unsafe-inline'; img-src {origin} blob: data:; media-src {origin} blob: data:; font-src {origin}; connect-src {origin}; frame-src 'none'; worker-src {origin} blob:; object-src 'none'; form-action 'none'; base-uri 'none'"
    )
}

/// What kind of file a path is, for the web view; None for a kind a game has no use for.
fn kind(path: &str) -> Option<&'static str> {
    let end = path.rsplit('.').next()?.to_ascii_lowercase();
    Some(match end.as_str() {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "txt" => "text/plain; charset=utf-8",
        _ => return None,
    })
}

/// `%41` and the like in an address's path, as the bytes they stand for.
fn decoded(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = path.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The plugin, its fingerprint and the file an address names.
fn parts(path: &str) -> Option<(String, String, String)> {
    let path = decoded(path)?;
    let mut it = path.trim_start_matches('/').splitn(3, '/');
    let (id, fingerprint, file) = (it.next()?, it.next()?, it.next()?);
    (file.starts_with("games/") && aw_plugin::check_path(file).is_ok()).then(|| (id.to_string(), fingerprint.to_string(), file.to_string()))
}

fn refused(status: StatusCode) -> Response<Vec<u8>> {
    Response::builder().status(status).header(header::CONTENT_TYPE, "text/plain").body(Vec::new()).expect("a plain answer")
}

/// The answer to one request of a game's frame.
pub fn response(request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    if request.method() != tauri::http::Method::GET {
        return refused(StatusCode::METHOD_NOT_ALLOWED);
    }
    let uri = request.uri();
    let Some((id, fingerprint, file)) = parts(uri.path()) else {
        return refused(StatusCode::NOT_FOUND);
    };
    let Some(mime) = kind(&file) else {
        return refused(StatusCode::NOT_FOUND);
    };
    let Ok(bytes) = crate::plugins::game_file(&id, &fingerprint, &file) else {
        return refused(StatusCode::NOT_FOUND);
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_SECURITY_POLICY, policy())
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        // The frame's origin is one of its own (it is sandboxed), so its styles' fonts are
        // asked for as from elsewhere: the files are no secret from the page they belong to.
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(header::CACHE_CONTROL, "no-store")
        .body(bytes)
        .expect("a plain answer")
}

// ---- What a game keeps on this PC ----
//
// A game's page has no storage of its own (its frame is closed). What it asks the app to
// keep as files (a saved board, a campaign) is here: `game-files/<plugin>/<game>/` in the
// app's data folder, one file a name. The page names a file; the app decides where it is.

/// One kept file, at most.
const MOST_FILE: usize = 256 << 20;
/// Everything one game keeps, at most.
const MOST_KEPT: u64 = 1 << 30;
const MOST_FILES: usize = 200;
const END: &str = ".awsave";

#[derive(serde::Serialize)]
pub struct KeptFile {
    name: String,
    size: u64,
    /// When it was last written, in milliseconds since 1970.
    at: u64,
}

/// A name a page gave a file, if it can be a file's name here: letters, digits, spaces,
/// `-` and `_`, up to 60 characters, and none of the names Windows keeps for devices.
fn kept_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    let ok = !name.is_empty() && name.chars().count() <= 60 && name.chars().all(|c| c.is_alphanumeric() || c == ' ' || c == '-' || c == '_');
    let upper = name.to_ascii_uppercase();
    let device = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL") || ((upper.starts_with("COM") || upper.starts_with("LPT")) && upper.len() == 4 && upper.as_bytes()[3].is_ascii_digit());
    if !ok || device {
        return Err("A name is letters, digits, spaces, - and _, up to 60 of them.".into());
    }
    Ok(format!("{name}{END}"))
}

fn kept_list(dir: &std::path::Path) -> Vec<KeptFile> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in entries.flatten() {
        let Some(name) = e.file_name().to_str().and_then(|n| n.strip_suffix(END)).map(str::to_string) else {
            continue;
        };
        let Ok(meta) = e.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let at = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64);
        out.push(KeptFile { name, size: meta.len(), at });
    }
    out.sort_by(|a, b| b.at.cmp(&a.at));
    out
}

/// The files game `part` (`<plugin>/<game>`) keeps on this PC, the newest first.
#[tauri::command]
pub fn game_files(part: String) -> Result<Vec<KeptFile>, String> {
    Ok(kept_list(&crate::plugins::game_files_dir(&part)?))
}

/// Keeps a file for a game: the request's body is its bytes, the headers name the game
/// (`part`) and the file (`name`, percent-encoded). One of the same name is replaced.
#[tauri::command]
pub fn game_file_write(request: tauri::ipc::Request<'_>) -> Result<Vec<KeptFile>, String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("A file comes as bytes.".into());
    };
    let head = |key: &str| request.headers().get(key).and_then(|v| v.to_str().ok()).and_then(decoded).ok_or("The file was not named.".to_string());
    let dir = crate::plugins::game_files_dir(&head("part")?)?;
    let file = kept_name(&head("name")?)?;
    if bytes.len() > MOST_FILE {
        return Err("A kept file is at most 256 MB.".into());
    }
    let others: Vec<KeptFile> = kept_list(&dir).into_iter().filter(|k| format!("{}{END}", k.name) != file).collect();
    if others.len() >= MOST_FILES {
        return Err("This game keeps 200 files already. Delete one first.".into());
    }
    if others.iter().map(|k| k.size).sum::<u64>() + bytes.len() as u64 > MOST_KEPT {
        return Err("This game keeps 1 GB already. Delete something first.".into());
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not make {}: {e}", dir.display()))?;
    // Written beside it and then put in its place, so a failed write leaves the old one whole.
    let part = dir.join(format!("{file}.part"));
    std::fs::write(&part, bytes).map_err(|e| format!("Could not keep the file: {e}"))?;
    std::fs::rename(&part, dir.join(&file)).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        format!("Could not keep the file: {e}")
    })?;
    Ok(kept_list(&dir))
}

/// A kept file's bytes.
#[tauri::command]
pub fn game_file_read(part: String, name: String) -> Result<tauri::ipc::Response, String> {
    let dir = crate::plugins::game_files_dir(&part)?;
    std::fs::read(dir.join(kept_name(&name)?)).map(tauri::ipc::Response::new).map_err(|_| "There is no such file.".to_string())
}

/// Deletes a kept file. Gives what is left.
#[tauri::command]
pub fn game_file_remove(part: String, name: String) -> Result<Vec<KeptFile>, String> {
    let dir = crate::plugins::game_files_dir(&part)?;
    std::fs::remove_file(dir.join(kept_name(&name)?)).map_err(|e| format!("Could not delete it: {e}"))?;
    Ok(kept_list(&dir))
}

/// The most one dropped file may hold to be handed to a game's page.
const MOST_DROPPED: u64 = 64 << 20;

/// The bytes of a file the user dropped on the game (and of no other file: `dropped.rs`),
/// to hand to the game's page.
#[tauri::command]
pub fn game_file_dropped(path: String) -> Result<tauri::ipc::Response, String> {
    let path = std::path::Path::new(&path);
    crate::dropped::chosen(path)?;
    let size = std::fs::metadata(path).map_err(|_| "That file could not be read.".to_string())?.len();
    if size > MOST_DROPPED {
        return Err("That file is over 64 MB.".into());
    }
    std::fs::read(path).map(tauri::ipc::Response::new).map_err(|_| "That file could not be read.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_under_games_are_named() {
        assert_eq!(parts("/castaway/abc/games/chess/index.html"), Some(("castaway".into(), "abc".into(), "games/chess/index.html".into())));
        assert_eq!(parts("/castaway/abc/games/a%20b.png").unwrap().2, "games/a b.png");
        for bad in ["/castaway/abc/plugin.toml", "/castaway/abc/games/../plugin.toml", "/castaway/abc/games/%2e%2e/plugin.toml", "/castaway/abc/native/x.exe", "/castaway/games/x.html", "/castaway/abc/games//x.html", "/castaway/abc/games/x%zz"] {
            assert_eq!(parts(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_kinds_a_page_uses_are_served() {
        assert!(kind("games/a/index.html").is_some());
        assert!(kind("games/a/x.wasm").is_some());
        assert!(kind("games/a/x.exe").is_none());
        assert!(kind("games/a/noext").is_none());
    }

    #[test]
    fn a_kept_file_s_name_is_plain() {
        assert_eq!(kept_name(" The Sunken Keep 2 ").unwrap(), "The Sunken Keep 2.awsave");
        assert!(kept_name("Größe_1-b").is_ok());
        for bad in ["", "  ", "a/b", "..", "a.b", "con", "COM1", "lpt9", "a\\b", "x:y", &"n".repeat(61)] {
            assert!(kept_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_policy_lets_in_only_the_page_s_own_address() {
        let p = policy();
        assert!(p.contains("script-src awgame: http://awgame.localhost 'wasm-unsafe-eval';"));
        assert!(p.contains("connect-src awgame: http://awgame.localhost;"));
        assert!(!p.contains("'unsafe-eval'") && !p.contains("script-src awgame: http://awgame.localhost 'unsafe-inline'"));
        assert!(!p.contains("https:") && !p.contains(" *"));
    }
}
