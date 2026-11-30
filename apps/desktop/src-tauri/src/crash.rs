//! Making a failed start visible. The release app has no console, so a startup error or a
//! panic would end it without a word. Instead each is written to
//! `%APPDATA%\Anchor Watch\crash.log` and, when the app cannot go on, shown in a
//! message box. Before anything starts, the app also checks that the WebView2 Runtime (the
//! browser engine its window is drawn with) is installed, and says where to get it if not.
//!
//! A run that ends any other way leaves a trace too, so "it was gone when I looked" can be
//! told apart afterwards:
//! - a fault outside Rust (an access violation in a driver or a library) is logged with its
//!   code, the module it happened in and the calls that led there, before Windows ends
//!   the app;
//! - the window's thread not answering for 15 seconds (the app looks frozen) is logged when
//!   it starts and when it ends;
//! - while the app runs, `running.txt` beside the log says when it started, when it was
//!   last alive and how much memory it held. Closing the app removes it. Found at the next
//!   start, it is copied into the log: the run before did not close itself.

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use windows::Win32::Foundation::{HMODULE, MAX_PATH};
use windows::Win32::System::Diagnostics::Debug::{EXCEPTION_POINTERS, SetUnhandledExceptionFilter};
#[cfg(target_arch = "x86_64")]
use windows::Win32::System::Diagnostics::Debug::{ReadProcessMemory, RtlLookupFunctionEntry, RtlVirtualUnwind, UNW_FLAG_NHANDLER};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW,
};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_ICONERROR, MB_ICONWARNING, MB_OK, MB_YESNO, MESSAGEBOX_STYLE, MessageBoxW,
};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::core::{HSTRING, PCWSTR};

const TITLE: &str = "Anchor Watch";
const WEBVIEW2_PAGE: &str = "https://developer.microsoft.com/microsoft-edge/webview2/";
/// The WebView2 Runtime's ID in Edge Update: installed when its version (`pv`) is set.
const WEBVIEW2_KEY: &str = r"Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";

static SHOWN: AtomicBool = AtomicBool::new(false);

/// The folder the log is in: the app's own, or a test copy's (`AW_DATA_DIR`), which then
/// leaves the user's log alone.
pub(crate) fn folder() -> Option<PathBuf> {
    crate::dev_var("AW_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| crate::folders::data().ok())
}

/// Where crashes are written.
pub fn log_path() -> Option<PathBuf> {
    folder().map(|d| d.join("crash.log"))
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Adds `text` to the crash log, with the time and the Windows version.
fn log(text: &str) {
    let Some(path) = log_path() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let secs = now();
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(
            f,
            "--- {secs} (Unix time) · Anchor Watch {} · {}\n{text}\n",
            env!("CARGO_PKG_VERSION"),
            windows_version()
        );
    }
}

fn message(text: &str, style: MESSAGEBOX_STYLE) -> i32 {
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(TITLE), style).0 }
}

