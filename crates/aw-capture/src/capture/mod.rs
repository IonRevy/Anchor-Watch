//! A monitor or one window, captured.
//!
//! Windows Graphics Capture is the usual way (`wgc`). Windows draws a yellow outline round
//! what it captures, and only Windows 11 lets an app ask for none. Where the outline is
//! not wanted and Windows cannot leave it out, a monitor is captured with Desktop
//! Duplication and a window is cut out of its monitor's duplication or printed by Windows
//! (`duplication`): none of that draws an outline. A monitor shown by an AMD card is
//! captured with AMD Direct Capture (`amd`) where the driver has it: no outline on any
//! Windows, and no copy. Which way a capture goes is decided by [`ways`].
//!
//! Pictures are pulled, not pushed: whoever reads a capture takes a picture when it needs
//! one ([`Capture::take`]) and gets the newest. Pictures that came in meanwhile were
//! handed back unread, so nothing is copied that is not used. The picture taken is kept
//! until the next one is, so its texture can be read straight from.
//!
//! A window can change size while it is captured: each frame says how much of its
//! texture holds the window. A window can also close; the capture then says so instead
//! of failing.

mod amd;
mod duplication;
mod wgc;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use windows::Foundation::Metadata::ApiInformation;
use windows::Graphics::Capture::Direct3D11CaptureFrame;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MONITORINFOEXW, MonitorFromPoint,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetClassNameW, GetWindow, GetWindowLongPtrW,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, WS_EX_TOOLWINDOW,
};

use crate::gpu::Gpu;
use amd::Direct;
use duplication::{Duplicated, Windowed, ours};
use wgc::Graphics;

/// Windows draws its yellow outline round what is captured.
static OUTLINE: AtomicBool = AtomicBool::new(true);

/// Whether Windows's yellow outline is wanted round a screen or window captured from now
/// on. Captures that are running keep what they started with.
pub fn set_outline(on: bool) {
    OUTLINE.store(on, Ordering::Relaxed);
}

/// Whether going without the outline means capturing another way than Windows Graphics
/// Capture, which costs more for a window. True before Windows 11, where Windows Graphics
/// Capture cannot leave the outline out.
pub fn outline_needs_other_capture() -> bool {
    static NEEDED: OnceLock<bool> = OnceLock::new();
    *NEEDED.get_or_init(|| {
        !ApiInformation::IsPropertyPresent(
            &windows::core::HSTRING::from("Windows.Graphics.Capture.GraphicsCaptureSession"),
            &windows::core::HSTRING::from("IsBorderRequired"),
        )
        .unwrap_or(false)
    })
}

thread_local! {
    /// Captures started on this thread now show no outline, whatever the switch says.
    static QUIET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `start` with every capture it starts on this thread left without Windows'
/// outline where that can be done: for one picture (a thumbnail), which would otherwise
/// flash the outline round a screen or a window each time it is taken.
pub(crate) fn quietly<T>(start: impl FnOnce() -> T) -> T {
    QUIET.set(true);
    let made = start();
    QUIET.set(false);
    made
}

/// A capture started now is to show Windows' outline.
fn outlined() -> bool {
    OUTLINE.load(Ordering::Relaxed) && !QUIET.get()
}

/// What to capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// A monitor by its place in [`monitors`]; None is the primary one.
    Monitor(Option<usize>),
    /// A window by its handle from [`windows`].
    Window(isize),
}

/// How a capture is to run.
#[derive(Clone, Copy, Debug)]
pub struct CaptureOptions {
    /// How many pictures a second are taken. Ways that can are told not to make more.
    pub fps: u32,
}

/// One way of capturing, as [`ways`] lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// AMD Direct Capture: a monitor shown by an AMD card.
    Amd,
    /// Windows Graphics Capture: a monitor or a window, with the outline on Windows 10.
    Graphics,
    /// A whole monitor with Desktop Duplication.
    Duplicated,
    /// A window cut out of its monitor's duplication, or printed.
    Windowed,
}

