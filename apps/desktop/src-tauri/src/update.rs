//! Looking for a newer version of the app, and putting it in this one's place. Only when
//! the user asks (About, "Check for update"): one request to the project's GitHub page
//! for its latest release, whose name is compared with this build's version.
//!
//! A newer release that carries a program and its signature (`aw_plugin::release`) is
//! downloaded beside the running program, checked against the key Anchor Watch signs
//! with, and swapped in: the running program is renamed aside (Windows lets a running
//! program be renamed, not deleted), the new one takes its name, and the next start
//! deletes the old file. Nothing that fails the check is ever given the program's name.
//! A release without those two files is opened as the releases page in the browser.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use aw_plugin::release::Signature;
use aw_services::http::Http;
use aw_social::crypto::Sha256;
use serde::Serialize;
use tauri::AppHandle;
use tauri::ipc::Channel;

/// Where the releases are, for the browser.
pub const RELEASES: &str = "https://github.com/IonRevy/Anchor-Watch/releases";
/// GitHub's answer about the newest release that is not marked a pre-release.
const LATEST: &str = "https://api.github.com/repos/IonRevy/Anchor-Watch/releases/latest";

/// A version as it is compared: its numbers, then whether it is final (a beta comes
/// before the final version of the same numbers).
type Version = (u32, u32, u32, bool);

/// Reads `1.0`, `v1.0`, `1.0B`, `1.0.0-beta`, `V1.2.3`.
fn parse(text: &str) -> Option<Version> {
    let text = text.trim().trim_start_matches(['v', 'V']);
    let end = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
    let (numbers, rest) = text.split_at(end);
    let mut parts = numbers.split('.').filter(|p| !p.is_empty()).map(|p| p.parse::<u32>().ok());
    let major = parts.next()??;
    let minor = parts.next().unwrap_or(Some(0))?;
    let patch = parts.next().unwrap_or(Some(0))?;
    Some((major, minor, patch, rest.is_empty()))
}

/// How a version is shown: `1.0`, `1.0B`, `1.2.3`.
fn shown(v: Version) -> String {
    let patch = if v.2 > 0 { format!(".{}", v.2) } else { String::new() };
    format!("{}.{}{patch}{}", v.0, v.1, if v.3 { "" } else { "B" })
}

/// The largest program taken: several times what a release is.
const LARGEST: u64 = 512 << 20;
const HEADERS: &[(&str, &str)] = &[("User-Agent", "Anchor-Watch"), ("Accept", "application/vnd.github+json")];
const FILE: &[(&str, &str)] = &[("User-Agent", "Anchor-Watch"), ("Accept", "application/octet-stream")];

/// Where the latest release is asked for. A debug build can be pointed at a stand-in
/// (`AW_UPDATE_FROM`), for tests; a release build asks GitHub and nothing else.
fn latest() -> String {
    crate::dev_var_str("AW_UPDATE_FROM").unwrap_or_else(|| LATEST.to_string())
}

/// The key a release must be signed with. A debug build takes a test key
/// (`AW_UPDATE_KEY`); a release build takes Anchor Watch's alone.
fn signing_key() -> String {
    crate::dev_var_str("AW_UPDATE_KEY").unwrap_or_else(|| crate::plugins::OWN_KEY.to_string())
}

/// The latest release: its version, and where its program and signature are, if it
/// was published with both.
struct Release {
    version: Version,
    /// The program's address and size, and its signature's address.
    files: Option<(String, u64, String)>,
}

fn newest() -> Result<Release> {
    let reply = Http::new()?.get(&latest(), HEADERS)?;
    if reply.status == 404 {
        bail!("No release has been published yet.");
    }
    if !reply.ok() {
        bail!("GitHub did not answer the update check ({}).", reply.reason());
    }
    let said = reply.json()?;
    let name = said["tag_name"].as_str().unwrap_or("").to_string();
    let version = parse(&name).ok_or_else(|| anyhow::anyhow!("The latest release's name ({name}) is not a version."))?;
    // GitHub writes a space in a file's name as a dot: the files are known by their endings.
    let file = |ending: &str| {
        said["assets"].as_array()?.iter().find_map(|a| {
            let name = a["name"].as_str()?.to_ascii_lowercase();
            let url = a["browser_download_url"].as_str()?;
            name.ends_with(ending).then(|| (url.to_string(), a["size"].as_u64().unwrap_or(0)))
        })
    };
    let files = match (file(".exe"), file(".exe.sig")) {
        (Some((program, size)), Some((signature, _))) => Some((program, size, signature)),
        _ => None,
    };
    Ok(Release { version, files })
}

fn mine() -> Result<Version> {
    parse(env!("CARGO_PKG_VERSION")).context("This build has no version.")
}

/// A newer version, for the About page.
#[derive(Serialize)]
pub struct Newer {
    /// As it is shown: `1.0.2`.
    version: String,
    /// Whether the app can fetch it itself; if not, the releases page is where it is.
    direct: bool,
}

/// The newer version there is, or nothing when this is the latest.
#[tauri::command]
pub async fn check_update() -> Result<Option<Newer>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let release = newest().map_err(|e| format!("{e:#}"))?;
        let newer = release.version > mine().map_err(|e| format!("{e:#}"))?;
        Ok(newer.then(|| Newer { version: shown(release.version), direct: release.files.is_some() }))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// `path` with `.new` or `.old` after its whole name.
fn beside(path: &Path, ending: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(ending);
    PathBuf::from(name)
}

