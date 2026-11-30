//! One window captured without Windows's outline, two ways that take turns.
//!
//! While nothing covers the window and all of it is on one monitor, it is cut out of that
//! monitor's Desktop Duplication (`desk`): as smooth as the screen itself. A picture cut
//! out like that shows whatever is on the screen where the window is, so one goes out
//! only if the window looked the same before the desktop's picture was taken and after:
//! same place, nothing over it, no window anywhere minimized or restored (those fly
//! across the screen), and only once it has looked so for longer than Windows's own
//! animations last (`SETTLE`). A picture that fails any of that is dropped and the last
//! one stays.
//!
//! The rest of the time (covered, partly off its monitor, across two, on a monitor that
//! cannot be duplicated, or not settled yet) Windows is asked to print the window
//! (`PrintWindow` with the desktop compositor's own picture of it), which shows the
//! window and nothing else but is a poor way: the picture goes through memory, and each
//! print holds the desktop compositor up (see `RATE`).

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Direct3D11::D3D11_BOX;
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    CURSORINFO, EnumWindows, GA_ROOT, GA_ROOTOWNER, GW_HWNDPREV, GWL_EXSTYLE, GWL_STYLE, GetAncestor,
    GetCursorInfo, GetCursorPos, GetLayeredWindowAttributes, GetWindow, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, LAYERED_WINDOW_ATTRIBUTES_FLAGS,
    LWA_ALPHA, LWA_COLORKEY, PW_RENDERFULLCONTENT, WINDOWPLACEMENT, WS_CAPTION, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP, WindowFromPoint,
};

use super::desk::{self, Gear, Seat, View, Watcher};
use super::drawn::{Bitmap, Handover, Painter, Pool, Shared, inside, pointer_at};
use crate::clock::{Clock, TICKS_PER_SEC};
use crate::gpu::Gpu;

/// Prints a second. Each print holds the desktop compositor up for some 30 ms, more
/// while a game keeps the graphics card busy: at 60 a second the whole desktop was drawn
/// a third to a half less often and every screen capture stuttered, at 20 it still
/// stalled in bursts, at 10 it did not (measured on Windows 10 with a game running).
/// That is for all the windows printed at once: five windows printed ten times a second
/// each brought the desktop down to a few pictures a second, so they take turns.
const RATE: u32 = 10;
/// When the next print may start, whichever window it is of. Held while one prints.
static TURN: Mutex<Option<Instant>> = Mutex::new(None);
/// How often a window that is minimized or hidden is looked at again.
const IDLE: Duration = Duration::from_millis(100);
/// How often a window that is being cut out of the screen is looked at by its own thread.
const POLL: Duration = Duration::from_millis(15);
/// How long a window must have looked the same before a picture of the screen counts as
/// a picture of it, in 100 ns ticks. Windows animates windows that open, close, are
/// minimized or restored for about a quarter of a second after it says they have moved.
const SETTLE: i64 = TICKS_PER_SEC / 2;
/// How long a window stays covered before its monitor's duplication is given up.
const LEAVE: Duration = Duration::from_secs(2);
/// How long before a monitor that could not be duplicated is tried again.
const RETRY: Duration = Duration::from_secs(5);

/// How a window stands on the desktop.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Look {
    /// It closed.
    Gone,
    /// Minimized, hidden, or with no size: it has no picture.
    Hidden,
    /// The screen where it is may show something else: only printing shows it.
    Covered,
    /// The screen shows it, all of it, and nothing else, in `rect` of the desktop.
    Clear {
        rect: RECT,
        /// The monitor it is on, and where that is on the desktop.
        monitor: isize,
        area: RECT,
        /// Which windows are minimized, all of them summed up: one that is minimized
        /// or restored flies across the screen though it never lay over this one.
        minimized: u64,
    },
}

/// What was seen of the window last, by either thread.
struct Sight {
    look: Look,
    /// Since when it has looked like that, in performance-counter ticks.
    since: i64,
    /// A picture taken after it settled has gone out.
    fresh: bool,
    /// When the last picture cut out of the screen went out.
    cropped_at: i64,
}

