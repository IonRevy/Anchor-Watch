use anyhow::{Context, Result};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Wdk::Graphics::Direct3D::{
    D3DKMT_ADAPTERTYPE, D3DKMT_CLOSEADAPTER, D3DKMT_OPENADAPTERFROMLUID, D3DKMT_QUERYADAPTERINFO,
    D3DKMT_SCHEDULINGPRIORITYCLASS, D3DKMT_SCHEDULINGPRIORITYCLASS_ABOVE_NORMAL,
    D3DKMT_SCHEDULINGPRIORITYCLASS_BELOW_NORMAL, D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH,
    D3DKMT_SCHEDULINGPRIORITYCLASS_IDLE, D3DKMT_SCHEDULINGPRIORITYCLASS_NORMAL,
    D3DKMT_SCHEDULINGPRIORITYCLASS_REALTIME, D3DKMTCloseAdapter,
    D3DKMTGetProcessSchedulingPriorityClass, D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo,
    D3DKMTSetProcessSchedulingPriorityClass, KMTQAITYPE_ADAPTERTYPE,
};
use windows::Win32::Foundation::{HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_QUERY_DESC,
    D3D11_QUERY_EVENT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
    ID3D11Multithread,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
    DXGI_GPU_PREFERENCE_MINIMUM_POWER, IDXGIAdapter, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1,
    IDXGIFactory6,
};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11DeviceFromDXGIDevice;
use windows::core::Interface;

/// GPU scheduling priority for our capture and conversion work. At normal priority a
/// running game quadruples encode latency (measured); realtime fixes it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GpuPriority {
    Off,
    High,
    /// Falls back to high where Windows refuses realtime.
    Realtime,
}

/// One D3D11 device shared by capture, color conversion and the encoder, so frames
/// stay in GPU memory from capture to compressed output.
pub struct Gpu {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    /// The same device wrapped for the WinRT capture API.
    pub winrt_device: IDirect3DDevice,
    pub adapter_name: String,
    /// Used to pick an encoder that runs on this same adapter.
    pub adapter_luid: LUID,
    /// What GPU scheduling priority we ended up with.
    pub priority: String,
}

/// PCI vendor IDs of the graphics card makers with H.264 encoders.
pub const VENDOR_NVIDIA: u32 = 0x10DE;
pub const VENDOR_AMD: u32 = 0x1002;
pub const VENDOR_INTEL: u32 = 0x8086;

/// Who made a graphics card.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Vendor {
    Nvidia,
    Amd,
    Intel,
    Other,
}

impl Vendor {
    pub fn from_pci_id(id: u32) -> Self {
        match id {
            VENDOR_NVIDIA => Vendor::Nvidia,
            VENDOR_AMD => Vendor::Amd,
            VENDOR_INTEL => Vendor::Intel,
            _ => Vendor::Other,
        }
    }

    /// "nvidia", "amd", "intel" or "other".
    pub fn as_str(self) -> &'static str {
        match self {
            Vendor::Nvidia => "nvidia",
            Vendor::Amd => "amd",
            Vendor::Intel => "intel",
            Vendor::Other => "other",
        }
    }
}

/// A graphics card, as Windows lists it.
#[derive(Clone, Debug)]
pub struct Adapter {
    pub name: String,
    /// Identifies the card until the PC restarts.
    pub luid: LUID,
    /// PCI vendor ID (`VENDOR_NVIDIA`...).
    pub vendor_id: u32,
    /// The card `Gpu::new` uses: the first Windows lists.
    pub default: bool,
}

impl Adapter {
    pub fn vendor(&self) -> Vendor {
        Vendor::from_pci_id(self.vendor_id)
    }
}

/// The graphics cards, the default one first. Windows' software renderer is left out (it
/// has no video engine), and so are virtual displays, which show up as a second copy of
/// the card that draws them.
pub fn adapters() -> Result<Vec<Adapter>> {
    Ok(dxgi_adapters()?
        .into_iter()
        .filter_map(|(adapter, index)| {
            let desc = unsafe { adapter.GetDesc1() }.ok()?;
            Some(Adapter {
                name: wide_name(&desc.Description),
                luid: desc.AdapterLuid,
                vendor_id: desc.VendorId,
                default: index == 0,
            })
        })
        .collect())
}

/// The cards Windows gives a program that asks to save power and one that asks for
/// performance, by name: what its graphics preference for a program chooses between.
/// None where Windows does not say (before Windows 10 1803).
pub fn cards_by_preference() -> (Option<String>, Option<String>) {
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory6>() }) else {
        return (None, None);
    };
    let first = |preference| {
        (0..)
            .map_while(|i| unsafe { factory.EnumAdapterByGpuPreference::<IDXGIAdapter1>(i, preference) }.ok())
            .find_map(|adapter| {
                let desc = unsafe { adapter.GetDesc1() }.ok()?;
                let software = desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0;
                (!software && renders(desc.AdapterLuid)).then(|| wide_name(&desc.Description))
            })
    };
    (first(DXGI_GPU_PREFERENCE_MINIMUM_POWER), first(DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE))
}

