//! The pipette of the app's color fields: a color picked from anywhere on the screen.
//!
//! `pick_screen_color` takes one still picture of everything shown on every monitor,
//! then covers all the monitors with a window that shows that picture, so the screen
//! looks frozen. The pointer is a crosshair, and a loupe beside it shows the pixels
//! round it eight times larger, the one under the pointer outlined, with its color as
//! hex text underneath. A left click gives the color of the pixel under the pointer, read
//! from the still picture (not from the live screen, which the window now covers).
//! Escape, a right click, or the window losing the keyboard to another window gives
//! nothing. Either way the window is closed and the picture let go of.
//!
//! The picture is taken and drawn with plain GDI, on a thread of its own that lives
//! only as long as the window. Everything is in physical pixels: the window's top left
//! corner is the top left corner of the virtual desktop, so a place in the window is the
//! same place in the picture.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::cell::Cell;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLACK_BRUSH, BeginPaint, BitBlt, CAPTUREBLT, COLORONCOLOR, CreateCompatibleBitmap,
    CreateCompatibleDC, CreateFontW, CreateSolidBrush, DEFAULT_GUI_FONT, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteDC,
    DeleteObject, DrawTextW, EndPaint, FillRect, FrameRect, GetDC, GetDIBits, GetDeviceCaps, GetMonitorInfoW, GetStockObject, HBITMAP,
    HBRUSH, HDC, HFONT, HGDIOBJ, InvalidateRect, LOGPIXELSY, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, PAINTSTRUCT,
    ReleaseDC, SRCCOPY, SelectObject, SetBkMode, SetStretchBltMode, SetTextColor, StretchBlt, TRANSPARENT, WHITE_BRUSH,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetCursorPos, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, IDC_CROSS, LoadCursorW, MSG, PostQuitMessage, RegisterClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOW, SetForegroundWindow, SetWindowLongPtrW, ShowWindow, TranslateMessage,
    UnregisterClassW, WM_ACTIVATE, WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE, WM_ERASEBKGND, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN,
    WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, w};

/// How many times larger the loupe shows a pixel.
const ZOOM: i32 = 8;
/// How many pixels the loupe shows across and down: odd, so one is in the middle.
const CELLS: i32 = 15;
/// The loupe's picture, without its outline.
const GLASS: i32 = ZOOM * CELLS;
/// The outline round the loupe.
const EDGE: i32 = 1;
/// How far the loupe is from the pointer.
const AWAY: i32 = 24;

const CLASS: PCWSTR = w!("AnchorWatchScreenPick");

/// One picker at a time.
static OPEN: AtomicBool = AtomicBool::new(false);

/// Lets the next pick start, whichever way this one ends.
struct Turn;
impl Drop for Turn {
    fn drop(&mut self) {
        OPEN.store(false, Ordering::SeqCst);
    }
}

/// Shows the screen as a still picture to pick a color from: the color clicked as
/// `#rrggbb`, or nothing when it was cancelled.
#[tauri::command]
pub async fn pick_screen_color() -> Result<Option<String>, String> {
    if OPEN.swap(true, Ordering::SeqCst) {
        return Err("A color is already being picked from the screen".into());
    }
    let turn = Turn;
    // The window has a thread of its own, which ends with it; a thread that only waits holds its place.
    let picked = tauri::async_runtime::spawn_blocking(|| match std::thread::Builder::new().name("screen-pick".into()).spawn(pick) {
        Ok(thread) => thread.join().unwrap_or_else(|_| Err("The screen picker stopped unexpectedly".into())),
        Err(e) => Err(format!("The screen picker could not start: {e}")),
    })
    .await
    .map_err(|e| e.to_string());
    drop(turn);
    picked?
}

// ---- The parts that are only arithmetic.

/// A pixel's color as `#rrggbb`.
fn hex(r: u8, g: u8, b: u8) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// Where a pixel's four bytes (blue, green, red, unused) start in a picture kept row by
/// row from the top; nothing when the place is outside the picture.
fn pixel_index(x: i32, y: i32, width: i32, height: i32) -> Option<usize> {
    if x < 0 || y < 0 || x >= width || y >= height {
        return None;
    }
    Some((y as usize * width as usize + x as usize) * 4)
}

