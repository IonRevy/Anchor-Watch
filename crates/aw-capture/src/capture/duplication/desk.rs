//! One monitor's Desktop Duplication, shared by every capture on one graphics device
//! that wants it: the capture of the whole screen, and the captures of windows cut out of
//! it. Windows copies the desktop once, we copy it once more into a texture of ours, and
//! each capture takes what it needs from that, but only when a picture of its own is
//! wanted (`Watcher::pending`): the screen changes faster than pictures are taken.
//!
//! A thread of its own waits for the desktop to change. The duplication is lost whenever
//! the display mode changes, a program takes the whole screen, or Windows shows its
//! secure desktop: it is then made again, and the last picture stays until it is.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use windows::Win32::Foundation::{LUID, RECT};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_TEXTURE2D_DESC, ID3D11Device, ID3D11DeviceContext, ID3D11RenderTargetView,
    ID3D11ShaderResourceView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_MODE_ROTATION, DXGI_MODE_ROTATION_ROTATE90, DXGI_MODE_ROTATION_ROTATE180,
    DXGI_MODE_ROTATION_ROTATE270,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTPUT_DESC,
    IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::Performance::QueryPerformanceFrequency;
use windows::core::Interface;

use super::drawn::{Handover, Painter, Turn, target};
use crate::clock::TICKS_PER_SEC;
use crate::gpu::Gpu;

/// How long one wait for the desktop to change lasts: stopping takes no longer, and a
/// window cut out of the desktop is looked at again at least this often.
const WAIT_MS: u32 = 40;
/// How long the desktop is left alone between two looks at whether it changed.
const POLL: Duration = Duration::from_millis(1);
/// How long a monitor may be missing before it counts as unplugged.
const MISSING: Duration = Duration::from_secs(3);

/// What a capture thread needs of the graphics device.
#[derive(Clone)]
pub(super) struct Gear {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub luid: LUID,
}

impl Gear {
    pub fn of(gpu: &Gpu) -> Self {
        Self {
            device: gpu.device.clone(),
            context: gpu.context.clone(),
            luid: gpu.adapter_luid,
        }
    }
}

/// The desktop as a monitor shows it now.
pub(super) struct View<'a> {
    /// The whole monitor, without the mouse pointer.
    pub clean: &'a ID3D11Texture2D,
    /// Where the monitor is on the desktop.
    pub area: RECT,
    /// When Windows put this picture on the monitor, in performance-counter 100 ns ticks.
    pub presented_at: i64,
    /// The picture is new to whoever is told; false when only the pointer moved.
    pub desktop: bool,
}

/// A capture that takes its pictures from a desk. Everything is called on the desk's
/// thread.
pub(super) trait Watcher {
    /// The desk is about to wait for the desktop to change.
    fn before(&mut self) {}
    /// The desktop changed or the pointer moved, or (`pending`) a picture is wanted now
    /// after a change that came while none was.
    fn changed(&mut self, view: &View<'_>, painter: &mut Painter);
    /// A change came while no picture was wanted, and one is wanted now.
    fn pending(&self) -> bool {
        false
    }
    /// The monitor was unplugged.
    fn gone(&mut self);
}

struct Entry {
    id: u64,
    /// It has not had a picture yet: it gets the one there is.
    new: bool,
    watcher: Handover<Box<dyn Watcher>>,
}

#[derive(Default)]
struct Common {
    watchers: Mutex<Vec<Entry>>,
    stop: AtomicBool,
    gone: AtomicBool,
    /// The duplication is lost and not made again yet.
    lost: AtomicBool,
}

/// One monitor being duplicated on one device. It stops when the last seat is given up.
pub(super) struct Desk {
    /// The device and the monitor's device name.
    key: (usize, [u16; 32]),
    common: Arc<Common>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for Desk {
    fn drop(&mut self) {
        self.common.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.lock().unwrap().take() {
            let _ = thread.join();
        }
    }
}

/// A watcher's place at a desk. Giving it up takes the watcher away; never do so on the
/// desk's own thread.
pub(super) struct Seat {
    desk: Arc<Desk>,
    id: u64,
}

impl Seat {
    /// The monitor is still there.
    pub fn alive(&self) -> bool {
        !self.desk.common.gone.load(Ordering::Relaxed)
    }