impl Sight {
    fn see(&mut self, look: Look, now: i64) {
        if look != self.look {
            self.look = look;
            self.since = now;
            self.fresh = false;
        }
    }
}

/// What the window's own thread and its monitor's desk share.
struct Eye {
    sight: Mutex<Sight>,
    /// The textures pictures are handed out from, whichever way they were made.
    out: Mutex<Handover<Pool>>,
    cropped: AtomicU32,
    printed: AtomicU32,
    /// The last picture was cut out of the screen.
    cropping: AtomicBool,
}

pub(crate) struct Windowed {
    shared: Arc<Shared>,
    eye: Arc<Eye>,
    thread: Option<JoinHandle<()>>,
    pub size: (u32, u32),
}

impl Windowed {
    /// `fps` is how many pictures a second are taken: no more are drawn.
    pub fn start(gpu: &Gpu, handle: isize, fps: u32, arrived: Sender<()>) -> Result<Self> {
        let window = HWND(handle as *mut _);
        if !unsafe { IsWindow(Some(window)) }.as_bool() {
            bail!("that window cannot be captured (it may have closed)");
        }
        let size = unsafe { size_now(window) };
        if size.0 == 0 || size.1 == 0 {
            bail!("there is nothing to capture: the window has no size");
        }
        let shared = Arc::new(Shared::default());
        shared.set_rate(fps);
        let eye = Arc::new(Eye {
            sight: Mutex::new(Sight {
                look: Look::Gone,
                since: 0,
                fresh: false,
                cropped_at: 0,
            }),
            out: Mutex::new(Handover(Pool::new(&gpu.device))),
            cropped: AtomicU32::new(0),
            printed: AtomicU32::new(0),
            cropping: AtomicBool::new(false),
        });
        let printer = Handover(Printer {
            window: handle,
            gear: Gear::of(gpu),
            painter: Painter::new(&gpu.device, &gpu.context)?,
            bitmap: None,
            first: true,
            blank: false,
            last: None,
            seat: None,
            refused: None,
            clock: Clock::new(),
            eye: eye.clone(),
            shared: shared.clone(),
            arrived,
        });
        let thread = thread::Builder::new()
            .name("window capture".into())
            .spawn(move || {
                let printer = printer;
                printer.0.run();
            })
            .context("could not start the window capture thread")?;
        Ok(Self {
            shared,
            eye,
            thread: Some(thread),
            size,
        })
    }

    pub fn shared(&self) -> &Shared {
        &self.shared
    }

    /// The last picture was cut out of the screen, not printed.
    pub fn cropping(&self) -> bool {
        self.eye.cropping.load(Ordering::Relaxed)
    }

    /// How many pictures were cut out of the screen and how many printed since this was
    /// last asked.
    pub fn counts(&self) -> (u32, u32) {
        (
            self.eye.cropped.swap(0, Ordering::Relaxed),
            self.eye.printed.swap(0, Ordering::Relaxed),
        )
    }

    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Windowed {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The window's size as it shows, or as it will show once it is restored.
unsafe fn size_now(window: HWND) -> (u32, u32) {
    unsafe {
        let area = if IsIconic(window).as_bool() {
            let mut placement = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            let _ = GetWindowPlacement(window, &mut placement);
            placement.rcNormalPosition
        } else {
            let mut whole = RECT::default();
            let _ = GetWindowRect(window, &mut whole);
            seen(window, &whole)
        };
        (
            (area.right - area.left).max(0) as u32,
            (area.bottom - area.top).max(0) as u32,
        )
    }
}

/// The part of the window's rectangle that shows: Windows counts the invisible edges a
/// window is sized by as part of it, and its shadow is no part of this either.
unsafe fn seen(window: HWND, whole: &RECT) -> RECT {
    let mut bounds = RECT::default();
    let known = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut bounds as *mut RECT as *mut _,
            size_of::<RECT>() as u32,
        )
    }
    .is_ok();
    if !known {
        return *whole;
    }
    RECT {
        left: bounds.left.max(whole.left),
        top: bounds.top.max(whole.top),
        right: bounds.right.min(whole.right),
        bottom: bounds.bottom.min(whole.bottom),
    }
}

