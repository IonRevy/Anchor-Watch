//! The buttons under the window's preview in the taskbar (Windows' thumbnail toolbar): the
//! call's controls, pressed without bringing the app forward.
//!
//! The page decides which buttons there are, how each looks and whether it shows, and
//! draws their icons itself (the app's own, in the taskbar's color); here they are handed
//! to Windows, and a press is told to the page (`thumb-button`, with the button's id).
//! Windows takes the row of buttons once per taskbar button and only changes them after
//! that, so the page always gives the same ones in the same order. When Explorer starts
//! again the taskbar button is new: the page is asked for them again (`thumb-bar-reset`).

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use serde::Deserialize;
use tauri::{AppHandle, Emitter, Manager};
use windows::Win32::Foundation::{ERROR_SUCCESS, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::Shell::{
    DefSubclassProc, ITaskbarList3, SetWindowSubclass, THB_FLAGS, THB_ICON, THB_TOOLTIP, THBF_DISABLED, THBF_ENABLED, THBF_HIDDEN, THBN_CLICKED,
    THUMBBUTTON, TaskbarList,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIcon, DestroyIcon, HICON, RegisterWindowMessageW, WM_COMMAND};
use windows::core::w;

/// As many as Windows shows.
const MOST: usize = 7;
/// The largest icon taken, a side (pixels).
const MOST_SIDE: u32 = 64;

/// One button, as the page gives it.
#[derive(Deserialize)]
pub struct Button {
    /// Told back when it is pressed.
    id: u32,
    /// What it does: its tooltip, and what a screen reader says.
    tip: String,
    /// The icon: `side` by `side` pixels, red, green, blue and how solid, rows from the top.
    rgba: Vec<u8>,
    side: u32,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    disabled: bool,
}

/// Whether Windows has this taskbar button's row, and the icons it was last given (they
/// are ours to free once Windows has newer ones).
struct Row {
    added: bool,
    icons: Vec<isize>,
}

static ROW: Mutex<Row> = Mutex::new(Row { added: false, icons: Vec::new() });
static WATCHED: AtomicBool = AtomicBool::new(false);
/// The message Windows sends a window when its taskbar button was made.
static BUTTON_MADE: AtomicU32 = AtomicU32::new(0);
static APP: OnceLock<AppHandle> = OnceLock::new();

/// The window's messages: a press on one of the buttons, and the taskbar button made anew.
unsafe extern "system" fn watch(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _id: usize, _data: usize) -> LRESULT {
    if msg == WM_COMMAND && ((wparam.0 >> 16) & 0xffff) as u32 == THBN_CLICKED {
        if let Some(app) = APP.get() {
            let _ = app.emit_to("main", "thumb-button", (wparam.0 & 0xffff) as u32);
        }
        return LRESULT(0);
    }
    let made = BUTTON_MADE.load(Ordering::Relaxed);
    if made != 0 && msg == made {
        ROW.lock().unwrap().added = false;
        if let Some(app) = APP.get() {
            let _ = app.emit_to("main", "thumb-bar-reset", ());
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// An icon from the page's pixels.
fn icon(button: &Button) -> Result<HICON, String> {
    let side = button.side;
    if side == 0 || side > MOST_SIDE || button.rgba.len() != (side * side * 4) as usize {
        return Err("A button's icon did not arrive whole.".into());
    }
    // Windows wants blue first. With 32 bits a pixel the mask is not looked at.
    let bgra: Vec<u8> = button.rgba.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
    let mask = vec![0u8; (side * side) as usize];
    unsafe { CreateIcon(None, side as i32, side as i32, 1, 32, mask.as_ptr(), bgra.as_ptr()) }.map_err(|e| format!("Could not make a button's icon: {e}"))
}

/// On the window's thread: gives Windows the buttons, or changes the ones it has.
fn give(app: &AppHandle, hwnd: HWND, buttons: &[Button]) -> Result<(), String> {
    APP.get_or_init(|| app.clone());
    if !WATCHED.swap(true, Ordering::SeqCst) {
        BUTTON_MADE.store(unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) }, Ordering::Relaxed);
        if !unsafe { SetWindowSubclass(hwnd, Some(watch), 1, 0) }.as_bool() {
            WATCHED.store(false, Ordering::SeqCst);
            return Err("Could not watch the window for the buttons.".into());
        }
    }
    let mut icons = Vec::new();
    let mut made = Vec::new();
    for b in buttons {
        let icon = match icon(b) {
            Ok(icon) => icon,
            Err(e) => {
                for i in icons {
                    let _ = unsafe { DestroyIcon(i) };
                }
                return Err(e);
            }
        };
        icons.push(icon);
        let mut tip = [0u16; 260];
        for (to, from) in tip.iter_mut().zip(b.tip.encode_utf16().take(259)) {
            *to = from;
        }
        let state = if b.hidden { THBF_HIDDEN } else { THBF_ENABLED } | if b.disabled { THBF_DISABLED } else { THBF_ENABLED };
        made.push(THUMBBUTTON { dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS, iId: b.id, iBitmap: 0, hIcon: icon, szTip: tip, dwFlags: state });
    }
    let taskbar: ITaskbarList3 = unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER) }.map_err(|e| format!("The taskbar could not be reached: {e}"))?;
    let mut row = ROW.lock().unwrap();
    let given = unsafe {
        taskbar.HrInit().and_then(|()| if row.added { taskbar.ThumbBarUpdateButtons(hwnd, &made) } else { taskbar.ThumbBarAddButtons(hwnd, &made) })
    };
    // Windows keeps its own copy of each icon: the ones before these, and these if it
    // did not take them, are freed.
    let old = match given {
        Ok(()) => {
            row.added = true;
            std::mem::replace(&mut row.icons, icons.iter().map(|i| i.0 as isize).collect())
        }
        Err(_) => icons.iter().map(|i| i.0 as isize).collect(),
    };
    for i in old {
        let _ = unsafe { DestroyIcon(HICON(i as _)) };
    }
    given.map_err(|e| format!("The taskbar did not take the buttons: {e}"))
}

/// Sets the buttons under the main window's preview in the taskbar: always the same
/// buttons in the same order, each as it is now (its icon, its tooltip, shown or not).
#[tauri::command(async)]
pub fn set_thumb_buttons(app: AppHandle, buttons: Vec<Button>) -> Result<(), String> {
    if buttons.is_empty() || buttons.len() > MOST {
        return Err("The taskbar takes one to seven buttons.".into());
    }
    let window = app.get_webview_window("main").ok_or("The app's window is not there.")?;
    let hwnd = window.hwnd().map(|h| h.0 as isize).map_err(|e| e.to_string())?;
    let (done, result) = std::sync::mpsc::channel();
    let handle = app.clone();
    // Windows gives a window's messages, and takes its taskbar buttons, on its own thread.
    window
        .run_on_main_thread(move || {
            let _ = done.send(give(&handle, HWND(hwnd as _), &buttons));
        })
        .map_err(|e| e.to_string())?;
    result.recv().map_err(|_| "The app's window is closing.".to_string())?
}

/// Whether the taskbar is light (Windows' "light" mode for Windows itself): the buttons'
/// icons are then drawn dark.
#[tauri::command]
pub fn taskbar_light() -> bool {
    let mut value = 0u32;
    let mut bytes = 4u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut bytes),
        )
    };
    read == ERROR_SUCCESS && value != 0
}
