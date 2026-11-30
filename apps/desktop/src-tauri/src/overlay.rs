//! The game share's overlay on the host's PC: the key that opens it from inside the game,
//! and the window it is.
//!
//! The host plays in another app's window, so the key is asked of Windows itself
//! (`RegisterHotKey`) for as long as the game share runs, on a thread of its own that
//! waits for it and tells the page (`game-overlay-key`). The page decides what the key
//! does; it asks for the window to be shown or put away.
//!
//! The window is the app's page (`?view=overlay`) with nothing behind it, on top of
//! everything, as large as the screen the game is on. A game that draws straight to the
//! screen (exclusive full screen) is over it all the same: that is Windows' rule, and the
//! key still pauses input then.

use std::sync::Mutex;

use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetMessageW, IsWindow, MSG, PostThreadMessageW, SetForegroundWindow, WM_HOTKEY, WM_QUIT};

/// The same as the main window's (see `popout.rs`): every window shares one WebView2 environment.
use crate::popout::BROWSER_ARGS;
const LABEL: &str = "overlay";
const HOTKEY_ID: i32 = 0x4157;

/// The thread that waits for the key, by its id, while there is one.
static WAITING: Mutex<Option<u32>> = Mutex::new(None);
/// What was in front when the overlay was shown: it is in front again when the overlay goes.
static BEHIND: Mutex<Option<isize>> = Mutex::new(None);

/// A bind as the page writes it ("Ctrl+Shift+G") as Windows takes it: the modifiers and the key.
fn parse(keys: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut mods = HOT_KEY_MODIFIERS(0);
    let mut key = None;
    for part in keys.split('+').map(str::trim) {
        match part {
            "Ctrl" => mods |= MOD_CONTROL,
            "Alt" => mods |= MOD_ALT,
            "Shift" => mods |= MOD_SHIFT,
            "Win" => mods |= MOD_WIN,
            other => key = Some(virtual_key(other)?),
        }
    }
    Some((mods, key?))
}

/// A key's name, as a bind has it, as Windows' number for the key.
fn virtual_key(name: &str) -> Option<u32> {
    let bytes = name.as_bytes();
    if bytes.len() == 1 && (bytes[0].is_ascii_uppercase() || bytes[0].is_ascii_digit()) {
        return Some(bytes[0] as u32);
    }
    if let Some(n) = name.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=24).contains(n)) {
        return Some(0x70 + n - 1);
    }
    if let Some(n) = name.strip_prefix("Num ").and_then(|n| n.parse::<u32>().ok()).filter(|n| *n <= 9) {
        return Some(0x60 + n);
    }
    Some(match name {
        "Space" => 0x20,
        "Left" => 0x25,
        "Up" => 0x26,
        "Right" => 0x27,
        "Down" => 0x28,
        ";" => 0xBA,
        "=" => 0xBB,
        "," => 0xBC,
        "-" => 0xBD,
        "." => 0xBE,
        "/" => 0xBF,
        "`" => 0xC0,
        "[" => 0xDB,
        "\\" => 0xDC,
        "]" => 0xDD,
        "'" => 0xDE,
        "Tab" => 0x09,
        "Enter" => 0x0D,
        "Home" => 0x24,
        "End" => 0x23,
        "PageUp" => 0x21,
        "PageDown" => 0x22,
        "Insert" => 0x2D,
        "Delete" => 0x2E,
        _ => return None,
    })
}