/// A LUID as 16 hex digits, the way the app saves a chosen card.
pub fn luid_hex(luid: LUID) -> String {
    format!("{:08x}{:08x}", luid.HighPart as u32, luid.LowPart)
}

/// The LUID `luid_hex` wrote.
pub fn parse_luid(hex: &str) -> Option<LUID> {
    if hex.len() != 16 || !hex.is_ascii() {
        return None;
    }
    let high = u32::from_str_radix(&hex[..8], 16).ok()?;
    let low = u32::from_str_radix(&hex[8..], 16).ok()?;
    Some(LUID {
        LowPart: low,
        HighPart: high as i32,
    })
}

/// Hardware adapters with their place in Windows' list (0 is the default).
fn dxgi_adapters() -> Result<Vec<(IDXGIAdapter1, u32)>> {
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.context("could not list the graphics cards")?;
    let mut found = Vec::new();
    // EnumAdapters1 fails with DXGI_ERROR_NOT_FOUND past the last one.
    for index in 0.. {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
            break;
        };
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        let software = desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0;
        if !software && renders(desc.AdapterLuid) {
            found.push((adapter, index));
        }
    }
    Ok(found)
}

/// Whether Windows' kernel says the adapter renders. An indirect display (a virtual monitor
/// for game streaming, such as the SudoMaker one on the test PC) is listed by DXGI under
/// the name of the card that draws it, with its own LUID but no rendering of its own.
/// If the kernel cannot be asked, the adapter counts.
fn renders(luid: LUID) -> bool {
    const RENDER_SUPPORTED: u32 = 1 << 0;
    const INDIRECT_DISPLAY_DEVICE: u32 = 1 << 6;
    unsafe {
        let mut open = D3DKMT_OPENADAPTERFROMLUID {
            AdapterLuid: luid,
            hAdapter: 0,
        };
        if D3DKMTOpenAdapterFromLuid(&mut open).is_err() {
            return true;
        }
        let mut kind = D3DKMT_ADAPTERTYPE::default();
        let mut query = D3DKMT_QUERYADAPTERINFO {
            hAdapter: open.hAdapter,
            Type: KMTQAITYPE_ADAPTERTYPE,
            pPrivateDriverData: (&mut kind as *mut D3DKMT_ADAPTERTYPE).cast(),
            PrivateDriverDataSize: size_of::<D3DKMT_ADAPTERTYPE>() as u32,
        };
        let status = D3DKMTQueryAdapterInfo(&mut query);
        let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
            hAdapter: open.hAdapter,
        });
        if status.is_err() {
            return true;
        }
        let bits = kind.Anonymous.Value;
        bits & RENDER_SUPPORTED != 0 && bits & INDIRECT_DISPLAY_DEVICE == 0
    }
}

fn wide_name(text: &[u16]) -> String {
    let len = text.iter().position(|&c| c == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..len])
}

impl Gpu {
    /// A raised `priority` asks Windows to schedule our GPU work ahead of other processes,
    /// so capture and conversion are not stuck behind a game's frames.
    pub fn new(priority: GpuPriority) -> Result<Self> {
        Self::create(None, priority)
    }

    /// The device on one graphics card, e.g. the one whose encoder was chosen. Screen
    /// capture still works from any monitor: Windows copies frames across cards.
    pub fn on_adapter(luid: LUID, priority: GpuPriority) -> Result<Self> {
        let adapter = dxgi_adapters()?
            .into_iter()
            .map(|(adapter, _)| adapter)
            .find(|a| unsafe { a.GetDesc1() }.is_ok_and(|d| d.AdapterLuid == luid))
            .with_context(|| format!("graphics card {} is not there", luid_hex(luid)))?;
        Self::create(Some(adapter.cast()?), priority)
    }

    /// `adapter` None is Windows' default card.
    fn create(adapter: Option<IDXGIAdapter>, priority: GpuPriority) -> Result<Self> {
        let mut device = None;
        let mut context = None;
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
        unsafe {
            match &adapter {
                // A given adapter needs the unknown driver type.
                Some(adapter) => D3D11CreateDevice(
                    adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    flags,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                ),
                None => D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    flags,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                ),
            }
        }
        .context("could not create a hardware D3D11 device")?;
        let device: ID3D11Device = device.context("D3D11 returned no device")?;
        let context: ID3D11DeviceContext = context.context("D3D11 returned no device context")?;

        // The encoder MFT uses this device from its own threads.
        let multithread: ID3D11Multithread = device.cast()?;
        unsafe {
            let _ = multithread.SetMultithreadProtected(true);
        }

        let dxgi: IDXGIDevice = device.cast()?;
        let desc = unsafe { dxgi.GetAdapter()?.GetDesc()? };
        let adapter_name = wide_name(&desc.Description);

