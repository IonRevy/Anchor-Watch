//! A whole monitor captured with AMD Direct Capture: a component of AMD's Advanced Media
//! Framework (AMF) that the Radeon driver ships. It draws no outline and needs no copy of
//! ours: each picture is a Direct3D 11 texture on our own device.
//!
//! The runtime (`amfrt64.dll`) is loaded when it is first wanted, never linked: a PC
//! without an AMD card, or with a driver too old for Direct Capture, simply goes another
//! way. The interfaces used here are AMF's C ones, laid out exactly as AMF's public
//! headers declare them (`amf/public/include`, MIT licensed, AMF 1.5.3): only the slots
//! called are named, the others are kept as padding so every offset matches.
//!
//! A thread of its own asks the component for pictures and keeps the newest, handing
//! older ones back unread, as Windows Graphics Capture does (`wgc`).
//!
//! Not yet run on an AMD card: the test PC has an NVIDIA one.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use windows::Win32::Graphics::Direct3D11::{D3D11_TEXTURE2D_DESC, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{Interface, s, w};

use super::{Frame, Held};
use crate::gpu::{self, Gpu, Vendor};

// ---------------------------------------------------------------------------------
// AMF's C interface (core/Result.h, Platform.h, Variant.h, Factory.h, Context.h,
// Component.h, Data.h, Surface.h, Plane.h, components/DisplayCapture.h)

type AmfResult = i32;
const AMF_OK: AmfResult = 0;
const AMF_EOF: AmfResult = 23;
const AMF_REPEAT: AmfResult = 24;

/// `AMF_DX11_0` (`AMF_DX_VERSION`).
const AMF_DX11_0: i32 = 110;
/// `AMF_SURFACE_UNKNOWN`, `AMF_SURFACE_BGRA` and `AMF_SURFACE_RGBA` (`AMF_SURFACE_FORMAT`).
const AMF_SURFACE_UNKNOWN: i32 = 0;
const AMF_SURFACE_BGRA: i64 = 3;
const AMF_SURFACE_RGBA: i64 = 5;
/// `AMF_DISPLAYCAPTURE_MODE_KEEP_FRAMERATE`: the component keeps the frame rate set.
const MODE_KEEP_FRAMERATE: i64 = 0;

/// The oldest runtime with Direct Capture (`AMFDisplayCapture`), and the headers' own.
const AMF_MIN_VERSION: u64 = version(1, 4, 24, 0);
const AMF_HEADERS_VERSION: u64 = version(1, 5, 3, 0);

const fn version(major: u64, minor: u64, release: u64, build: u64) -> u64 {
    (major << 48) | (minor << 32) | (release << 16) | build
}

/// `AMF_VARIANT_TYPE`.
const AMF_VARIANT_BOOL: i32 = 1;
const AMF_VARIANT_INT64: i32 = 2;
const AMF_VARIANT_RATE: i32 = 7;

/// `AMFVariantStruct`: the type, then a union whose largest member is four floats.
#[repr(C)]
#[derive(Clone, Copy)]
struct Variant {
    kind: i32,
    value: VariantValue,
}

#[repr(C)]
#[derive(Clone, Copy)]
union VariantValue {
    boolean: u8,
    int64: i64,
    rate: [u32; 2],
    largest: [f32; 4],
}

impl Variant {
    fn boolean(on: bool) -> Self {
        let mut value = VariantValue { largest: [0.0; 4] };
        value.boolean = on as u8;
        Self {
            kind: AMF_VARIANT_BOOL,
            value,
        }
    }

    fn int64(v: i64) -> Self {
        let mut value = VariantValue { largest: [0.0; 4] };
        value.int64 = v;
        Self {
            kind: AMF_VARIANT_INT64,
            value,
        }
    }

    fn rate(num: u32, den: u32) -> Self {
        let mut value = VariantValue { largest: [0.0; 4] };
        value.rate = [num, den];
        Self {
            kind: AMF_VARIANT_RATE,
            value,
        }
    }

    fn empty() -> Self {
        Self {
            kind: 0,
            value: VariantValue { largest: [0.0; 4] },
        }
    }
}