/// The color (red, green, blue) of a pixel of such a picture.
fn pixel_at(pixels: &[u8], x: i32, y: i32, width: i32, height: i32) -> Option<(u8, u8, u8)> {
    let i = pixel_index(x, y, width, height)?;
    let p = pixels.get(i..i + 4)?;
    Some((p[2], p[1], p[0]))
}

/// A rectangle: left, top, right, bottom (the last two just outside it).
type Edges = (i32, i32, i32, i32);

/// The loupe's top left corner for a pointer at (`x`, `y`): below and right of the
/// pointer, on the other side of it where it would cross the right or the bottom edge
/// of `within` (the monitor the pointer is on), and never outside `within`.
fn place_loupe(x: i32, y: i32, width: i32, height: i32, within: Edges) -> (i32, i32) {
    let (left, top, right, bottom) = within;
    let mut lx = x + AWAY;
    if lx + width > right {
        lx = x - AWAY - width;
    }
    let mut ly = y + AWAY;
    if ly + height > bottom {
        ly = y - AWAY - height;
    }
    // A monitor smaller than the loupe: its top left corner wins.
    (lx.min(right - width).max(left), ly.min(bottom - height).max(top))
}

/// The part of the picture the loupe shows for a pointer at (`x`, `y`), cut to the
/// picture: where it starts in the picture, how many pixels across and down, and how
/// many of the loupe's cells are left empty before it (left and top).
fn loupe_source(x: i32, y: i32, width: i32, height: i32) -> (i32, i32, i32, i32, i32, i32) {
    let half = CELLS / 2;
    let x0 = (x - half).max(0);
    let y0 = (y - half).max(0);
    let x1 = (x + half + 1).min(width);
    let y1 = (y + half + 1).min(height);
    (x0, y0, (x1 - x0).max(0), (y1 - y0).max(0), x0 - (x - half), y0 - (y - half))
}

// ---- The picture and the window.

/// The still picture of the screen, a second one to draw each frame on before it is
/// shown, and what the window needs to draw. Let go of whichever way the pick ends.
struct Still {
    /// The virtual desktop's top left corner on the screen, and its size.
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    /// The picture, to copy from.
    shot_dc: HDC,
    shot: HBITMAP,
    shot_was: HGDIOBJ,
    /// The frame being drawn.
    frame_dc: HDC,
    frame: HBITMAP,
    frame_was: HGDIOBJ,
    /// The picture's bytes: rows from the top, four bytes a pixel (blue, green, red, unused).
    pixels: Vec<u8>,
    /// The hex text's font (none: the one GDI has), and the height of the strip it is in.
    font: HFONT,
    strip: i32,
    /// Where the pointer is, in the picture.
    pointer: Cell<(i32, i32)>,
    /// Where the loupe was last drawn, to draw the picture over it again.
    drawn: Cell<Option<RECT>>,
    /// The pick is over, and what it gave.
    over: Cell<bool>,
    picked: Cell<Option<(u8, u8, u8)>>,
}

impl Drop for Still {
    fn drop(&mut self) {
        // SAFETY: each handle was made by this struct's maker and is let go of once, here;
        // a bitmap is taken out of its DC before it is deleted.
        unsafe {
            if !self.frame_dc.is_invalid() {
                SelectObject(self.frame_dc, self.frame_was);
                let _ = DeleteDC(self.frame_dc);
            }
            if !self.frame.is_invalid() {
                let _ = DeleteObject(self.frame.into());
            }
            if !self.shot_dc.is_invalid() {
                SelectObject(self.shot_dc, self.shot_was);
                let _ = DeleteDC(self.shot_dc);
            }
            if !self.shot.is_invalid() {
                let _ = DeleteObject(self.shot.into());
            }
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font.into());
            }
        }
    }
}

