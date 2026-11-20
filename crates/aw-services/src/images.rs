//! Emote and badge pictures, fetched by the back end and kept on disk. The page may not
//! load anything from the internet and plugins have no network at all, so both ask here;
//! only the services' own picture servers are ever asked, over https.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};

use crate::http::Http;
use crate::oauth::pkce::sha256;

/// The picture servers the app fetches from, and nothing else.
pub const HOSTS: [&str; 2] = ["static-cdn.jtvnw.net", "files.kick.com"];

/// The most the cache folder may hold before its oldest pictures go.
pub const MOST_CACHE: u64 = 256 * 1024 * 1024;

/// What kind of picture the bytes are, by how they start. Anything else is refused: a
/// picture server that sends a web page is not sending a picture.
pub fn kind(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

/// Whether `url` is a picture the app may fetch.
pub fn allowed(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    HOSTS.contains(&host) && !url.bytes().any(|b| b <= b' ' || b == 0x7f)
}

/// The file a picture is kept in: named by its address's hash, so an address can never
/// name a path.
pub fn file(cache: &Path, url: &str) -> PathBuf {
    let name: String = sha256(url.as_bytes())[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    cache.join(name)
}

/// The picture at `url`: from the cache when it is there, fetched and kept when not.
/// Gives the bytes and their kind.
pub fn get(http: &Http, cache: &Path, url: &str) -> Result<(Vec<u8>, &'static str)> {
    if !allowed(url) {
        bail!("that is not a picture the app fetches");
    }
    let path = file(cache, url);
    if let Ok(bytes) = std::fs::read(&path)
        && let Some(kind) = kind(&bytes)
    {
        return Ok((bytes, kind));
    }
    let reply = http.get(url, &[("Accept", "image/*")])?;
    if !reply.ok() {
        bail!("the picture could not be fetched (HTTP {})", reply.status);
    }
    let kind = kind(&reply.body).context("what came back is not a picture")?;
    // Written whole under another name first, so a reader never sees half a picture.
    if std::fs::create_dir_all(cache).is_ok() {
        let part = path.with_extension("part");
        if std::fs::write(&part, &reply.body).is_ok() {
            let _ = std::fs::rename(&part, &path);
        }
    }
    Ok((reply.body, kind))
}

/// Deletes the least recently written pictures until the folder is under `most` bytes.
pub fn trim(cache: &Path, most: u64) {
    let Ok(entries) = std::fs::read_dir(cache) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            meta.is_file()
                .then(|| (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort();
    for (_, size, path) in files {
        if total <= most {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= size;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_services_picture_servers_are_asked() {
        assert!(allowed("https://static-cdn.jtvnw.net/emoticons/v2/25/static/dark/2.0"));
        assert!(allowed("https://files.kick.com/emotes/37226/fullsize"));
        assert!(!allowed("http://static-cdn.jtvnw.net/emoticons/v2/25/static/dark/2.0"));
        assert!(!allowed("https://static-cdn.jtvnw.net.evil.example/x"));
        assert!(!allowed("https://evil.example/static-cdn.jtvnw.net"));
        assert!(!allowed("https://user@static-cdn.jtvnw.net/x"));
        assert!(!allowed("https://static-cdn.jtvnw.net:8443/x"));
        assert!(!allowed("https://files.kick.com/a b"));
        assert!(!allowed("file:///C:/Windows/win.ini"));
        assert!(!allowed(""));
    }

    #[test]
    fn pictures_are_known_by_their_first_bytes() {
        assert_eq!(kind(b"\x89PNG\r\n\x1a\n...."), Some("image/png"));
        assert_eq!(kind(b"GIF89a...."), Some("image/gif"));
        assert_eq!(kind(b"\xff\xd8\xff\xe0...."), Some("image/jpeg"));
        assert_eq!(kind(b"RIFF\x10\x00\x00\x00WEBPVP8 "), Some("image/webp"));
        assert_eq!(kind(b"<!doctype html>"), None);
        assert_eq!(kind(b"RIFF\x10\x00\x00\x00WAVE"), None);
        assert_eq!(kind(b""), None);
    }

    #[test]
    fn the_cache_keeps_pictures_and_lets_the_oldest_go() {
        let dir = std::env::temp_dir().join(format!("aw-images-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let url = "https://static-cdn.jtvnw.net/emoticons/v2/25/static/dark/2.0";
        let path = file(&dir, url);
        assert_eq!(path.parent(), Some(dir.as_path()));
        assert_eq!(path.file_name().unwrap().len(), 32);
        assert_ne!(path, file(&dir, "https://files.kick.com/emotes/1/fullsize"));

        // A picture already kept is given back without asking anyone.
        std::fs::write(&path, b"GIF89a-kept").unwrap();
        let (bytes, kind) = get(&Http::new().unwrap(), &dir, url).unwrap();
        assert_eq!((bytes.as_slice(), kind), (&b"GIF89a-kept"[..], "image/gif"));
        assert!(get(&Http::new().unwrap(), &dir, "https://evil.example/x.png").is_err());

        for i in 0..5 {
            std::fs::write(dir.join(format!("f{i}")), vec![0u8; 1000]).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        trim(&dir, 2500);
        let left: u64 = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.metadata().unwrap().len())
            .sum();
        assert!(left <= 2500, "{left}");
        // The newest are the ones still there.
        assert!(dir.join("f4").exists() && !dir.join("f0").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
