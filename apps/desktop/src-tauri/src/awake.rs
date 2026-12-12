//! Keeping the screen on while a stream fills it (a stream watched in full screen, a game
//! share played): nothing is pressed and the mouse is still, so Windows would turn the
//! display off and then sleep.
//!
//! Each window says when one of its players fills the screen and when none does
//! (`keep_display_awake`); a window that closes no longer does. While any window does,
//! Windows is told the display is needed. That is said for a thread and holds while the
//! thread lives, so one thread of its own says it and takes it back.

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::sync::mpsc::{Sender, channel};

use windows::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};

struct Holds {
    /// The windows (by label) with a player that fills the screen.
    windows: BTreeSet<String>,
    /// To the thread that tells Windows: the display is needed, or no longer.
    tell: Option<Sender<bool>>,
}

static HOLDS: Mutex<Holds> = Mutex::new(Holds { windows: BTreeSet::new(), tell: None });

fn teller() -> Sender<bool> {
    let (tell, told) = channel::<bool>();
    let _ = std::thread::Builder::new().name("display awake".into()).spawn(move || {
        for needed in told {
            let state = if needed { ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS };
            // What it gives back is what was in force until now.
            let before = unsafe { SetThreadExecutionState(state) };
            println!("awake: the display is {} (was {:#x})", if needed { "kept on" } else { "Windows' to turn off again" }, before.0);
        }
    });
    tell
}

fn set(window: &str, on: bool) {
    let mut holds = HOLDS.lock().unwrap_or_else(|e| e.into_inner());
    let before = !holds.windows.is_empty();
    if on {
        holds.windows.insert(window.to_string());
    } else {
        holds.windows.remove(window);
    }
    let now = !holds.windows.is_empty();
    if now != before {
        let _ = holds.tell.get_or_insert_with(teller).send(now);
    }
}

/// A player in `window` fills the screen (`on`), or none does any longer.
#[tauri::command]
pub fn keep_display_awake(window: tauri::Window, on: bool) {
    set(window.label(), on);
}

/// A window closed: whatever filled it is gone.
pub fn window_closed(label: &str) {
    set(label, false);
}