fn empty(rect: &RECT) -> bool {
    rect.right <= rect.left || rect.bottom <= rect.top
}

fn meet(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// Windows keeps the window but shows it nowhere (it is on another virtual desktop).
unsafe fn cloaked(window: HWND) -> bool {
    let mut cloaked = 0u32;
    unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            size_of::<u32>() as u32,
        )
    }
    .is_ok()
        && cloaked != 0
}

/// How see-through a layered window is as a whole: Some(0) not there at all, Some(255)
/// solid, None if it is not layered that way (each of its pixels may differ).
unsafe fn layered_alpha(window: HWND) -> Option<u8> {
    let mut alpha = 0u8;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
    unsafe { GetLayeredWindowAttributes(window, None, Some(&mut alpha), Some(&mut flags)) }.ok()?;
    if flags.0 & LWA_COLORKEY.0 != 0 {
        return None;
    }
    Some(if flags.0 & LWA_ALPHA.0 != 0 {
        alpha
    } else {
        255
    })
}

/// How the window stands on the desktop now.
unsafe fn look(window: HWND) -> Look {
    unsafe {
        if !IsWindow(Some(window)).as_bool() {
            return Look::Gone;
        }
        if IsIconic(window).as_bool() || !IsWindowVisible(window).as_bool() {
            return Look::Hidden;
        }
        let mut whole = RECT::default();
        if GetWindowRect(window, &mut whole).is_err() {
            return Look::Hidden;
        }
        let rect = seen(window, &whole);
        if empty(&rect) {
            return Look::Hidden;
        }
        // A window that lets the desktop show through cannot be cut out of the screen.
        let layered = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_LAYERED.0 != 0;
        if cloaked(window) || (layered && layered_alpha(window) != Some(255)) {
            return Look::Covered;
        }
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONULL);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if monitor.is_invalid() || !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return Look::Covered;
        }
        let area = info.rcMonitor;
        let within = rect.left >= area.left
            && rect.top >= area.top
            && rect.right <= area.right
            && rect.bottom <= area.bottom;
        if !within || covered(window, &rect) {
            return Look::Covered;
        }
        Look::Clear {
            rect,
            monitor: monitor.0 as isize,
            area,
            minimized: minimized(),
        }
    }
}

/// Whether any window above this one lies over `rect` of it.
unsafe fn covered(window: HWND, rect: &RECT) -> bool {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, Some(&mut pid));
        let mut above = GetWindow(window, GW_HWNDPREV);
        let mut walked = 0;
        while let Ok(other) = above {
            if other.is_invalid() {
                break;
            }
            walked += 1;
            // The order is changing under us: say covered, and look again.
            if walked > 4000 || covers(other, window, pid, rect) {
                return true;
            }
            above = GetWindow(other, GW_HWNDPREV);
        }
        false
    }
}

