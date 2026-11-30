//! A video decoder that is a plugin's program (`aw_plugin::decoder`): a process of its
//! own that decodes a stream the app has no decoder for (HEVC) into pictures on the
//! graphics card. It lives beside the program encoder because it shares everything with
//! it but the direction: the pictures lent, their locks, the program's start.
//!
//! The app lends a few NV12 pictures that can be shared, each with a lock. The program
//! puts each decoded picture in the next one in turn and says which; whoever asked for
//! the decoding is then handed that picture with its lock held, to copy or draw from.

use anyhow::{Context, Result, bail};
use aw_plugin::decoder::{Program, Wanted};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX, D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{DXGI_SHARED_RESOURCE_READ, DXGI_SHARED_RESOURCE_WRITE, IDXGIKeyedMutex, IDXGIResource1};
use windows::core::{Interface, PCWSTR};

use crate::h264::EncoderDevice;
use crate::program::ProgramSpec;

/// How many pictures are lent. One is being read here while the program fills the next;
/// the others are room for a decoder that hands out two at once.
const SLOTS: usize = 4;
/// How long a slot's lock is waited for: the program holds it for one copy.
const LOCK_MS: u32 = 500;
/// The lock was not had in time (`WAIT_TIMEOUT`), which Windows does not count as failing.
const WAIT_TIMEOUT: i32 = 0x102;

struct Slot {
    picture: ID3D11Texture2D,
    lock: IDXGIKeyedMutex,
    /// The handle the program's copy was made from.
    handle: HANDLE,
}

impl Drop for Slot {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

pub struct ProgramDecoder {
    pub name: String,
    // Dropped first: the program is told to finish before its pictures go.
    program: Program,
    slots: Vec<Slot>,
    pub width: u32,
    pub height: u32,
}

impl ProgramDecoder {
    /// Starts the program, lends it pictures of `width` by `height` on `gpu`'s device
    /// and opens a `codec` stream of that size. An error is why this card and stream are
    /// not for it (its own words when it refused).
    pub fn new(gpu: &EncoderDevice, spec: &ProgramSpec, codec: &str, width: u32, height: u32) -> Result<Self> {
        if width % 2 != 0 || height % 2 != 0 || width == 0 || height == 0 {
            bail!("{width}x{height} is not a size NV12 pictures have");
        }
        let adapter = format!("0x{:08x}{:08x}", gpu.adapter_luid.HighPart as u32, gpu.adapter_luid.LowPart);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: (D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0 | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0) as u32,
        };
        let mut slots = Vec::with_capacity(SLOTS);
        for _ in 0..SLOTS {
            unsafe {
                let mut picture = None;
                gpu.device.CreateTexture2D(&desc, None, Some(&mut picture)).context("could not make a picture to share with the decoder program")?;
                let picture: ID3D11Texture2D = picture.context("no picture to share")?;
                let lock: IDXGIKeyedMutex = picture.cast().context("a shared picture has no lock")?;
                let handle = picture
                    .cast::<IDXGIResource1>()?
                    .CreateSharedHandle(None, DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0, PCWSTR::null())
                    .context("a picture could not be shared")?;
                slots.push(Slot { picture, lock, handle });
            }
        }
        let log = spec.log.clone();
        let mut program = Program::start(&spec.program, &spec.folder, &adapter, &spec.settings, move |line| log(line))?;
        let handles: Vec<u64> = slots.iter().map(|s| s.handle.0 as usize as u64).collect();
        program.open(&Wanted { codec: codec.into(), adapter, width, height, priority: spec.priority.into() }, &handles)?;
        Ok(Self { name: spec.name.clone(), program, slots, width, height })
    }

    /// Decodes one encoded picture (`data`, Annex B). Each picture that comes out is
    /// handed to `take` with its time, its lock held for as long as `take` runs: it is to
    /// be copied or drawn from there, not kept. Gives how many came out. An error is the
    /// end of the stream.
    pub fn decode(&mut self, data: &[u8], time: i64, mut take: impl FnMut(&ID3D11Texture2D, i64) -> Result<()>) -> Result<usize> {
        let decoded = self.program.decode(data, time).with_context(|| format!("{} stopped", self.name))?;
        for one in &decoded {
            let slot = self.slots.get(one.slot as usize).with_context(|| format!("{} named a picture it was not lent", self.name))?;
            unsafe {
                // The call as it is, not the wrapper: a wait that ran out is not a
                // failure to Windows, and the wrapper would call it done.
                let acquire = Interface::vtable(&slot.lock).AcquireSync;
                let had = acquire(Interface::as_raw(&slot.lock), 0, LOCK_MS);
                if had.0 == WAIT_TIMEOUT {
                    bail!("{} kept a picture locked", self.name);
                }
                had.ok().context("a shared picture could not be locked")?;
                let taken = take(&slot.picture, one.time);
                let _ = slot.lock.ReleaseSync(0);
                taken?;
            }
        }
        Ok(decoded.len())
    }
}