/// `AMFGuid`, laid out as a Windows GUID.
type AmfGuid = windows::core::GUID;

/// `IID_AMFSurface`.
const IID_AMF_SURFACE: AmfGuid = AmfGuid::from_values(
    0x3075dbe3,
    0x8718,
    0x4cfa,
    [0x86, 0xfb, 0x21, 0x14, 0xc0, 0xa5, 0xa4, 0x51],
);

type Slot = *const c_void;

/// Every AMF object starts with a pointer to its table of functions.
#[repr(C)]
struct Object<V> {
    vtbl: *const V,
}

/// `AMFFactoryVtbl`: not reference counted.
#[repr(C)]
struct FactoryVtbl {
    create_context: unsafe extern "system" fn(*mut Object<FactoryVtbl>, *mut *mut Object<ContextVtbl>) -> AmfResult,
    create_component: unsafe extern "system" fn(
        *mut Object<FactoryVtbl>,
        *mut Object<ContextVtbl>,
        *const u16,
        *mut *mut Object<ComponentVtbl>,
    ) -> AmfResult,
    _rest: [Slot; 5],
}

/// The slots every AMF interface starts with (`AMFInterface`, then
/// `AMFPropertyStorage`), as far as they are used.
#[repr(C)]
struct Head<T> {
    acquire: unsafe extern "system" fn(*mut T) -> i32,
    release: unsafe extern "system" fn(*mut T) -> i32,
    query_interface: unsafe extern "system" fn(*mut T, *const AmfGuid, *mut *mut c_void) -> AmfResult,
}

/// `AMFContextVtbl`, up to `InitDX11`.
#[repr(C)]
struct ContextVtbl {
    head: Head<Object<ContextVtbl>>,
    /// SetProperty .. RemoveObserver (10 slots).
    _storage: [Slot; 10],
    terminate: unsafe extern "system" fn(*mut Object<ContextVtbl>) -> AmfResult,
    /// InitDX9, GetDX9Device, LockDX9, UnlockDX9.
    _dx9: [Slot; 4],
    init_dx11: unsafe extern "system" fn(*mut Object<ContextVtbl>, *mut c_void, i32) -> AmfResult,
}

/// `AMFComponentVtbl`, up to `QueryOutput` (Windows order of the property info slots).
#[repr(C)]
struct ComponentVtbl {
    head: Head<Object<ComponentVtbl>>,
    set_property: unsafe extern "system" fn(*mut Object<ComponentVtbl>, *const u16, Variant) -> AmfResult,
    get_property: unsafe extern "system" fn(*mut Object<ComponentVtbl>, *const u16, *mut Variant) -> AmfResult,
    /// HasProperty .. RemoveObserver, GetPropertiesInfoCount, GetPropertyInfo,
    /// GetPropertyInfoAt, ValidateProperty (12 slots).
    _storage: [Slot; 12],
    init: unsafe extern "system" fn(*mut Object<ComponentVtbl>, i32, i32, i32) -> AmfResult,
    _reinit: Slot,
    terminate: unsafe extern "system" fn(*mut Object<ComponentVtbl>) -> AmfResult,
    /// Drain, Flush, SubmitInput.
    _input: [Slot; 3],
    query_output: unsafe extern "system" fn(*mut Object<ComponentVtbl>, *mut *mut Object<DataVtbl>) -> AmfResult,
}

/// `AMFDataVtbl`: only what every interface has.
#[repr(C)]
struct DataVtbl {
    head: Head<Object<DataVtbl>>,
}

/// `AMFSurfaceVtbl`, up to `GetPlaneAt`.
#[repr(C)]
struct SurfaceVtbl {
    head: Head<Object<SurfaceVtbl>>,
    /// SetProperty .. RemoveObserver (10), GetMemoryType .. GetDuration (10),
    /// GetFormat, GetPlanesCount.
    _before: [Slot; 22],
    get_plane_at: unsafe extern "system" fn(*mut Object<SurfaceVtbl>, usize) -> *mut Object<PlaneVtbl>,
}