/// Whether `other`, which is above `window`, shows something over `rect` that is not the
/// window's app's own doing.
unsafe fn covers(other: HWND, window: HWND, pid: u32, rect: &RECT) -> bool {
    unsafe {
        if !IsWindowVisible(other).as_bool() || IsIconic(other).as_bool() {
            return false;
        }
        let mut whole = RECT::default();
        if GetWindowRect(other, &mut whole).is_err() || !meet(&whole, rect) {
            return false;
        }
        let shown = seen(other, &whole);
        if empty(&shown) || !meet(&shown, rect) || cloaked(other) {
            return false;
        }
        let mut theirs = 0u32;
        GetWindowThreadProcessId(other, Some(&mut theirs));
        // A layered window made wholly see-through shows nothing. Nor does the small
        // one Anchor Watch itself keeps in a corner of the main screen for its events:
        // layered, clicked through, and never given anything to show.
        let ex = GetWindowLongPtrW(other, GWL_EXSTYLE) as u32;
        if ex & WS_EX_LAYERED.0 != 0 {
            let unseen = WS_EX_TRANSPARENT.0 | WS_EX_TOOLWINDOW.0;
            if layered_alpha(other) == Some(0)
                || (theirs == std::process::id() && ex & unseen == unseen)
            {
                return false;
            }
        }
        // The app's own menus, lists, tooltips and dialogs belong to its picture.
        if theirs == pid {
            let style = GetWindowLongPtrW(other, GWL_STYLE) as u32;
            let popup = style & WS_POPUP.0 != 0 && style & WS_CAPTION.0 != WS_CAPTION.0;
            if popup || GetAncestor(other, GA_ROOTOWNER) == window {
                return false;
            }
        }
        true
    }
}

/// Which windows are minimized, summed up into one number.
fn minimized() -> u64 {
    unsafe extern "system" fn each(window: HWND, data: LPARAM) -> windows::core::BOOL {
        unsafe {
            if IsWindowVisible(window).as_bool() && IsIconic(window).as_bool() {
                let sum = &mut *(data.0 as *mut u64);
                *sum = sum.wrapping_add((window.0 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
            }
        }
        true.into()
    }
    let mut sum = 0u64;
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut sum as *mut u64 as isize));
    }
    sum
}

// ---------------------------------------------------------------------------------
// Cut out of the screen

/// Cuts the window out of its monitor's picture, on the desk's thread.
struct Crop {
    window: isize,
    /// How the window looked, and since when, just before the desk waited for the
    /// picture.
    before: Option<(Look, i64)>,
    pointer_drawn: bool,
    /// The screen changed while no picture was wanted.
    missed: bool,
    clock: Clock,
    eye: Arc<Eye>,
    shared: Arc<Shared>,
    arrived: Sender<()>,
}

impl Crop {
    fn look(&self) -> (Look, i64) {
        let look = unsafe { look(HWND(self.window as *mut _)) };
        let mut sight = self.eye.sight.lock().unwrap();
        sight.see(look, self.clock.now());
        (sight.look, sight.since)
    }
}

impl Watcher for Crop {
    fn before(&mut self) {
        self.before = Some(self.look());
    }

    fn changed(&mut self, view: &View<'_>, painter: &mut Painter) {
        // Cut out only when a picture is wanted; the change is cut out once one is.
        if !self.shared.due(self.clock.now()) {
            self.missed = true;
            return;
        }
        self.missed = false;
        let (now, since) = self.look();
        // Anything but the same clear view before the picture and after it, and the
        // picture may show something else.
        if self.before != Some((now, since)) {
            return;
        }
        let Look::Clear { rect, area, .. } = now else {
            return;
        };
        // Another monitor's picture, or one from before the window had settled.
        if area != view.area || view.presented_at < since + SETTLE {
            return;
        }
        let over = pointer_at().is_some_and(|p| inside(p, &rect));
        if !view.desktop && !over && !self.pointer_drawn {
            return;
        }
        let size = (
            (rect.right - rect.left) as u32,
            (rect.bottom - rect.top) as u32,
        );
        let from = D3D11_BOX {
            left: (rect.left - area.left) as u32,
            top: (rect.top - area.top) as u32,
            front: 0,
            right: (rect.right - area.left) as u32,
            bottom: (rect.bottom - area.top) as u32,
            back: 1,
        };
        let mut out = self.eye.out.lock().unwrap();
        let Ok(index) = out.0.next(size) else {
            return;
        };
        let (texture, target) = (out.0.texture(index).clone(), out.0.view(index).clone());
        let mut drawn = false;
        painter.locked(|painter| {
            unsafe {
                painter.context().CopySubresourceRegion(
                    &texture,
                    0,
                    0,
                    0,
                    0,
                    view.clean,
                    0,
                    Some(&from),
                );
            }
            painter.pointer(&target, (rect.left, rect.top), |point| {
                drawn = inside(point, &rect);
                drawn
            });
        });
        self.pointer_drawn = drawn;
        out.0.publish(index, &self.shared, &self.arrived);
        drop(out);
        let mut sight = self.eye.sight.lock().unwrap();
        sight.cropped_at = self.clock.now();
        if sight.since == since {
            sight.fresh = true;
        }
        drop(sight);
        self.eye.cropped.fetch_add(1, Ordering::Relaxed);
        self.eye.cropping.store(true, Ordering::Relaxed);
    }