/// The ways to try for `target`, best first. `outline` is whether Windows' outline is
/// wanted; `graphics_hides_outline` whether Windows Graphics Capture can leave it out
/// (Windows 11); `amd` whether the monitor is shown by an AMD card whose driver has
/// Direct Capture, which is tried first (it draws no outline, which nobody misses).
pub fn ways(target: Target, outline: bool, graphics_hides_outline: bool, amd: bool) -> Vec<Kind> {
    let other = !outline && !graphics_hides_outline;
    let mut ways = match target {
        Target::Monitor(_) if other => vec![Kind::Duplicated, Kind::Graphics],
        Target::Window(_) if other => vec![Kind::Windowed, Kind::Graphics],
        _ => vec![Kind::Graphics],
    };
    if amd && matches!(target, Target::Monitor(_)) {
        ways.insert(0, Kind::Amd);
    }
    ways
}

/// One picture taken from a capture. Its texture stays valid while the capture keeps
/// it: until the next picture is taken, or the capture is dropped.
pub struct Frame {
    /// BGRA texture owned by the capture.
    pub texture: ID3D11Texture2D,
    /// How much of the texture holds the picture, from its top-left corner: all of it,
    /// except while a window is being resized.
    pub content_width: u32,
    pub content_height: u32,
    held: Held,
}

/// What keeps a frame's texture from being drawn into again.
enum Held {
    /// The frame Windows Graphics Capture handed out: it goes back when closed.
    Graphics(Direct3D11CaptureFrame),
    /// One of our own textures, not drawn into while this is set.
    Ours(Arc<AtomicBool>),
    /// A surface AMD Direct Capture handed out: it goes back when dropped.
    Amd(#[allow(dead_code)] amd::Surface),
}

impl Drop for Frame {
    fn drop(&mut self) {
        match &self.held {
            Held::Graphics(frame) => {
                let _ = frame.Close();
            }
            Held::Ours(held) => held.store(false, Ordering::Release),
            Held::Amd(_) => {}
        }
    }
}

/// The way a running capture goes.
enum Source {
    Amd(Direct),
    Graphics(Graphics),
    Screen(Duplicated),
    Window(Windowed),
}

/// One monitor or window being captured.
pub struct Capture {
    source: Source,
    /// What Windows Graphics Capture needs, should it have to take a window over.
    device: IDirect3DDevice,
    arrived: Sender<()>,
    arrivals: Receiver<()>,
    /// The window being captured, if it is a window.
    window: Option<isize>,
    fps: u32,
    /// The picture taken last, kept until the next one is.
    held: Option<Frame>,
    /// Why the capture does not go the way it was meant to, if it does not.
    note: Option<String>,
    /// Since when pictures are counted and how many came, while a debug build is asked
    /// to say (`AW_CAPTURE_LOG`).
    counted: Option<(Instant, u32)>,
    /// The size when capture started.
    pub width: u32,
    pub height: u32,
}

impl Capture {
    /// Starts capturing `target`, the first way of [`ways`] that works.
    pub fn open(gpu: &Gpu, target: Target, options: CaptureOptions) -> Result<Self> {
        let outline = outlined();
        let (arrived, arrivals) = mpsc::channel();
        let monitor = match target {
            Target::Monitor(index) => Some(monitor_handle(index)?),
            Target::Window(handle) => {
                if !unsafe { IsWindow(Some(HWND(handle as *mut _))) }.as_bool() {
                    bail!("that window cannot be captured (it may have closed)");
                }
                None
            }
        };
        let window = match target {
            Target::Window(handle) => Some(handle),
            Target::Monitor(_) => None,
        };
        let mut note = None;
        let mut failed = None;
        let amd = monitor.is_some() && amd::possible(gpu);
        for kind in ways(target, outline, !outline_needs_other_capture(), amd) {
            let started = match (kind, monitor, window) {
                (Kind::Amd, Some(m), _) => Direct::start(gpu, m, options.fps, arrived.clone())
                    .map(|d| (d.size, Source::Amd(d))),
                (Kind::Graphics, Some(m), _) => {
                    Graphics::of_monitor(&gpu.winrt_device, m, outline, options.fps, arrived.clone())
                        .map(|g| (g.size, Source::Graphics(g)))
                }
                (Kind::Graphics, None, Some(h)) => {
                    Graphics::of_window(&gpu.winrt_device, h, outline, options.fps, arrived.clone())
                        .map(|g| (g.size, Source::Graphics(g)))
                }
                (Kind::Duplicated, Some(m), _) => {
                    Duplicated::start(gpu, m, options.fps, arrived.clone())
                        .map(|d| (d.size, Source::Screen(d)))
                }
                (Kind::Windowed, _, Some(h)) => {
                    Windowed::start(gpu, h, options.fps, arrived.clone())
                        .map(|w| (w.size, Source::Window(w)))
                }
                _ => continue,
            };
            match started {
                Ok((size, source)) => {
                    // Only a way that shows the outline where it was not wanted needs a word.
                    if let Some(e) = failed.take()
                        && matches!(source, Source::Graphics(_))
                        && !outline
                        && outline_needs_other_capture()
                    {
                        note = Some(format!(
                            "{e:#}, so it is captured with Windows Graphics Capture, outline and all"
                        ));
                    }
                    return Ok(Self {
                        source,
                        device: gpu.winrt_device.clone(),
                        arrived,
                        arrivals,
                        window,
                        fps: options.fps,
                        held: None,
                        note,
                        counted: (cfg!(debug_assertions)
                            && std::env::var_os("AW_CAPTURE_LOG").is_some())
                        .then(|| (Instant::now(), 0)),
                        width: size.0,
                        height: size.1,
                    });
                }
                Err(e) => failed = Some(e),
            }
        }
        Err(failed.unwrap_or_else(|| anyhow::anyhow!("there is no way to capture that")))
    }

