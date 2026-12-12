//! Web pages as widgets (the built-in Web Widgets plugin): each is a browser view of its
//! own, laid over the place the page gives it in the main window. A real view and not a
//! frame in the app's page, because the pages worth having there (a streaming service's
//! dashboard) refuse to load in a frame.
//!
//! The page says where each goes and when it shows; a view that is hidden keeps running,
//! so what was open in it (a sign-in, a form half filled) is still there when it shows
//! again. They are closed when the Studio is.
//!
//! What such a page may do: nothing with the app. The app's commands are allowed to the
//! app's own views by name (`capabilities/default.json`: `main`, `pop-*` and `overlay`), a web
//! widget's view is `web-<id>`, and only `https://` addresses are opened.

use std::collections::HashMap;
use std::sync::Mutex;

use tauri::webview::WebviewBuilder;
use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager, WebviewUrl};

/// The address each open view was last sent to, by its label.
static OPEN: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

/// The view's label for a widget: `web-` and the widget's id, which the page makes of
/// lower-case letters, digits and dashes. Anything else is refused.
fn label(id: &str) -> Result<String, String> {
    let fine = !id.is_empty()
        && id.len() <= 40
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !fine {
        return Err("That is not a web widget.".into());
    }
    Ok(format!("web-{id}"))
}

/// The address as a link the view may open: `https://` only.
fn address(url: &str) -> Result<tauri::Url, String> {
    let parsed: tauri::Url = url
        .trim()
        .parse()
        .map_err(|_| "That is not a web address.".to_string())?;
    if parsed.scheme() != "https" || parsed.host_str().is_none() {
        return Err("A web widget's address starts with https://".into());
    }
    Ok(parsed)
}

/// Where a view goes in the main window, in the page's own pixels.
#[derive(serde::Deserialize)]
pub struct Place {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    /// How round the view's two bottom corners are: the widget box's own corners, which
    /// the view lies in.
    #[serde(default)]
    round: f64,
}

/// Rounds the bottom corners of the view that was just put at `place`. A view is a
/// window of its own over the page, so the page cannot cut its corners: Windows is given
/// the shape instead. The view's window is found among the main window's by where it is.
fn round_corners(app: &AppHandle, place: &Place) {
    use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, MapWindowPoints, SetWindowRgn};
    use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, GetParent, GetWindowRect};
    use windows::core::BOOL;

    let Some(window) = app.get_window("main") else { return };
    let (Ok(main), Ok(scale)) = (window.hwnd(), window.scale_factor()) else { return };
    let px = |v: f64| (v * scale).round() as i32;
    let want = (px(place.x), px(place.y), px(place.width.max(1.0)), px(place.height.max(1.0)));
    let round = px(place.round.clamp(0.0, 64.0));
    struct Look {
        main: HWND,
        want: (i32, i32, i32, i32),
        found: Option<HWND>,
    }
    unsafe extern "system" fn each(child: HWND, look: LPARAM) -> BOOL {
        unsafe {
            let look = &mut *(look.0 as *mut Look);
            let mut r = RECT::default();
            if GetParent(child).ok() != Some(look.main) || GetWindowRect(child, &mut r).is_err() {
                return true.into();
            }
            let mut corners = [POINT { x: r.left, y: r.top }, POINT { x: r.right, y: r.bottom }];
            MapWindowPoints(None, Some(look.main), &mut corners);
            let is = (corners[0].x, corners[0].y, corners[1].x - corners[0].x, corners[1].y - corners[0].y);
            let near = |a: i32, b: i32| (a - b).abs() <= 1;
            if near(is.0, look.want.0) && near(is.1, look.want.1) && near(is.2, look.want.2) && near(is.3, look.want.3) {
                look.found = Some(child);
                return false.into();
            }
            true.into()
        }
    }
    let mut look = Look { main, want, found: None };
    unsafe {
        let _ = EnumChildWindows(Some(main), Some(each), LPARAM(&mut look as *mut Look as isize));
        let Some(view) = look.found else { return };
        // A rounded box that starts above the view, so only its bottom corners are in it.
        // Windows keeps the shape once it is set.
        let shape = CreateRoundRectRgn(0, -2 * round - 2, want.2 + 1, want.3 + 1, 2 * round, 2 * round);
        let _ = SetWindowRgn(view, Some(shape), true);
    }
}