    fn pending(&self) -> bool {
        self.missed && self.shared.due(self.clock.now())
    }

    fn gone(&mut self) {}
}

// ---------------------------------------------------------------------------------
// Printed

/// The window's own thread: keeps an eye on it, finds it a seat at its monitor's desk,
/// and prints it while it cannot be cut out of the screen.
struct Printer {
    window: isize,
    gear: Gear,
    painter: Painter,
    bitmap: Option<Bitmap>,
    /// Nothing has been printed yet: the first print says whether printing works here.
    first: bool,
    /// It prints black: it is not printed again.
    blank: bool,
    /// What the print sent out last showed (`Printed`): a print that shows the same is
    /// not sent again.
    last: Option<Printed>,
    /// The seat at the desk of the monitor the window is on, and that monitor.
    seat: Option<(Seat, isize)>,
    /// A monitor that could not be duplicated, and when that was found out.
    refused: Option<(isize, Instant)>,
    clock: Clock,
    eye: Arc<Eye>,
    shared: Arc<Shared>,
    arrived: Sender<()>,
}

/// What a print sent out showed: where the window was, its pixels summed up, and the
/// pointer over it (which is drawn into the picture).
#[derive(Clone, Copy, PartialEq, Eq)]
struct Printed {
    whole: (i32, i32, i32, i32),
    shown: (i32, i32, i32, i32),
    sum: u64,
    /// Where the pointer is and which it is, while it is over the window.
    pointer: Option<(i32, i32, isize)>,
}