/// Downloads the latest release's program beside this one, checks it, and puts it in
/// this one's place. `percent` is told how far the download is.
fn install(percent: &mut dyn FnMut(u32)) -> Result<String> {
    let release = newest()?;
    if release.version <= mine()? {
        bail!("This is the latest version.");
    }
    let Some((program, size, signature)) = release.files else {
        bail!("That release has no signed program to download.");
    };
    let http = Http::new()?;
    let reply = http.get(&signature, FILE)?;
    if !reply.ok() {
        bail!("The update's signature could not be downloaded ({}).", reply.reason());
    }
    let signature = Signature::read(&reply.body).map_err(|_| anyhow::anyhow!("The update's signature cannot be read."))?;
    // Before the large download: is it Anchor Watch's, and of the version it is named?
    if signature.key != signing_key() {
        bail!("The update is not signed by Anchor Watch.");
    }
    if parse(&signature.version) != Some(release.version) {
        bail!("The update's signature is for another version.");
    }
    if size > LARGEST {
        bail!("The update is larger than a program should be.");
    }
    let here = std::env::current_exe().context("Could not tell where this program is.")?;
    let (new, old) = (beside(&here, ".new"), beside(&here, ".old"));
    let fetched = fetch(&http, &program, size, &new, percent).and_then(|hash| {
        if !signature.holds(&hash) {
            bail!("The update did not match its signature.");
        }
        Ok(())
    });
    if let Err(e) = fetched {
        let _ = std::fs::remove_file(&new);
        return Err(e);
    }
    // The swap: this program aside, the new one in its place.
    let _ = std::fs::remove_file(&old);
    if let Err(e) = std::fs::rename(&here, &old) {
        let _ = std::fs::remove_file(&new);
        bail!("Could not move this program aside: {e}");
    }
    if let Err(e) = std::fs::rename(&new, &here) {
        let _ = std::fs::rename(&old, &here);
        let _ = std::fs::remove_file(&new);
        bail!("Could not put the update in place: {e}");
    }
    Ok(shown(release.version))
}

/// Writes what `url` holds to `to` and returns its SHA-256.
fn fetch(http: &Http, url: &str, size: u64, to: &Path, percent: &mut dyn FnMut(u32)) -> Result<[u8; 32]> {
    let mut file = std::fs::File::create(to).with_context(|| format!("Could not write beside the program ({})", to.display()))?;
    let mut hash = Sha256::new();
    let (mut done, mut told) = (0u64, u32::MAX);
    let reply = http.download(url, FILE, &mut |piece| {
        done += piece.len() as u64;
        if done > LARGEST {
            bail!("The update is larger than a program should be.");
        }
        hash.update(piece);
        file.write_all(piece).context("Could not write the update")?;
        let now = if size > 0 { (done * 100 / size).min(100) as u32 } else { 0 };
        if now != told {
            told = now;
            percent(now);
        }
        Ok(())
    })?;
    if !reply.ok() {
        bail!("The update could not be downloaded ({}).", reply.reason());
    }
    file.flush()?;
    Ok(hash.finish())
}

/// Fetches the newer version and puts it in this program's place; answers with the
/// version, which the next start runs. `progress` gets the download's percent.
#[tauri::command]
pub async fn install_update(progress: Channel<u32>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        install(&mut |percent| {
            let _ = progress.send(percent);
        })
        .map_err(|e| format!("{e:#}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Starts the app again, as the version an update put in place.
#[tauri::command]
pub fn restart_updated(app: AppHandle) {
    std::thread::spawn(move || {
        // Long enough for the answer to reach the page.
        std::thread::sleep(Duration::from_millis(300));
        app.restart();
    });
}

/// At the start: deletes what an update left beside the program (the version before,
/// or a download that was cut off). The version before may still be closing, so it is
/// tried for a while, off the start's own thread.
pub fn clear_leftovers() {
    let Ok(here) = std::env::current_exe() else { return };
    let left = [beside(&here, ".old"), beside(&here, ".new")];
    if !left.iter().any(|p| p.exists()) {
        return;
    }
    std::thread::spawn(move || {
        for _ in 0..20 {
            for path in &left {
                let _ = std::fs::remove_file(path);
            }
            if !left.iter().any(|p| p.exists()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asks GitHub, as the app does. Run: cargo test -p anchor-watch asks_github -- --ignored --nocapture
    #[test]
    #[ignore]
    fn asks_github_for_the_latest_release() {
        let (mine, newest) = (mine().unwrap(), newest().unwrap());
        println!("this build {}, latest release {}, newer: {}, program and signature: {}", shown(mine), shown(newest.version), newest.version > mine, newest.files.is_some());
    }

    #[test]
    fn versions_are_read_and_ordered() {
        assert_eq!(parse("1.0.0-beta"), Some((1, 0, 0, false)));
        assert_eq!(parse("V1.0B"), Some((1, 0, 0, false)));
        assert_eq!(parse("v1.0"), Some((1, 0, 0, true)));
        assert_eq!(parse("1.2.3"), Some((1, 2, 3, true)));
        assert_eq!(parse("release"), None);
        // The final version is newer than its beta; a later beta is newer than an earlier final.
        assert!(parse("1.0").unwrap() > parse("1.0B").unwrap());
        assert!(parse("1.1B").unwrap() > parse("1.0").unwrap());
        assert!(parse("0.9").unwrap() < parse("1.0B").unwrap());
        assert_eq!(shown(parse("1.0.0-beta").unwrap()), "1.0B");
        assert_eq!(shown(parse("v1.0").unwrap()), "1.0");
        assert_eq!(shown(parse("1.2.3").unwrap()), "1.2.3");
    }

    #[test]
    fn the_files_beside_the_program_keep_its_whole_name() {
        assert_eq!(beside(Path::new(r"C:\Apps\Anchor Watch.exe"), ".old"), Path::new(r"C:\Apps\Anchor Watch.exe.old"));
    }
}