    /// How the newest picture was had: "AMD Direct Capture", "Windows Graphics Capture",
    /// "Desktop Duplication", "Desktop Duplication, cut out" or "PrintWindow".
    pub fn way(&self) -> &'static str {
        match &self.source {
            Source::Amd(_) => "AMD Direct Capture",
            Source::Graphics(_) => "Windows Graphics Capture",
            Source::Screen(_) => "Desktop Duplication",
            Source::Window(window) if window.cropping() => "Desktop Duplication, cut out",
            Source::Window(_) => "PrintWindow",
        }
    }

    /// Why the capture does not go the way it was meant to (without the outline, say),
    /// if it does not.
    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    /// What was captured is gone: the window closed, the monitor was unplugged. Pictures
    /// stop; the last one taken stays valid.
    pub fn is_closed(&self) -> bool {
        let gone = match &self.source {
            Source::Amd(direct) => direct.closed(),
            Source::Graphics(graphics) => graphics.closed.load(Ordering::Relaxed),
            Source::Screen(screen) => screen.shared().closed.load(Ordering::Relaxed),
            Source::Window(printed) => printed.shared().closed.load(Ordering::Relaxed),
        };
        // Windows does not always say a window closed, so the window is asked too.
        gone || self
            .window
            .is_some_and(|h| !unsafe { IsWindow(Some(HWND(h as *mut _))) }.as_bool())
    }

    /// Takes the newest picture, if one came since the last was taken, and keeps it
    /// (handing the last one back). None if nothing new came: the last one taken stays
    /// valid.
    pub fn take(&mut self) -> Result<Option<&Frame>> {
        // A window that prints black and cannot be cut out of the screen: Windows
        // Graphics Capture takes it over, outline and all.
        if let Source::Window(printed) = &self.source
            && printed.shared().unfit.load(Ordering::Relaxed)
            && let Some(handle) = self.window
        {
            let graphics =
                Graphics::of_window(&self.device, handle, true, self.fps, self.arrived.clone())?;
            self.source = Source::Graphics(graphics);
            self.note = Some(
                "Windows cannot print this window, so it is captured with Windows Graphics Capture, outline and all"
                    .into(),
            );
        }
        let frame = match &mut self.source {
            Source::Amd(direct) => direct.newest()?,
            Source::Graphics(graphics) => graphics.newest()?,
            Source::Screen(screen) => ours(screen.shared()),
            Source::Window(printed) => ours(printed.shared()),
        };
        self.count(frame.is_some());
        Ok(match frame {
            Some(frame) => {
                self.held = Some(frame);
                self.held.as_ref()
            }
            None => None,
        })
    }

