//! Windows besides the main one, kept on top of other apps: POP (pop out player)
//! windows, one per channel popped out of the voice stage. They load the same page
//! with `?view=pop&sub=<n>`.
//!
//! A POP window is the picture and nothing else: no frame, no title bar. The window is
//! see-through, so the page can round the picture's corners (the page leaves everything
//! outside the picture clear). It is dragged by the picture and resized by its edges, and
//! it keeps the picture's shape while it is resized (the way Electron's `setAspectRatio` does it on Windows: the rectangle Windows
//! proposes while an edge is dragged, `WM_SIZING`, is corrected before it is applied).
//!
//! An HEVC stream is drawn by the app in a surface of its own, laid over the page
//! (`crate::direct`): it moves into the POP window with the stream, and back out before
//! the window closes.
//!
//! Closing one tells the main window (`pop-closed` with the subscription), so it takes
//! the channel back.

use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

/// The same as the main window's (tauri.conf.json): every window shares one WebView2
/// environment, which takes one set of arguments. Tauri's defaults, plus sound that may
/// start without a click first (a friend's sound bite, a POP window's channel), plus
/// everything that keeps a page at full speed while its window is behind another or
/// minimized: the call, and a game share's input on its way to the game in front, run in
/// the main window's page while the user is in a game.
pub const BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion,IntensiveWakeUpThrottling --autoplay-policy=no-user-gesture-required --disable-renderer-backgrounding --disable-background-timer-throttling --disable-backgrounding-occluded-windows";

/// The narrowest a POP window gets, in physical pixels.
const MIN_WIDTH: i32 = 200;

fn pop_label(sub: u64) -> String {
    format!("pop-{sub}")
}

/// Opens a POP window for a watched channel (or brings it forward). The window takes the
/// channel's frames itself (`retarget_channel`).
///
/// Async on purpose: a synchronous command runs on the main thread on Windows, and a
/// webview window built there waits for that same thread, so the app hangs for good.
#[tauri::command]
pub async fn open_pop(app: AppHandle, sub: u64, title: String) -> Result<(), String> {
    let label = pop_label(sub);
    if let Some(w) = app.get_webview_window(&label) {
        let _ = w.set_focus();
        return Ok(());
    }
    crate::direct::window_opened(&label);
    let url = WebviewUrl::App(format!("index.html?view=pop&sub={sub}").into());
    let window = WebviewWindowBuilder::new(&app, &label, url)
        .title(format!("POP · {title}"))
        .inner_size(480.0, 270.0)
        .decorations(false)
        .shadow(false)
        .transparent(true)
        .always_on_top(true)
        .additional_browser_args(BROWSER_ARGS)
        .build()
        .map_err(|e| format!("could not open the POP window: {e}"))?;
    keep_shape(&window, 16.0 / 9.0);
    let main = app.clone();
    window.on_window_event(move |event| match event {
        // An HEVC stream's surface is in this window: it goes back to the main window
        // first, or it would close with this one.
        tauri::WindowEvent::CloseRequested { .. } => crate::direct::leave_window(&main, &pop_label(sub)),
        tauri::WindowEvent::Destroyed => {
            let _ = main.emit("pop-closed", sub);
        }
        _ => {}
    });
    Ok(())
}

/// From a POP window's Clip button: the main window comes forward and hears `pop-clip`.
/// It closes the POP window, which gives the channel's picture back to it, and opens the
/// clip studio on the channel.
#[tauri::command]
pub fn pop_clip(app: AppHandle, sub: u64) {
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.unminimize();
        let _ = main.set_focus();
        let _ = main.emit("pop-clip", sub);
    }
}

/// Closes a channel's POP window, if it has one.
#[tauri::command]
pub fn close_pop(app: AppHandle, sub: u64) {
    if let Some(w) = app.get_webview_window(&pop_label(sub)) {
        crate::direct::leave_window(&app, &pop_label(sub));
        let _ = w.close();
    }
}

