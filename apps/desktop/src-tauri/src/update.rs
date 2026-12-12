//! Looking for a newer version of the app. Only when the user asks (About, "Check for
//! update"): one request to the project's GitHub page for its latest release, whose name
//! is compared with this build's version. Nothing is downloaded or installed; a newer
//! version is opened as the releases page in the browser.

use anyhow::{Result, bail};
use aw_services::http::Http;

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

fn newest() -> Result<Version> {
    let reply = Http::new()?.get(LATEST, &[("User-Agent", "Anchor-Watch"), ("Accept", "application/vnd.github+json")])?;
    if reply.status == 404 {
        bail!("No release has been published yet.");
    }
    if !reply.ok() {
        bail!("GitHub did not answer the update check ({}).", reply.reason());
    }
    let name = reply.json()?["tag_name"].as_str().unwrap_or("").to_string();
    parse(&name).ok_or_else(|| anyhow::anyhow!("The latest release's name ({name}) is not a version."))
}

/// The newer version there is, as it is shown, or nothing when this is the latest.
#[tauri::command]
pub async fn check_update() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let mine = parse(env!("CARGO_PKG_VERSION")).ok_or("This build has no version.")?;
        let newest = newest().map_err(|e| format!("{e:#}"))?;
        Ok((newest > mine).then(|| shown(newest)))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asks GitHub, as the app does. Run: cargo test -p anchor-watch asks_github -- --ignored --nocapture
    #[test]
    #[ignore]
    fn asks_github_for_the_latest_release() {
        let (mine, newest) = (parse(env!("CARGO_PKG_VERSION")).unwrap(), newest().unwrap());
        println!("this build {}, latest release {}, newer: {}", shown(mine), shown(newest), newest > mine);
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
}
