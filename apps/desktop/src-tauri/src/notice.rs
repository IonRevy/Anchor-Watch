//! Failure notices: one line that says what went wrong on this PC, shown by the page in
//! its banner along the bottom. Everything told here is seen by this PC itself (a
//! pipeline that ended, a file that could not be written, the network going away), never
//! taken from what another PC says.

use std::sync::OnceLock;

use tauri::{AppHandle, Emitter};

static APP: OnceLock<AppHandle> = OnceLock::new();

/// Called once at start: where the notices go.
pub fn init(app: &AppHandle) {
    let _ = APP.set(app.clone());
}

/// Tells the user that something failed, in one line.
pub fn fail(text: impl Into<String>) {
    let text = text.into();
    eprintln!("notice: {text}");
    if let Some(app) = APP.get() {
        let _ = app.emit("failure", text);
    }
}

/// The network went away (false) or is back (true). The page says so while in a call.
pub fn network(up: bool) {
    if let Some(app) = APP.get() {
        let _ = app.emit("network", up);
    }
}