/// After a view was put somewhere: its corners, on the main thread, behind the moves
/// already waiting there.
fn shape_later(app: &AppHandle, place: Place) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || round_corners(&handle, &place));
}

/// Shows a widget's page at `place`: opens its view the first time, moves it after that,
/// and sends it to `url` when that is no longer the address it was opened with.
#[tauri::command]
pub async fn web_widget_show(app: AppHandle, id: String, url: String, place: Place) -> Result<(), String> {
    let label = label(&id)?;
    let link = address(&url)?;
    let at = LogicalPosition::new(place.x, place.y);
    let size = LogicalSize::new(place.width.max(1.0), place.height.max(1.0));
    if let Some(view) = app.get_webview(&label) {
        view.set_position(at).map_err(|e| e.to_string())?;
        view.set_size(size).map_err(|e| e.to_string())?;
        let changed = OPEN
            .lock()
            .unwrap()
            .get_or_insert_with(HashMap::new)
            .insert(label, url.clone())
            .is_none_or(|was| was != url);
        if changed {
            view.navigate(link).map_err(|e| e.to_string())?;
        }
        view.show().map_err(|e| e.to_string())?;
        shape_later(&app, place);
        return Ok(());
    }
    let window = app
        .get_window("main")
        .ok_or_else(|| "The main window is gone.".to_string())?;
    window
        // The same browser arguments as the app's other views: views that share the
        // app's browser data must agree on them, or the new one is not made at all.
        .add_child(
            WebviewBuilder::new(&label, WebviewUrl::External(link)).additional_browser_args(crate::popout::BROWSER_ARGS),
            at,
            size,
        )
        .map_err(|e| format!("The page could not be opened: {e}"))?;
    OPEN.lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(label, url);
    shape_later(&app, place);
    Ok(())
}

/// Takes a widget's page out of sight; it keeps running.
#[tauri::command]
pub async fn web_widget_hide(app: AppHandle, id: String) -> Result<(), String> {
    match app.get_webview(&label(&id)?) {
        Some(view) => view.hide().map_err(|e| e.to_string()),
        None => Ok(()),
    }
}

/// Loads a widget's page again.
#[tauri::command]
pub async fn web_widget_reload(app: AppHandle, id: String) -> Result<(), String> {
    let label = label(&id)?;
    let Some(view) = app.get_webview(&label) else {
        return Ok(());
    };
    let url = OPEN.lock().unwrap().as_ref().and_then(|open| open.get(&label).cloned());
    match url {
        Some(url) => view.navigate(address(&url)?).map_err(|e| e.to_string()),
        None => Ok(()),
    }
}

/// Closes widgets' pages: one (it was removed), or all of them (the Studio closed).
#[tauri::command]
pub async fn web_widget_close(app: AppHandle, id: Option<String>) -> Result<(), String> {
    let only = id.as_deref().map(label).transpose()?;
    let labels: Vec<String> = {
        let mut open = OPEN.lock().unwrap();
        let open = open.get_or_insert_with(HashMap::new);
        let labels = open.keys().filter(|l| only.as_ref().is_none_or(|o| o == *l)).cloned().collect::<Vec<_>>();
        for l in &labels {
            open.remove(l);
        }
        labels
    };
    for l in labels {
        if let Some(view) = app.get_webview(&l) {
            let _ = view.close();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_addresses_and_plain_ids_are_taken() {
        assert!(address("https://dashboard.twitch.tv/popout/u/me/stream-manager/activity-feed").is_ok());
        assert!(address(" https://example.com ").is_ok());
        for bad in ["http://example.com", "tauri://localhost", "file:///C:/x.html", "javascript:alert(1)", "example.com", ""] {
            assert!(address(bad).is_err(), "{bad}");
        }
        assert_eq!(label("a1-b2").unwrap(), "web-a1-b2");
        for bad in ["", "main", "A", "a b", "a/b", "../x"] {
            // `main` is fine as an id: its view is `web-main`, never the app's own.
            assert_eq!(label(bad).is_err(), bad != "main", "{bad}");
        }
    }
}
