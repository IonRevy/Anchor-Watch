//! Debug mode (Settings › Privacy, the bug at the bottom): everything the app says while it
//! runs, kept in a file.
//!
//! The app reports what it does with `println!` and `eprintln!`, which a release build
//! (no console) says to no one. In debug mode both go to `debug.log` in the app's data
//! folder (`%APPDATA%\Anchor Watch`), each line with the time it was said (UTC, so two
//! people's logs can be laid side by side). The run before is kept as
//! `debug.previous.log`.
//!
//! The mode is a file of its own (`debug.on`) beside the log, read before anything else
//! starts, so the log has the start of the run in it. Turning it on restarts the app for
//! that reason; turning it off stops the writing at once. While there is a log, a folder
//! beside the bug shows it in File Explorer.

use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tauri::AppHandle;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Console::{STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};

const MARK: &str = "debug.on";
const LOG: &str = "debug.log";
const BEFORE: &str = "debug.previous.log";
/// The most one run writes: a log left on for weeks does not fill the disk.
const MAX_BYTES: u64 = 64 << 20;

/// Whether lines are written now. Off once the mode is turned off; the pipe is still read.
static WRITING: AtomicBool = AtomicBool::new(false);

fn mark() -> Option<PathBuf> {
    crate::crash::folder().map(|d| d.join(MARK))
}

fn on() -> bool {
    mark().is_some_and(|m| m.exists())
}

/// `secs` since 1970 as a date (UTC): year, month, day.
fn date(secs: u64) -> (i64, u32, u32) {
    // Days to a date, counted from 1 March of year 0 so the leap day is a year's last.
    let days = (secs / 86_400) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_from_march + 2) / 5 + 1) as u32;
    let month = if month_from_march < 10 { month_from_march + 3 } else { month_from_march - 9 } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// The time of day (UTC) a line was said: `14:03:27.512`.
fn clock(now: Duration) -> String {
    let secs = now.as_secs() % 86_400;
    format!("{:02}:{:02}:{:02}.{:03}", secs / 3600, secs / 60 % 60, secs % 60, now.subsec_millis())
}

fn now() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// At the very start of a run: in debug mode, sends what the app says to the log from
/// here on. Without the mode nothing changes.
pub fn start() {
    if !on() {
        return;
    }
    let Some(dir) = crate::crash::folder() else { return };
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::rename(dir.join(LOG), dir.join(BEFORE));
    let Ok(mut file) = std::fs::File::create(dir.join(LOG)) else { return };
    let Ok((reader, writer)) = std::io::pipe() else { return };
    let started = now();
    let (year, month, day) = date(started.as_secs());
    let _ = writeln!(
        file,
        "Anchor Watch {}, {}, started {year}-{month:02}-{day:02} {} UTC (every time below is UTC)",
        env!("CARGO_PKG_VERSION"),
        crate::crash::windows_version(),
        clock(started)
    );
    // Rust asks Windows for these each time it prints, so every line from here on, on
    // any thread, goes into the pipe. The writing end is never closed.
    let handle = HANDLE(writer.as_raw_handle());
    let set = unsafe { SetStdHandle(STD_ERROR_HANDLE, handle).and(SetStdHandle(STD_OUTPUT_HANDLE, handle)) };
    std::mem::forget(writer);
    if set.is_err() {
        let _ = writeln!(file, "Could not take the app's output: nothing more is written here.");
        return;
    }
    WRITING.store(true, Ordering::Relaxed);
    let _ = std::thread::Builder::new().name("debug log".into()).spawn(move || {
        let mut written = 0u64;
        let mut lines = BufReader::new(reader);
        let mut line = Vec::new();
        loop {
            line.clear();
            match lines.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            if !WRITING.load(Ordering::Relaxed) || written > MAX_BYTES {
                continue;
            }
            let text = String::from_utf8_lossy(&line);
            let entry = format!("{} {}\n", clock(now()), text.trim_end_matches(['\r', '\n']));
            written += entry.len() as u64;
            let _ = file.write_all(entry.as_bytes());
            if written > MAX_BYTES {
                let _ = writeln!(file, "The log is full (64 MB): nothing more is written until the app starts again.");
            }
        }
    });
}

/// Whether debug mode is on.
#[tauri::command]
pub fn debug_mode() -> bool {
    on()
}

/// Turns debug mode on (the app restarts, so the log starts with the run) or off (the
/// writing stops now; the log stays where it is).
#[tauri::command]
pub fn set_debug_mode(app: AppHandle, on: bool) -> Result<(), String> {
    let mark = mark().ok_or("Could not find the app's data folder.")?;
    if !on {
        WRITING.store(false, Ordering::Relaxed);
        return match std::fs::remove_file(&mark) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Could not turn debug mode off: {e}")),
            _ => Ok(()),
        };
    }
    if let Some(dir) = mark.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Could not turn debug mode on: {e}"))?;
    }
    std::fs::write(&mark, b"").map_err(|e| format!("Could not turn debug mode on: {e}"))?;
    std::thread::spawn(move || {
        // Long enough for the answer to reach the page.
        std::thread::sleep(Duration::from_millis(300));
        app.restart();
    });
    Ok(())
}

/// Deletes the logs (cleaning up, `cleanup.rs`): the one of the run before, and the last
/// one unless it is being written now. Gives the bytes that went.
pub(crate) fn delete_logs() -> u64 {
    let Some(dir) = crate::crash::folder() else { return 0 };
    let mut names = vec![BEFORE];
    if !WRITING.load(Ordering::Relaxed) {
        names.push(LOG);
    }
    let mut bytes = 0;
    for name in names {
        let path = dir.join(name);
        let len = std::fs::metadata(&path).map_or(0, |m| m.len());
        if std::fs::remove_file(&path).is_ok() {
            bytes += len;
        }
    }
    bytes
}

/// Whether there is a log to show: debug mode is on, or was and left one.
#[tauri::command]
pub fn debug_log_kept() -> bool {
    crate::crash::folder().is_some_and(|d| d.join(LOG).is_file())
}

/// Shows the log in its folder (File Explorer, with the file selected), to send it on.
#[tauri::command]
pub fn show_debug_log() -> Result<(), String> {
    let log = crate::crash::folder().map(|d| d.join(LOG)).filter(|l| l.is_file()).ok_or("There is no log yet.")?;
    // Written as File Explorer reads it: only the path in quotes. Quoted whole, as an
    // argument with a space in it otherwise is ("Anchor Watch"), it opens Documents.
    let mut select = std::ffi::OsString::from("/select,\"");
    select.push(&log);
    select.push("\"");
    std::process::Command::new("explorer.exe")
        .raw_arg(select)
        .spawn()
        .map(drop)
        .map_err(|e| format!("Could not open the folder: {e}."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_written_as_dates_and_clocks() {
        assert_eq!(date(0), (1970, 1, 1));
        assert_eq!(date(951_782_400), (2000, 2, 29));
        assert_eq!(date(1_795_651_200), (2026, 11, 26));
        assert_eq!(date(1_798_761_599), (2026, 12, 31));
        assert_eq!(clock(Duration::from_millis(1_795_651_200_000 + 50_607_512)), "14:03:27.512");
    }
}