    /// Waits up to `timeout` for a picture to come in (or the capture to end), for one
    /// that waits for a single picture. A stream takes pictures by its own clock instead.
    pub fn wait(&self, timeout: Duration) {
        let _ = self.arrivals.recv_timeout(timeout);
    }

    /// Stops capturing. Safe to call more than once; dropping the capture also stops it.
    /// The picture taken last stays valid until the capture is dropped.
    pub fn stop(&mut self) {
        match &mut self.source {
            Source::Amd(direct) => direct.stop(),
            Source::Graphics(graphics) => graphics.stop(),
            Source::Screen(screen) => screen.stop(),
            Source::Window(printed) => printed.stop(),
        }
    }

    fn count(&mut self, took: bool) {
        let Some((since, pictures)) = self.counted else {
            return;
        };
        let pictures = pictures + u32::from(took);
        if since.elapsed() < Duration::from_secs(10) {
            self.counted = Some((since, pictures));
            return;
        }
        let what = match self.window {
            Some(handle) => format!("window {handle}"),
            None => "a monitor".to_string(),
        };
        let seconds = since.elapsed().as_secs_f64();
        let made = match &self.source {
            Source::Amd(_) | Source::Graphics(_) => String::new(),
            Source::Screen(screen) => {
                let made = screen.shared().made.swap(0, Ordering::Relaxed);
                format!(" of {made} made")
            }
            Source::Window(window) => {
                let (cut, printed) = window.counts();
                format!(" of {cut} cut out of the screen and {printed} printed")
            }
        };
        println!(
            "capture: {what} by {}: {pictures} pictures taken in {seconds:.1} s{made}",
            self.way()
        );
        self.counted = Some((Instant::now(), 0));
    }
}

/// The monitor at `index` in [`monitors`], or the primary one.
fn monitor_handle(index: Option<usize>) -> Result<HMONITOR> {
    let Some(index) = index else {
        return Ok(unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) });
    };
    let list = monitors();
    match list.get(index) {
        Some(m) => Ok(m.handle),
        None => bail!(
            "there is no monitor {index}; {} monitor(s) found",
            list.len()
        ),
    }
}

/// A monitor that can be captured.
pub struct MonitorInfo {
    pub index: usize,
    /// GDI device name, e.g. `\\.\DISPLAY1`.
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
    handle: HMONITOR,
}

/// All monitors, in the order Windows enumerates them.
pub fn monitors() -> Vec<MonitorInfo> {
    unsafe extern "system" fn collect(
        m: HMONITOR,
        _: HDC,
        _: *mut RECT,
        data: LPARAM,
    ) -> windows::core::BOOL {
        let list = unsafe { &mut *(data.0 as *mut Vec<MonitorInfo>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(m, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO) }
            .as_bool()
        {
            let r = info.monitorInfo.rcMonitor;
            let len = info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len());
            list.push(MonitorInfo {
                index: list.len(),
                name: String::from_utf16_lossy(&info.szDevice[..len]),
                width: (r.right - r.left) as u32,
                height: (r.bottom - r.top) as u32,
                primary: info.monitorInfo.dwFlags & 1 != 0, // MONITORINFOF_PRIMARY
                handle: m,
            });
        }
        true.into()
    }
    let mut list: Vec<MonitorInfo> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut list as *mut _ as isize),
        );
    }
    list
}

