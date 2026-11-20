//! Where the app keeps what it keeps: two folders named after the app.
//!
//! - `%APPDATA%\Anchor Watch`: what is the user's own (identity, friends, groups, chats,
//!   sounds, stickers, themes, mask pictures, the settings database, the crash log).
//! - `%LOCALAPPDATA%\Anchor Watch`: what belongs to this PC and can be made again (the
//!   web view's storage, the viewer rewind cache, the Studio's recording caches).
//!
//! Tauri's own folders are named after the app's identifier (`com.anchorwatch.app`),
//! which is not a name anyone looks for; nothing is kept there.

use std::path::PathBuf;

/// The folders' name.
pub const NAME: &str = "Anchor Watch";

#[cfg(windows)]
fn under(variable: &str) -> Result<PathBuf, String> {
    std::env::var_os(variable)
        .filter(|v| !v.is_empty())
        .map(|base| PathBuf::from(base).join(NAME))
        .ok_or_else(|| format!("Windows did not say where %{variable}% is"))
}

/// On a Mac both folders are in the user's `Library`, under the folder given.
#[cfg(target_os = "macos")]
fn under(folder: &str) -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| PathBuf::from(home).join("Library").join(folder).join(NAME))
        .ok_or_else(|| "macOS did not say where the home folder is".to_string())
}

/// `%APPDATA%\Anchor Watch`; on a Mac, `~/Library/Application Support/Anchor Watch`.
pub fn data() -> Result<PathBuf, String> {
    under(if cfg!(windows) { "APPDATA" } else { "Application Support" })
}

/// `%LOCALAPPDATA%\Anchor Watch`; on a Mac, `~/Library/Caches/Anchor Watch`.
pub fn local() -> Result<PathBuf, String> {
    under(if cfg!(windows) { "LOCALAPPDATA" } else { "Caches" })
}

/// Has the web view keep its storage in the local folder (it makes `EBWebView` there).
/// Called before any window exists. A debug build leaves a folder already chosen by its
/// launcher alone (a test copy has its own); a release build chooses, whatever was set.
#[cfg(windows)]
pub fn place_webview() {
    const VARIABLE: &str = "WEBVIEW2_USER_DATA_FOLDER";
    if cfg!(debug_assertions) && std::env::var_os(VARIABLE).is_some() {
        return;
    }
    if let Ok(dir) = local() {
        // Before any other thread of ours exists: nothing reads the environment meanwhile.
        unsafe { std::env::set_var(VARIABLE, dir) };
    }
}
