//! An H.264 encoder that is a plugin's program (`aw_plugin::encoder`): a process of its
//! own that the pictures are lent to on the graphics card, driven like the other encoders.
//!
//! The pictures a pipeline hands in are its converter's, which another process cannot
//! open. So this keeps a few NV12 pictures that can be shared, each with a lock, and
//! copies the one handed in into the next free one (a copy on the card, of a few
//! megabytes). The program copies it out again under the same lock and says so by
//! handing back the encoded picture, which frees the slot.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use aw_plugin::encoder::{Program, Wanted};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX, D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{DXGI_SHARED_RESOURCE_READ, DXGI_SHARED_RESOURCE_WRITE, IDXGIKeyedMutex, IDXGIResource1};
use windows::core::{Interface, PCWSTR};

use crate::h264::{Codec, EncodedFrame, Encoder, EncoderConfig, EncoderDevice, EncoderEvent, H264Profile, RateControl};

/// How many pictures may be with the program at once. It encodes one at a time and takes
/// each out of its slot at once, so more than two are only in use when it falls behind.
const SLOTS: usize = 3;
/// How long a slot's lock is waited for: the program holds it for one copy.
const LOCK_MS: u32 = 200;
/// The lock was not had in time (`WAIT_TIMEOUT`), which Windows does not count as failing.
const WAIT_TIMEOUT: i32 = 0x102;

/// The program to run for a stream, and what it is told besides the stream itself.
#[derive(Clone)]
pub struct ProgramSpec {
    /// The name the encoder goes by (the plugin part's).
    pub name: String,
    pub program: PathBuf,
    /// The folder it runs in.
    pub folder: PathBuf,
    /// The plugin's own settings, by key.
    pub settings: BTreeMap<String, f32>,
    /// `off`, `high` or `realtime`: how the app's own work on the card is put ahead of
    /// other programs', for the program to do the same.
    pub priority: &'static str,
    /// Where each line the program logs goes.
    pub log: Arc<dyn Fn(&str) + Send + Sync>,
}

/// The encoder that takes over if the program stops mid-stream, made when it is needed
/// and told why (the program's own words, or that it stopped).
pub type Fallback = Box<dyn FnOnce(&str) -> Result<Encoder>>;