/// `AMFPlaneVtbl`, up to `GetHeight`.
#[repr(C)]
struct PlaneVtbl {
    head: Head<Object<PlaneVtbl>>,
    _get_type: Slot,
    get_native: unsafe extern "system" fn(*mut Object<PlaneVtbl>) -> *mut c_void,
    /// GetPixelSizeInBytes, GetOffsetX, GetOffsetY.
    _before: [Slot; 3],
    get_width: unsafe extern "system" fn(*mut Object<PlaneVtbl>) -> i32,
    get_height: unsafe extern "system" fn(*mut Object<PlaneVtbl>) -> i32,
}

type AmfInit = unsafe extern "C" fn(u64, *mut *mut Object<FactoryVtbl>) -> AmfResult;
type AmfQueryVersion = unsafe extern "C" fn(*mut u64) -> AmfResult;

/// The runtime's factory, made once and kept for as long as the app runs.
struct Runtime {
    factory: *mut Object<FactoryVtbl>,
}

unsafe impl Send for Runtime {}
unsafe impl Sync for Runtime {}

/// AMF's runtime, if this PC has one new enough for Direct Capture.
fn runtime() -> Option<&'static Runtime> {
    static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| unsafe {
            // The driver puts it in System32; nowhere else is looked in.
            let module = LoadLibraryExW(w!("amfrt64.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let query: AmfQueryVersion =
                std::mem::transmute(GetProcAddress(module, s!("AMFQueryVersion"))?);
            let init: AmfInit = std::mem::transmute(GetProcAddress(module, s!("AMFInit"))?);
            let mut found = 0u64;
            if query(&mut found) != AMF_OK || found < AMF_MIN_VERSION {
                return None;
            }
            let mut factory = null_mut();
            if init(found.min(AMF_HEADERS_VERSION), &mut factory) != AMF_OK || factory.is_null() {
                return None;
            }
            Some(Runtime { factory })
        })
        .as_ref()
}

/// Whether a monitor shown by `gpu`'s card may be captured this way: an AMD card, with
/// AMF's runtime installed.
pub(super) fn possible(gpu: &Gpu) -> bool {
    let amd = gpu::adapters()
        .unwrap_or_default()
        .iter()
        .any(|a| a.luid == gpu.adapter_luid && a.vendor() == Vendor::Amd);
    amd && runtime().is_some()
}

// ---------------------------------------------------------------------------------
// Owned AMF objects

/// A surface the component handed out, held until dropped.
pub(super) struct Surface(*mut Object<SurfaceVtbl>);

unsafe impl Send for Surface {}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe { ((*(*self.0).vtbl).head.release)(self.0) };
    }
}

/// What the capture's thread and the capture share.
struct Shared {
    latest: Mutex<Option<Surface>>,
    stop: AtomicBool,
    closed: AtomicBool,
}

struct Pointers {
    context: *mut Object<ContextVtbl>,
    component: *mut Object<ComponentVtbl>,
}

unsafe impl Send for Pointers {}

pub(super) struct Direct {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<Pointers>>,
    pub size: (u32, u32),
}

impl Direct {
    /// Starts capturing `monitor`, which must be shown by `gpu`'s card.
    pub fn start(gpu: &Gpu, monitor: HMONITOR, fps: u32, arrived: Sender<()>) -> Result<Self> {
        let runtime = runtime().context("AMD's media runtime is not installed")?;
        let (index, size) = output_index(gpu, monitor)?;
        let pointers = unsafe { open(runtime, gpu, index, fps) }?;
        let shared = Arc::new(Shared {
            latest: Mutex::new(None),
            stop: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        });
        let thread = {
            let shared = shared.clone();
            thread::Builder::new()
                .name("amd capture".into())
                .spawn(move || {
                    let pointers = pointers;
                    unsafe { pump(&pointers, &shared, &arrived) };
                    pointers
                })
                .context("could not start the AMD capture thread")?
        };
        Ok(Self {
            shared,
            thread: Some(thread),
            size,
        })
    }

    pub fn closed(&self) -> bool {
        self.shared.closed.load(Ordering::Relaxed)
    }