/// A window that can be captured.
#[derive(Debug, Clone)]
pub struct WindowInfo {
    /// The window handle, for [`Target::Window`]. Only valid while it is open.
    pub handle: isize,
    pub title: String,
    pub pid: u32,
    pub width: u32,
    pub height: u32,
    /// Minimized windows send no pictures until they are restored.
    pub minimized: bool,
}

/// Windows a person would call windows: visible, titled, not tool windows or hidden app
/// frames, not owned by another window, and not `own_pid`'s (Anchor Watch's).
///
/// A window of `own_pid` is passed over before anything is asked of it. Asking a window
/// of this process for its title sends its thread a message and waits for the answer; were
/// that thread waiting for something the caller holds (a lock), neither would ever go on.
pub fn windows(own_pid: u32) -> Vec<WindowInfo> {
    unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> windows::core::BOOL {
        let (own_pid, list) = unsafe { &mut *(data.0 as *mut (u32, Vec<WindowInfo>)) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid != *own_pid
            && let Some(info) = unsafe { window_info(hwnd) }
        {
            list.push(info);
        }
        true.into()
    }
    let mut found: (u32, Vec<WindowInfo>) = (own_pid, Vec::new());
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut found as *mut _ as isize));
    }
    found.1
}

unsafe fn window_info(hwnd: HWND) -> Option<WindowInfo> {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool()
            || !GetWindow(hwnd, GW_OWNER).unwrap_or_default().is_invalid()
        {
            return None;
        }
        if GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 {
            return None;
        }
        // Store apps keep hidden ("cloaked") frames around.
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return None;
        }
        let mut class = [0u16; 64];
        let class_len = GetClassNameW(hwnd, &mut class) as usize;
        let class = String::from_utf16_lossy(&class[..class_len]);
        // The desktop itself.
        if class == "Progman" || class == "WorkerW" {
            return None;
        }
        let len = GetWindowTextLengthW(hwnd);
        if len == 0 {
            return None;
        }
        let mut title = vec![0u16; len as usize + 1];
        let copied = GetWindowTextW(hwnd, &mut title) as usize;
        let title = String::from_utf16_lossy(&title[..copied]);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let mut bounds = RECT::default();
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut bounds as *mut RECT as *mut _,
            size_of::<RECT>() as u32,
        );
        Some(WindowInfo {
            handle: hwnd.0 as isize,
            title,
            pid,
            width: (bounds.right - bounds.left).max(0) as u32,
            height: (bounds.bottom - bounds.top).max(0) as u32,
            minimized: IsIconic(hwnd).as_bool(),
        })
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphics_capture_unless_the_outline_must_go_and_it_cannot_leave_it_out() {
        let monitor = Target::Monitor(None);
        let window = Target::Window(1);
        // The outline wanted: Windows Graphics Capture, either way.
        assert_eq!(ways(monitor, true, false, false), [Kind::Graphics]);
        assert_eq!(ways(window, true, false, false), [Kind::Graphics]);
        // Windows 11 leaves it out itself.
        assert_eq!(ways(monitor, false, true, false), [Kind::Graphics]);
        assert_eq!(ways(window, false, true, false), [Kind::Graphics]);
        // Windows 10 without the outline: duplication first, Graphics Capture if that fails.
        assert_eq!(ways(monitor, false, false, false), [Kind::Duplicated, Kind::Graphics]);
        assert_eq!(ways(window, false, false, false), [Kind::Windowed, Kind::Graphics]);
    }

    #[test]
    fn a_monitor_on_an_amd_card_tries_direct_capture_first_and_a_window_never_does() {
        let monitor = Target::Monitor(Some(1));
        let window = Target::Window(1);
        assert_eq!(ways(monitor, true, false, true), [Kind::Amd, Kind::Graphics]);
        assert_eq!(
            ways(monitor, false, false, true),
            [Kind::Amd, Kind::Duplicated, Kind::Graphics]
        );
        assert_eq!(ways(window, false, false, true), [Kind::Windowed, Kind::Graphics]);
        assert_eq!(ways(window, true, true, true), [Kind::Graphics]);
    }
}