/// Logs a reason the app cannot start and shows it.
pub fn fatal(text: &str) {
    log(text);
    if !SHOWN.swap(true, Ordering::SeqCst) {
        let more = log_path()
            .map(|p| format!("\n\nThis was saved in {}.", p.display()))
            .unwrap_or_default();
        message(
            &format!("Anchor Watch could not start.\n\n{text}{more}"),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// Logs every panic. One on the main thread ends the app, so it is shown too; one on a
/// worker thread is only logged (that part stops, the app goes on).
pub fn install() {
    std::panic::set_hook(Box::new(|info| {
        let what = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "(no message)".into());
        let place = info
            .location()
            .map(|l| format!(" at {}:{}", l.file(), l.line()))
            .unwrap_or_default();
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed");
        let text = format!("Panic on thread '{name}'{place}: {what}");
        if name == "main" {
            fatal(&text);
        } else {
            log(&text);
        }
    }));
    unsafe { SetUnhandledExceptionFilter(Some(fault)) };
}

/// A fault nothing handled (an access violation, a failed check in a library): logged
/// with its code and where it was, as the module and how far into it. Windows then ends
/// the app as it would have.
unsafe extern "system" fn fault(info: *const EXCEPTION_POINTERS) -> i32 {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if LOGGED.swap(true, Ordering::SeqCst) {
        return 0;
    }
    let (code, address) = unsafe {
        match info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) {
            Some(record) => (record.ExceptionCode.0 as u32, record.ExceptionAddress as usize),
            None => (0, 0),
        }
    };
    let thread = std::thread::current();
    log(&format!(
        "Fault 0x{code:08X} at {} on thread '{}'. Windows ends the app.",
        place(address),
        thread.name().unwrap_or("unnamed")
    ));
    // In an entry of its own, after the fault's: should reading the stack fault too, the
    // line above is already saved.
    #[cfg(target_arch = "x86_64")]
    log(&format!("The calls that led to it, innermost first: {}", unsafe { calls(info) }));
    // Not handled here: Windows goes on as it would have (its own report, then the end).
    0
}

/// An address in the app as the module it is in and how far into it.
fn place(address: usize) -> String {
    let mut module = HMODULE::default();
    let mut name = [0u16; MAX_PATH as usize];
    unsafe {
        let found = GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(address as *const u16),
            &mut module,
        );
        if found.is_ok() {
            let length = GetModuleFileNameW(Some(module), &mut name) as usize;
            let path = String::from_utf16_lossy(&name[..length]);
            let file = path.rsplit(['\\', '/']).next().unwrap_or("").to_string();
            format!("{file}+0x{:X}", address.wrapping_sub(module.0 as usize))
        } else {
            format!("0x{address:X}")
        }
    }
}

/// The calls a fault happened in, innermost first, each as [`place`] writes it: the
/// faulting thread's stack walked back from where the fault was, with the tables Windows
/// keeps for unwinding. This names who called into the module that faulted.
#[cfg(target_arch = "x86_64")]
unsafe fn calls(info: *const EXCEPTION_POINTERS) -> String {
    let Some(context) = (unsafe { info.as_ref().and_then(|i| i.ContextRecord.as_ref()) }) else {
        return "unknown".into();
    };
    let mut context = *context;
    let mut found = Vec::new();
    for _ in 0..48 {
        let at = context.Rip;
        if at == 0 {
            break;
        }
        found.push(place(at as usize));
        let mut base = 0u64;
        let entry = unsafe { RtlLookupFunctionEntry(at, &mut base, None) };
        if entry.is_null() {
            // A function with no table keeps nothing on the stack: its caller is on top.
            let mut caller = 0u64;
            let read = unsafe {
                ReadProcessMemory(GetCurrentProcess(), context.Rsp as *const _, (&raw mut caller).cast(), 8, None)
            };
            if read.is_err() {
                break;
            }
            context.Rip = caller;
            context.Rsp += 8;
        } else {
            let (mut data, mut frame) = (std::ptr::null_mut(), 0u64);
            unsafe { RtlVirtualUnwind(UNW_FLAG_NHANDLER, base, at, entry, &mut context, &mut data, &mut frame, None) };
        }
    }
    found.join(" < ")
}

/// The memory the app holds now, in MB (the back end; the web view is its own process).
fn memory_mb() -> u64 {
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    match unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) } {
        Ok(()) => counters.PagefileUsage as u64 >> 20,
        Err(_) => 0,
    }
}

/// How long the window's thread may be silent before it is called frozen.
const FROZEN: Duration = Duration::from_secs(15);
/// How often it is asked, and the note of the run is written.
const ASK_EVERY: Duration = Duration::from_secs(5);