impl Still {
    /// Takes the picture of every monitor.
    fn take() -> Result<Still, String> {
        // SAFETY: plain GDI calls on handles made here. Every handle made is put in the
        // struct at once, so its `Drop` lets go of it on every way out; the screen's own
        // DC is released before leaving.
        unsafe {
            let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if width <= 0 || height <= 0 {
                return Err("The screen has no size".into());
            }
            let screen = GetDC(None);
            if screen.is_invalid() {
                return Err("The screen could not be read".into());
            }
            let dpi = GetDeviceCaps(Some(screen), LOGPIXELSY).max(96);
            let mut still = Still {
                left,
                top,
                width,
                height,
                shot_dc: HDC::default(),
                shot: HBITMAP::default(),
                shot_was: HGDIOBJ::default(),
                frame_dc: HDC::default(),
                frame: HBITMAP::default(),
                frame_was: HGDIOBJ::default(),
                pixels: Vec::new(),
                font: HFONT::default(),
                strip: 22 * dpi / 96,
                pointer: Cell::new((0, 0)),
                drawn: Cell::new(None),
                over: Cell::new(false),
                picked: Cell::new(None),
            };
            let made = still.fill(screen);
            ReleaseDC(None, screen);
            made?;
            still.font = CreateFontW(-(14 * dpi / 96), 0, 0, 0, 400, 0, 0, 0, Default::default(), Default::default(), Default::default(), Default::default(), 0, w!("Consolas"));
            Ok(still)
        }
    }

    /// Copies the screen into the picture, reads its bytes, and makes the frame to draw on.
    ///
    /// # Safety
    /// `screen` is the screen's DC, and `self` is new: none of its handles are made yet.
    unsafe fn fill(&mut self, screen: HDC) -> Result<(), String> {
        unsafe {
            let (w, h) = (self.width, self.height);
            self.shot = CreateCompatibleBitmap(screen, w, h);
            self.frame = CreateCompatibleBitmap(screen, w, h);
            if self.shot.is_invalid() || self.frame.is_invalid() {
                return Err("There is not enough memory for a picture of the screen".into());
            }
            self.shot_dc = CreateCompatibleDC(Some(screen));
            self.frame_dc = CreateCompatibleDC(Some(screen));
            if self.shot_dc.is_invalid() || self.frame_dc.is_invalid() {
                return Err("The picture of the screen could not be made".into());
            }
            self.shot_was = SelectObject(self.shot_dc, self.shot.into());
            let copied = BitBlt(self.shot_dc, 0, 0, w, h, Some(screen), self.left, self.top, SRCCOPY | CAPTUREBLT);
            // The bytes are read while the picture is in no DC, as GDI asks.
            SelectObject(self.shot_dc, self.shot_was);
            copied.map_err(|e| format!("The screen could not be copied: {e}"))?;
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    // Negative: rows from the top.
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            self.pixels = vec![0u8; w as usize * h as usize * 4];
            let rows = GetDIBits(screen, self.shot, 0, h as u32, Some(self.pixels.as_mut_ptr() as *mut c_void), &mut info, DIB_RGB_COLORS);
            if rows != h {
                return Err("The picture of the screen could not be read".into());
            }
            self.shot_was = SelectObject(self.shot_dc, self.shot.into());
            self.frame_was = SelectObject(self.frame_dc, self.frame.into());
            Ok(())
        }
    }

    /// The loupe's size, with its outline and the strip of text under it.
    fn loupe_size(&self) -> (i32, i32) {
        (GLASS + 2 * EDGE, GLASS + 2 * EDGE + self.strip)
    }

    /// Where the loupe goes for the pointer where it is now, in the picture.
    fn loupe_rect(&self) -> RECT {
        let (x, y) = self.pointer.get();
        let (w, h) = self.loupe_size();
        let mut within = (0, 0, self.width, self.height);
        // The monitor the pointer is on: the loupe stays whole on it.
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: `info` is a `MONITORINFO` with its size set, written only by this call.
        let known = unsafe { GetMonitorInfoW(MonitorFromPoint(POINT { x: x + self.left, y: y + self.top }, MONITOR_DEFAULTTONEAREST), &mut info) };
        if known.as_bool() {
            let m = info.rcMonitor;
            within = ((m.left - self.left).max(0), (m.top - self.top).max(0), (m.right - self.left).min(self.width), (m.bottom - self.top).min(self.height));
        }
        let (left, top) = place_loupe(x, y, w, h, within);
        RECT { left, top, right: left + w, bottom: top + h }
    }