    /// Pictures can come: the duplication is not lost just now.
    pub fn working(&self) -> bool {
        !self.desk.common.lost.load(Ordering::Relaxed)
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut watchers = self.desk.common.watchers.lock().unwrap();
        watchers.retain(|entry| entry.id != self.id);
    }
}

static DESKS: Mutex<Vec<Weak<Desk>>> = Mutex::new(Vec::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

/// Gives `watcher` the pictures of `monitor`, joining the duplication of it that is
/// running on this device or starting one. Also says where the monitor is on the desktop.
/// Fails if the monitor is not on the device's graphics card, or Windows will not
/// duplicate it.
pub(super) fn sit(
    gear: &Gear,
    monitor: HMONITOR,
    watcher: Box<dyn Watcher>,
) -> Result<(Seat, RECT)> {
    let (output, desc) = output(gear.luid, |d| d.Monitor == monitor)?
        .context("the monitor is not on the graphics card the picture is made on")?;
    let key = (gear.device.as_raw() as usize, desc.DeviceName);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let entry = Entry {
        id,
        new: true,
        watcher: Handover(watcher),
    };
    let mut desks = DESKS.lock().unwrap();
    desks.retain(|desk| desk.strong_count() > 0);
    let running = desks
        .iter()
        .filter_map(Weak::upgrade)
        .find(|desk| desk.key == key && !desk.common.gone.load(Ordering::Relaxed));
    if let Some(desk) = running {
        desk.common.watchers.lock().unwrap().push(entry);
        return Ok((Seat { desk, id }, desc.DesktopCoordinates));
    }
    let duplication = unsafe { output.DuplicateOutput(&gear.device) }
        .context("Windows would not duplicate the monitor")?;
    let common = Arc::new(Common::default());
    common.watchers.lock().unwrap().push(entry);
    let mut frequency = 0i64;
    unsafe {
        let _ = QueryPerformanceFrequency(&mut frequency);
    }
    let duplicator = Handover(Duplicator {
        gear: gear.clone(),
        painter: Painter::new(&gear.device, &gear.context)?,
        name: desc.DeviceName,
        duplication: Some(duplication),
        turn: turn(desc.Rotation),
        area: desc.DesktopCoordinates,
        clean: None,
        have_clean: false,
        presented_at: 0,
        frequency: frequency.max(1),
        common: common.clone(),
    });
    let thread = thread::Builder::new()
        .name("screen capture".into())
        .spawn(move || {
            let duplicator = duplicator;
            duplicator.0.run();
        })
        .context("could not start the screen capture thread")?;
    let desk = Arc::new(Desk {
        key,
        common,
        thread: Mutex::new(Some(thread)),
    });
    desks.push(Arc::downgrade(&desk));
    Ok((Seat { desk, id }, desc.DesktopCoordinates))
}

fn turn(rotation: DXGI_MODE_ROTATION) -> Turn {
    match rotation {
        DXGI_MODE_ROTATION_ROTATE90 => Turn::Quarter,
        DXGI_MODE_ROTATION_ROTATE180 => Turn::Half,
        DXGI_MODE_ROTATION_ROTATE270 => Turn::ThreeQuarters,
        _ => Turn::None,
    }
}

/// The first output of graphics card `luid` that `pick` takes, looked up afresh: the list
/// Windows gave earlier goes stale when monitors come and go.
fn output(
    luid: LUID,
    pick: impl Fn(&DXGI_OUTPUT_DESC) -> bool,
) -> Result<Option<(IDXGIOutput1, DXGI_OUTPUT_DESC)>> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        for a in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(a) else {
                break;
            };
            if !adapter.GetDesc1().is_ok_and(|d| d.AdapterLuid == luid) {
                continue;
            }
            for o in 0.. {
                let Ok(output) = adapter.EnumOutputs(o) else {
                    break;
                };
                let Ok(desc) = output.GetDesc() else {
                    continue;
                };
                if desc.AttachedToDesktop.as_bool() && pick(&desc) {
                    return Ok(Some((output.cast()?, desc)));
                }
            }
        }
        Ok(None)
    }
}

/// The desktop as it was last sent, without the pointer.
struct Clean {
    texture: ID3D11Texture2D,
    view: ID3D11RenderTargetView,
    size: (u32, u32),
}

struct Duplicator {
    gear: Gear,
    painter: Painter,
    /// The monitor's device name, e.g. `\\.\DISPLAY1`: its handle changes when it is
    /// plugged in again.
    name: [u16; 32],
    duplication: Option<IDXGIOutputDuplication>,
    turn: Turn,
    /// Where the monitor is on the desktop.
    area: RECT,
    clean: Option<Clean>,
    have_clean: bool,
    presented_at: i64,
    /// Performance-counter counts a second.
    frequency: i64,
    common: Arc<Common>,
}