/// Watches the run from a thread of its own (see the top of this file). Called once the
/// app is set up.
pub fn watch(app: tauri::AppHandle) {
    let Some(note) = folder().map(|d| d.join("running.txt")) else {
        return;
    };
    // The run before left its note: it did not close itself.
    if let Ok(last) = std::fs::read_to_string(&note) {
        log(&format!(
            "The run before this one did not close itself (it crashed, froze and was ended, or the PC went off). Its last note: {}",
            last.trim()
        ));
    }
    let started = now();
    static ANSWERED: AtomicU64 = AtomicU64::new(0);
    ANSWERED.store(started, Ordering::Relaxed);
    let write = move |frozen: bool| {
        let text = format!(
            "Anchor Watch {} started {started}, last alive {} (Unix time), holding {} MB{}",
            env!("CARGO_PKG_VERSION"),
            now(),
            memory_mb(),
            if frozen { ", its window frozen" } else { "" }
        );
        let _ = std::fs::write(&note, text);
    };
    write(false);
    let _ = std::thread::Builder::new().name("run watch".into()).spawn(move || {
        let mut frozen = false;
        loop {
            std::thread::sleep(ASK_EVERY);
            // Answered when the window's thread gets to it; one that is busy for good never does.
            let _ = app.run_on_main_thread(|| ANSWERED.store(now(), Ordering::Relaxed));
            let silent = now().saturating_sub(ANSWERED.load(Ordering::Relaxed));
            if !frozen && silent >= FROZEN.as_secs() {
                frozen = true;
                log(&format!("The window's thread has not answered for {silent} s: the app looks frozen."));
            } else if frozen && silent < ASK_EVERY.as_secs() * 2 {
                frozen = false;
                log("The window's thread answers again.");
            }
            write(frozen);
        }
    });
}

/// The app closes itself: its note goes, so the next start finds nothing to tell.
pub fn closed() {
    if let Some(dir) = folder() {
        let _ = std::fs::remove_file(dir.join("running.txt"));
    }
}

/// The WebView2 Runtime's version, if it is installed for everyone or for this user.
fn webview2_version() -> Option<String> {
    let places: [(HKEY, String); 3] = [
        (
            HKEY_LOCAL_MACHINE,
            format!(r"SOFTWARE\WOW6432Node\{WEBVIEW2_KEY}"),
        ),
        (HKEY_LOCAL_MACHINE, format!(r"SOFTWARE\{WEBVIEW2_KEY}")),
        (HKEY_CURRENT_USER, format!(r"Software\{WEBVIEW2_KEY}")),
    ];
    places.iter().find_map(|(root, key)| {
        let v = reg_string(*root, key, "pv")?;
        (!v.is_empty() && v != "0.0.0.0").then_some(v)
    })
}

fn reg_string(root: HKEY, key: &str, value: &str) -> Option<String> {
    let (key, value) = (HSTRING::from(key), HSTRING::from(value));
    let mut buf = [0u16; 128];
    let mut bytes = (buf.len() * 2) as u32;
    let ok = unsafe {
        RegGetValueW(
            root,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if ok.is_err() {
        return None;
    }
    let len = (bytes as usize / 2).min(buf.len());
    Some(
        String::from_utf16_lossy(&buf[..len])
            .trim_end_matches('\0')
            .to_string(),
    )
}

/// Windows' version from the registry, for the log ("Windows 10.0 build 19045").
pub(crate) fn windows_version() -> String {
    let key = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let name =
        reg_string(HKEY_LOCAL_MACHINE, key, "ProductName").unwrap_or_else(|| "Windows".into());
    let build = reg_string(HKEY_LOCAL_MACHINE, key, "CurrentBuild").unwrap_or_default();
    format!("{name} build {build}")
}

/// True to go on starting. Without WebView2 the window cannot be drawn: this offers the
/// download page (and stops), or lets the user try anyway.
pub fn check_webview2() -> bool {
    if webview2_version().is_some() {
        return true;
    }
    log("The WebView2 Runtime was not found in the registry.");
    let answer = message(
        "Anchor Watch needs the Microsoft Edge WebView2 Runtime, which draws its window, and it \
         does not seem to be installed on this PC.\n\nOpen the download page now? Install the \
         \"Evergreen Bootstrapper\", then start Anchor Watch again.\n\n(No tries to start anyway.)",
        MB_YESNO | MB_ICONWARNING,
    );
    if answer == IDYES.0 {
        let _ = std::process::Command::new("explorer.exe")
            .arg(WEBVIEW2_PAGE)
            .spawn();
        return false;
    }
    true
}