    /// Draws the loupe on the frame: the pixels round the pointer made larger, the one
    /// under the pointer outlined, and its color as text underneath.
    ///
    /// # Safety
    /// The frame's and the picture's DCs are alive (they are for as long as `self` is).
    unsafe fn draw_loupe(&self, at: RECT) {
        unsafe {
            let dc = self.frame_dc;
            let black = HBRUSH(GetStockObject(BLACK_BRUSH).0);
            let white = HBRUSH(GetStockObject(WHITE_BRUSH).0);
            let (x, y) = self.pointer.get();
            // Black where the loupe looks past the picture's edge, and behind the text.
            FillRect(dc, &at, black);
            let (sx, sy, sw, sh, empty_x, empty_y) = loupe_source(x, y, self.width, self.height);
            if sw > 0 && sh > 0 {
                // Each pixel as a plain square: nothing is smoothed.
                SetStretchBltMode(dc, COLORONCOLOR);
                let _ = StretchBlt(dc, at.left + EDGE + empty_x * ZOOM, at.top + EDGE + empty_y * ZOOM, sw * ZOOM, sh * ZOOM, Some(self.shot_dc), sx, sy, sw, sh, SRCCOPY);
            }
            // The pixel under the pointer: a white line with a black one round it, so it shows on any color.
            let cx = at.left + EDGE + (CELLS / 2) * ZOOM;
            let cy = at.top + EDGE + (CELLS / 2) * ZOOM;
            FrameRect(dc, &RECT { left: cx - 1, top: cy - 1, right: cx + ZOOM + 1, bottom: cy + ZOOM + 1 }, black);
            FrameRect(dc, &RECT { left: cx, top: cy, right: cx + ZOOM, bottom: cy + ZOOM }, white);
            // The strip underneath: the color itself at the left, then its hex text.
            let (r, g, b) = pixel_at(&self.pixels, x, y, self.width, self.height).unwrap_or((0, 0, 0));
            let strip_top = at.top + EDGE + GLASS;
            let swatch = CreateSolidBrush(COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16));
            if !swatch.is_invalid() {
                FillRect(dc, &RECT { left: at.left + EDGE, top: strip_top, right: at.left + EDGE + self.strip, bottom: at.bottom - EDGE }, swatch);
                let _ = DeleteObject(swatch.into());
            }
            let font = if self.font.is_invalid() { GetStockObject(DEFAULT_GUI_FONT) } else { self.font.into() };
            let font_was = SelectObject(dc, font);
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x00ff_ffff));
            let mut text: Vec<u16> = hex(r, g, b).encode_utf16().collect();
            let mut line = RECT { left: at.left + EDGE + self.strip, top: strip_top, right: at.right - EDGE, bottom: at.bottom - EDGE };
            DrawTextW(dc, &mut text, &mut line, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            SelectObject(dc, font_was);
            // The outline round it all.
            FrameRect(dc, &at, white);
        }
    }

    /// Draws the part of the window that is asked for: the picture, with the loupe over it.
    ///
    /// # Safety
    /// `window` is the picker's window, in its own `WM_PAINT`.
    unsafe fn paint(&self, window: HWND) {
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(window, &mut ps);
            let part = ps.rcPaint;
            let (w, h) = (part.right - part.left, part.bottom - part.top);
            if w > 0 && h > 0 {
                // On the frame first, then onto the window in one go: nothing flickers.
                let _ = BitBlt(self.frame_dc, part.left, part.top, w, h, Some(self.shot_dc), part.left, part.top, SRCCOPY);
                let at = self.loupe_rect();
                self.draw_loupe(at);
                self.drawn.set(Some(at));
                let _ = BitBlt(dc, part.left, part.top, w, h, Some(self.frame_dc), part.left, part.top, SRCCOPY);
            }
            let _ = EndPaint(window, &ps);
        }
    }

    /// The pointer moved: the loupe is drawn where it goes now, and the picture where it was.
    ///
    /// # Safety
    /// `window` is the picker's window.
    unsafe fn pointer_moved(&self, window: HWND, x: i32, y: i32) {
        if self.pointer.replace((x, y)) == (x, y) {
            return;
        }
        unsafe {
            if let Some(was) = self.drawn.get() {
                let _ = InvalidateRect(Some(window), Some(&was), false);
            }
            let _ = InvalidateRect(Some(window), Some(&self.loupe_rect()), false);
        }
    }

    /// Ends the pick, once: the window closes, which ends its thread's loop.
    ///
    /// # Safety
    /// `window` is the picker's window.
    unsafe fn end(&self, window: HWND, picked: Option<(u8, u8, u8)>) {
        if self.over.replace(true) {
            return;
        }
        self.picked.set(picked);
        // Closing takes the keyboard from the window, which comes back here: `over` is already set.
        unsafe {
            let _ = DestroyWindow(window);
        }
    }
}