/// The calling POP window's picture is `ratio` wide for each unit of height: the window
/// takes that shape now (keeping its width) and keeps it while it is resized.
#[tauri::command]
pub fn set_pop_shape(window: WebviewWindow, ratio: f64) -> Result<(), String> {
    if !ratio.is_finite() || !(0.2..=5.0).contains(&ratio) {
        return Err("not a picture's shape".into());
    }
    keep_shape(&window, ratio);
    if window.is_fullscreen().unwrap_or(false) {
        return Ok(());
    }
    let size = window.inner_size().map_err(|e| e.to_string())?;
    let height = (f64::from(size.width) / ratio).round().max(1.0) as u32;
    if height != size.height {
        window
            .set_size(tauri::PhysicalSize::new(size.width, height))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Fills the screen with the calling window, or puts it back as it was.
#[tauri::command]
pub fn set_pop_fullscreen(window: WebviewWindow, on: bool) -> Result<(), String> {
    window.set_fullscreen(on).map_err(|e| e.to_string())
}

/// Makes `window` keep `ratio` (width over height) while its edges are dragged.
fn keep_shape(window: &WebviewWindow, ratio: f64) {
    {
        let Ok(hwnd) = window.hwnd() else { return };
        let hwnd = hwnd.0 as isize;
        // Window procedures belong to the thread that made the window.
        let _ = window.run_on_main_thread(move || shape::keep(hwnd, ratio));
    }
}

/// What an edge drag may make of a window `ratio` wide for each unit of height: the
/// rectangle proposed (`left`, `top`, `right`, `bottom`), corrected. `edge` is which
/// edge or corner is dragged, as `WM_SIZING` numbers them (1 left, 2 right, 3 top,
/// 4 top left, 5 top right, 6 bottom, 7 bottom left, 8 bottom right). The edges not
/// dragged stay where they are.
fn shaped(edge: u32, rect: [i32; 4], ratio: f64, min_width: i32) -> [i32; 4] {
    let [mut left, mut top, mut right, mut bottom] = rect;
    // Top and bottom edges set the height, and the width follows; every other edge and
    // every corner sets the width, and the height follows.
    let by_height = matches!(edge, 3 | 6);
    let mut width = if by_height {
        (f64::from(bottom - top) * ratio).round() as i32
    } else {
        right - left
    };
    width = width.max(min_width);
    let height = ((f64::from(width) / ratio).round() as i32).max(1);
    // Which side moves: the left one for the left edge and the left corners, the top one
    // for the top edge and the top corners.
    if matches!(edge, 1 | 4 | 7) {
        left = right - width;
    } else {
        right = left + width;
    }
    if matches!(edge, 3 | 4 | 5) {
        top = bottom - height;
    } else {
        bottom = top + height;
    }
    [left, top, right, bottom]
}

mod shape {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{WM_NCDESTROY, WM_SIZING};

    /// Our subclass's number among a window's subclasses.
    const ID: usize = 0x504f50;

    /// Each POP window's shape, by window handle.
    static RATIOS: Mutex<Option<HashMap<isize, f64>>> = Mutex::new(None);

    /// Call on the window's own thread.
    pub fn keep(hwnd: isize, ratio: f64) {
        let new = RATIOS
            .lock()
            .unwrap()
            .get_or_insert_with(HashMap::new)
            .insert(hwnd, ratio)
            .is_none();
        if new {
            // SAFETY: `hwnd` is a live top-level window of this thread (the caller got
            // it from the window just now, on its thread); `sizing` is a valid subclass
            // procedure that removes itself when the window is destroyed.
            unsafe {
                let _ = SetWindowSubclass(HWND(hwnd as *mut _), Some(sizing), ID, 0);
            }
        }
    }

    unsafe extern "system" fn sizing(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        let key = hwnd.0 as isize;
        if message == WM_SIZING && lparam.0 != 0 {
            let ratio = RATIOS
                .lock()
                .ok()
                .and_then(|r| r.as_ref().and_then(|r| r.get(&key).copied()));
            if let Some(ratio) = ratio {
                // SAFETY: for WM_SIZING, lparam points at the RECT Windows proposes,
                // which the handler may change.
                let rect = unsafe { &mut *(lparam.0 as *mut RECT) };
                let [left, top, right, bottom] = super::shaped(
                    wparam.0 as u32,
                    [rect.left, rect.top, rect.right, rect.bottom],
                    ratio,
                    super::MIN_WIDTH,
                );
                (rect.left, rect.top, rect.right, rect.bottom) = (left, top, right, bottom);
                return LRESULT(1);
            }
        }
        if message == WM_NCDESTROY {
            if let Ok(mut ratios) = RATIOS.lock()
                && let Some(ratios) = ratios.as_mut()
            {
                ratios.remove(&key);
            }
            // SAFETY: removing our own subclass from the window being destroyed.
            unsafe {
                let _ = RemoveWindowSubclass(hwnd, Some(sizing), ID);
            }
        }
        // SAFETY: passing the message on, as every subclass procedure must.
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    }
}

#[cfg(test)]
mod tests {
    use super::shaped;

    const WIDE: f64 = 16.0 / 9.0;

    #[test]
    fn a_dragged_right_edge_sets_the_height() {
        assert_eq!(
            shaped(2, [100, 100, 740, 300], WIDE, 200),
            [100, 100, 740, 460]
        );
    }

    #[test]
    fn a_dragged_bottom_edge_sets_the_width() {
        assert_eq!(
            shaped(6, [100, 100, 500, 460], WIDE, 200),
            [100, 100, 740, 460]
        );
    }

    #[test]
    fn a_dragged_top_left_corner_keeps_the_bottom_right_one() {
        assert_eq!(
            shaped(4, [100, 90, 740, 460], WIDE, 200),
            [100, 100, 740, 460]
        );
        assert_eq!(
            shaped(1, [420, 100, 740, 460], WIDE, 200),
            [420, 100, 740, 280]
        );
        assert_eq!(
            shaped(3, [100, 280, 740, 460], WIDE, 200),
            [100, 280, 420, 460]
        );
    }

    #[test]
    fn it_does_not_get_narrower_than_the_least_width() {
        assert_eq!(shaped(8, [0, 0, 50, 20], WIDE, 320), [0, 0, 320, 180]);
        assert_eq!(shaped(7, [300, 0, 320, 20], WIDE, 320), [0, 0, 320, 180]);
    }
}