    /// The newest picture since the last one taken.
    pub fn newest(&mut self) -> Result<Option<Frame>> {
        let Some(surface) = self.shared.latest.lock().unwrap().take() else {
            return Ok(None);
        };
        unsafe {
            let plane = ((*(*surface.0).vtbl).get_plane_at)(surface.0, 0);
            if plane.is_null() {
                return Ok(None);
            }
            let native = ((*(*plane).vtbl).get_native)(plane);
            let width = ((*(*plane).vtbl).get_width)(plane).max(1) as u32;
            let height = ((*(*plane).vtbl).get_height)(plane).max(1) as u32;
            // The plane lends the texture: it is ours only while the surface is held,
            // and the reference taken here keeps it alive besides.
            let Some(texture) = ID3D11Texture2D::from_raw_borrowed(&native).cloned() else {
                return Ok(None);
            };
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut desc);
            Ok(Some(Frame {
                texture,
                content_width: width.min(desc.Width),
                content_height: height.min(desc.Height),
                held: Held::Amd(surface),
            }))
        }
    }

    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take()
            && let Ok(pointers) = thread.join()
        {
            self.shared.latest.lock().unwrap().take();
            unsafe { close(&pointers) };
        }
    }
}

impl Drop for Direct {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The monitor's place among its card's outputs, as Direct Capture numbers them, and
/// its size.
fn output_index(gpu: &Gpu, monitor: HMONITOR) -> Result<(i64, (u32, u32))> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        for a in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(a) else {
                break;
            };
            if !adapter
                .GetDesc1()
                .is_ok_and(|d| d.AdapterLuid == gpu.adapter_luid)
            {
                continue;
            }
            for o in 0.. {
                let Ok(output) = adapter.EnumOutputs(o) else {
                    break;
                };
                let Ok(desc) = output.GetDesc() else {
                    continue;
                };
                if desc.Monitor == monitor {
                    let r = desc.DesktopCoordinates;
                    let size = (
                        (r.right - r.left).max(1) as u32,
                        (r.bottom - r.top).max(1) as u32,
                    );
                    return Ok((o as i64, size));
                }
            }
        }
    }
    bail!("the monitor is not on the graphics card the picture is made on")
}

/// Makes the context on our device and the capture component for output `index`.
unsafe fn open(runtime: &Runtime, gpu: &Gpu, index: i64, fps: u32) -> Result<Pointers> {
    unsafe {
        let factory = runtime.factory;
        let mut context = null_mut();
        if ((*(*factory).vtbl).create_context)(factory, &mut context) != AMF_OK || context.is_null() {
            bail!("AMD's media runtime would not make a context");
        }
        let failed = |what: &str, context: *mut Object<ContextVtbl>| {
            ((*(*context).vtbl).terminate)(context);
            ((*(*context).vtbl).head.release)(context);
            anyhow::anyhow!("AMD Direct Capture: {what}")
        };
        if ((*(*context).vtbl).init_dx11)(context, gpu.device.as_raw(), AMF_DX11_0) != AMF_OK {
            return Err(failed("the context would not take our Direct3D 11 device", context));
        }
        let mut component = null_mut();
        let made = ((*(*factory).vtbl).create_component)(
            factory,
            context,
            w!("AMFDisplayCapture").as_ptr(),
            &mut component,
        );
        if made != AMF_OK || component.is_null() {
            return Err(failed("this driver has no Direct Capture", context));
        }
        let set = |name: windows::core::PCWSTR, value: Variant| {
            ((*(*component).vtbl).set_property)(component, name.as_ptr(), value)
        };
        set(w!("MonitorIndex"), Variant::int64(index));
        set(w!("CaptureMode"), Variant::int64(MODE_KEEP_FRAMERATE));
        set(w!("FrameRate"), Variant::rate(fps.max(1), 1));
        // Older runtimes have no such switch: the pointer is then left out.
        set(w!("EmbedCursor"), Variant::boolean(true));
        let started = ((*(*component).vtbl).init)(component, AMF_SURFACE_UNKNOWN, 0, 0);
        let mut format = Variant::empty();
        let known = ((*(*component).vtbl).get_property)(component, w!("CurrentFormat").as_ptr(), &mut format);
        let pointers = Pointers { context, component };
        if started != AMF_OK {
            close(&pointers);
            bail!("AMD Direct Capture would not start on this monitor");
        }
        let bgra = known == AMF_OK
            && format.kind == AMF_VARIANT_INT64
            && matches!(format.value.int64, AMF_SURFACE_BGRA | AMF_SURFACE_RGBA);
        if !bgra {
            close(&pointers);
            bail!("AMD Direct Capture sends this monitor's pictures in a format we do not convert (HDR?)");
        }
        Ok(pointers)
    }
}