/// The pointer's place in a mouse message: two signed 16 bit numbers.
fn point_of(l: LPARAM) -> (i32, i32) {
    ((l.0 & 0xffff) as u16 as i16 as i32, ((l.0 >> 16) & 0xffff) as u16 as i16 as i32)
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: the window's own value is nothing, or a `Still` that `pick` keeps alive
    // until after the window is destroyed and the loop has ended. Only shared references
    // are made of it, and what changes in it is in `Cell`s, so a message that arrives
    // while another is being answered (closing does that) is safe.
    unsafe {
        let still = GetWindowLongPtrW(window, GWLP_USERDATA) as *const Still;
        let Some(still) = still.as_ref() else {
            return DefWindowProcW(window, message, w, l);
        };
        match message {
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                still.paint(window);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let (x, y) = point_of(l);
                still.pointer_moved(window, x, y);
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (x, y) = point_of(l);
                still.end(window, pixel_at(&still.pixels, x, y, still.width, still.height));
                LRESULT(0)
            }
            WM_RBUTTONDOWN | WM_CLOSE | WM_KILLFOCUS | WM_DISPLAYCHANGE => {
                still.end(window, None);
                LRESULT(0)
            }
            WM_KEYDOWN if w.0 as u16 == VK_ESCAPE.0 => {
                still.end(window, None);
                LRESULT(0)
            }
            // Another window is the active one now (the low half is 0).
            WM_ACTIVATE if w.0 & 0xffff == 0 => {
                still.end(window, None);
                LRESULT(0)
            }
            WM_DESTROY => {
                // However the window went, its thread's loop ends and the caller is answered.
                still.over.set(true);
                SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, w, l),
        }
    }
}

