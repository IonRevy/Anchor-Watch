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

fn under(variable: &str) -> Result<PathBuf, String> {
    std::env::var_os(variable)
        .filter(|v| !v.is_empty())
        .map(|base| PathBuf::from(base).join(NAME))
        .ok_or_else(|| format!("Windows did not say where %{variable}% is"))
}

/// `%APPDATA%\Anchor Watch`.
pub fn data() -> Result<PathBuf, String> {
    under("APPDATA")
}

/// `%LOCALAPPDATA%\Anchor Watch`.
pub fn local() -> Result<PathBuf, String> {
    under("LOCALAPPDATA")
}

/// Has the web view keep its storage in the local folder (it makes `EBWebView` there).
/// Called before any window exists. A debug build leaves a folder already chosen by its
/// launcher alone (a test copy has its own); a release build chooses, whatever was set.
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