unsafe fn close(pointers: &Pointers) {
    unsafe {
        let Pointers { context, component } = *pointers;
        ((*(*component).vtbl).terminate)(component);
        ((*(*component).vtbl).head.release)(component);
        ((*(*context).vtbl).terminate)(context);
        ((*(*context).vtbl).head.release)(context);
    }
}

/// Asks for pictures until told to stop, keeping only the newest.
unsafe fn pump(pointers: &Pointers, shared: &Shared, arrived: &Sender<()>) {
    let component = pointers.component;
    while !shared.stop.load(Ordering::Relaxed) {
        let mut data = null_mut();
        let result = unsafe { ((*(*component).vtbl).query_output)(component, &mut data) };
        match result {
            AMF_OK if !data.is_null() => {
                let mut surface: *mut c_void = null_mut();
                unsafe {
                    let found =
                        ((*(*data).vtbl).head.query_interface)(data, &IID_AMF_SURFACE, &mut surface);
                    ((*(*data).vtbl).head.release)(data);
                    if found == AMF_OK && !surface.is_null() {
                        let surface = Surface(surface.cast());
                        // The one it replaces goes back unread.
                        drop(shared.latest.lock().unwrap().replace(surface));
                        let _ = arrived.send(());
                    }
                }
            }
            AMF_OK | AMF_REPEAT => thread::sleep(Duration::from_millis(1)),
            AMF_EOF => {
                shared.closed.store(true, Ordering::Relaxed);
                let _ = arrived.send(());
                return;
            }
            // Lost for now (a mode change, say): look again shortly.
            _ => thread::sleep(Duration::from_millis(50)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tables_have_amf_s_slot_offsets() {
        let slot = size_of::<Slot>();
        // AMFVariantStruct: an enum, then a union of at most 16 bytes on 8.
        assert_eq!(size_of::<Variant>(), 24);
        assert_eq!(std::mem::offset_of!(FactoryVtbl, create_component), slot);
        // AMFContextVtbl: InitDX11 is the 19th slot.
        assert_eq!(std::mem::offset_of!(ContextVtbl, terminate), 13 * slot);
        assert_eq!(std::mem::offset_of!(ContextVtbl, init_dx11), 18 * slot);
        // AMFComponentVtbl: Init is the 18th slot, Terminate the 20th, QueryOutput the 24th.
        assert_eq!(std::mem::offset_of!(ComponentVtbl, set_property), 3 * slot);
        assert_eq!(std::mem::offset_of!(ComponentVtbl, get_property), 4 * slot);
        assert_eq!(std::mem::offset_of!(ComponentVtbl, init), 17 * slot);
        assert_eq!(std::mem::offset_of!(ComponentVtbl, terminate), 19 * slot);
        assert_eq!(std::mem::offset_of!(ComponentVtbl, query_output), 23 * slot);
        // AMFSurfaceVtbl: GetPlaneAt is the 26th slot; AMFPlaneVtbl: GetNative the 5th.
        assert_eq!(std::mem::offset_of!(SurfaceVtbl, get_plane_at), 25 * slot);
        assert_eq!(std::mem::offset_of!(PlaneVtbl, get_native), 4 * slot);
        assert_eq!(std::mem::offset_of!(PlaneVtbl, get_width), 8 * slot);
        assert_eq!(std::mem::offset_of!(PlaneVtbl, get_height), 9 * slot);
    }

    #[test]
    fn versions_are_packed_as_amf_packs_them() {
        assert_eq!(AMF_MIN_VERSION, 0x0001_0004_0018_0000);
        assert_eq!(AMF_HEADERS_VERSION >> 48, 1);
    }
}