/// Stops waiting for the key.
fn disarm() {
    if let Some(thread) = WAITING.lock().unwrap().take() {
        unsafe {
            let _ = PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

/// Waits for the overlay's key wherever it is pressed (`keys`: "Ctrl+Shift+G"), or stops
/// waiting (None). The page is told each press: `game-overlay-key`. A key some other app
/// already has cannot be had: that is said.
#[tauri::command(async)]
pub fn game_overlay_arm(app: AppHandle, keys: Option<String>) -> Result<(), String> {
    disarm();
    let Some(keys) = keys.filter(|k| !k.is_empty()) else {
        return Ok(());
    };
    let (mods, key) = parse(&keys).ok_or_else(|| format!("{keys} cannot open the overlay from inside a game: choose other keys in Settings › System › Hot keys."))?;
    let (told, heard) = std::sync::mpsc::channel::<Result<u32, String>>();
    std::thread::Builder::new()
        .name("overlay key".into())
        .spawn(move || unsafe {
            if RegisterHotKey(None, HOTKEY_ID, mods | MOD_NOREPEAT, key).is_err() {
                let _ = told.send(Err(format!("{keys} is taken by another app, so it cannot open the overlay from inside a game.")));
                return;
            }
            let _ = told.send(Ok(GetCurrentThreadId()));
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                if msg.message == WM_HOTKEY {
                    let _ = app.emit_to("main", "game-overlay-key", ());
                }
            }
            let _ = UnregisterHotKey(None, HOTKEY_ID);
        })
        .map_err(|e| e.to_string())?;
    let thread = heard.recv().map_err(|_| "The overlay's key could not be set up.".to_string())??;
    *WAITING.lock().unwrap() = Some(thread);
    Ok(())
}

/// Shows the overlay's window over the screen the game is on and gives it the keyboard,
/// or puts it away and gives the keyboard back to what had it.
///
/// Async on purpose: a window built on the main thread waits for that same thread (see
/// `popout.rs`).
#[tauri::command]
pub async fn game_overlay_show(app: AppHandle, on: bool) -> Result<(), String> {
    if !on {
        if let Some(w) = app.get_webview_window(LABEL) {
            let _ = w.hide();
        }
        if let Some(behind) = BEHIND.lock().unwrap().take() {
            let behind = HWND(behind as *mut _);
            unsafe {
                if IsWindow(Some(behind)).as_bool() {
                    let _ = SetForegroundWindow(behind);
                }
            }
        }
        return Ok(());
    }
    let window = match app.get_webview_window(LABEL) {
        Some(w) => w,
        None => WebviewWindowBuilder::new(&app, LABEL, WebviewUrl::App("index.html?view=overlay".into()))
            .title("Anchor Watch overlay")
            .decorations(false)
            .shadow(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .visible(false)
            .additional_browser_args(BROWSER_ARGS)
            .build()
            .map_err(|e| format!("The overlay could not be opened: {e}"))?,
    };
    // The screen what is in front is on (the game), and what that is, to go back to.
    let (at, size) = unsafe {
        let front = GetForegroundWindow();
        let own = window.hwnd().map(|h| h.0 as isize).unwrap_or(0);
        if !front.is_invalid() && front.0 as isize != own {
            *BEHIND.lock().unwrap() = Some(front.0 as isize);
        }
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromWindow(front, MONITOR_DEFAULTTOPRIMARY), &mut info);
        let r = info.rcMonitor;
        ((r.left, r.top), ((r.right - r.left).max(1) as u32, (r.bottom - r.top).max(1) as u32))
    };
    window.set_position(PhysicalPosition::new(at.0, at.1)).map_err(|e| e.to_string())?;
    window.set_size(PhysicalSize::new(size.0, size.1)).map_err(|e| e.to_string())?;
    window.show().map_err(|e| e.to_string())?;
    let _ = window.set_focus();
    Ok(())
}

/// The game share ended: the key is let go and the window closed.
pub fn end(app: &AppHandle) {
    disarm();
    *BEHIND.lock().unwrap() = None;
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binds_are_read_as_windows_takes_them() {
        assert_eq!(parse("Ctrl+Shift+G"), Some((MOD_CONTROL | MOD_SHIFT, 'G' as u32)));
        assert_eq!(parse("Alt+F5"), Some((MOD_ALT, 0x74)));
        assert_eq!(parse("Ctrl+Num 3"), Some((MOD_CONTROL, 0x63)));
        assert_eq!(parse("Ctrl+,"), Some((MOD_CONTROL, 0xBC)));
        // No key, or one Windows has no number for here: not a bind.
        assert_eq!(parse("Ctrl+Shift"), None);
        assert_eq!(parse("Ctrl+IntlBackslash"), None);
    }
}