        let winrt_device: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;

        let priority = apply_gpu_priority(&dxgi, priority);

        Ok(Self {
            device,
            context,
            winrt_device,
            adapter_name,
            adapter_luid: desc.AdapterLuid,
            priority,
        })
    }

    /// Submits all queued GPU work and waits (up to `timeout`) until the GPU has finished
    /// it. Call before releasing resources that queued copies may still read.
    pub fn wait_idle(&self, timeout: std::time::Duration) {
        unsafe {
            let desc = D3D11_QUERY_DESC {
                Query: D3D11_QUERY_EVENT,
                MiscFlags: 0,
            };
            let mut query = None;
            if self.device.CreateQuery(&desc, Some(&mut query)).is_err() {
                return;
            }
            let Some(query) = query else { return };
            self.context.End(&query);
            self.context.Flush();
            let deadline = std::time::Instant::now() + timeout;
            // The event query reports TRUE once the GPU has passed it.
            let mut done = 0u32;
            while std::time::Instant::now() < deadline {
                let _ = self.context.GetData(
                    &query,
                    Some(&mut done as *mut u32 as *mut _),
                    size_of::<u32>() as u32,
                    0,
                );
                if done != 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }
}

/// Same approach OBS uses. Returns a description of what Windows actually applied,
/// read back after setting, because a request can succeed but be clamped.
fn apply_gpu_priority(dxgi: &IDXGIDevice, wanted: GpuPriority) -> String {
    let process = unsafe { GetCurrentProcess() };
    let classes: &[D3DKMT_SCHEDULINGPRIORITYCLASS] = match wanted {
        GpuPriority::Off => &[],
        GpuPriority::High => &[D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH],
        GpuPriority::Realtime => &[
            D3DKMT_SCHEDULINGPRIORITYCLASS_REALTIME,
            D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH,
        ],
    };
    for class in classes {
        if unsafe { D3DKMTSetProcessSchedulingPriorityClass(process, *class) }.0 >= 0 {
            break;
        }
    }
    let thread = match wanted {
        GpuPriority::Off => "0",
        _ => match unsafe { dxgi.SetGPUThreadPriority(7) } {
            Ok(()) => "+7",
            Err(_) => "0 (raise refused)",
        },
    };

    let mut actual = D3DKMT_SCHEDULINGPRIORITYCLASS(-1);
    unsafe {
        let _ = D3DKMTGetProcessSchedulingPriorityClass(process, &mut actual);
    }
    let class = match actual {
        D3DKMT_SCHEDULINGPRIORITYCLASS_IDLE => "idle",
        D3DKMT_SCHEDULINGPRIORITYCLASS_BELOW_NORMAL => "below normal",
        D3DKMT_SCHEDULINGPRIORITYCLASS_NORMAL => "normal",
        D3DKMT_SCHEDULINGPRIORITYCLASS_ABOVE_NORMAL => "above normal",
        D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH => "high",
        D3DKMT_SCHEDULINGPRIORITYCLASS_REALTIME => "realtime",
        _ => "unknown",
    };
    format!("class {class}, thread {thread}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_card_comes_first_and_a_device_can_be_made_on_each() {
        let cards = adapters().unwrap();
        assert!(!cards.is_empty(), "no graphics card");
        assert!(cards[0].default);
        assert_eq!(cards.iter().filter(|c| c.default).count(), 1);
        let default = Gpu::new(GpuPriority::Off).unwrap();
        assert_eq!(cards[0].luid, default.adapter_luid);
        assert_eq!(cards[0].name, default.adapter_name);
        for card in &cards {
            eprintln!(
                "{} ({}, {})",
                card.name,
                card.vendor().as_str(),
                luid_hex(card.luid)
            );
            let gpu = Gpu::on_adapter(card.luid, GpuPriority::Off).unwrap();
            assert_eq!(gpu.adapter_luid, card.luid);
            assert_eq!(gpu.adapter_name, card.name);
        }
    }

    #[test]
    fn luids_go_to_hex_and_back() {
        let luid = LUID {
            LowPart: 0x0001_2f3a,
            HighPart: -2,
        };
        let hex = luid_hex(luid);
        assert_eq!(hex, "fffffffe00012f3a");
        assert_eq!(parse_luid(&hex), Some(luid));
        assert_eq!(parse_luid("12"), None);
        assert_eq!(parse_luid("zzzzzzzzzzzzzzzz"), None);
    }

    #[test]
    fn vendors_by_pci_id() {
        assert_eq!(Vendor::from_pci_id(0x10DE), Vendor::Nvidia);
        assert_eq!(Vendor::from_pci_id(0x1002).as_str(), "amd");
        assert_eq!(Vendor::from_pci_id(0x8086).as_str(), "intel");
        assert_eq!(Vendor::from_pci_id(0x1414), Vendor::Other);
    }
}