/// The whole pick, on its own thread: the picture, the window, its messages until it
/// closes, and the color clicked.
fn pick() -> Result<Option<String>, String> {
    // Dropped last, after the window is gone: every way out of here lets go of the picture.
    let still = Still::take()?;
    // SAFETY: the window is made, used and destroyed on this thread. Its value points
    // at `still`, which outlives it: the loop below only ends once the window is
    // destroyed (or could not be made), and the value is cleared when it is.
    unsafe {
        let module: HINSTANCE = GetModuleHandleW(None).map_err(|e| format!("The screen picker could not start: {e}"))?.into();
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: module,
            hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        // Nothing if it is still there from a pick before: the window is made either way, or fails below.
        RegisterClassW(&class);
        let made = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, CLASS, w!("Pick a color"), WS_POPUP, still.left, still.top, still.width, still.height, None, None, Some(module), None);
        let window = match made {
            Ok(window) => window,
            Err(e) => {
                let _ = UnregisterClassW(CLASS, Some(module));
                return Err(format!("The screen picker's window could not be made: {e}"));
            }
        };
        let mut pointer = POINT::default();
        if GetCursorPos(&mut pointer).is_ok() {
            still.pointer.set((pointer.x - still.left, pointer.y - still.top));
        }
        SetWindowLongPtrW(window, GWLP_USERDATA, &still as *const Still as isize);
        let _ = ShowWindow(window, SW_SHOW);
        // The keyboard, for Escape. Refused (another program holds the front): a click or a right click still ends it.
        let _ = SetForegroundWindow(window);

        let mut message = MSG::default();
        // 0 is the end (the window was destroyed); -1 is a failure, which also ends it.
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        // The loop ended some other way than by the window closing: it is closed now.
        if !still.over.get() {
            still.over.set(true);
            SetWindowLongPtrW(window, GWLP_USERDATA, 0);
            let _ = DestroyWindow(window);
        }
        let _ = UnregisterClassW(CLASS, Some(module));
    }
    Ok(still.picked.get().map(|(r, g, b)| hex(r, g, b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_is_six_lower_case_digits() {
        assert_eq!(hex(0, 0, 0), "#000000");
        assert_eq!(hex(255, 255, 255), "#ffffff");
        assert_eq!(hex(0x1a, 0x0b, 0xc4), "#1a0bc4");
    }

    #[test]
    fn pixel_index_counts_rows_from_the_top() {
        assert_eq!(pixel_index(0, 0, 10, 5), Some(0));
        assert_eq!(pixel_index(9, 0, 10, 5), Some(36));
        assert_eq!(pixel_index(0, 1, 10, 5), Some(40));
        assert_eq!(pixel_index(9, 4, 10, 5), Some(196));
    }

    #[test]
    fn pixel_index_is_nothing_outside_the_picture() {
        assert_eq!(pixel_index(-1, 0, 10, 5), None);
        assert_eq!(pixel_index(0, -1, 10, 5), None);
        assert_eq!(pixel_index(10, 0, 10, 5), None);
        assert_eq!(pixel_index(0, 5, 10, 5), None);
    }

    #[test]
    fn pixel_index_holds_for_a_picture_past_two_gigabytes() {
        // Three 8K monitors side by side: more bytes than an i32 counts.
        assert_eq!(pixel_index(23039, 4319, 23040, 4320), Some(23040 * 4320 * 4 - 4));
    }

    #[test]
    fn pixel_at_reads_blue_green_red() {
        // Two pixels across, two down; the one at (1, 1) is red 1, green 2, blue 3.
        let mut pixels = vec![0u8; 16];
        pixels[12..16].copy_from_slice(&[3, 2, 1, 0]);
        assert_eq!(pixel_at(&pixels, 1, 1, 2, 2), Some((1, 2, 3)));
        assert_eq!(pixel_at(&pixels, 0, 0, 2, 2), Some((0, 0, 0)));
        assert_eq!(pixel_at(&pixels, 2, 1, 2, 2), None);
        // A picture shorter than its size says: nothing, not a crash.
        assert_eq!(pixel_at(&pixels[..8], 1, 1, 2, 2), None);
    }

    const SCREEN: Edges = (0, 0, 1920, 1080);

    #[test]
    fn loupe_is_below_and_right_of_the_pointer() {
        assert_eq!(place_loupe(500, 400, 122, 144, SCREEN), (500 + AWAY, 400 + AWAY));
    }

    #[test]
    fn loupe_changes_side_at_the_right_and_bottom_edges() {
        assert_eq!(place_loupe(1900, 400, 122, 144, SCREEN), (1900 - AWAY - 122, 400 + AWAY));
        assert_eq!(place_loupe(500, 1070, 122, 144, SCREEN), (500 + AWAY, 1070 - AWAY - 144));
        assert_eq!(place_loupe(1919, 1079, 122, 144, SCREEN), (1919 - AWAY - 122, 1079 - AWAY - 144));
    }

    #[test]
    fn loupe_stays_on_the_monitor_everywhere() {
        // A second monitor, left of and higher than the first.
        for within in [SCREEN, (-2560, -200, 0, 1240)] {
            let (left, top, right, bottom) = within;
            for x in (left..right).step_by(37).chain([right - 1]) {
                for y in (top..bottom).step_by(41).chain([bottom - 1]) {
                    let (lx, ly) = place_loupe(x, y, 122, 144, within);
                    assert!(lx >= left && ly >= top && lx + 122 <= right && ly + 144 <= bottom, "pointer {x},{y} put the loupe at {lx},{ly}");
                    // And never over the pointer itself.
                    assert!(x < lx || x >= lx + 122 || y < ly || y >= ly + 144, "pointer {x},{y} is under the loupe at {lx},{ly}");
                }
            }
        }
    }

    #[test]
    fn loupe_on_a_monitor_smaller_than_itself_starts_at_its_corner() {
        assert_eq!(place_loupe(10, 10, 122, 144, (0, 0, 100, 100)), (0, 0));
    }

    #[test]
    fn loupe_source_is_centered_on_the_pointer() {
        assert_eq!(loupe_source(100, 100, 1920, 1080), (93, 93, CELLS, CELLS, 0, 0));
    }

    #[test]
    fn loupe_source_is_cut_at_the_picture_edges() {
        assert_eq!(loupe_source(0, 0, 1920, 1080), (0, 0, 8, 8, 7, 7));
        assert_eq!(loupe_source(1919, 1079, 1920, 1080), (1912, 1072, 8, 8, 0, 0));
        assert_eq!(loupe_source(3, 500, 1920, 1080), (0, 493, 11, CELLS, 4, 0));
    }
}
