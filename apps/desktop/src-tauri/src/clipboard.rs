//! A picture onto the Windows clipboard.
//!
//! The page decodes the picture (it already shows it) and hands over what the clipboard
//! takes: the pixels, for every program that pastes a bitmap (Paint, Word, a chat's text
//! box), and the same picture as a PNG, which programs that know it prefer because it
//! keeps see-through parts. Done here and not by the page: the page may only write the
//! clipboard while its window has the focus, and says nothing useful when it may not.

use tauri::ipc::{InvokeBody, Request};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::{BI_RGB, BITMAPINFOHEADER};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::core::w;

/// The clipboard's own number for a device-independent bitmap.
const CF_DIB: u32 = 8;
/// No picture copied is larger than this many pixels (a 16 by 9 screen 8192 wide).
const MOST_PIXELS: u64 = 8192 * 4608;

/// The pixels as the clipboard keeps a bitmap: a header, then rows from the bottom up,
/// blue first. A bitmap there has no see-through parts, so they are put on white.
fn dib(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let header = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width as i32,
        biHeight: height as i32,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        biSizeImage: width * height * 4,
        ..Default::default()
    };
    let mut out = Vec::with_capacity(size_of::<BITMAPINFOHEADER>() + rgba.len());
    out.extend_from_slice(unsafe { std::slice::from_raw_parts(&header as *const _ as *const u8, size_of::<BITMAPINFOHEADER>()) });
    let row = width as usize * 4;
    for y in (0..height as usize).rev() {
        for p in rgba[y * row..(y + 1) * row].chunks_exact(4) {
            let a = p[3] as u32;
            let on_white = |c: u8| ((c as u32 * a + 255 * (255 - a) + 127) / 255) as u8;
            out.extend_from_slice(&[on_white(p[2]), on_white(p[1]), on_white(p[0]), 255]);
        }
    }
    out
}

/// Hands `bytes` to the clipboard as `format`. The clipboard owns the memory once it has it.
unsafe fn put(format: u32, bytes: &[u8]) -> Result<(), String> {
    unsafe {
        let memory: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|e| format!("Windows gave no memory for the picture: {e}"))?;
        let at = GlobalLock(memory);
        if at.is_null() {
            let _ = GlobalFree(Some(memory));
            return Err("Windows gave no memory for the picture.".into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len());
        let _ = GlobalUnlock(memory);
        if let Err(e) = SetClipboardData(format, Some(HANDLE(memory.0))) {
            let _ = GlobalFree(Some(memory));
            return Err(format!("The clipboard did not take the picture: {e}"));
        }
        Ok(())
    }
}

/// Copies a picture. The body is its width and height and the length of its PNG (4 bytes
/// each, little-endian), the PNG, then its pixels (red, green, blue and how solid, a byte
/// each, rows from the top).
#[tauri::command(async)]
pub fn copy_picture(window: tauri::WebviewWindow, request: Request<'_>) -> Result<(), String> {
    let InvokeBody::Raw(body) = request.body() else {
        return Err("The picture did not arrive.".into());
    };
    let number = |at: usize| body.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let (Some(width), Some(height), Some(png_len)) = (number(0), number(4), number(8)) else {
        return Err("The picture did not arrive whole.".into());
    };
    let pixels = width as u64 * height as u64;
    if pixels == 0 || pixels > MOST_PIXELS {
        return Err("That picture is too large to copy.".into());
    }
    let png_end = 12 + png_len as usize;
    let (Some(png), Some(rgba)) = (body.get(12..png_end), body.get(png_end..)) else {
        return Err("The picture did not arrive whole.".into());
    };
    if rgba.len() as u64 != pixels * 4 || !png.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("The picture did not arrive whole.".into());
    }
    let bitmap = dib(width, height, rgba);
    let owner = window.hwnd().map(|h| HWND(h.0 as _)).ok();
    unsafe {
        // Another program may hold the clipboard for a moment: a few tries.
        let mut opened = OpenClipboard(owner);
        for _ in 0..5 {
            if opened.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
            opened = OpenClipboard(owner);
        }
        opened.map_err(|e| format!("Another program is using the clipboard: {e}"))?;
        let done = EmptyClipboard()
            .map_err(|e| format!("The clipboard could not be emptied: {e}"))
            .and_then(|()| put(CF_DIB, &bitmap))
            .and_then(|()| match RegisterClipboardFormatW(w!("PNG")) {
                0 => Ok(()),
                format => put(format, png),
            });
        let _ = CloseClipboard();
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bitmap_is_bottom_up_blue_first_and_on_white() {
        // Two pixels side by side, one row over another: red, half see-through green; blue, nothing.
        let rgba = [255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 255, 9, 9, 9, 0];
        let b = dib(2, 2, &rgba);
        let head = size_of::<BITMAPINFOHEADER>();
        assert_eq!(b.len(), head + 16);
        assert_eq!(&b[4..12], &[2, 0, 0, 0, 2, 0, 0, 0]);
        // The bottom row first: blue, then what was see-through, as white.
        assert_eq!(&b[head..head + 8], &[255, 0, 0, 255, 255, 255, 255, 255]);
        // Then the top row: red, and green half way to white.
        assert_eq!(&b[head + 8..], &[0, 0, 255, 255, 127, 255, 127, 255]);
    }
}