struct Slot {
    picture: ID3D11Texture2D,
    lock: IDXGIKeyedMutex,
    /// The handle the program's copy was made from.
    handle: HANDLE,
    /// The picture (by its number) the program has not handed back yet.
    with_program: Option<u64>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

pub struct ProgramEncoder {
    pub name: String,
    // Dropped first: the program is told to finish before its pictures go.
    program: Program,
    context: ID3D11DeviceContext,
    slots: Vec<Slot>,
    sent: u64,
    key_next: bool,
    draining: bool,
    drained: bool,
    /// What encodes in its place if it stops (`Encoder` sees to that); None: its
    /// stopping ends the stream.
    pub fallback: Option<Fallback>,
}

impl ProgramEncoder {
    /// Starts the program, lends it pictures on `gpu`'s device and opens the stream. An
    /// error is why this card and stream are not for it (its own words when it refused).
    pub fn new(gpu: &EncoderDevice, cfg: &EncoderConfig, spec: &ProgramSpec) -> Result<Self> {
        if cfg.width % 2 != 0 || cfg.height % 2 != 0 {
            bail!("{}x{} is not a size NV12 pictures have", cfg.width, cfg.height);
        }
        let adapter = format!("0x{:08x}{:08x}", gpu.adapter_luid.HighPart as u32, gpu.adapter_luid.LowPart);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: cfg.width,
            Height: cfg.height,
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
                gpu.device.CreateTexture2D(&desc, None, Some(&mut picture)).context("could not make a picture to share with the encoder program")?;
                let picture: ID3D11Texture2D = picture.context("no picture to share")?;
                let lock: IDXGIKeyedMutex = picture.cast().context("a shared picture has no lock")?;
                let handle = picture
                    .cast::<IDXGIResource1>()?
                    .CreateSharedHandle(None, DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0, PCWSTR::null())
                    .context("a picture could not be shared")?;
                slots.push(Slot { picture, lock, handle, with_program: None });
            }
        }
        let (rate, peak_kbps, quality) = match cfg.tuning.rate_control {
            RateControl::Cbr => ("constant", None, None),
            RateControl::Vbr { peak_kbps } => ("variable", Some(peak_kbps), None),
            RateControl::Quality { quality } => ("quality", None, Some(quality)),
        };
        let wanted = Wanted {
            codec: match cfg.tuning.codec {
                Codec::H264 => "h264",
                Codec::Hevc => "hevc",
            }
            .into(),
            adapter: adapter.clone(),
            width: cfg.width,
            height: cfg.height,
            fps: cfg.fps,
            kbps: cfg.bitrate_kbps,
            rate: rate.into(),
            peak_kbps,
            quality,
            speed: cfg.tuning.quality_vs_speed,
            least_delay: cfg.tuning.least_delay,
            two_pass: cfg.tuning.two_pass,
            references: cfg.tuning.max_references,
            profile: match (cfg.tuning.codec, cfg.profile) {
                (Codec::Hevc, _) => "main",
                (_, H264Profile::ConstrainedBaseline) => "baseline",
                (_, H264Profile::Main) => "main",
                (_, H264Profile::High) => "high",
            }
            .into(),
            keyframe_every: cfg.fps * cfg.keyframe_interval_s.max(1),
            priority: spec.priority.into(),
        };
        let log = spec.log.clone();
        let mut program = Program::start(&spec.program, &spec.folder, &adapter, &spec.settings, move |line| log(line))?;
        let handles: Vec<u64> = slots.iter().map(|s| s.handle.0 as usize as u64).collect();
        program.open(&wanted, &handles)?;
        let context = unsafe { gpu.device.GetImmediateContext() }.context("the device has no context")?;
        Ok(Self { name: spec.name.clone(), program, context, slots, sent: 0, key_next: false, draining: false, drained: false, fallback: None })
    }

    pub fn wants_input(&self) -> bool {
        !self.draining && self.slots.iter().any(|s| s.with_program.is_none())
    }

    pub fn force_keyframe(&mut self) -> bool {
        self.key_next = true;
        true
    }

    pub fn poll(&mut self) -> Result<Option<EncoderEvent>> {
        if let Some(picture) = self.program.take() {
            for slot in &mut self.slots {
                if slot.with_program == Some(picture.n) {
                    slot.with_program = None;
                }
            }
            return Ok(Some(EncoderEvent::Output(EncodedFrame { data: picture.data, sample_time: picture.time, keyframe: picture.key })));
        }
        if let Some(why) = self.program.failed() {
            return Err(anyhow!("{} stopped: {why}", self.name));
        }
        if self.draining && !self.drained && self.slots.iter().all(|s| s.with_program.is_none()) {
            self.drained = true;
            return Ok(Some(EncoderEvent::DrainComplete));
        }
        Ok(None)
    }

    /// Copies the picture into a free slot and tells the program. Only call when
    /// `wants_input` is true.
    pub fn submit(&mut self, nv12: &ID3D11Texture2D, sample_time: i64, _duration: i64) -> Result<()> {
        let index = self.slots.iter().position(|s| s.with_program.is_none()).context("the encoder program has every picture")?;
        let slot = &mut self.slots[index];
        unsafe {
            // The call as it is, not the wrapper: a wait that ran out is not a failure to
            // Windows, and the wrapper would call it done.
            let acquire = Interface::vtable(&slot.lock).AcquireSync;
            let had = acquire(Interface::as_raw(&slot.lock), 0, LOCK_MS);
            if had.0 == WAIT_TIMEOUT {
                bail!("{} kept a picture locked", self.name);
            }
            had.ok().context("a shared picture could not be locked")?;
            self.context.CopyResource(&slot.picture, nv12);
            // Giving the lock back sends the copy to the card ahead of whoever has it next.
            slot.lock.ReleaseSync(0).context("a shared picture's lock could not be given back")?;
        }
        self.sent += 1;
        let key = std::mem::take(&mut self.key_next);
        self.program.picture(self.sent, index as u32, sample_time, key)?;
        slot.with_program = Some(self.sent);
        Ok(())
    }

    /// Nothing is held back by the program beyond what it is working on: the drain is
    /// over when every picture sent has come back.
    pub fn begin_drain(&mut self) -> Result<()> {
        self.draining = true;
        Ok(())
    }

    /// Waits up to `timeout` for the pictures still with the program, discarding them.
    pub fn finish(&mut self, timeout: Duration) -> bool {
        self.draining = true;
        let deadline = Instant::now() + timeout;
        while !self.drained && Instant::now() < deadline {
            match self.poll() {
                Ok(Some(_)) => {}
                Ok(None) => std::thread::sleep(Duration::from_millis(1)),
                Err(_) => break,
            }
        }
        self.drained
    }
}