/// The pixels of `rows` rows of `width` bytes, `stride` apart, summed up: two prints with
/// the same sum show the same. Without each pixel's fourth byte, which GDI leaves
/// meaningless.
fn sum(pixels: &[u8], stride: usize, width: usize, rows: usize) -> u64 {
    const KEPT: u64 = 0x00ff_ffff_00ff_ffff;
    let mut sum = 0xcbf2_9ce4_8422_2325u64;
    for row in 0..rows {
        let Some(row) = pixels.get(row * stride..row * stride + width) else {
            break;
        };
        let (pairs, rest) = row.as_chunks::<8>();
        for pair in pairs {
            sum = (sum ^ (u64::from_le_bytes(*pair) & KEPT)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        for (i, byte) in rest.iter().enumerate() {
            if i % 4 != 3 {
                sum = (sum ^ *byte as u64).wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    sum
}

impl Printer {
    fn run(mut self) {
        let window = HWND(self.window as *mut _);
        let period = Duration::from_secs(1) / RATE;
        let mut covered: Option<Instant> = None;
        while !self.shared.stop.load(Ordering::Relaxed) {
            let now = self.clock.now();
            let seen = unsafe { look(window) };
            let (since, fresh) = {
                let mut sight = self.eye.sight.lock().unwrap();
                sight.see(seen, now);
                (sight.since, sight.fresh)
            };
            if self.seat.as_ref().is_some_and(|(seat, _)| !seat.alive()) {
                self.seat = None;
            }
            match seen {
                Look::Gone => {
                    self.shared.closed.store(true, Ordering::Relaxed);
                    let _ = self.arrived.send(());
                    return;
                }
                // A minimized or hidden window has no picture: the last one stays.
                Look::Hidden => {
                    self.seat = None;
                    thread::sleep(IDLE);
                    continue;
                }
                Look::Clear { monitor, .. } => {
                    covered = None;
                    self.sit(monitor);
                }
                Look::Covered => {
                    if covered.get_or_insert_with(Instant::now).elapsed() > LEAVE {
                        self.seat = None;
                    }
                }
            }
            // Cut out of the screen, the window needs no printing once a picture taken
            // after it settled has gone out.
            let cut = matches!(seen, Look::Clear { .. })
                && self.seat.as_ref().is_some_and(|(seat, _)| seat.working());
            // Nor while no picture is wanted: a print holds the compositor up.
            if self.blank || (cut && fresh && now >= since + SETTLE) || !self.shared.due(now) {
                thread::sleep(POLL);
                continue;
            }
            let mut turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
            let wait = turn.map_or(Duration::ZERO, |at| {
                at.saturating_duration_since(Instant::now())
            });
            if !wait.is_zero() {
                drop(turn);
                // Not the whole wait at once: the window is looked at meanwhile.
                thread::sleep(wait.min(POLL));
                continue;
            }
            let began = self.clock.now();
            let started = Instant::now();
            let printed = self.print(window);
            // The compositor gets at least as long to itself as the print took of it.
            // Only the print counts: sending the picture on can wait for the graphics
            // device, and other windows are not held up by that.
            let took = started.elapsed();
            *turn = Some(Instant::now() + period.saturating_sub(took).max(took));
            drop(turn);
            let printed = printed.map(|parts| match parts {
                Some((whole, shown)) => self.send(whole, shown, began, since),
                None => false,
            });
            match printed {
                Ok(true) => {}
                Ok(false) => thread::sleep(IDLE),
                // Printing gives nothing for this window. If it can be cut out of the
                // screen it goes on that way, and keeps its last picture while it is
                // covered; if not, Windows Graphics Capture takes it over.
                Err(_) if cut => self.blank = true,
                Err(_) => {
                    self.shared.unfit.store(true, Ordering::Relaxed);
                    let _ = self.arrived.send(());
                    return;
                }
            }
        }
    }

    /// Takes a seat at the desk of the monitor the window is on.
    fn sit(&mut self, monitor: isize) {
        if self.seat.as_ref().is_some_and(|(_, at)| *at == monitor) {
            return;
        }
        self.seat = None;
        if self
            .refused
            .is_some_and(|(at, when)| at == monitor && when.elapsed() < RETRY)
        {
            return;
        }
        let crop = Crop {
            window: self.window,
            before: None,
            pointer_drawn: false,
            missed: false,
            clock: self.clock,
            eye: self.eye.clone(),
            shared: self.shared.clone(),
            arrived: self.arrived.clone(),
        };
        match desk::sit(&self.gear, HMONITOR(monitor as *mut _), Box::new(crop)) {
            Ok((seat, _)) => self.seat = Some((seat, monitor)),
            Err(_) => self.refused = Some((monitor, Instant::now())),
        }
    }

    /// Prints the window into the bitmap. Gives the window's rectangle and the part of it
    /// that shows; None if there was nothing to print just now; an error if printing
    /// gives nothing for this window at all.
    fn print(&mut self, window: HWND) -> Result<Option<(RECT, RECT)>> {
        let mut whole = RECT::default();
        if unsafe { GetWindowRect(window, &mut whole) }.is_err() {
            return Ok(None);
        }
        let full = (whole.right - whole.left, whole.bottom - whole.top);
        let shown = unsafe { seen(window, &whole) };
        if empty(&shown) {
            return Ok(None);
        }
        if self.bitmap.as_ref().is_none_or(|b| b.size != full) {
            let Ok(bitmap) = Bitmap::new(full) else {
                return Ok(None);
            };
            self.bitmap = Some(bitmap);
        }
        let bitmap = self.bitmap.as_mut().expect("made above");
        let printed =
            unsafe { PrintWindow(window, bitmap.dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)) }
                .as_bool();
        if !printed {
            // A window that closed while it was printed is not a window that cannot be.
            if self.first && unsafe { IsWindow(Some(window)) }.as_bool() {
                bail!("the window cannot be printed");
            }
            return Ok(None);
        }
        if self.first {
            let stride = bitmap.stride();
            let offset =
                (shown.top - whole.top) as usize * stride + (shown.left - whole.left) as usize * 4;
            let width = (shown.right - shown.left) as usize * 4;
            let pixels = bitmap.pixels();
            let black = (0..(shown.bottom - shown.top) as usize).all(|row| {
                let start = offset + row * stride;
                pixels[start..start + width]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0)
            });
            if black {
                bail!("the window prints black");
            }
            self.first = false;
        }
        Ok(Some((whole, shown)))
    }

    /// Sends what was printed out as a picture: the part `shown` of the window's
    /// rectangle `whole`. `began` is when the print began, and `since` since when the
    /// window has looked as it does. False if it did not go out.
    fn send(&mut self, whole: RECT, shown: RECT, began: i64, since: i64) -> bool {
        // A picture cut out of the screen since this print began is the newer one.
        if self.eye.sight.lock().unwrap().cropped_at > began {
            return true;
        }
        let Some(bitmap) = self.bitmap.as_mut() else {
            return false;
        };
        let stride = bitmap.stride();
        let offset =
            (shown.top - whole.top) as usize * stride + (shown.left - whole.left) as usize * 4;
        let size = (
            (shown.right - shown.left) as u32,
            (shown.bottom - shown.top) as u32,
        );
        let handle = self.window;
        // A window is printed whether it changed or not. A print that shows what the
        // last one sent shows (the pointer over it included) is not sent again: whoever
        // takes the pictures would encode a still window as a moving one. Not while the
        // newest picture out is one cut out of the screen.
        let mut point = POINT::default();
        let mut cursor = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        let pointer = unsafe { GetCursorPos(&mut point).is_ok() && GetCursorInfo(&mut cursor).is_ok() }
            .then_some((point.x, point.y, if cursor.flags.0 & 1 != 0 { cursor.hCursor.0 as isize } else { 0 }))
            .filter(|_| inside(point, &shown) && unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) }.0 as isize == handle);
        let printed = Printed {
            whole: (whole.left, whole.top, whole.right, whole.bottom),
            shown: (shown.left, shown.top, shown.right, shown.bottom),
            sum: sum(&bitmap.pixels()[offset..], stride, size.0 as usize * 4, size.1 as usize),
            pointer,
        };
        if self.last == Some(printed) && !self.eye.cropping.load(Ordering::Relaxed) {
            let mut sight = self.eye.sight.lock().unwrap();
            if sight.since == since && began >= since + SETTLE {
                sight.fresh = true;
            }
            return true;
        }
        let from = bitmap.pixels()[offset..].as_ptr() as *const c_void;
        let mut out = self.eye.out.lock().unwrap();
        let Ok(index) = out.0.next(size) else {
            return false;
        };
        let (texture, target) = (out.0.texture(index).clone(), out.0.view(index).clone());
        self.painter.locked(|painter| {
            unsafe {
                painter
                    .context()
                    .UpdateSubresource(&texture, 0, None, from, stride as u32, 0);
            }
            painter.pointer(&target, (shown.left, shown.top), |point| {
                inside(point, &shown)
                    // Not while another window covers this one where the pointer is.
                    && unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) }.0 as isize == handle
            });
        });
        out.0.publish(index, &self.shared, &self.arrived);
        drop(out);
        self.last = Some(printed);
        self.eye.printed.fetch_add(1, Ordering::Relaxed);
        self.eye.cropping.store(false, Ordering::Relaxed);
        // Printed after the window settled: its picture is as it stands.
        let mut sight = self.eye.sight.lock().unwrap();
        if sight.since == since && began >= since + SETTLE {
            sight.fresh = true;
        }
        true
    }
}