impl Duplicator {
    fn run(mut self) {
        let mut missing: Option<Instant> = None;
        while !self.common.stop.load(Ordering::Relaxed) {
            let Some(duplication) = self.duplication.clone() else {
                thread::sleep(Duration::from_millis(100));
                match self.again() {
                    Some(true) => {
                        missing = None;
                        self.common.lost.store(false, Ordering::Relaxed);
                    }
                    Some(false) => {}
                    None => {
                        if missing.get_or_insert_with(Instant::now).elapsed() > MISSING {
                            self.common.gone.store(true, Ordering::Relaxed);
                            for entry in self.common.watchers.lock().unwrap().iter_mut() {
                                entry.watcher.0.gone();
                            }
                            return;
                        }
                    }
                }
                continue;
            };
            for entry in self.common.watchers.lock().unwrap().iter_mut() {
                entry.watcher.0.before();
            }
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource: Option<IDXGIResource> = None;
            let (mut desktop, mut pointer) = (false, false);
            // Asked without waiting, and again a little later: a wait inside
            // `AcquireNextFrame` holds the device's lock for as long as it lasts, and
            // with a still desktop, where every wait runs out, everything else on the
            // device (the pipeline's copies, the encoder) got the lock only between
            // two waits: a stream fell to 12 pictures a second.
            let asked = Instant::now();
            let acquired = loop {
                match unsafe { duplication.AcquireNextFrame(0, &mut info, &mut resource) } {
                    Err(e)
                        if e.code() == DXGI_ERROR_WAIT_TIMEOUT
                            && asked.elapsed() < Duration::from_millis(WAIT_MS as u64)
                            && !self.common.stop.load(Ordering::Relaxed)
                            // A capture that let a change go by while it wanted no
                            // picture is not kept waiting once it wants one.
                            && !self.pending() =>
                    {
                        thread::sleep(POLL);
                    }
                    other => break other,
                }
            };
            match acquired {
                Ok(()) => {
                    desktop = self.take(&info, resource.as_ref()).unwrap_or(false);
                    pointer = info.LastMouseUpdateTime != 0;
                    drop(resource);
                    let _ = unsafe { duplication.ReleaseFrame() };
                }
                // Nothing on the screen changed: the last picture stands.
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
                // Access lost, or anything else: only a new duplication helps.
                Err(_) => {
                    self.duplication = None;
                    self.common.lost.store(true, Ordering::Relaxed);
                    continue;
                }
            }
            if !self.have_clean {
                continue;
            }
            let Some(clean) = &self.clean else { continue };
            for entry in self.common.watchers.lock().unwrap().iter_mut() {
                let new = std::mem::take(&mut entry.new);
                let pending = entry.watcher.0.pending();
                if desktop || pointer || new || pending {
                    let view = View {
                        clean: &clean.texture,
                        area: self.area,
                        presented_at: self.presented_at,
                        desktop: desktop || new || pending,
                    };
                    entry.watcher.0.changed(&view, &mut self.painter);
                }
            }
        }
    }

    /// Whether any watcher wants a picture of a change it let go by.
    fn pending(&self) -> bool {
        self.have_clean
            && self
                .common
                .watchers
                .lock()
                .unwrap()
                .iter()
                .any(|entry| entry.watcher.0.pending())
    }

    /// Makes the duplication again. Some(true) made, Some(false) not yet (the secure
    /// desktop is up, say), None: the monitor is not there.
    fn again(&mut self) -> Option<bool> {
        let name = self.name;
        let (output, desc) = output(self.gear.luid, |d| d.DeviceName == name).ok()??;
        let Ok(duplication) = (unsafe { output.DuplicateOutput(&self.gear.device) }) else {
            return Some(false);
        };
        self.duplication = Some(duplication);
        self.turn = turn(desc.Rotation);
        self.area = desc.DesktopCoordinates;
        // Its first frame is the whole desktop.
        self.have_clean = false;
        Some(true)
    }

    /// Copies the desktop Windows sent, if it sent one, into our own texture, turned the
    /// way the monitor shows it. True if it did.
    fn take(
        &mut self,
        info: &DXGI_OUTDUPL_FRAME_INFO,
        resource: Option<&IDXGIResource>,
    ) -> Result<bool> {
        let Some(resource) = resource else {
            return Ok(false);
        };
        if info.LastPresentTime == 0 {
            return Ok(false);
        }
        let desktop: ID3D11Texture2D = resource.cast()?;
        let size = (
            (self.area.right - self.area.left).max(1) as u32,
            (self.area.bottom - self.area.top).max(1) as u32,
        );
        // The desktop comes as the monitor's panel has it: on its side for a monitor that
        // is turned.
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { desktop.GetDesc(&mut desc) };
        let sideways = matches!(self.turn, Turn::Quarter | Turn::ThreeQuarters);
        let expected = if sideways { (size.1, size.0) } else { size };
        if (desc.Width, desc.Height) != expected {
            // The mode is changing: the duplication is about to be lost.
            return Ok(false);
        }
        if self.clean.as_ref().is_none_or(|c| c.size != size) {
            let (texture, view, _) = target(&self.gear.device, size)?;
            self.clean = Some(Clean {
                texture,
                view,
                size,
            });
            self.have_clean = false;
        }
        let clean = self.clean.as_ref().expect("made above");
        let (turn, device) = (self.turn, self.gear.device.clone());
        self.painter.locked(|painter| -> Result<()> {
            unsafe {
                if turn == Turn::None {
                    painter.context().CopyResource(&clean.texture, &desktop);
                } else {
                    let mut read: Option<ID3D11ShaderResourceView> = None;
                    device.CreateShaderResourceView(&desktop, None, Some(&mut read))?;
                    let read = read.context("no shader resource view")?;
                    painter.turned(&clean.view, size, &read, turn);
                }
            }
            Ok(())
        })?;
        self.have_clean = true;
        self.presented_at =
            (info.LastPresentTime as i128 * TICKS_PER_SEC as i128 / self.frequency as i128) as i64;
        Ok(true)
    }
}
